use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use resellermail_audit::Action;
use resellermail_auth::AuthError;
use resellermail_core::Client;
use resellermail_crypto::random_bytes;
use resellermail_rbac::{Identity, Permission};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, MIB, MailboxError, MailboxKind, Mailboxes,
    address::{Place, customers_of, place},
    holder::who_has,
    invalid,
    limits::Limits,
    links::{
        OWN_ADDRESS, SendTo, check_budget, note_invitation, outside_address, send_invitation,
        without_extension,
    },
    manage::{KEY_USED, Source, Spec, insert, valid_key},
    told::Post,
};

/// Each password is hashed, which takes time.
const MAX_ROWS: usize = 200;
const COLUMNS: [&str; 6] = [
    "address", "name", "password", "quota_mb", "aliases", "invite",
];

/// How far an import is.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Import {
    pub id: Uuid,
    pub customer: Uuid,
    pub total: i32,
    /// Of these, how many the mail server has.
    pub done: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ImportedMailbox {
    pub id: Uuid,
    pub address: String,
    /// Generated, because the row had none. Shown only in this answer.
    pub password: Option<String>,
    /// The owner got an email to choose the password.
    pub invited: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ImportResult {
    #[serde(flatten)]
    pub import: Import,
    /// In the order of the rows. Empty if this repeats an earlier request.
    pub mailboxes: Vec<ImportedMailbox>,
}

struct Line {
    /// As a spreadsheet counts: the header is row 1.
    number: usize,
    spec: Spec,
    password: SecretString,
    generated: bool,
    /// Where the owner is invited to choose one. Then nobody sees the generated password.
    invite: Option<String>,
}

/// Errors by `row.column`, so that everything can be corrected at once.
#[derive(Default)]
struct Problems(BTreeMap<String, Cow<'static, str>>);

impl Problems {
    fn add(&mut self, row: usize, column: &str, message: impl Into<Cow<'static, str>>) {
        let cell = self.0.entry(format!("{row}.{column}"));
        cell.or_insert_with(|| message.into());
    }
    fn check(self) -> Result<(), MailboxError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(MailboxError::Rows(self.0))
        }
    }
}

/// Around 100 random bits, without characters that look alike.
pub(crate) fn generate_password() -> Result<SecretString, MailboxError> {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut text = String::new();
    for (index, byte) in random_bytes::<20>()?.into_iter().enumerate() {
        if index > 0 && index % 5 == 0 {
            text.push('-');
        }
        text.push(char::from(LETTERS[usize::from(byte % 32)]));
    }
    Ok(text.into())
}

/// Reads the whole file and checks everything that needs no database. Also
/// returns the readable rows if others have errors.
fn parse(text: &str) -> Result<(Vec<Line>, Problems), MailboxError> {
    let malformed = || invalid("csv", "This is not a valid CSV file in UTF-8.");
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Spreadsheets in some languages separate with semicolons.
    let header = text.lines().next().unwrap_or_default();
    let delimiter = if header.contains(';') { b';' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::Headers)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|_| malformed())?
        .iter()
        .map(str::to_ascii_lowercase)
        .collect();
    let known = headers.iter().all(|name| COLUMNS.contains(&name.as_str()));
    let once = headers.iter().collect::<BTreeSet<_>>().len() == headers.len();
    if !known || !once || !headers.iter().any(|name| name == "address") {
        return Err(invalid(
            "csv",
            "The first row must name the columns: address, and if needed name, password, quota_mb, \
             aliases and invite.",
        ));
    }
    let mut lines = Vec::new();
    let mut problems = Problems::default();
    let mut names = BTreeSet::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|_| malformed())?;
        if index >= MAX_ROWS {
            return Err(invalid("csv", "Import at most 200 mailboxes at a time."));
        }
        let number = index + 2;
        let cell = |column: &str| {
            let position = headers.iter().position(|name| name == column)?;
            record.get(position).filter(|text| !text.trim().is_empty())
        };
        let quota = match cell("quota_mb").map(|text| text.trim().parse::<i64>()) {
            None => None,
            Some(Ok(megabytes)) => Some(megabytes.saturating_mul(MIB)),
            Some(Err(_)) => {
                problems.add(number, "quota_mb", "Enter a whole number of megabytes.");
                None
            }
        };
        let aliases: Vec<String> = cell("aliases")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let address = cell("address").unwrap_or_default();
        let spec = match Spec::new(address, cell("name"), quota, &aliases) {
            Ok(spec) => spec,
            Err(MailboxError::Invalid { field, message }) => {
                let column = match field {
                    "display_name" => "name",
                    "quota_bytes" => "quota_mb",
                    other => other,
                };
                problems.add(number, column, message);
                continue;
            }
            Err(error) => return Err(error),
        };
        for (column, name) in std::iter::once(("address", &spec.address.local_part))
            .chain(spec.aliases.iter().map(|name| ("aliases", name)))
        {
            if !names.insert((spec.address.domain.clone(), name.clone())) {
                problems.add(number, column, "This address appears twice.");
            }
        }
        let given = cell("password");
        let invite = match cell("invite").map(|text| outside_address(text, "invite")) {
            None => None,
            Some(Ok(_)) if given.is_some() => {
                problems.add(
                    number,
                    "invite",
                    "Choose either a password or an invitation.",
                );
                None
            }
            Some(Ok(email)) if spec.has(&without_extension(&email)) => {
                problems.add(number, "invite", OWN_ADDRESS);
                None
            }
            Some(Ok(email)) => Some(email),
            Some(Err(MailboxError::Invalid { message, .. })) => {
                problems.add(number, "invite", message);
                None
            }
            Some(Err(error)) => return Err(error),
        };
        lines.push(Line {
            number,
            spec,
            invite,
            password: match given {
                Some(text) => text.into(),
                None => generate_password()?,
            },
            generated: given.is_none(),
        });
    }
    if lines.is_empty() && problems.0.is_empty() {
        return Err(invalid("csv", "The file has no mailboxes."));
    }
    Ok((lines, problems))
}

fn wanted_sizes(lines: &[Line]) -> Vec<Option<i64>> {
    lines.iter().map(|line| line.spec.quota_bytes).collect()
}

fn too_much(lines: &[Line], limits: &Limits, problems: &mut Problems) {
    for line in lines {
        if let Err(message) = limits.quota(line.spec.quota_bytes) {
            problems.add(line.number, "quota_mb", message);
        }
        if let Err(message) = limits.aliases(line.spec.aliases.len()) {
            problems.add(line.number, "aliases", message);
        }
    }
}

/// Addresses that somebody has already.
async fn taken(
    tx: &mut resellermail_rbac::ScopedTx,
    lines: &[Line],
    places: &BTreeMap<String, Place>,
    problems: &mut Problems,
) -> Result<(), MailboxError> {
    for (domain, place) in places {
        let here = || lines.iter().filter(|l| l.spec.address.domain == *domain);
        let names: Vec<String> = here()
            .flat_map(|line| {
                std::iter::once(&line.spec.address.local_part).chain(&line.spec.aliases)
            })
            .cloned()
            .collect();
        let used = who_has(tx, *place, &names).await?;
        for line in here() {
            if let Some(text) = used.get(&line.spec.address.local_part) {
                problems.add(line.number, "address", text.clone());
            }
            if let Some(text) = line.spec.aliases.iter().find_map(|name| used.get(name)) {
                problems.add(line.number, "aliases", text.clone());
            }
        }
    }
    Ok(())
}

async fn find(tx: &mut resellermail_rbac::ScopedTx, id: Uuid) -> Result<Import, MailboxError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Import,
        r#"SELECT i.id, i.customer_id AS customer, i.total, i.created_at,
                  (SELECT count(*) FROM mail.mailboxes m
                   WHERE m.import_id = i.id AND m.applied_revision IS NOT NULL) AS "done!"
           FROM mail.mailbox_imports i
           WHERE i.id = $4 AND ($1 OR i.customer_id = $3 OR i.customer_id IN (
               SELECT c.id FROM customer.customers c
               JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
               WHERE h.ancestor_id = $2))"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MailboxError::NotFound)
}

impl Mailboxes {
    pub async fn import_state(&self, actor: &Identity, id: Uuid) -> Result<Import, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let import = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(import)
    }

    /// Creates all mailboxes of a CSV file, or none if a row has an error.
    pub async fn import(
        &self,
        actor: &Identity,
        csv: &SecretString,
        key: Option<&str>,
        client: &Client,
    ) -> Result<ImportResult, MailboxError> {
        actor.require(Permission::MailboxesManage)?;
        valid_key(key)?;
        let (lines, mut problems) = parse(csv.expose_secret())?;
        for line in lines.iter().filter(|line| !line.generated) {
            match self
                .auth
                .check_password(&line.password, line.spec.context())
                .await
            {
                Err(AuthError::WeakPassword(message)) => {
                    problems.add(line.number, "password", message);
                }
                result => result?,
            }
        }
        // Everything once before the expensive hashes, and again afterwards.
        if let Some(import) = self.admit_import(actor, &lines, key, problems).await?.2 {
            return Ok(repeated(import));
        }
        // One after the other, so that sign-ins still get their turn.
        let mut hashes = Vec::with_capacity(lines.len());
        for line in &lines {
            hashes.push(self.auth.hash_password(&line.password).await?);
        }

        let (mut tx, places, existing) = self
            .admit_import(actor, &lines, key, Problems::default())
            .await?;
        if let Some(import) = existing {
            return Ok(repeated(import));
        }
        let customer = common_customer(&places)?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO mail.mailbox_imports (id, customer_id, request_key, total)
             VALUES ($1, $2, $3, $4)",
            id,
            customer,
            key,
            i32::try_from(lines.len()).unwrap_or(i32::MAX)
        )
        .execute(tx.conn())
        .await?;
        let limits = Limits::of(&mut tx, customer).await?;
        let sizes = limits.sizes(&wanted_sizes(&lines))?;
        let mut mailboxes = Vec::with_capacity(lines.len());
        let mut invited = Vec::new();
        for (position, ((line, hash), quota)) in lines.iter().zip(&hashes).zip(sizes).enumerate() {
            let place = places
                .get(&line.spec.address.domain)
                .ok_or(MailboxError::Data("domain of an import"))?;
            let source = Source {
                import: Some(id),
                request_key: None,
                position,
            };
            // The names were free under the same locks.
            let mailbox = insert(&mut tx, *place, &line.spec, quota, Some(hash), &source)
                .await?
                .map_err(|_| MailboxError::Data("address of an import"))?;
            if let Some(email) = &line.invite {
                let to = SendTo::Email(email.clone());
                match note_invitation(&mut tx, mailbox.as_uuid(), &to, true).await {
                    Err(MailboxError::Invalid { message, .. }) => {
                        let mut problems = Problems::default();
                        problems.add(line.number, "invite", message);
                        problems.check()?;
                    }
                    result => result?,
                }
                invited.push((mailbox.as_uuid(), line.spec.address.to_string(), to));
            }
            mailboxes.push(ImportedMailbox {
                id: mailbox.as_uuid(),
                address: line.spec.address.to_string(),
                password: (line.generated && line.invite.is_none())
                    .then(|| line.password.expose_secret().to_owned()),
                invited: line.invite.is_some(),
            });
        }
        let addresses: Vec<&str> = mailboxes.iter().map(|m| m.address.as_str()).collect();
        let entry = Entry {
            actor,
            resource: ("mailbox_import", id),
            customer,
            client,
        };
        let detail = json!({"addresses": addresses, "invited": invited.len()});
        entry
            .record(&mut tx, Action::MailboxesImported, detail)
            .await?;
        for (mailbox, address, to) in &invited {
            let entry = Entry {
                actor,
                resource: ("mailbox", *mailbox),
                customer,
                client,
            };
            let mut detail = to.detail();
            detail["address"] = json!(address);
            entry
                .record(&mut tx, Action::MailboxInvited, detail)
                .await?;
        }
        let import = find(&mut tx, id).await?;
        let mut tx = tx.into_system().await?;
        let addresses: Vec<&str> = invited.iter().filter_map(|(_, _, to)| to.email()).collect();
        check_budget(&mut tx, customer, limits.invitations(), &addresses).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), customer).await?;
        for (mailbox, address, to) in &invited {
            send_invitation(&mut tx, &post, actor, *mailbox, address, to).await?;
        }
        tx.commit().await?;
        Ok(ImportResult { import, mailboxes })
    }

    /// Locks and checks all domains, or finds the import that this request
    /// already started. `problems` are those known so far: with them, nothing
    /// is imported, but the rest is checked as well.
    async fn admit_import(
        &self,
        actor: &Identity,
        lines: &[Line],
        key: Option<&str>,
        mut problems: Problems,
    ) -> Result<
        (
            resellermail_rbac::ScopedTx,
            BTreeMap<String, Place>,
            Option<Import>,
        ),
        MailboxError,
    > {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        // Before anything is locked: two imports that mix customers would
        // otherwise wait for each other.
        let names: BTreeSet<&str> = lines
            .iter()
            .map(|line| line.spec.address.domain.as_str())
            .collect();
        one_customer(&customers_of(&mut tx, &names).await?)?;
        let mut places = BTreeMap::new();
        let mut refused: BTreeMap<&str, &'static str> = BTreeMap::new();
        for line in lines {
            let domain = line.spec.address.domain.as_str();
            if places.contains_key(domain) {
                continue;
            }
            if let Some(message) = refused.get(domain) {
                problems.add(line.number, "address", *message);
                continue;
            }
            match place(&mut tx, domain).await {
                Ok(place) => {
                    places.insert(domain.to_owned(), place);
                    common_customer(&places)?;
                }
                Err(MailboxError::Invalid { message, .. } | MailboxError::Conflict(message)) => {
                    refused.insert(domain, message);
                    problems.add(line.number, "address", message);
                }
                Err(error) => return Err(error),
            }
        }
        if places.is_empty() {
            problems.check()?;
            return Err(MailboxError::Data("customer of an import"));
        }
        let customer = common_customer(&places)?;
        if !problems.0.is_empty() {
            let limits = Limits::of(&mut tx, customer).await?;
            too_much(lines, &limits, &mut problems);
            taken(&mut tx, lines, &places, &mut problems).await?;
            problems.check()?;
        }
        let known = sqlx::query!(
            "SELECT id FROM mail.mailbox_imports WHERE customer_id = $1 AND request_key = $2",
            customer,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(known) = known {
            let mut before = sqlx::query_scalar!(
                r#"SELECT m.local_part || '@' || d.name AS "address!"
                   FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
                   WHERE m.import_id = $1"#,
                known.id
            )
            .fetch_all(tx.conn())
            .await?;
            let mut now: Vec<String> = lines
                .iter()
                .map(|line| line.spec.address.to_string())
                .collect();
            before.sort();
            now.sort();
            if before != now {
                return Err(KEY_USED);
            }
            let import = find(&mut tx, known.id).await?;
            return Ok((tx, places, Some(import)));
        }
        let limits = Limits::of(&mut tx, customer).await?;
        let more = i64::try_from(lines.len()).unwrap_or(i64::MAX);
        limits
            .mailboxes(&mut tx, customer, MailboxKind::Person, more)
            .await?;
        let mut problems = Problems::default();
        too_much(lines, &limits, &mut problems);
        taken(&mut tx, lines, &places, &mut problems).await?;
        problems.check()?;
        limits.sizes(&wanted_sizes(lines))?;
        Ok((tx, places, None))
    }
}

const fn repeated(import: Import) -> ImportResult {
    ImportResult {
        import,
        mailboxes: Vec::new(),
    }
}

/// `None` if no domain is known.
fn one_customer(customers: &BTreeSet<Uuid>) -> Result<Option<Uuid>, MailboxError> {
    if customers.len() > 1 {
        return Err(invalid(
            "csv",
            "All addresses must belong to the same customer.",
        ));
    }
    Ok(customers.first().copied())
}

fn common_customer(places: &BTreeMap<String, Place>) -> Result<Uuid, MailboxError> {
    let customers = places.values().map(|place| place.customer).collect();
    one_customer(&customers)?.ok_or(MailboxError::Data("customer of an import"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(text: &str) -> Vec<String> {
        match parse(text).and_then(|(lines, problems)| problems.check().map(|()| lines)) {
            Err(MailboxError::Rows(rows)) => rows.into_keys().collect(),
            Err(MailboxError::Invalid { field, .. }) => vec![field.to_owned()],
            Err(error) => panic!("{error}"),
            Ok(_) => Vec::new(),
        }
    }

    #[test]
    fn reads_what_spreadsheets_write() {
        let text = "\u{feff}Address;Name;Quota_MB;aliases;password\r\n\
                    Anna@example.com;\"Berg; \"\"Anna\"\"\";2048;info sales;orbit lantern 42\r\n\
                    ben@example.com;;;;\r\n";
        let (lines, _) = parse(text).ok().unwrap();
        let anna = &lines[0];
        assert_eq!(anna.spec.address.to_string(), "anna@example.com");
        assert_eq!(anna.spec.display_name.as_deref(), Some("Berg; \"Anna\""));
        assert_eq!(anna.spec.quota_bytes, Some(2048 * MIB));
        assert_eq!(anna.spec.aliases, ["info", "sales"]);
        assert_eq!(anna.password.expose_secret(), "orbit lantern 42");
        assert!(!anna.generated);
        let ben = &lines[1];
        assert_eq!((ben.number, ben.generated), (3, true));
        assert_eq!(ben.spec.quota_bytes, None);
    }

    #[test]
    fn names_every_wrong_cell() {
        assert_eq!(
            problems(
                "address,quota_mb,aliases\nanna@example.com,many,\nben,,\ncarla@example.com,5,\n\
                 dora@example.com,,anna\n"
            ),
            ["2.quota_mb", "3.address", "4.quota_mb", "5.aliases"]
        );
    }

    #[test]
    fn refuses_other_files() {
        for text in [
            "",
            "address\n",
            "name\nAnna\n",
            "address,admin\na@example.com,yes\n",
            "address,address\na@example.com,b@example.com\n",
            "address,name\na@example.com\n",
        ] {
            assert_eq!(problems(text), ["csv"], "{text}");
        }
        let rows = |count: usize| {
            let rows: String = (0..count).map(|n| format!("n{n}@example.com\n")).collect();
            format!("address\n{rows}")
        };
        assert!(problems(&rows(200)).is_empty());
        assert_eq!(problems(&rows(201)), ["csv"]);
    }

    #[test]
    fn generated_passwords_differ() {
        let passwords: BTreeSet<String> = (0..50)
            .map(|_| generate_password().unwrap().expose_secret().to_owned())
            .collect();
        assert_eq!(passwords.len(), 50);
        assert!(passwords.iter().all(|password| password.len() == 23));
    }

    proptest::proptest! {
        #[test]
        fn no_file_breaks_the_import(
            text in "\\PC{0,200}|(address|name|password|quota_mb|aliases|[,;\"\n\r\t@. a-z0-9-]){0,60}",
        ) {
            for text in [text.clone(), format!("address,name,quota_mb,aliases\n{text}")] {
                let Ok((lines, _)) = parse(&text) else { continue };
                assert!(lines.len() <= MAX_ROWS);
                for Line { spec, .. } in lines {
                    assert_eq!(crate::address::Address::parse(&spec.address.to_string()).unwrap(), spec.address);
                }
            }
        }

        #[test]
        fn every_right_file_is_read_as_it_was_written(
            rows in proptest::collection::btree_map(
                "[a-z][a-z0-9]{0,20}", ("[^\\p{C}\\s][^\\p{C}]{0,30}[^\\p{C}\\s]", 10_i64..1000, "[!-~]{12,40}"), 1..20),
            semicolons in proptest::bool::ANY,
        ) {
            let mut file = csv::WriterBuilder::new()
                .delimiter(if semicolons { b';' } else { b',' })
                .from_writer(Vec::new());
            file.write_record(["address", "name", "quota_mb", "password"]).unwrap();
            for (local, (name, quota, password)) in &rows {
                file.write_record([&format!("{local}@example.com"), name, &quota.to_string(), password]).unwrap();
            }
            let text = String::from_utf8(file.into_inner().unwrap()).unwrap();
            let (lines, problems) = parse(&text).unwrap();
            assert!(problems.0.is_empty(), "{:?}", problems.0);
            assert_eq!(lines.len(), rows.len());
            for (line, (local, (_, quota, password))) in lines.iter().zip(&rows) {
                assert_eq!(&line.spec.address.local_part, local);
                assert_eq!(line.spec.quota_bytes, Some(quota * MIB));
                assert_eq!(line.password.expose_secret(), password);
            }
        }
    }
}
