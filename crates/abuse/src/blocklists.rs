//! Asks blocklists whether they have the public addresses of our mail servers.

use std::{collections::BTreeSet, fmt::Write, net::IpAddr};

use ipnetwork::IpNetwork;
use resellermail_dns::{NearResolver, Resolver};
use resellermail_rbac::Db;
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

/// Finds the IPv4 addresses of a name with two independent resolvers. None if one gave no
/// usable answer.
#[async_trait::async_trait]
pub trait Lookup: Send + Sync {
    async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2];
}

#[async_trait::async_trait]
impl Lookup for Resolver {
    async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2] {
        Self::addresses(self, name).await
    }
}

/// There is one only. The second one knows nothing, which changes no result.
#[async_trait::async_trait]
impl Lookup for NearResolver {
    async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2] {
        [Self::addresses(self, name).await, None]
    }
}

/// The lists to ask, such as `bl.spamcop.net`.
pub type Lists = Vec<String>;

/// What a list says about an address of a mail server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BlocklistState {
    Clean,
    Listed,
    /// No answer, or the list does not answer the resolvers that we ask. That says nothing
    /// about the address.
    Unknown,
}

impl BlocklistState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Listed => "listed",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [Self::Clean, Self::Listed, Self::Unknown]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// `192.0.2.1` on `bl.example` is `1.2.0.192.bl.example`.
fn question(address: IpAddr, list: &str) -> String {
    let mut name = String::new();
    // Writing to a String cannot fail.
    match address.to_canonical() {
        IpAddr::V4(address) => {
            for byte in address.octets().iter().rev() {
                let _ = write!(name, "{byte}.");
            }
        }
        IpAddr::V6(address) => {
            for byte in address.octets().iter().rev() {
                let _ = write!(name, "{:x}.{:x}.", byte & 15, byte >> 4);
            }
        }
    }
    name + list
}

/// One answer of one resolver.
fn read(answer: Option<Vec<String>>) -> (BlocklistState, Vec<String>) {
    let Some(codes) = answer else {
        return (BlocklistState::Unknown, Vec::new());
    };
    if codes.is_empty() {
        return (BlocklistState::Clean, Vec::new());
    }
    // 127.255.255.* means: we do not answer you. Anything outside 127.0.0.0/8 is no answer
    // of a list, but of whoever has its name now.
    if codes
        .iter()
        .any(|code| !code.starts_with("127.") || code.starts_with("127.255."))
    {
        return (BlocklistState::Unknown, Vec::new());
    }
    (BlocklistState::Listed, codes)
}

/// Whether a resolver gets true answers from the list. Every list has 127.0.0.2 and does
/// not have 127.0.0.1 (RFC 5782).
async fn works(lookup: &dyn Lookup, list: &str) -> [bool; 2] {
    let [always, never] = [[127, 0, 0, 2], [127, 0, 0, 1]].map(IpAddr::from);
    let [a, b] = lookup.addresses(&question(always, list)).await;
    let [c, d] = lookup.addresses(&question(never, list)).await;
    [(a, c), (b, d)].map(|(always, never)| {
        read(always).0 == BlocklistState::Listed && read(never).0 == BlocklistState::Clean
    })
}

async fn ask(
    lookup: &dyn Lookup,
    works: [bool; 2],
    address: IpAddr,
    list: &str,
) -> (BlocklistState, Vec<String>) {
    let [first, second] = lookup.addresses(&question(address, list)).await;
    let answers = [(works[0], first), (works[1], second)].map(|(works, answer)| {
        if works {
            read(answer)
        } else {
            (BlocklistState::Unknown, Vec::new())
        }
    });
    let is = |state| answers.iter().any(|(answer, _)| *answer == state);
    let state = if is(BlocklistState::Listed) {
        BlocklistState::Listed
    } else if is(BlocklistState::Clean) {
        BlocklistState::Clean
    } else {
        BlocklistState::Unknown
    };
    let codes: BTreeSet<String> = answers.into_iter().flat_map(|(_, codes)| codes).collect();
    (state, codes.into_iter().take(20).collect())
}

/// Asks each list about each public address. Returns how many addresses are listed.
pub async fn check_blocklists(
    db: &Db,
    lookup: &dyn Lookup,
    lists: &Lists,
) -> Result<usize, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let mut addresses = sqlx::query!(
        r#"SELECT n.id, a.address AS "address!: IpNetwork"
           FROM infrastructure.mail_nodes n CROSS JOIN LATERAL (VALUES (n.ipv4), (n.ipv6)) AS a (address)
           WHERE a.address IS NOT NULL AND n.status <> 'removed'
           ORDER BY n.id, a.address"#
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    addresses.retain(|row| is_public(row.address.ip()));
    let mut answers = Vec::new();
    for list in lists.iter().filter(|_| !addresses.is_empty()) {
        let works = works(lookup, list).await;
        if works == [false, false] {
            tracing::warn!(list, "this blocklist does not answer our resolvers");
        }
        for row in &addresses {
            let address = row.address.ip();
            let (state, codes) = ask(lookup, works, address, list).await;
            answers.push((row.id, address, list, state, codes));
        }
    }
    let mut tx = db.begin_system().await?;
    let (nodes, asked): (Vec<Uuid>, Vec<IpNetwork>) = answers
        .iter()
        .map(|answer| (answer.0, IpNetwork::from(answer.1)))
        .unzip();
    let names: Vec<String> = answers.iter().map(|answer| answer.2.clone()).collect();
    // An address or a list that is gone.
    sqlx::query!(
        "UPDATE abuse.blocklist_states s SET ended_at = now()
         WHERE ended_at IS NULL AND NOT EXISTS (
             SELECT 1 FROM unnest($1::uuid[], $2::inet[], $3::text[]) AS t (node, address, list)
             WHERE t.node = s.mail_node_id AND t.address = s.address AND t.list = s.list)",
        &nodes,
        &asked as &[IpNetwork],
        &names
    )
    .execute(tx.conn())
    .await?;
    let mut listed = 0;
    for (node, address, list, state, codes) in answers {
        listed += usize::from(state == BlocklistState::Listed);
        let address = IpNetwork::from(address);
        // Without an answer, the last one is true for another day: a list that is slow for
        // an hour neither ends an alarm nor starts one.
        let same = sqlx::query!(
            "UPDATE abuse.blocklist_states
             SET checked_at = CASE WHEN state = $4 THEN now() ELSE checked_at END,
                 codes = CASE WHEN state = $4 THEN $5 ELSE codes END
             WHERE ended_at IS NULL AND mail_node_id = $1 AND address = $2 AND list = $3
               AND (state = $4 OR ($4 = 'unknown' AND checked_at > now() - interval '1 day'))",
            node,
            &address as &IpNetwork,
            list,
            state.as_str(),
            &codes
        )
        .execute(tx.conn())
        .await?;
        if same.rows_affected() > 0 {
            continue;
        }
        sqlx::query!(
            "UPDATE abuse.blocklist_states SET ended_at = now()
             WHERE ended_at IS NULL AND mail_node_id = $1 AND address = $2 AND list = $3",
            node,
            &address as &IpNetwork,
            list
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO abuse.blocklist_states (id, mail_node_id, address, list, state, codes)
             VALUES ($1, $2, $3, $4, $5, $6)",
            Uuid::now_v7(),
            node,
            &address as &IpNetwork,
            list,
            state.as_str(),
            &codes
        )
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await?;
    Ok(listed)
}

/// Lists say nothing about others, and need not know that we have them.
fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(a) => {
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || (a.octets()[0] == 100 && (64..128).contains(&a.octets()[1])))
        }
        IpAddr::V6(a) => a.segments()[0] & 0xe000 == 0x2000,
    }
}

/// An answer that is true now, or was until `ended_at`.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct BlocklistEntry {
    pub id: Uuid,
    /// Name of the mail server.
    pub node: String,
    #[schema(value_type = String)]
    pub address: IpAddr,
    pub list: String,
    pub state: BlocklistState,
    /// The answers of a list that has the address. They say why; see the page of the list.
    pub codes: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    /// The last answer that said so.
    #[serde(with = "time::serde::rfc3339")]
    pub checked_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn addresses_are_asked_backwards() {
        let of = |text: &str| question(text.parse().unwrap(), "bl.example");
        assert_eq!(of("192.0.2.1"), "1.2.0.192.bl.example");
        assert_eq!(
            of("2001:db8::1"),
            "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.bl.example"
        );
    }

    #[test]
    fn a_refusal_of_the_list_says_nothing() {
        let of = |codes: &[&str]| read(Some(codes.iter().map(ToString::to_string).collect())).0;
        assert_eq!(of(&["127.0.0.2", "127.0.0.10"]), BlocklistState::Listed);
        assert_eq!(of(&[]), BlocklistState::Clean);
        for code in ["127.255.255.254", "127.255.255.252", "203.0.113.9"] {
            assert_eq!(of(&[code]), BlocklistState::Unknown, "{code}");
        }
        assert_eq!(
            of(&["127.0.0.2", "127.255.255.254"]),
            BlocklistState::Unknown
        );
        assert_eq!(read(None).0, BlocklistState::Unknown);
    }

    /// Answers by the question, one per resolver. Without an entry: no such name.
    #[derive(Default)]
    struct Fake(HashMap<String, [Option<Vec<String>>; 2]>);

    impl Fake {
        fn with(mut self, address: &str, [a, b]: [&str; 2]) -> Self {
            let one = |code: &str| match code {
                "lost" => None,
                "" => Some(Vec::new()),
                code => Some(vec![code.to_owned()]),
            };
            let name = question(address.parse().unwrap(), "bl.example");
            self.0.insert(name, [one(a), one(b)]);
            self
        }
    }

    #[async_trait::async_trait]
    impl Lookup for Fake {
        async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2] {
            let nothing = || [Some(Vec::new()), Some(Vec::new())];
            self.0.get(name).cloned().unwrap_or_else(nothing)
        }
    }

    #[tokio::test]
    async fn only_a_list_that_answers_can_say_clean() {
        let state = async |lookup: Fake| {
            let works = works(&lookup, "bl.example").await;
            ask(&lookup, works, "192.0.2.1".parse().unwrap(), "bl.example")
                .await
                .0
        };
        let healthy = || Fake::default().with("127.0.0.2", ["127.0.0.2", "127.0.0.2"]);
        let ours = "192.0.2.1";
        assert_eq!(state(healthy()).await, BlocklistState::Clean);
        let listed = healthy().with(ours, ["", "127.0.0.4"]);
        assert_eq!(state(listed).await, BlocklistState::Listed);
        let half = healthy().with(ours, ["127.255.255.254", ""]);
        assert_eq!(state(half).await, BlocklistState::Clean);
        let refused = healthy().with(ours, ["127.255.255.254", "lost"]);
        assert_eq!(state(refused).await, BlocklistState::Unknown);
        // Some lists refuse a resolver by answering that nothing is listed at all, and a
        // dead one may answer that everything is.
        assert_eq!(state(Fake::default()).await, BlocklistState::Unknown);
        let dead = healthy()
            .with("127.0.0.1", ["127.0.0.2", "127.0.0.2"])
            .with(ours, ["127.0.0.2", "127.0.0.2"]);
        assert_eq!(state(dead).await, BlocklistState::Unknown);
    }

    #[test]
    fn private_addresses_are_not_asked() {
        for address in [
            "10.1.2.3",
            "192.168.0.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
        assert!(is_public("203.0.113.9".parse().unwrap()));
        assert!(is_public("2001:db8::1".parse().unwrap()));
    }
}
