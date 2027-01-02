//! Delivers what waits. Runs in the notification worker, in a loop of its own, so that a
//! receiver that hangs never holds up an email.

use std::{
    error::Error as StdError,
    net::{IpAddr, SocketAddr},
    sync::{Arc, PoisonError, RwLock},
    time::{Duration, Instant},
};

use ipnet::IpNet;
use reqwest::{
    Certificate, Client,
    dns::{Addrs, Name, Resolve, Resolving},
    header::CONTENT_TYPE,
    redirect,
};
use resellermail_config::Portals;
use resellermail_crypto::{Sealer, hmac_sha256};
use resellermail_mail_source::{AddressProblem, check, host_name};
use resellermail_rbac::Db;
use secrecy::SecretString;
use serde::Serialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::task::JoinSet;
use url::Url;
use uuid::Uuid;

use super::{TEST, open};

const SIGNATURE: &str = "ResellerMail-Signature";
/// From the look for the name to the first line of the answer.
const TIMEOUT: Duration = Duration::from_secs(10);
/// At the same time. Order is not promised, and a receiver must not be flooded.
const AT_ONCE: i64 = 8;
/// A worker that dies with a message leaves it to the next one after this time. Longer than any
/// delivery can take.
const LEASE_SECONDS: f64 = 120.0;
/// 1 min, 2 min, 4 min, ... and at most this.
const FIRST_PAUSE_SECONDS: f64 = 60.0;
const LONGEST_PAUSE_SECONDS: f64 = 6.0 * 3600.0;
/// Given up after so many days and so many tries, whichever is later: also after a worker that
/// did not run for days, each message gets its chance.
const PATIENCE_DAYS: i32 = 3;
const LEAST_ATTEMPTS: i32 = 8;
/// Our own addresses can change.
const OWN_FOR: Duration = Duration::from_secs(600);

/// Where a name leads.
#[async_trait::async_trait]
pub trait Names: Send + Sync {
    async fn look_up(&self, host: &str) -> std::io::Result<Vec<IpAddr>>;
}

/// The resolver of the machine.
struct System;

#[async_trait::async_trait]
impl Names for System {
    async fn look_up(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host, 0)).await?;
        Ok(found.map(|address| address.ip()).collect())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// For development and tests only: networks that may be reached although they are not
    /// public. The settings of a real platform refuse them.
    pub allowed_networks: Vec<IpNet>,
    /// For development and tests only: a further authority, in PEM.
    pub authority: Option<Vec<u8>>,
    /// See [`TIMEOUT`]. Shorter in tests.
    pub timeout: Option<Duration>,
}

#[derive(Debug, thiserror::Error)]
#[error("the settings for messages to the selling portal do not work")]
pub struct SetupError(#[from] reqwest::Error);

#[derive(Debug, thiserror::Error)]
#[error("this address is not reached: {0:?}")]
struct Refused(AddressProblem);

/// Looks a name up and hands out only addresses that may be reached. The connection uses these
/// and asks for the name no more, so that no other answer can slip in.
struct Guard {
    names: Box<dyn Names>,
    allowed: Vec<IpNet>,
    own: RwLock<Option<(Instant, Vec<IpAddr>)>>,
}

impl Guard {
    async fn addresses(&self, host: &str) -> Result<Vec<SocketAddr>, Refused> {
        let found = self.names.look_up(host).await;
        let found = found.map_err(|_| Refused(AddressProblem::Unknown))?;
        let own = self.own.read().unwrap_or_else(PoisonError::into_inner);
        let own = own.as_ref().map_or(&[][..], |(_, own)| own);
        check(&found, own, &self.allowed).map_err(Refused)?;
        // Port 0 becomes that of the address.
        Ok(found.into_iter().map(|ip| (ip, 0).into()).collect())
    }
}

struct Guarded(Arc<Guard>);

impl Resolve for Guarded {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = Arc::clone(&self.0);
        Box::pin(async move {
            let found = guard.addresses(name.as_str()).await?;
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Status,
    Redirect,
    Timeout,
    Unreachable,
    Certificate,
    UnknownName,
    PrivateAddress,
    OwnAddress,
    Secret,
}

impl Problem {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Redirect => "redirect",
            Self::Timeout => "timeout",
            Self::Unreachable => "unreachable",
            Self::Certificate => "certificate",
            Self::UnknownName => "unknown_name",
            Self::PrivateAddress => "private_address",
            Self::OwnAddress => "own_address",
            Self::Secret => "secret",
        }
    }

    /// The text of the error names the address, so only its kind gets out.
    fn of(error: &reqwest::Error) -> Self {
        Self::within(error).unwrap_or(if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Unreachable
        })
    }

    fn within(error: &(dyn StdError + 'static)) -> Option<Self> {
        let mut cause = Some(error);
        while let Some(one) = cause {
            if let Some(Refused(problem)) = one.downcast_ref() {
                return Some(match problem {
                    AddressProblem::Unknown | AddressProblem::Invalid => Self::UnknownName,
                    AddressProblem::Internal => Self::PrivateAddress,
                    AddressProblem::Own => Self::OwnAddress,
                });
            }
            if let Some(rustls::Error::InvalidCertificate(_)) = one.downcast_ref() {
                return Some(Self::Certificate);
            }
            // The source of this kind is that of the error in it, so that one would be left out.
            cause = match one.downcast_ref().and_then(std::io::Error::get_ref) {
                Some(inner) => Some(inner),
                None => one.source(),
            };
        }
        None
    }
}

/// What the receiver reads.
#[derive(Serialize)]
struct Body<'a> {
    id: Uuid,
    kind: &'a str,
    at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    customer: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reseller: Option<Uuid>,
    /// The number that the other portal gave to the customer or reseller.
    #[serde(skip_serializing_if = "Option::is_none")]
    external_id: Option<&'a str>,
    resource: Resource<'a>,
}

#[derive(Serialize)]
struct Resource<'a> {
    kind: &'a str,
    id: Uuid,
}

struct Claimed {
    id: Uuid,
    attempts: i32,
    kind: String,
    body: Vec<u8>,
}

struct Target {
    url: String,
    /// The newest first.
    secrets: Vec<SecretString>,
}

/// `t=1767348000,v1=5bdc...,v1=...`: one for each secret that counts. The time is signed too, so
/// that the receiver can refuse what somebody recorded and sends again much later.
fn signature(secrets: &[SecretString], time: i64, body: &[u8]) -> String {
    let message = [format!("{time}.").as_bytes(), body].concat();
    secrets.iter().fold(format!("t={time}"), |text, secret| {
        text + ",v1=" + &hmac_sha256(secret, &message)
    })
}

#[derive(Clone)]
pub struct Sender(Arc<Parts>);

struct Parts {
    db: Db,
    sealer: Sealer,
    portals: Portals,
    client: Client,
    guard: Arc<Guard>,
}

impl Sender {
    pub fn new(
        db: Db,
        sealer: Sealer,
        portals: Portals,
        settings: Settings,
    ) -> Result<Self, SetupError> {
        Self::with_names(db, sealer, portals, settings, Box::new(System))
    }

    pub fn with_names(
        db: Db,
        sealer: Sealer,
        portals: Portals,
        settings: Settings,
        names: Box<dyn Names>,
    ) -> Result<Self, SetupError> {
        let guard = Arc::new(Guard {
            names,
            allowed: settings.allowed_networks,
            own: RwLock::new(None),
        });
        let authority = settings.authority.as_deref();
        let authority = authority.map(Certificate::from_pem).transpose()?;
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            .dns_resolver(Guarded(Arc::clone(&guard)))
            // A connection that stays open would be one to an address that was checked long ago.
            .pool_max_idle_per_host(0)
            .timeout(settings.timeout.unwrap_or(TIMEOUT))
            .user_agent("ResellerMail-Webhook/1")
            .tls_certs_merge(authority)
            .build()?;
        Ok(Self(Arc::new(Parts {
            db,
            sealer,
            portals,
            client,
            guard,
        })))
    }

    /// Sends what is due, some at once. `false`: nothing was.
    pub async fn send_due(&self) -> Result<bool, sqlx::Error> {
        let Some((target, claimed)) = self.claim().await? else {
            return Ok(false);
        };
        self.know_own_addresses().await?;
        let target = target.map(Arc::new);
        let mut sending = JoinSet::new();
        for message in claimed {
            let (sender, target) = (self.clone(), target.clone());
            sending.spawn(async move {
                let result = match &target {
                    Some(target) => sender.send(target, &message.body).await,
                    None => Err((Problem::Secret, None)),
                };
                sender.note(&message, result).await
            });
        }
        let mut failed = None;
        while let Some(done) = sending.join_next().await {
            if let Ok(Err(error)) = done {
                failed = Some(error);
            }
        }
        // What could not be noted goes out again when its lease ends.
        failed.map_or(Ok(true), Err)
    }

    /// The due messages that nobody else has, and where they go. `None` instead of a target: no
    /// key of ours opens the secret.
    async fn claim(&self) -> Result<Option<(Option<Target>, Vec<Claimed>)>, sqlx::Error> {
        let mut tx = self.0.db.begin_system().await?;
        let rows = sqlx::query!(
            r#"UPDATE infrastructure.webhook_messages m SET attempts = attempts + 1,
                   last_attempt_at = now(), next_attempt_at = now() + make_interval(secs => $2)
               WHERE id = ANY (ARRAY(
                   SELECT w.id FROM infrastructure.webhook_messages w
                   JOIN infrastructure.webhook_receiver r ON r.id = w.receiver_id
                   WHERE w.state = 'waiting' AND w.next_attempt_at <= now()
                   ORDER BY w.next_attempt_at LIMIT $1 FOR UPDATE OF w SKIP LOCKED))
               RETURNING id, attempts, kind, at, customer_id, reseller_id, resource_kind, resource_id,
                   coalesce((SELECT external_id FROM customer.customers WHERE id = m.customer_id),
                            (SELECT external_id FROM reseller.resellers WHERE id = m.reseller_id))
                       AS external_id"#,
            AT_ONCE,
            LEASE_SECONDS
        )
        .fetch_all(tx.conn())
        .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let receiver = sqlx::query!(
            "SELECT id, url, secret,
                 CASE WHEN former_until > now() THEN former_secret END AS former_secret
             FROM infrastructure.webhook_receiver"
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(receiver) = receiver else {
            return Ok(None);
        };
        let secret = |sealed: &[u8]| match open(&self.0.sealer, receiver.id, sealed) {
            Ok(secret) => Some(SecretString::from(secret)),
            Err(error) => {
                tracing::error!(%error, "the secret of the selling portal cannot be opened");
                None
            }
        };
        let target = secret(&receiver.secret).map(|newest| {
            let former = receiver.former_secret.as_deref().and_then(secret);
            Target {
                url: receiver.url,
                secrets: [Some(newest), former].into_iter().flatten().collect(),
            }
        });
        let mut claimed = Vec::with_capacity(rows.len());
        for row in rows {
            let body = Body {
                id: row.id,
                kind: &row.kind,
                at: row.at.format(&Rfc3339).unwrap_or_default(),
                customer: row.customer_id,
                reseller: row.reseller_id,
                external_id: row.external_id.as_deref(),
                resource: Resource {
                    kind: &row.resource_kind,
                    id: row.resource_id,
                },
            };
            claimed.push(Claimed {
                id: row.id,
                attempts: row.attempts,
                body: serde_json::to_vec(&body)
                    .map_err(|error| sqlx::Error::Encode(error.into()))?,
                kind: row.kind,
            });
        }
        Ok(Some((target, claimed)))
    }

    /// The answer itself is not read, however long it is: only its first line counts.
    async fn send(&self, target: &Target, body: &[u8]) -> Result<u16, (Problem, Option<u16>)> {
        // A number in place of a name would never be looked up, and so not be checked. Nobody can
        // enter one, but this must not depend on that.
        let named = Url::parse(&target.url)
            .ok()
            .filter(|url| url.host_str().is_some_and(|host| host_name(host).is_some()));
        let Some(url) = named else {
            return Err((Problem::UnknownName, None));
        };
        let time = OffsetDateTime::now_utc().unix_timestamp();
        let sent = self
            .0
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header(SIGNATURE, signature(&target.secrets, time, body))
            .body(body.to_vec())
            .send()
            .await;
        let status = match sent {
            Ok(answer) => answer.status(),
            Err(error) => return Err((Problem::of(&error), None)),
        };
        let code = status.as_u16();
        if status.is_success() {
            Ok(code)
        } else if status.is_redirection() {
            Err((Problem::Redirect, Some(code)))
        } else {
            Err((Problem::Status, Some(code)))
        }
    }

    async fn note(
        &self,
        message: &Claimed,
        result: Result<u16, (Problem, Option<u16>)>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.0.db.begin_system().await?;
        let (problem, status) = match result {
            Ok(status) => {
                sqlx::query!(
                    "UPDATE infrastructure.webhook_messages
                     SET state = 'delivered', finished_at = now(), status = $2, problem = NULL
                     WHERE id = $1 AND state = 'waiting'",
                    message.id,
                    i32::from(status)
                )
                .execute(tx.conn())
                .await?;
                // The receiver works again: what has waited for hours need not wait for more. Not
                // at once what it refuses for another reason.
                sqlx::query!(
                    "UPDATE infrastructure.webhook_messages SET next_attempt_at = now()
                     WHERE id = ANY (ARRAY(
                         SELECT id FROM infrastructure.webhook_messages
                         WHERE state = 'waiting' AND next_attempt_at > now()
                           AND last_attempt_at < now() - interval '10 minutes'
                         FOR UPDATE SKIP LOCKED))"
                )
                .execute(tx.conn())
                .await?;
                tx.commit().await?;
                tracing::info!(message_id = %message.id, kind = message.kind, "selling portal told");
                return Ok(());
            }
            Err(failed) => failed,
        };
        let exponent = message.attempts.clamp(1, 16) - 1;
        let pause = (FIRST_PAUSE_SECONDS * 2_f64.powi(exponent)).min(LONGEST_PAUSE_SECONDS);
        // Not if somebody else has taken it since, or has started it again.
        let given_up = sqlx::query_scalar!(
            r#"WITH one AS (
                   SELECT id, kind = $6 OR (attempts >= $7
                       AND waiting_since < now() - make_interval(days => $8)
                       AND (SELECT infrastructure.time_is_sure())) AS over
                   FROM infrastructure.webhook_messages
                   WHERE id = $1 AND state = 'waiting' AND attempts = $2 FOR UPDATE)
               UPDATE infrastructure.webhook_messages m SET
                   state = CASE WHEN one.over THEN 'given_up' ELSE 'waiting' END,
                   finished_at = CASE WHEN one.over THEN now() END,
                   next_attempt_at = now() + make_interval(secs => $3),
                   problem = $4, status = $5
               FROM one WHERE m.id = one.id RETURNING one.over AS "over!""#,
            message.id,
            message.attempts,
            pause,
            problem.as_str(),
            status.map(i32::from),
            TEST,
            LEAST_ATTEMPTS,
            PATIENCE_DAYS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        tracing::warn!(
            message_id = %message.id, kind = message.kind, attempt = message.attempts,
            problem = problem.as_str(), status, given_up, "selling portal not told"
        );
        Ok(())
    }

    /// Only when something is sent: most platforms have no selling portal.
    async fn know_own_addresses(&self) -> Result<(), sqlx::Error> {
        let fresh = {
            let own = self.0.guard.own.read();
            let own = own.unwrap_or_else(PoisonError::into_inner);
            own.as_ref().is_some_and(|(at, _)| at.elapsed() < OWN_FOR)
        };
        if !fresh {
            let found = own_addresses(&self.0.db, &self.0.portals).await?;
            let found = found.into_iter().map(|address| address.to_canonical());
            let found = Some((Instant::now(), found.collect()));
            let own = self.0.guard.own.write();
            *own.unwrap_or_else(PoisonError::into_inner) = found;
        }
        Ok(())
    }
}

/// The public addresses of our own servers. Nobody may lead us there: what is closed from
/// outside could be reached through us.
pub async fn own_addresses(db: &Db, portals: &Portals) -> Result<Vec<IpAddr>, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let nodes = sqlx::query!(
        "SELECT hostname, host(ipv4) AS ipv4, host(ipv6) AS ipv6
         FROM infrastructure.mail_nodes WHERE status <> 'removed'"
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let mut own = Vec::new();
    let mut hosts: Vec<String> = portals.hosts().map(str::to_owned).collect();
    for node in nodes {
        let addresses = [node.ipv4, node.ipv6].into_iter().flatten();
        own.extend(addresses.filter_map(|address| address.parse::<IpAddr>().ok()));
        hosts.push(node.hostname);
    }
    for host in hosts {
        // One without an address leads nowhere.
        if let Ok(found) = tokio::net::lookup_host((&*host, 443)).await {
            own.extend(found.map(|address| address.ip()));
        }
    }
    own.sort_unstable();
    own.dedup();
    Ok(own)
}

#[cfg(test)]
mod tests {
    use resellermail_crypto::is_hmac_sha256;

    use super::*;

    #[test]
    fn a_wrong_certificate_is_found_however_deep_it_is() {
        use std::io::Error;
        let wrong = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let error = Error::other(Error::other(Error::other(wrong)));
        assert!(matches!(
            Problem::within(&error),
            Some(Problem::Certificate)
        ));
        let inside = Error::other(Error::other(Refused(AddressProblem::Internal)));
        assert!(matches!(
            Problem::within(&inside),
            Some(Problem::PrivateAddress)
        ));
        assert!(Problem::within(&Error::other("connection refused")).is_none());
    }

    /// The example of docs/19, so that whoever writes a receiver can compare.
    #[test]
    fn signs_as_the_documentation_says() {
        let body = br#"{"id":"0198c5a2-0000-7000-8000-000000000001","kind":"customer.suspended"}"#;
        assert_eq!(
            signature(&["whsec_example".into()], 1_767_348_000, body),
            "t=1767348000,v1=26300b0e1839d76741502eba7a7c01bcddd07c7c1b171a51f8ba36e4505c198b"
        );
    }

    #[test]
    fn signs_with_every_secret() {
        let secrets = ["whsec_new", "whsec_old"].map(SecretString::from);
        let text = signature(&secrets, 1_767_348_000, b"{}");
        let parts: Vec<&str> = text.split(',').collect();
        assert_eq!((parts[0], parts.len()), ("t=1767348000", 3));
        for (secret, part) in secrets.iter().zip(&parts[1..]) {
            let tag = part.strip_prefix("v1=").unwrap();
            assert!(is_hmac_sha256(secret, b"1767348000.{}", tag));
        }
    }
}
