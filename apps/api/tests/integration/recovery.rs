//! What `after-restore` does once the platform, a mail server or both have gone back in
//! time. The changes in between are real: made through the API and by the workers.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use resellermail_mail_engine::{
    AccountAccess, AccountCredential, CredentialKind, EngineDomain, HiddenName, ListWriters,
    Lookups, MailEngine, MailError, MirroredName,
};
use resellermail_monitoring::{Report as Alarm, Severity, store_alerts};
use resellermail_rbac::Db;
use resellermail_recovery::{
    AfterRestore, Gone, Note, NoteKind, Options, Outcome, Place, Report, payments_due,
    store_payments,
};
use resellermail_tenants::record_usage;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    backups::report,
    charging::books_are_right,
    domains::{active, add, admin_of, id_of, platform, read, world},
    internet::{Account, FakeEngine},
    selling_webhooks::{Shop, boss, send_all, sender},
    world::{Home, NODE, PASSWORD, Reply, World},
};

#[path = "recovery_given.rs"]
mod recovery_given;
#[path = "recovery_gone.rs"]
mod recovery_gone;
#[path = "recovery_groups.rs"]
mod recovery_groups;
#[path = "recovery_handover.rs"]
mod recovery_handover;
#[path = "recovery_imports.rs"]
mod recovery_imports;
#[path = "recovery_moves.rs"]
mod recovery_moves;
#[path = "recovery_names.rs"]
mod recovery_names;
#[path = "recovery_review.rs"]
mod recovery_review;

// Going back in time --------------------------------------------------------------

/// All that a mail server keeps.
#[derive(Clone)]
struct ServerThen {
    domains: BTreeMap<String, EngineDomain>,
    accounts: BTreeMap<String, Account>,
    forwarders: BTreeMap<String, (Uuid, Vec<String>)>,
    mirrored: BTreeMap<String, Vec<MirroredName>>,
    lookups: Lookups,
    hidden_names: BTreeMap<Uuid, HiddenName>,
    letters: BTreeMap<String, Vec<(i64, String, String)>>,
    open: BTreeMap<String, Option<String>>,
}

impl ServerThen {
    fn of(engine: &FakeEngine) -> Self {
        let letters = engine.letters.lock().unwrap().mail.clone();
        let open = engine.letters.lock().unwrap().open.clone();
        Self {
            letters,
            open,
            domains: engine.domains.lock().unwrap().clone(),
            accounts: engine.accounts.lock().unwrap().clone(),
            forwarders: engine.forwarders.lock().unwrap().clone(),
            mirrored: engine.mirrored.lock().unwrap().clone(),
            lookups: engine.lookups.lock().unwrap().clone(),
            hidden_names: engine.hidden_names.lock().unwrap().clone(),
        }
    }
    fn text(&self) -> String {
        format!(
            "{:?} {:?} {:?}",
            self.domains, self.accounts, self.forwarders
        )
    }
    fn comes_back(self, engine: &FakeEngine) {
        *engine.domains.lock().unwrap() = self.domains;
        *engine.accounts.lock().unwrap() = self.accounts;
        *engine.forwarders.lock().unwrap() = self.forwarders;
        *engine.mirrored.lock().unwrap() = self.mirrored;
        *engine.lookups.lock().unwrap() = self.lookups;
        *engine.hidden_names.lock().unwrap() = self.hidden_names;
        engine.letters.lock().unwrap().mail = self.letters;
        engine.letters.lock().unwrap().open = self.open;
    }
}

/// A copy of all tables, in the same database.
struct PlatformThen {
    tables: Vec<(String, String)>,
}

/// What belongs to the machine and not to the past.
const OUTSIDE: &str = "('recovery_state', 'recoveries', 'recovery_steps', 'backup_servers', 'backup_jobs', '_sqlx_migrations')";

async fn without_triggers(w: &World) -> PgConnection {
    let mut connection = PgConnection::connect_with(&w.root.connect_options())
        .await
        .unwrap();
    sqlx::raw_sql("SET session_replication_role = replica")
        .execute(&mut connection)
        .await
        .unwrap();
    connection
}

impl PlatformThen {
    async fn of(w: &World) -> Self {
        let sql = format!(
            "SELECT format('%I.%I', n.nspname, c.relname),
                 string_agg(quote_ident(a.attname), ', ') FILTER (WHERE a.attgenerated = '')
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
             WHERE c.relkind = 'r' AND NOT c.relispartition
               AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'past')
               AND c.relname NOT IN {OUTSIDE} GROUP BY 1"
        );
        let tables: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .fetch_all(&w.root)
            .await
            .unwrap();
        let mut db = without_triggers(w).await;
        run(
            &mut db,
            "DROP SCHEMA IF EXISTS past CASCADE; CREATE SCHEMA past".into(),
        )
        .await;
        for (table, columns) in &tables {
            let copy = table.replace('.', "__");
            run(
                &mut db,
                format!("CREATE TABLE past.{copy} AS SELECT {columns} FROM {table}"),
            )
            .await;
        }
        Self { tables }
    }

    async fn comes_back(&self, w: &World) {
        let mut db = without_triggers(w).await;
        for (table, columns) in &self.tables {
            let copy = table.replace('.', "__");
            run(
                &mut db,
                format!(
                    "DELETE FROM {table}; INSERT INTO {table} ({columns})
                     OVERRIDING SYSTEM VALUE SELECT {columns} FROM past.{copy}"
                ),
            )
            .await;
        }
    }
}

async fn run(db: &mut PgConnection, sql: String) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
        .execute(db)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// The backup container of a server speaks: all is well, or it was restored.
async fn node_reports(w: &World, node: &str, restored: Option<OffsetDateTime>) {
    let state = match restored {
        None => json!({"timeline": "00000001"}),
        Some(to) => json!({"timeline": "00000002", "restore_id": Uuid::now_v7(),
            "restored_to": to.format(&time::format_description::well_known::Rfc3339).unwrap()}),
    };
    report(&w.root, node, state, Value::Null).await.unwrap();
}

async fn platform_was_restored(w: &World) {
    w.sql(
        "UPDATE infrastructure.recovery_state SET timeline = '0000000A' WHERE server = 'platform'",
    )
    .await;
}

// The routine ----------------------------------------------------------------------

struct Went {
    /// The last moment that came back.
    since: OffsetDateTime,
    engines: BTreeMap<String, Arc<dyn MailEngine>>,
    gone: Option<Gone>,
    /// What the servers pass on now.
    redirected: BTreeMap<String, BTreeSet<String>>,
}

impl Went {
    fn back(w: &World, since: OffsetDateTime) -> Self {
        let engine = Arc::clone(&w.engine) as Arc<dyn MailEngine>;
        Self {
            since,
            engines: [(NODE.to_owned(), engine)].into(),
            gone: None,
            redirected: BTreeMap::new(),
        }
    }

    fn all(&self, w: &World) -> AfterRestore {
        AfterRestore::new(w.auth.db().clone(), self.engines.clone())
    }

    fn options(&self, apply: bool) -> Options {
        Options {
            apply,
            since: [("platform".to_owned(), self.since)].into(),
            redirected: Some(self.redirected.clone()),
            renumbered: self.engines.keys().cloned().collect(),
            gone: self.gone.clone(),
            series_jump: 1000,
        }
    }

    async fn run(&self, w: &World, apply: bool) -> (Outcome, Told) {
        let mut told = Vec::new();
        let outcome = self
            .all(w)
            .run(&self.options(apply), &mut |report: &Report| {
                told.extend(report.notes.clone());
            })
            .await
            .unwrap();
        (outcome, Told(told))
    }

    /// To the end, with nothing to compare at the payment provider.
    async fn finish(&self, w: &World) -> Told {
        let (outcome, told) = self.run(w, true).await;
        if let Outcome::Waits(missing) = outcome {
            assert_eq!(missing, ["the comparison of the payments"]);
            assert!(!w.auth.db().recovery_needed().await.unwrap().is_empty());
            assert!(store_payments(w.auth.db(), &[]).await.unwrap());
            assert_eq!(self.run(w, true).await.0, Outcome::Finished);
        }
        assert!(w.auth.db().recovery_needed().await.unwrap().is_empty());
        assert_eq!(self.run(w, true).await.0, Outcome::Nothing);
        told
    }
}

#[derive(Debug)]
struct Told(Vec<Note>);

impl Told {
    /// What was said about something.
    #[track_caller]
    fn about(&self, subject: &str, words: &str) -> NoteKind {
        let found = self
            .0
            .iter()
            .find(|note| note.text.contains(subject) && note.text.contains(words));
        match found {
            Some(note) => note.kind,
            None => panic!("nothing about {subject} with `{words}` in {self:#?}"),
        }
    }
}

// The platform and its mail --------------------------------------------------------

struct Lab {
    w: World,
    customer: Uuid,
    /// Of the platform: the customer's session does not outlive a restore.
    boss: String,
}

impl Lab {
    /// A customer with example.com, ready to send.
    async fn new() -> Self {
        let (w, customer, token) = world().await;
        node_reports(&w, NODE, None).await;
        let boss = platform(&w).await;
        let domain = active(&w, &token, "example.com").await;
        for record in read(&w, &token, &domain).await["records"]
            .as_array()
            .unwrap()
        {
            w.internet.publish(record);
        }
        w.provision_later().await;
        w.provision().await;
        Self { w, customer, boss }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        let mut call = self
            .w
            .call(method, &format!("/api/v1{path}"))
            .token(&self.boss);
        if !body.is_null() {
            call = call.json(body);
        }
        let reply = call.send().await;
        assert!(reply.status.is_success(), "{method} {path}: {}", reply.body);
        reply
    }

    async fn create(&self, name: &str) -> String {
        let body = json!({"address": format!("{name}@example.com"), "password": PASSWORD});
        id_of(self.send("POST", "/mailboxes", body).await.data())
    }

    async fn forward(&self, name: &str, to: &str) -> String {
        let body = json!({"address": format!("{name}@example.com"), "destinations": [to]});
        id_of(self.send("POST", "/forwarders", body).await.data())
    }

    async fn shared(&self, name: &str, members: &[&str]) -> String {
        let body = json!({"address": format!("{name}@example.com"), "kind": "shared",
                          "members": members});
        id_of(self.send("POST", "/mailboxes", body).await.data())
    }
    async fn list(&self, name: &str, more: Value) -> String {
        let mut body = more;
        body["address"] = json!(format!("{name}@example.com"));
        id_of(self.send("POST", "/lists", body).await.data())
    }
    async fn members(&self, path: &str, members: &[&str]) {
        let body = json!({"members": members});
        self.send("PUT", &format!("{path}/members"), body).await;
    }
    /// Who is in it here, whoever they are on the server.
    async fn members_here(&self, id: &str) -> String {
        self.one(&format!(
            "SELECT string_agg(m.local_part, ' ' ORDER BY m.local_part)
             FROM mail.mailbox_members s JOIN mail.mailboxes m ON m.id = s.member_id
             WHERE s.mailbox_id = '{id}'"
        ))
        .await
    }
    /// Who can open it on the server.
    fn opens(&self, name: &str) -> Vec<String> {
        let found = self.w.engine.members(&format!("{name}@example.com"));
        let found = found.unwrap_or_else(|| panic!("no {name}"));
        let mut names: Vec<_> = found
            .iter()
            .map(|one| one.replace("@example.com", ""))
            .collect();
        names.sort();
        names
    }
    fn gets(&self, name: &str) -> Option<Vec<String>> {
        let mut to = self.w.engine.forwards(&format!("{name}@example.com"))?;
        to.sort();
        Some(to)
    }

    async fn suspend(&self, id: &str) {
        let path = format!("/mailboxes/{id}/suspend");
        self.send("POST", &path, json!({"reason": "admin"})).await;
    }
    async fn lift(&self, id: &str) {
        let path = format!("/mailboxes/{id}/restore");
        self.send("POST", &path, Value::Null).await;
    }
    async fn delete(&self, id: &str) {
        self.send("DELETE", &format!("/mailboxes/{id}"), Value::Null)
            .await;
    }
    async fn destroy(&self, id: &str) {
        self.send(
            "DELETE",
            &format!("/mailboxes/{id}?permanent=true"),
            Value::Null,
        )
        .await;
        self.w.provision_and_rest().await;
    }
    /// The mailbox can no longer send, because it is stolen.
    async fn block(&self, id: &str) {
        let path = format!("/mailboxes/{id}/sending-block");
        self.send("POST", &path, json!({"reason": "stolen"})).await;
        self.w.provision().await;
    }
    async fn unblock(&self, id: &str) {
        self.password(id, "a password that only one knows 7").await;
        self.w.provision().await;
        let path = format!("/mailboxes/{id}/sending-block");
        self.send("DELETE", &path, Value::Null).await;
        self.w.provision().await;
    }
    async fn password(&self, id: &str, password: &str) {
        let path = format!("/mailboxes/{id}/password");
        self.send("POST", &path, json!({"password": password}))
            .await;
    }

    async fn one<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.w.root)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
    }

    /// Status, suspension and time until it is destroyed, as `active admin 7`.
    async fn row(&self, name: &str) -> String {
        self.one(&format!(
            "SELECT concat_ws(' ', status, suspension_reason,
                 CASE WHEN status <> 'deleted'
                      THEN round(extract(epoch FROM purge_at - now()) / 86400) END)
             FROM mail.mailboxes WHERE local_part = '{name}' ORDER BY status = 'deleted', id DESC
             LIMIT 1"
        ))
        .await
    }

    fn access(&self, name: &str) -> Option<AccountAccess> {
        self.w.engine.access(&format!("{name}@example.com"))
    }
    fn secret(&self, name: &str) -> String {
        let found = self.w.engine.account(&format!("{name}@example.com"));
        found.unwrap().password
    }
    fn forgets(&self) {
        self.w.engine.calls.lock().unwrap().clear();
    }
    fn calls(&self, start: &str) -> Vec<String> {
        let calls = self.w.engine.calls.lock().unwrap();
        calls
            .iter()
            .filter(|call| call.starts_with(start))
            .cloned()
            .collect()
    }
    /// A server with these is not the same any more.
    fn on_server(&self) -> String {
        let then = ServerThen::of(&self.w.engine);
        format!(
            "{:?} {:?} {:?}",
            then.domains, then.accounts, then.forwarders
        )
    }
    async fn on_platform(&self) -> String {
        self.one(
            "SELECT concat(
                 (SELECT string_agg(d::text, '|' ORDER BY id) FROM mail.domains d),
                 (SELECT string_agg(m::text, '|' ORDER BY id) FROM mail.mailboxes m),
                 (SELECT string_agg(f::text, '|' ORDER BY id) FROM mail.mail_forwarders f),
                 (SELECT string_agg(a::text, '|' ORDER BY a::text) FROM mail.addresses a),
                 (SELECT string_agg(s::text, '|' ORDER BY s::text) FROM billing.number_series s),
                 (SELECT count(*) FROM identity.user_sessions WHERE revoked_at IS NULL),
                 (SELECT count(*) FROM audit.audit_logs),
                 (SELECT count(*) FROM infrastructure.recoveries))",
        )
        .await
    }

    /// The workers do all they want, also what is due within the week.
    async fn work(&self) {
        self.w.provision().await;
        self.w.provision_later().await;
        self.w
            .sql("UPDATE mail.domains SET mailboxes_compared_at = NULL")
            .await;
        self.w.provision_later().await;
    }
}

async fn now(w: &World) -> OffsetDateTime {
    let now = sqlx::query_scalar("SELECT now()")
        .fetch_one(&w.root)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    now
}

/// The platform forgets a day in which much happened. The mail servers do not.
#[tokio::test]
#[ignore = "needs services"]
async fn the_platform_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in [
        "anna", "ben", "carl", "dora", "eva", "gina", "hans", "ida", "jan", "kim",
    ] {
        ids.insert(name, lab.create(name).await);
    }
    let sales = lab.forward("sales", "x@example.org").await;
    let old = lab.forward("old", "x@example.org").await;
    w.provision().await;
    for name in ["gina", "ida"] {
        lab.suspend(&ids[name]).await;
    }
    for name in ["carl", "hans", "jan"] {
        lab.delete(&ids[name]).await;
    }
    w.provision().await;
    let token = admin_of(w, lab.customer).await;
    let claim = add(w, &token, "second.com")
        .await
        .expect(201)
        .data()
        .clone();
    let gone = active(w, &token, "gone.com").await;
    let closed = active(w, &token, "closed.com").await;
    // Changes on their way to the server when the backup was made.
    lab.password(&ids["eva"], "the password in the backup 1")
        .await;
    w.sql(
        "UPDATE mail.mailboxes SET purge_at = now() + interval '1 hour' WHERE local_part = 'jan'",
    )
    .await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    // The day that will be lost.
    w.provision().await;
    lab.password(&ids["eva"], "a newer password, much newer")
        .await;
    lab.password(&ids["anna"], "another password of anna 2")
        .await;
    lab.send(
        "PATCH",
        &format!("/mailboxes/{}", ids["anna"]),
        json!({"display_name": "Anna B."}),
    )
    .await;
    lab.send(
        "PUT",
        &format!("/mailboxes/{}/aliases", ids["anna"]),
        json!({"aliases": ["info"]}),
    )
    .await;
    lab.suspend(&ids["ben"]).await;
    lab.lift(&ids["carl"]).await;
    lab.delete(&ids["dora"]).await;
    lab.lift(&ids["ida"]).await;
    lab.destroy(&ids["hans"]).await;
    lab.destroy(&ids["kim"]).await;
    lab.create("fred").await;
    lab.forward("help", "h@example.org").await;
    lab.send(
        "PATCH",
        &format!("/forwarders/{sales}"),
        json!({"destinations": ["y@example.org"]}),
    )
    .await;
    lab.send("DELETE", &format!("/forwarders/{old}"), Value::Null)
        .await;
    w.internet.publish(&claim["records"][0]);
    let third = active(w, &token, "third.com").await;
    lab.send("DELETE", &format!("/domains/{gone}"), Value::Null)
        .await;
    lab.send(
        "POST",
        &format!("/domains/{closed}/suspend"),
        json!({"reason": "admin"}),
    )
    .await;
    lab.work().await;
    assert_eq!(lab.access("kim"), None);
    // The platform suspended ida, and the server had her open; a suspension that never
    // reached the server is not lost.
    assert_eq!(lab.access("ida"), Some(AccountAccess::Full));

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    lab.forgets();
    let went = Went::back(w, since);

    // The report changes nothing.
    let (before, server) = (lab.on_platform().await, lab.on_server());
    let (outcome, said) = went.run(w, false).await;
    assert_eq!(outcome, Outcome::Looked);
    assert_eq!(lab.on_platform().await, before);
    assert_eq!(lab.on_server(), server);
    assert!(lab.calls("configure").is_empty());

    let told = went.finish(w).await;
    for note in &said.0 {
        // The same, before and after.
        let same = told.0.iter().any(|t| t.kind == note.kind);
        assert!(same, "{note}");
    }
    assert_eq!(said.0.len(), told.0.len(), "{said:#?}\n{told:#?}");

    // Suspended on either side: closed at once, before any worker.
    for name in ["ben", "gina", "ida", "dora"] {
        assert_ne!(lab.access(name), Some(AccountAccess::Full), "{name}");
    }
    assert_eq!(lab.row("ben").await, "active admin");
    assert_eq!(told.about("ben@", "closed on node01"), NoteKind::Changed);
    assert_eq!(told.about("ida@", "open on node01"), NoteKind::Changed);
    // Taken back: it lives.
    assert_eq!(lab.row("carl").await, "active");
    told.about("carl@", "taken back");
    // Destroyed: gone here too. Not yet: a week more.
    // Nobody knows since when, so its address rests before anybody can have it.
    assert_eq!(lab.row("hans").await, "purging 30");
    assert_eq!(lab.row("jan").await, "active 7");
    // Permanently destroyed without a trace here: a person looks.
    told.about("kim@", "is not on node01");
    assert_eq!(lab.row("anna").await, "active");
    told.about("anna@", "further name info");
    told.about("eva@", "it is not sent");
    told.about("fred@", "created on node01");
    told.about("help@", "created on node01");
    told.about("sales@", "y@example.org");
    told.about("old@", "no longer on node01");
    told.about("second.com", "proven after");
    assert_eq!(told.about("third.com", "adopt third.com"), NoteKind::Decide);
    told.about("gone.com", "no longer on node01");
    told.about("closed.com", "switched off on node01");
    // Nobody gets two notes for nothing.
    let alone = |n: &&Note| n.text.starts_with("example.com");
    assert_eq!(told.0.iter().filter(alone).count(), 0, "{told:#?}");

    lab.forgets();
    let mut server = ServerThen::of(&w.engine);
    lab.work().await;
    // Only the one that is not there any more, asked about until its address is free.
    let deleted = lab.calls("delete");
    assert!(!deleted.is_empty());
    for call in deleted {
        assert_eq!(call, "delete hans@example.com");
    }
    assert_eq!(lab.calls("password"), Vec::<String>::new());
    // Finds the one that is there.
    assert_eq!(lab.calls("create"), ["create second.com"]);
    // Passwords as well. Only dora takes mail again: that she was to be deleted is lost.
    let dora = server.accounts.get_mut("dora@example.com").unwrap();
    dora.settings.access = AccountAccess::Blocked;
    let server = server.text();
    assert_eq!(lab.on_server(), server, "the workers changed the server");
    let state: String = lab
        .one("SELECT status FROM mail.domains WHERE name = 'second.com'")
        .await;
    assert_eq!(state, "active");
    assert_eq!(w.engine.has("closed.com"), Some(false));
    assert_eq!(
        w.engine.forwarders.lock().unwrap()["sales@example.com"].1,
        ["y@example.org"]
    );
    // Somebody lifts what was only in doubt.
    let ben: String = lab
        .one("SELECT id::text FROM mail.mailboxes WHERE local_part = 'ben'")
        .await;
    let boss = platform(w).await;
    let path = format!("/api/v1/mailboxes/{ben}/restore");
    w.call("POST", &path).token(&boss).send().await.expect(200);
    w.provision().await;
    assert_eq!(lab.access("ben"), Some(AccountAccess::Full));

    // The lost domain goes back to its customer.
    let server = lab.on_server();
    let adopted = went
        .all(w)
        .adopt_domain("third.com", NODE, lab.customer)
        .await
        .unwrap();
    assert_eq!((adopted.mailboxes, adopted.forwarders), (0, 0));
    assert_eq!(adopted.notes, []);
    let same: String = lab
        .one("SELECT id::text FROM mail.domains WHERE name = 'third.com'")
        .await;
    assert_eq!(same, third);
    lab.forgets();
    lab.work().await;
    assert_eq!(lab.calls("create"), ["create third.com"]);
    let others = |call: &String| call != "delete hans@example.com";
    assert!(!lab.calls("delete").iter().any(others));
    assert_eq!(lab.on_server(), server);
    // The address of the one that is gone is still taken, and free when it has rested.
    let taken = "SELECT count(*) FROM mail.addresses WHERE local_part = 'hans'";
    assert_eq!(lab.one::<i64>(taken).await, 1);
    w.provision_and_rest().await;
    assert_eq!(lab.one::<i64>(taken).await, 0);
    assert_eq!(lab.row("hans").await, "deleted");
    assert_eq!(lab.on_server(), server);
    let entries: i64 = lab
        .one("SELECT count(*) FROM audit.audit_logs WHERE action LIKE 'recovery.%'")
        .await;
    assert!(entries > 15, "{entries}");
}

/// A mail server forgets a day. The platform does not.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mail_server_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora", "eva", "hans"] {
        ids.insert(name, lab.create(name).await);
    }
    let old = lab.forward("old", "x@example.org").await;
    w.provision().await;
    lab.suspend(&ids["eva"]).await;
    lab.delete(&ids["carl"]).await;
    let token = admin_of(w, lab.customer).await;
    let gone = active(w, &token, "gone.com").await;
    let body = json!({"address": "zoe@gone.com", "password": PASSWORD});
    let zoe = id_of(lab.send("POST", "/mailboxes", body).await.data());
    w.provision().await;
    let mut backup = ServerThen::of(&w.engine);
    // As from before 0.13. `recovery_names.rs` has the ones with a mark.
    let hans = backup.accounts.get_mut("hans@example.com").unwrap();
    hans.mark = None;
    let since = now(w).await;

    lab.password(&ids["anna"], "another password of anna 2")
        .await;
    lab.suspend(&ids["ben"]).await;
    lab.lift(&ids["carl"]).await;
    lab.lift(&ids["eva"]).await;
    lab.destroy(&ids["dora"]).await;
    lab.destroy(&ids["hans"]).await;
    lab.create("fred").await;
    let help = lab.forward("help", "h@example.org").await;
    lab.send("DELETE", &format!("/forwarders/{old}"), Value::Null)
        .await;
    active(w, &token, "third.com").await;
    lab.destroy(&zoe).await;
    w.provision().await;
    lab.send("DELETE", &format!("/domains/{gone}"), Value::Null)
        .await;
    lab.work().await;
    // Somebody new has the address of hans.
    lab.create("hans").await;
    w.provision().await;
    assert_eq!(w.engine.has("gone.com"), None);

    let old_password = backup.accounts["anna@example.com"].password.clone();
    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    let (before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!(lab.on_platform().await, before);
    assert_eq!(lab.on_server(), server);

    // Without new numbers for IMAP nobody gets in.
    let mut options = went.options(true);
    options.renumbered.clear();
    let outcome = went.all(w).run(&options, &mut |_| ()).await.unwrap();
    assert_eq!(
        outcome,
        Outcome::Waits(vec!["new numbers for IMAP on node01".into()])
    );
    let told = went.finish(w).await;

    // Suspended after the backup: closed at once.
    assert_ne!(lab.access("ben"), Some(AccountAccess::Full));
    told.about("ben@", "suspended, so closed");
    // Neither the old password nor the one that was set since: that one is not known here.
    assert_ne!(lab.secret("anna"), old_password);
    assert_eq!(
        told.about("anna@", "until it has a new one"),
        NoteKind::Changed
    );
    // Destroyed mailboxes that came back are closed, and go again in a week.
    assert_eq!(lab.access("dora"), Some(AccountAccess::Refused));
    assert_eq!(lab.row("dora").await, "active 7");
    told.about("dora@", "came back");
    told.about("fred@", "ITS MAIL IS LOST");
    assert_eq!(told.about("hans@", "older mailbox"), NoteKind::Decide);
    told.about("third.com", "new keys");
    told.about("gone.com", "deleted again");
    assert_eq!(w.engine.has("gone.com"), Some(false));
    told.about("old@", "Deleted again");
    told.about("zoe@gone.com", "came back");

    lab.forgets();
    // As the real one answers while the domain has a mailbox.
    *w.engine.in_use.lock().unwrap() = true;
    lab.work().await;
    // Not a mailbox.
    assert_eq!(lab.calls("delete "), ["delete old@example.com"]);
    assert_eq!(lab.access("carl"), Some(AccountAccess::Full));
    assert_eq!(lab.access("eva"), Some(AccountAccess::Full));
    assert_eq!(lab.access("fred"), Some(AccountAccess::Full));
    assert!(w.engine.account("dora@example.com").is_some());
    // The one from before is still closed: nobody reads the mail of somebody else.
    assert_ne!(lab.access("hans"), Some(AccountAccess::Full));
    assert_eq!(w.engine.has("third.com"), Some(true));
    assert_eq!(w.engine.has("gone.com"), Some(false));
    let forwarders = w.engine.forwarders.lock().unwrap().clone();
    assert!(
        !forwarders.contains_key("old@example.com"),
        "{forwarders:?}"
    );
    assert_eq!(forwarders["help@example.com"].0.to_string(), help);

    // After the week they are gone for good.
    assert!(w.engine.account("zoe@gone.com").is_some());
    *w.engine.in_use.lock().unwrap() = false;
    w.sql(
        "UPDATE mail.mailboxes SET purge_at = now() WHERE purge_at IS NOT NULL AND status <> 'deleted'",
    )
    .await;
    lab.work().await;
    w.provision_and_rest().await;
    lab.work().await;
    for address in ["dora@example.com", "zoe@gone.com"] {
        assert!(w.engine.account(address).is_none(), "{address}");
    }
    assert_eq!(w.engine.has("gone.com"), None);
    assert_eq!(lab.row("dora").await, "deleted");
}

/// What was changed since the platform's backup is taken from the server.
#[tokio::test]
#[ignore = "needs services"]
async fn members_after_the_platform_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora"] {
        ids.insert(name, lab.create(name).await);
    }
    let id = |name: &str| ids[name].as_str();
    let support = lab
        .shared("support", &[id("anna"), id("ben"), id("dora")])
        .await;
    let sales = lab
        .list("sales", json!({"members": [id("anna"), id("ben")]}))
        .await;
    let all = lab.list("all", json!({"everyone": true})).await;
    let old = lab.list("old", json!({"members": [id("anna")]})).await;
    lab.suspend(id("dora")).await;
    w.provision().await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    let support_path = format!("/mailboxes/{support}");
    // Dora is away and stays a member.
    let chosen = [id("anna"), id("carl"), id("dora")];
    lab.members(&support_path, &chosen).await;
    let sales_path = format!("/lists/{sales}");
    let body = json!({"members": [id("carl")], "destinations": ["x@example.org"],
                      "internal_only": true});
    lab.send("PATCH", &sales_path, body).await;
    lab.shared("desk", &[id("ben")]).await;
    let team = json!({"members": [id("ben")], "destinations": ["y@example.org"],
                      "internal_only": true});
    lab.list("team", team).await;
    lab.send("DELETE", &format!("/lists/{old}"), Value::Null)
        .await;
    lab.work().await;
    let server = lab.on_server();
    let opens = (lab.opens("support"), lab.opens("desk"));
    assert_eq!(opens.0, ["anna", "carl"]);
    assert_eq!(opens.1, ["ben"]);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("support@", "carl can open it now; ben no longer can");
    told.about("sales@", "Taken over");
    told.about("desk@", "");
    told.about("team@", "");

    assert_eq!(lab.members_here(&support).await, "anna carl dora");
    lab.work().await;
    assert_eq!(lab.on_server(), server);
    assert_eq!(lab.opens("support"), opens.0);
    assert_eq!(lab.opens("desk"), opens.1);
    assert_eq!(
        lab.gets("sales").unwrap(),
        ["carl@example.com", "x@example.org"]
    );
    assert_eq!(
        lab.gets("team").unwrap(),
        ["ben@example.com", "y@example.org"]
    );
    assert_eq!(lab.gets("old"), None);
    let kinds: String = lab
        .one(
            "SELECT string_agg(concat(local_part, ' ', kind, ' ', internal_only), ', '
                               ORDER BY local_part)
             FROM mail.mail_forwarders WHERE status = 'active' AND NOT automatic",
        )
        .await;
    assert_eq!(kinds, "all list t, sales list t, team list t");
    // Everybody is a mailbox and not chosen by hand.
    let chosen: i64 = lab
        .one(&format!(
            "SELECT count(*) FROM mail.list_members WHERE forwarder_id = '{all}'"
        ))
        .await;
    assert_eq!(chosen, 0);
    let unknown: i64 = lab
        .one("SELECT sum(unknown_mailboxes)::bigint FROM mail.domains")
        .await;
    assert_eq!(unknown, 0);
}

/// Whoever was taken away since the backup of the server is out again before anybody can
/// sign in.
#[tokio::test]
#[ignore = "needs services"]
async fn members_after_a_mail_server_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl"] {
        ids.insert(name, lab.create(name).await);
    }
    let id = |name: &str| ids[name].as_str();
    let support = lab.shared("support", &[id("anna"), id("ben")]).await;
    let closed = lab.shared("closed", &[id("anna")]).await;
    let gone = lab.shared("gone", &[id("anna")]).await;
    let sales = json!({"members": [id("anna"), id("ben")]});
    let sales = lab.list("sales", sales).await;
    let old = lab.list("old", json!({"members": [id("anna")]})).await;
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;

    lab.members(&format!("/mailboxes/{support}"), &[id("anna"), id("carl")])
        .await;
    lab.suspend(&closed).await;
    lab.destroy(&gone).await;
    lab.members(&format!("/lists/{sales}"), &[id("carl")]).await;
    lab.send("DELETE", &format!("/lists/{old}"), Value::Null)
        .await;
    lab.shared("desk", &[id("ben")]).await;
    let team = json!({"members": [id("ben")], "internal_only": true});
    lab.list("team", team).await;
    lab.work().await;

    backup.comes_back(&w.engine);
    assert_eq!(lab.opens("support"), ["anna", "ben"]);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    // Before any worker: ben is out, and nobody opens what is closed.
    assert_eq!(lab.opens("support"), ["anna"]);
    assert!(lab.opens("closed").is_empty());
    assert!(lab.opens("gone").is_empty());
    assert_eq!(lab.access("gone"), Some(AccountAccess::Refused));
    told.about("gone@", "came back");
    told.about("desk@", "ITS MAIL IS LOST");

    lab.work().await;
    assert_eq!(lab.opens("support"), ["anna", "carl"]);
    assert!(lab.opens("closed").is_empty());
    assert_eq!(lab.opens("desk"), ["ben"]);
    assert_eq!(lab.gets("sales").unwrap(), ["carl@example.com"]);
    assert_eq!(lab.gets("team").unwrap(), ["ben@example.com"]);
    assert_eq!(lab.gets("old"), None);
    let lists = w.engine.lookups.lock().unwrap().lists.clone();
    let lists: Vec<_> = lists.keys().cloned().collect();
    assert_eq!(lists, ["sales@example.com", "team@example.com"]);
}

/// The settings of a stolen mailbox on the server, as `NoSending true`: its access, and
/// whether an app password still opens it.
fn stolen(lab: &Lab, name: &str) -> String {
    let found = lab.w.engine.account(&format!("{name}@example.com"));
    let found = found.unwrap();
    format!(
        "{:?} {}",
        found.settings.access,
        !found.credentials.is_empty()
    )
}

fn app_password() -> AccountCredential {
    AccountCredential {
        id: "phone".into(),
        kind: CredentialKind::AppPassword,
        description: "telephone".into(),
        created_at: None,
        expires_at: None,
        active_sync: false,
    }
}

/// The server has the block, the platform has forgotten it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_forgotten_block_of_sending_stays() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora", "eva", "gina"] {
        ids.insert(name, lab.create(name).await);
    }
    let uses = async |name: &str, sending: bool| {
        let path = format!("/mailboxes/{}", ids[name]);
        lab.send("PATCH", &path, json!({"allowed": {"sending": sending}}))
            .await;
    };
    uses("carl", false).await;
    uses("dora", false).await;
    lab.block(&ids["eva"]).await;
    lab.suspend(&ids["gina"]).await;
    // Not ready to send, as every new domain.
    let token = admin_of(w, lab.customer).await;
    for domain in ["late.com", "alone.com"] {
        active(w, &token, domain).await;
        for name in ["yan", "zoe"] {
            if domain == "late.com" || name == "zoe" {
                let address = format!("{name}@{domain}");
                let body = json!({"address": address, "password": PASSWORD});
                lab.send("POST", "/mailboxes", body).await;
            }
        }
    }
    w.provision().await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    lab.block(&ids["ben"]).await;
    uses("dora", true).await;
    lab.unblock(&ids["eva"]).await;
    lab.lift(&ids["gina"]).await;
    lab.block(&ids["gina"]).await;
    let fred = lab.create("fred").await;
    w.provision().await;
    lab.block(&fred).await;
    w.sql("UPDATE mail.domains SET sending_since = now()").await;
    for domain in ["late.com", "alone.com"] {
        let zoe: String = lab
            .one(&format!(
                "SELECT id::text FROM mail.mailbox_details WHERE address = 'zoe@{domain}'"
            ))
            .await;
        lab.block(&zoe).await;
    }
    w.sql("UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now()")
        .await;
    lab.work().await;
    assert_eq!(lab.access("ben"), Some(AccountAccess::NoSending));
    assert_eq!(lab.access("eva"), Some(AccountAccess::Full));

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let went = Went::back(w, since);
    let (before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!((lab.on_platform().await, lab.on_server()), (before, server));
    let told = went.finish(w).await;

    // Blocked by whom, with which status, which rank, and may its owner send.
    let row = async |address: &str| -> String {
        lab.one(&format!(
            "SELECT concat_ws(' ', d.state, m.sending_block_rank, m.allow_sending,
                 (SELECT string_agg(k.state || ' ' || k.platform_only, ',') FROM abuse.cases k
                  WHERE k.mailbox_id = m.id))
             FROM mail.mailbox_details d JOIN mail.mailboxes m ON m.id = d.id
             WHERE d.address = '{address}'"
        ))
        .await
    };
    let blocked = "active 90 t blocked true";
    assert_eq!(row("ben@example.com").await, blocked);
    assert_eq!(row("fred@example.com").await, blocked);
    assert_eq!(row("zoe@late.com").await, blocked);
    assert_eq!(row("yan@late.com").await, "active t");
    assert_eq!(row("anna@example.com").await, "active t");
    assert_eq!(row("carl@example.com").await, "active f");
    assert_eq!(row("dora@example.com").await, "active t");
    assert_eq!(row("gina@example.com").await, "suspended 90 t blocked true");
    // Lifted in the gap: nobody knows that any more.
    assert_eq!(row("eva@example.com").await, blocked);
    let blocks_of_eva: i64 = lab
        .one(
            "SELECT count(*) FROM abuse.case_events e JOIN abuse.cases k ON k.id = e.case_id
             JOIN mail.mailbox_details d ON d.id = k.mailbox_id
             WHERE d.address = 'eva@example.com' AND e.kind = 'blocked'",
        )
        .await;
    assert_eq!(
        blocks_of_eva, 1,
        "the block from before counts, not a new one"
    );
    assert_eq!(lab.access("eva"), Some(AccountAccess::NoSending));
    for name in ["ben", "fred", "gina"] {
        let kind = told.about(&format!("{name}@example.com"), "cannot send on node01");
        assert_eq!(kind, NoteKind::Changed);
    }
    told.about("eva@example.com", "stopped from sending again");
    assert_eq!(told.about("zoe@alone.com", "cannot tell"), NoteKind::Check);
    let quiet = |n: &&Note| n.text.contains("yan@") || n.text.contains("anna@");
    assert_eq!(told.0.iter().filter(quiet).count(), 0, "{told:#?}");
    let events: Vec<String> = sqlx::query_scalar(
        "SELECT e.kind || ': ' || e.text FROM abuse.case_events e
         JOIN mail.mailbox_details d ON d.id = (SELECT mailbox_id FROM abuse.cases
                                               WHERE id = e.case_id)
         WHERE d.address = 'ben@example.com'",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(events.len(), 1);
    // The reseller reads it.
    assert!(events[0].starts_with("blocked: ") && !events[0].contains(NODE));

    lab.work().await;
    let open = |name: &str| lab.access(name).unwrap();
    for name in ["ben", "eva", "fred"] {
        assert_eq!(open(name), AccountAccess::NoSending, "{name}");
    }
    assert_ne!(open("gina"), AccountAccess::Full);
    assert_eq!(open("anna"), AccountAccess::Full);
    // As every other block: a new password, then somebody allows it.
    let boss = platform(w).await;
    let lab = Lab { boss, ..lab };
    lab.unblock(&ids["ben"]).await;
    lab.work().await;
    assert_eq!(lab.access("ben"), Some(AccountAccess::Full));
}

/// The platform has the block, the server has forgotten it. Its old queue would send at
/// once, and the old app passwords work.
#[tokio::test]
#[ignore = "needs services"]
async fn a_block_of_sending_comes_before_an_old_server_is_reachable() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora"] {
        ids.insert(name, lab.create(name).await);
    }
    w.provision().await;
    for account in w.engine.accounts.lock().unwrap().values_mut() {
        account.credentials.push(app_password());
    }
    let queue: BTreeMap<u64, String> = ["anna", "ben", "joben", "carl", "dora"]
        .iter()
        .zip(1..)
        .map(|(name, id)| (id, format!("{name}@example.com")))
        .collect();
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;

    lab.block(&ids["ben"]).await;
    lab.block(&ids["carl"]).await;
    lab.block(&ids["dora"]).await;
    lab.unblock(&ids["carl"]).await;
    lab.destroy(&ids["dora"]).await;
    lab.work().await;
    assert_eq!(lab.row("dora").await, "deleted");
    assert_eq!(stolen(&lab, "ben"), "NoSending false");

    backup.comes_back(&w.engine);
    w.engine.waiting.lock().unwrap().clone_from(&queue);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    let (before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!((lab.on_platform().await, lab.on_server()), (before, server));
    assert_eq!(*w.engine.waiting.lock().unwrap(), queue);
    let told = went.finish(w).await;

    // Before any worker.
    assert_eq!(stolen(&lab, "ben"), "NoSending false");
    assert_eq!(stolen(&lab, "carl"), "Full false");
    assert_eq!(stolen(&lab, "dora"), "Refused false");
    assert_eq!(stolen(&lab, "anna"), "Full true");
    let left: Vec<String> = w.engine.waiting.lock().unwrap().values().cloned().collect();
    assert_eq!(left, ["anna@example.com", "joben@example.com"]);
    told.about("ben@", "stopped from sending again");
    assert_eq!(
        told.about("carl@", "until it has a new one"),
        NoteKind::Changed
    );
    lab.work().await;
    assert_eq!(stolen(&lab, "ben"), "NoSending false");
    assert_eq!(stolen(&lab, "anna"), "Full true");
}

/// What was replaced since the backup was perhaps stolen, so nothing of it works again, not
/// even for the moment until a worker has its turn.
#[tokio::test]
#[ignore = "needs services"]
async fn what_was_replaced_since_the_backup_opens_nothing() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora"] {
        ids.insert(name, lab.create(name).await);
    }
    let gone = lab.forward("gone", "thief@example.org").await;
    let sales = lab.forward("sales", "thief@example.org").await;
    lab.forward("help", "h@example.org").await;
    w.provision().await;
    for account in w.engine.accounts.lock().unwrap().values_mut() {
        account.credentials.push(app_password());
    }
    let admin = w.user(Home::Customer(lab.customer), "CUSTOMER_ADMIN").await;
    let backup = ServerThen::of(&w.engine);
    let before = |name: &str| {
        backup.accounts[&format!("{name}@example.com")]
            .password
            .clone()
    };
    let old: BTreeMap<&str, String> = ["anna", "ben", "carl", "dora"]
        .map(|name| (name, before(name)))
        .into();
    let since = now(w).await;

    lab.password(&ids["anna"], "another password of anna 2")
        .await;
    let path = format!("/mailboxes/{}/app-passwords", ids["carl"]);
    lab.send("DELETE", &path, Value::Null).await;
    lab.send("DELETE", &format!("/forwarders/{gone}"), Value::Null)
        .await;
    lab.send(
        "PATCH",
        &format!("/forwarders/{sales}"),
        json!({"destinations": ["right@example.org"]}),
    )
    .await;
    lab.work().await;
    // This one waits for its worker.
    lab.password(&ids["ben"], "another password of ben 3 waits")
        .await;
    let waits: String = lab
        .one("SELECT password_hash FROM mail.mailboxes WHERE local_part = 'ben'")
        .await;
    w.deliver().await;

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    let (platform_before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!(
        (lab.on_platform().await, lab.on_server()),
        (platform_before, server)
    );
    let told = went.finish(w).await;

    // No worker has run.
    assert_ne!(lab.secret("anna"), old["anna"]);
    assert_ne!(lab.secret("ben"), old["ben"]);
    assert_eq!(lab.secret("carl"), old["carl"]);
    assert_eq!(lab.secret("dora"), old["dora"]);
    for name in ["anna", "ben", "carl"] {
        assert_eq!(stolen(&lab, name), "Full false", "{name}: receives mail");
    }
    assert_eq!(stolen(&lab, "dora"), "Full true");
    let forwarders = w.engine.forwarders.lock().unwrap().clone();
    assert!(!forwarders.contains_key("gone@example.com"));
    assert_eq!(forwarders["sales@example.com"].1, ["right@example.org"]);
    assert_eq!(forwarders["help@example.com"].1, ["h@example.org"]);
    let anna = told.about("anna@", "until it has a new one");
    assert_eq!(anna, NoteKind::Changed);
    told.about("ben@", "gets the one that was set last");

    lab.work().await;
    assert_ne!(lab.secret("anna"), old["anna"]);
    assert_eq!(lab.secret("ben"), waits);

    // The customer sees why, and is told once.
    let shown = async |name: &str| -> Value {
        let path = format!("/mailboxes/{}", ids[name]);
        lab.send("GET", &path, Value::Null).await.data()["password_lost_at"].clone()
    };
    assert!(shown("anna").await.is_string());
    for name in ["ben", "carl", "dora"] {
        assert_eq!(shown(name).await, Value::Null, "{name}");
    }
    let tell = async || {
        let emails = w.auth.emails();
        while resellermail_mailboxes::tell_lost_passwords(emails)
            .await
            .unwrap()
        {}
        w.deliver().await
    };
    let sent = tell().await;
    let to: Vec<&String> = sent.iter().map(|message| &message.to).collect();
    assert!(to.contains(&&admin.email) && to.len() == 2, "{to:?}");
    assert!(
        sent[0].text.contains("anna@example.com"),
        "{}",
        sent[0].text
    );
    assert!(!sent[0].text.contains("ben@") && !sent[0].text.contains(NODE));
    assert!(tell().await.is_empty());

    lab.password(&ids["anna"], "the third password of anna 4")
        .await;
    assert_eq!(shown("anna").await, Value::Null);
    let set: String = lab
        .one("SELECT password_hash FROM mail.mailboxes WHERE local_part = 'anna'")
        .await;
    w.provision().await;
    assert_eq!(lab.secret("anna"), set);
}

/// Both forget, the server more than the platform, and the other way round.
#[tokio::test]
#[ignore = "needs services"]
async fn both_went_back_to_different_times() {
    for server_first in [true, false] {
        let lab = Lab::new().await;
        let w = &lab.w;
        let (anna, ben) = (lab.create("anna").await, lab.create("ben").await);
        w.provision().await;
        let mut platform_then = None;
        let mut server_then = None;
        let mut times = Vec::new();
        for turn in [true, false] {
            if turn == server_first {
                server_then = Some(ServerThen::of(&w.engine));
            } else {
                platform_then = Some(PlatformThen::of(w).await);
            }
            times.push(now(w).await);
            if turn {
                lab.suspend(&ben).await;
                lab.create("fred").await;
                w.provision().await;
            }
        }
        lab.delete(&anna).await;
        w.provision().await;
        platform_then.unwrap().comes_back(w).await;
        server_then.unwrap().comes_back(&w.engine);
        platform_was_restored(w).await;
        let (server_time, platform_time) = if server_first {
            (times[0], times[1])
        } else {
            (times[1], times[0])
        };
        node_reports(w, NODE, Some(server_time)).await;
        let went = Went::back(w, platform_time);
        let told = went.finish(w).await;
        // Whoever knew about the suspension wins.
        assert_ne!(lab.access("ben"), Some(AccountAccess::Full));
        if server_first {
            told.about("fred@", "ITS MAIL IS LOST");
        } else {
            told.about("fred@", "Taken over");
        }
        lab.forgets();
        lab.work().await;
        assert!(lab.calls("delete ").is_empty());
        assert_eq!(lab.access("anna"), Some(AccountAccess::Full));
        assert_eq!(lab.access("fred"), Some(AccountAccess::Full));
        assert_ne!(lab.access("ben"), Some(AccountAccess::Full));
        assert!(!lab.row("ben").await.ends_with("active"));
    }
}

/// Killed at every call to the mail server, and begun again each time.
#[tokio::test]
#[ignore = "needs services"]
async fn killed_in_the_middle_it_goes_on() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = Vec::new();
    for name in ["anna", "ben", "carl"] {
        ids.push(lab.create(name).await);
    }
    let token = admin_of(w, lab.customer).await;
    let gone = active(w, &token, "gone.com").await;
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;
    for id in &ids[..2] {
        lab.suspend(id).await;
    }
    lab.destroy(&ids[2]).await;
    lab.send("DELETE", &format!("/domains/{gone}"), Value::Null)
        .await;
    lab.work().await;
    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    // Each change takes effect, and then the process dies.
    let mut deaths = 0;
    *w.engine.hangs.lock().unwrap() = true;
    loop {
        let hung = w.engine.hung.notified();
        tokio::select! {
            _ = went.run(w, true) => break,
            () = hung => {}
        }
        deaths += 1;
        assert!(deaths < 10);
        assert_eq!(w.auth.db().recovery_needed().await.unwrap(), [NODE]);
    }
    *w.engine.hangs.lock().unwrap() = false;
    // Two suspended mailboxes, a destroyed one and a deleted domain are closed.
    assert_eq!(deaths, 4);
    assert!(w.auth.db().recovery_needed().await.unwrap().is_empty());
    *w.engine.stale.lock().unwrap() = false;
    assert_ne!(lab.access("anna"), Some(AccountAccess::Full));
    assert_ne!(lab.access("ben"), Some(AccountAccess::Full));
    assert_eq!(lab.row("carl").await, "active 7");
    assert_eq!(w.engine.has("gone.com"), Some(false));
    // Each step was stored once, and the state came last.
    let steps: i64 = lab
        .one("SELECT count(*) FROM infrastructure.recovery_steps")
        .await;
    let open: i64 = lab
        .one("SELECT count(*) FROM infrastructure.recoveries WHERE finished_at IS NULL")
        .await;
    // The seventh is the mail log, the eighth says who has more than its plan allows.
    assert_eq!((steps, open), (8, 0));
}

/// A mail server that does not answer: nothing is known, so nothing is finished.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_is_away_keeps_everything_locked() {
    let lab = Lab::new().await;
    let w = &lab.w;
    lab.create("anna").await;
    w.provision().await;
    let since = now(w).await;
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    *w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("connection refused".into()));
    assert!(
        went.all(w)
            .run(&went.options(true), &mut |_| ())
            .await
            .is_err()
    );
    assert_eq!(w.auth.db().recovery_needed().await.unwrap(), [NODE]);
    *w.engine.fails.lock().unwrap() = None;
    // An old report could hide another restore.
    w.sql("UPDATE infrastructure.backup_servers SET reported_at = now() - interval '1 hour'")
        .await;
    let silent = went.all(w).run(&went.options(true), &mut |_| ()).await;
    assert!(silent.unwrap_err().to_string().contains(NODE));
    node_reports(w, NODE, Some(since)).await;
    went.finish(w).await;
}

// The rest of the platform -----------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn numbers_sessions_and_emails_after_a_restore() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = w.sign_in(&admin).await;
    w.sql(
        "INSERT INTO billing.number_series (kind, fiscal_year, last_number)
         SELECT 'invoice', extract(year FROM billing.today() - interval '3 months'), 41",
    )
    .await;
    // Asks for a new password; the email waits.
    w.post(
        "/api/v1/auth/password/forgot",
        json!({"email": admin.email}),
    )
    .send()
    .await;
    let since = now(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("invoice", "42 to 1041");
    let series: Vec<(String, i32)> =
        sqlx::query_as("SELECT kind, last_number FROM billing.number_series ORDER BY 1")
            .fetch_all(&w.root)
            .await
            .unwrap();
    let expected = [
        ("credit_note", 1000),
        ("invoice", 1041),
        ("receipt_voucher", 1000),
        ("refund_voucher", 1000),
    ];
    assert_eq!(series, expected.map(|(kind, n)| (kind.to_owned(), n)));
    w.get("/api/v1/backups")
        .token(&token)
        .send()
        .await
        .expect(401);
    assert!(w.deliver().await.is_empty(), "an email went out again");
    let kept: String = lab
        .one("SELECT coalesce(string_agg(DISTINCT last_error, ','), 'none') FROM identity.outgoing_emails WHERE status = 'failed'")
        .await;
    assert_eq!(kept, "not_sent_after_restore");
    let open: i64 = lab
        .one("SELECT count(*) FROM identity.user_tokens WHERE used_at IS NULL AND purpose = 'password_reset'")
        .await;
    assert_eq!(open, 0);
    told.about("disputes", "Razorpay");
    w.login(&admin.email, PASSWORD).await.expect(200);
    books_are_right(w).await;
}

/// Links to mailboxes that were used or replaced after the backup would open them again.
#[tokio::test]
#[ignore = "needs services"]
async fn links_to_mailboxes_end_with_a_restore_of_the_platform() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let anna = lab.create("anna").await;
    let ben = lab.create("ben").await;
    w.provision().await;
    let path = format!("/mailboxes/{anna}/invitation");
    let made = lab.send("POST", &path, json!({"link": true})).await;
    let link = made.data()["invitation_link"].as_str().unwrap();
    let token = link.split_once("#token=").unwrap().1.to_owned();
    // The address of Anna works for long, that of Ben is new.
    for (mailbox, days) in [(&anna, -100), (&ben, 6)] {
        w.sql_with(format!(
            "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, confirmed_at, usable_from)
             VALUES ('{mailbox}', '{}', 'x@other.test', now() - interval '101 days', now() + interval '{days} days')",
            lab.customer
        ))
        .await;
    }
    let since = now(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("1 of their invitations", "sent again");
    told.about("1 private addresses", "removed");
    told.about("1 mailboxes have a private address", "remove it again");
    let body = json!({"token": token, "password": "harbor-copper-meadow-19"});
    w.post("/api/v1/mailbox-password/set", body)
        .send()
        .await
        .expect_error(422, "INVALID_LINK");
    let left: String = lab
        .one("SELECT string_agg(mailbox_id::text, ' ') FROM mail.mailbox_recovery")
        .await;
    assert_eq!(left, anna);
    let expired: bool = lab
        .one("SELECT bool_and(invitation_expires_at <= now()) FROM mail.mailboxes WHERE invitation_expires_at IS NOT NULL")
        .await;
    assert!(expired);
}

/// After a restore of the mail server, a password from before must not come back.
#[tokio::test]
#[ignore = "needs services"]
async fn a_password_that_its_owner_chose_counts_after_a_restore() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = Vec::new();
    for name in ["anna", "ben", "cara", "dora"] {
        ids.push(lab.create(name).await);
    }
    w.provision().await;
    let since = now(w).await;
    // With a link, and with an invitation that closed the mailbox, and with one that did not.
    for (id, body) in ids.iter().zip([
        json!({"link": true}),
        json!({"link": true, "lock": true}),
        json!({"link": true}),
    ]) {
        let path = format!("/mailboxes/{id}/invitation");
        let made = lab.send("POST", &path, body).await;
        if id == &ids[0] {
            let link = made.data()["invitation_link"].as_str().unwrap();
            let token = link.split_once("#token=").unwrap().1;
            let body = json!({"token": token, "password": "harbor-copper-meadow-19"});
            w.post("/api/v1/mailbox-password/set", body)
                .send()
                .await
                .expect(204);
        }
    }
    w.provision().await;
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    let about: Vec<&str> = told
        .0
        .iter()
        .map(|note| note.text.as_str())
        .filter(|text| text.contains("password"))
        .collect();
    let named = |name: &str| {
        about
            .iter()
            .any(|text| text.contains(&format!("{name}@example.com")))
    };
    assert!(named("anna") && named("ben"), "{about:#?}");
    assert!(!named("cara") && !named("dora"), "{about:#?}");
}

/// The end of an alarm from before is told to nobody: the Alertmanager is a new one, or has
/// said it while the platform was away.
#[tokio::test]
#[ignore = "needs services"]
async fn alarms_from_before_a_restore_of_the_platform_are_over() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let db = w.auth.db();
    let since = now(w).await;
    let alarm = |name: &str, ended_at| Alarm {
        fingerprint: format!("f-{name}"),
        name: name.into(),
        severity: Severity::Urgent,
        summary: "It is wrong.".into(),
        action: "Look.".into(),
        labels: BTreeMap::new(),
        started_at: since - Duration::from_secs(600),
        ended_at,
    };
    let still = alarm("DatabaseDown", None);
    let ended = alarm("RedisDown", Some(since - Duration::from_secs(60)));
    store_alerts(db, &[still.clone(), ended]).await.unwrap();
    let state = "SELECT string_agg(concat_ws(' ', name, resolved_at IS NULL, end_unknown,
                     resolved_at = seen_at), ', ' ORDER BY name) FROM monitoring.service_alerts";

    // Only a mail server went back: the platform has heard of every end.
    node_reports(w, NODE, Some(since)).await;
    Went::back(w, since).finish(w).await;
    let before = "DatabaseDown t f, RedisDown f f f";
    assert_eq!(lab.one::<String>(state).await, before);

    platform_was_restored(w).await;
    let went = Went::back(w, since);
    went.run(w, false).await;
    assert_eq!(lab.one::<String>(state).await, before);
    went.finish(w).await;
    let after = "DatabaseDown f t t, RedisDown f f f";
    assert_eq!(lab.one::<String>(state).await, after);
    // It is still true, so it comes again.
    store_alerts(db, &[still]).await.unwrap();
    assert_eq!(lab.one::<String>(state).await, before);
}

/// Support access ends with the sessions, and its history stays. A day of the usage can be
/// missing, but nothing is counted twice.
#[tokio::test]
#[ignore = "needs services"]
async fn support_and_usage_after_the_platform_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let anna = lab.create("anna").await;
    w.provision().await;
    let user = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let grant = async |token: &str| {
        let body = json!({"customer_id": lab.customer, "reason": "Mail does not arrive"});
        let call = w.post("/api/v1/support-grants", body);
        id_of(call.token(token).send().await.expect(201).data())
    };
    let agent = w.sign_in(&user).await;
    let mut db = without_triggers(w).await;
    // One was over long ago, one is open.
    let over = grant(&agent).await;
    run(
        &mut db,
        format!(
            "UPDATE identity.support_grants SET created_at = created_at - interval '1 day',
                 expires_at = expires_at - interval '1 day' WHERE id = '{over}'"
        ),
    )
    .await;
    let open = grant(&agent).await;
    // Two days ago is over, but nobody has filled in yet how much was sent. Yesterday would
    // still be waiting during the first hour of a day.
    run(
        &mut db,
        format!(
            "INSERT INTO tenant.usage_daily SELECT '{0}', billing.today() - n, n, 1, 1, 1,
                 CASE WHEN n = 3 THEN 5 END FROM generate_series(2, 3) n;
             INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour, messages)
             SELECT '{anna}', '{0}',
                 date_trunc('hour', (billing.today() - n + time '12:00') AT TIME ZONE 'Asia/Kolkata', 'UTC'),
                 7 FROM generate_series(2, 3) n",
            lab.customer
        ),
    )
    .await;
    let usage =
        "SELECT string_agg(concat_ws(' ', billing.today() - day, domains, messages_sent), ', '
                     ORDER BY day) FROM tenant.usage_daily WHERE customer_id = (SELECT id
                     FROM customer.customers ORDER BY id LIMIT 1)";
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    record_usage(w.auth.db()).await.unwrap();
    let before: String = lab.one(usage).await;
    assert_eq!(before, "3 3 5, 2 2 7, 0 1");
    let lost = grant(&agent).await;

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("Support staff", "is not known");
    told.about("resellers who were closed", "are as before");
    told.about("Messages that were sent", "too low");
    w.get("/api/v1/support-grants")
        .token(&agent)
        .send()
        .await
        .expect(401);
    let state: Vec<(String, bool, i64)> = sqlx::query_as(
        "SELECT g.id::text, g.ended_at IS NOT NULL, (SELECT count(*) FROM audit.audit_logs a
             WHERE a.action = 'support.ended' AND a.customer_id = g.customer_id)
         FROM identity.support_grants g ORDER BY g.id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    // The one that was over says nothing new.
    assert_eq!(state, [(over, false, 1), (open, true, 1)]);
    let other = w.user(Home::Platform, "SUPPORT_AGENT").await;
    assert_ne!(grant(&w.sign_in(&other).await).await, lost);

    for _ in 0..2 {
        record_usage(w.auth.db()).await.unwrap();
        assert_eq!(lab.one::<String>(usage).await, before);
    }
    // The last days are gone altogether: they stay missing.
    let mut db = without_triggers(w).await;
    run(
        &mut db,
        "DELETE FROM tenant.usage_daily WHERE day >= billing.today() - 2".into(),
    )
    .await;
    record_usage(w.auth.db()).await.unwrap();
    assert_eq!(lab.one::<String>(usage).await, "3 3 5, 0 1");
}

#[tokio::test]
#[ignore = "needs services"]
async fn payments_are_compared_only_after_the_routine_was_begun() {
    let lab = Lab::new().await;
    let db = lab.w.auth.db();
    assert_eq!(payments_due(db).await.unwrap(), None);
    let since = now(&lab.w).await;
    platform_was_restored(&lab.w).await;
    // Nobody has said how far it went back.
    assert!(payments_due(db).await.is_err());
    let went = Went::back(&lab.w, since);
    let (outcome, _) = went.run(&lab.w, true).await;
    assert!(matches!(outcome, Outcome::Waits(_)));
    let due = payments_due(db).await.unwrap().unwrap();
    assert!(due.begun && !due.done && due.since == since);
    let note = Note {
        kind: NoteKind::Check,
        text: "one payment".into(),
    };
    assert!(
        store_payments(db, std::slice::from_ref(&note))
            .await
            .unwrap()
    );
    // Once.
    assert!(!store_payments(db, &[]).await.unwrap());
    let (outcome, told) = went.run(&lab.w, true).await;
    assert_eq!(outcome, Outcome::Finished);
    assert!(told.0.contains(&note));
}

// Domains on two servers -------------------------------------------------------------

const TARGET: &str = "node02";

/// example.com with two mailboxes, and a second mail server that has its copy.
async fn on_two() -> (Lab, Arc<FakeEngine>, Went) {
    let lab = Lab::new().await;
    let w = &lab.w;
    lab.create("anna").await;
    let ben = lab.create("ben").await;
    lab.suspend(&ben).await;
    lab.forward("sales", "x@example.org").await;
    w.provision().await;
    w.sql(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, ipv4)
         VALUES (gen_random_uuid(), 'node02', 'mail2.test', 'active', '192.0.2.2')",
    )
    .await;
    node_reports(w, TARGET, None).await;
    let target: Arc<FakeEngine> = Arc::default();
    ServerThen::of(&w.engine).comes_back(&target);
    for account in target.accounts.lock().unwrap().values_mut() {
        account.id = format!("t-{}", account.id);
        account.settings.access = AccountAccess::Full;
    }
    let since = now(w).await;
    let mut went = Went::back(w, since);
    let engine = Arc::clone(&target) as Arc<dyn MailEngine>;
    went.engines.insert(TARGET.into(), engine);
    (lab, target, went)
}

async fn moving(lab: &Lab, status: &str) {
    let sql = format!(
        "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
             target_node_id, source_engine_id, target_engine_id, close_at, next_run_at, status,
             closed_at, redirected_at, opened_at, clean_at)
         SELECT gen_random_uuid(), d.id, d.customer_id, s.id, t.id, d.engine_id, d.engine_id,
             now(), now(), '{status}',
             CASE WHEN '{status}' <> 'copying' THEN now() END,
             CASE WHEN '{status}' IN ('redirecting', 'opened') THEN now() END,
             CASE WHEN '{status}' = 'opened' THEN now() END,
             CASE WHEN '{status}' = 'opened' THEN now() - interval '1 day' END
         FROM mail.domains d, infrastructure.mail_nodes s, infrastructure.mail_nodes t
         WHERE d.name = 'example.com' AND s.name = 'node01' AND t.name = 'node02'"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&lab.w.root)
        .await
        .unwrap();
}

/// The platform forgot that the domain moved. Its worker would create at the source what
/// is missing there, and the move worker delete the copy at the target.
#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_on_two_servers_waits_for_a_person() {
    let (lab, target, went) = on_two().await;
    let w = &lab.w;
    // At the target, one was stopped from sending since, and one suspended.
    for (name, access) in [
        ("carl", AccountAccess::NoSending),
        ("eva", AccountAccess::Blocked),
    ] {
        lab.create(name).await;
        w.provision().await;
        let address = format!("{name}@example.com");
        let mut account = w.engine.account(&address).unwrap();
        account.settings.access = access;
        target.accounts.lock().unwrap().insert(address, account);
    }
    // It works at the target; the source has only the old copy.
    w.engine
        .domains
        .lock()
        .unwrap()
        .get_mut("example.com")
        .unwrap()
        .enabled = false;
    platform_was_restored(w).await;
    let told = went.finish(w).await;
    assert_eq!(told.about("example.com", "settle"), NoteKind::Decide);
    told.about("example.com", "node02 has the newer mail");
    // Suspended is closed on both.
    told.about("eva@example.com", "Closed on node02");
    let closed = target.access("ben@example.com");
    assert_ne!(closed, Some(AccountAccess::Full));

    lab.forgets();
    let (source, other) = (lab.on_server(), ServerThen::of(&target).accounts.len());
    lab.work().await;
    w.provision_on(TARGET, &target).await;
    assert_eq!(lab.on_server(), source);
    assert_eq!(target.accounts.lock().unwrap().len(), other);
    let boss = platform(w).await;
    let body = json!({"address": "new@example.com", "password": PASSWORD});
    w.post("/api/v1/mailboxes", body.clone())
        .token(&boss)
        .send()
        .await
        .expect(409);

    let all = went.all(w);
    assert!(all.settle("example.com", Place::GoOn).await.is_err());
    assert!(all.settle("other.com", Place::On(TARGET)).await.is_err());
    let told = Told(all.settle("example.com", Place::On(TARGET)).await.unwrap());
    told.about("carl@example.com", "cannot send on node02");
    assert_eq!(told.0.len(), 1, "{told:?}");
    assert!(all.settle("example.com", Place::On(NODE)).await.is_err());
    let node: String = lab
        .one("SELECT n.name FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id")
        .await;
    assert_eq!(node, TARGET);
    lab.forgets();
    target.calls.lock().unwrap().clear();
    lab.work().await;
    w.provision_on(TARGET, &target).await;
    assert!(lab.calls("delete").is_empty() && lab.calls("create").is_empty());
    let calls = target.calls.lock().unwrap().clone();
    assert!(!calls.iter().any(|c| c.starts_with("delete")), "{calls:?}");
    let open = |name: &str| target.access(&format!("{name}@example.com"));
    assert_eq!(open("anna"), Some(AccountAccess::Full));
    assert_eq!(open("carl"), Some(AccountAccess::NoSending));
    assert_eq!(target.has("example.com"), Some(true));
    // Works again.
    w.post("/api/v1/mailboxes", body)
        .token(&boss)
        .send()
        .await
        .expect(202);
    w.provision_on(TARGET, &target).await;
    assert!(target.account("new@example.com").is_some());
}

/// Nobody has decided yet when another server is restored. The question stays open: one of
/// the copies has the newer mail, and only a person can say which.
#[tokio::test]
#[ignore = "needs services"]
async fn an_open_decision_survives_the_next_restore() {
    let (lab, target, went) = on_two().await;
    let w = &lab.w;
    w.engine
        .domains
        .lock()
        .unwrap()
        .get_mut("example.com")
        .unwrap()
        .enabled = false;
    platform_was_restored(w).await;
    let told = went.finish(w).await;
    assert_eq!(told.about("example.com", "settle"), NoteKind::Decide);

    for restored in [TARGET, NODE] {
        node_reports(w, restored, Some(now(w).await)).await;
        let told = went.finish(w).await;
        assert_eq!(told.about("example.com", "settle"), NoteKind::Decide);
        let advice = told.0.iter().find(|note| note.text.contains("delete it"));
        assert!(advice.is_none(), "{restored}: {advice:?}");
        // It still takes mail where it did.
        assert_eq!(target.has("example.com"), Some(true), "{restored}");
    }
    let all = went.all(w);
    all.settle("example.com", Place::On(TARGET)).await.unwrap();
    // Decided: a copy that comes back now is only a copy.
    node_reports(w, NODE, Some(now(w).await)).await;
    let told = went.finish(w).await;
    assert!(!told.0.iter().any(|note| note.kind == NoteKind::Decide));
}

/// The copy from before a move has the passwords from before it.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_copy_does_not_bring_old_passwords_back() {
    let (lab, _target, went) = on_two().await;
    let w = &lab.w;
    w.sql("UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02')").await;
    moving(&lab, "opened").await;
    w.sql(
        "UPDATE infrastructure.mail_moves SET opened_at = now() - interval '1 day';
         UPDATE mail.mailboxes SET password_changed_at = now() - interval '1 hour'
         WHERE local_part = 'anna'",
    )
    .await;
    let (names, before): (Vec<String>, Vec<String>) = {
        let accounts = w.engine.accounts.lock().unwrap();
        let all = accounts
            .iter()
            .map(|(n, a)| (n.clone(), a.password.clone()));
        all.unzip()
    };
    platform_was_restored(w).await;
    went.finish(w).await;
    let notes = went.all(w).settle("example.com", Place::On(NODE)).await;
    let told = Told(notes.unwrap());
    told.about("anna@", "until it has a new one");
    for (name, before) in names.iter().zip(before) {
        let now = w.engine.account(name).unwrap().password;
        assert_eq!(now != before, name.starts_with("anna@"), "{name}");
    }
    let lost: Vec<String> = sqlx::query_scalar(
        "SELECT address FROM mail.mailbox_details WHERE password_lost_at IS NOT NULL",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(lost, ["anna@example.com"]);
}

/// Whatever state a move was in, nothing deletes a copy.
#[tokio::test]
#[ignore = "needs services"]
async fn an_open_move_is_held() {
    for (status, on) in [
        ("copying", NODE),
        ("closing", NODE),
        ("redirecting", TARGET),
        ("opened", TARGET),
    ] {
        let (lab, target, went) = on_two().await;
        let w = &lab.w;
        if status == "opened" {
            w.sql("UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02')").await;
        }
        moving(&lab, status).await;
        if ["closing", "redirecting"].contains(&status) {
            w.sql("UPDATE mail.domains SET moving_since = now()").await;
        }
        platform_was_restored(w).await;
        let told = went.finish(w).await;
        told.about("example.com", "is held");
        // No worker finds anything to do.
        let servers = crate::two_servers::Servers::new(Arc::clone(&w.engine));
        let pace = resellermail_mail_moves::Pace {
            slice: Duration::from_secs(60),
            heartbeat: Duration::from_secs(45),
            mailboxes: 1,
        };
        w.sql("UPDATE infrastructure.mail_moves SET next_run_at = now(), closed_at = closed_at - interval '1 day', leased_until = NULL").await;
        let worker = w.move_worker(&servers, pace);
        assert!(!worker.run_once().await.unwrap(), "{status}");
        assert!(worker.is_idle().await.unwrap(), "{status}");
        assert!(!w.move_watch().cancel_once().await.unwrap(), "{status}");
        let boss = platform(w).await;
        let id: String = lab
            .one("SELECT id::text FROM infrastructure.mail_moves")
            .await;
        let path = format!("/api/v1/mail-moves/{id}/cancel");
        w.call("POST", &path).token(&boss).send().await.expect(409);

        went.all(w)
            .settle("example.com", Place::On(on))
            .await
            .unwrap();
        let after: String = lab
            .one("SELECT status FROM infrastructure.mail_moves")
            .await;
        let expected = if on == TARGET {
            "finished"
        } else {
            "cancelled"
        };
        assert_eq!(after, expected, "{status}");
        lab.work().await;
        w.provision_on(TARGET, &target).await;
        assert!(!worker.run_once().await.unwrap(), "{status}");
        for engine in [&w.engine, &target] {
            assert_eq!(engine.accounts.lock().unwrap().len(), 2, "{status}");
        }
        // Only one of them takes mail.
        let takes = |engine: &FakeEngine| engine.has("example.com") == Some(true);
        assert_eq!(
            (takes(&w.engine), takes(&target)),
            (on == NODE, on == TARGET),
            "{status}"
        );
    }
}

/// Neither of its servers went back: the move goes on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_held_move_can_go_on() {
    let (lab, _, went) = on_two().await;
    moving(&lab, "copying").await;
    platform_was_restored(&lab.w).await;
    went.finish(&lab.w).await;
    let held = "SELECT held_since IS NOT NULL FROM infrastructure.mail_moves";
    assert!(lab.one::<bool>(held).await);
    let all = went.all(&lab.w);
    // The domain is on both servers, so it is not only the move that waits.
    all.settle("example.com", Place::GoOn).await.unwrap_err();
    assert!(lab.one::<bool>(held).await);
}

/// Ending the sessions of a large platform takes longer than a request may.
#[tokio::test]
#[ignore = "needs services"]
async fn a_large_platform_has_time_to_come_back() {
    let (lab, _, went) = on_two().await;
    let w = &lab.w;
    sqlx::raw_sql(
        "CREATE FUNCTION public.slowly() RETURNS trigger LANGUAGE plpgsql AS
             'BEGIN PERFORM pg_sleep(1); RETURN NULL; END';
         CREATE TRIGGER slowly AFTER UPDATE ON identity.user_sessions
             FOR EACH STATEMENT EXECUTE FUNCTION public.slowly()",
    )
    .execute(&w.root)
    .await
    .unwrap();
    platform_was_restored(w).await;
    let options = w.app.connect_options().as_ref().clone();
    let hurried = sqlx::postgres::PgPoolOptions::new()
        .connect_with(options.options([("statement_timeout", "500ms")]))
        .await
        .unwrap();
    let all = AfterRestore::new(Db::new(hurried), went.engines.clone());
    let outcome = all.run(&went.options(true), &mut |_: &Report| ()).await;
    assert!(matches!(outcome, Ok(Outcome::Waits(_))), "{outcome:?}");
    let open = "SELECT count(*) FROM identity.user_sessions WHERE revoked_at IS NULL";
    assert_eq!(lab.one::<i64>(open).await, 0);
}

/// Anna has set up two-step sign-in, and nothing is wrong with her on the older server. The real
/// one says `locked: false` of her, whatever was asked of it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_restore_has_nothing_to_say_of_people_with_two_step_sign_in() {
    let lab = Lab::new().await;
    let w = &lab.w;
    lab.create("anna").await;
    w.provision().await;
    w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut("anna@example.com")
        .unwrap()
        .two_step = true;
    w.sql_with(format!(
        "INSERT INTO customer.sign_in_rules (customer_id, mailbox_two_step_days) VALUES ('{}', 14)",
        lab.customer
    ))
    .await;
    crate::locked::time_is_over(w).await;
    w.provision_later().await;
    assert!(!w.engine.account("anna@example.com").unwrap().locked);
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;
    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    let wrong: Vec<&Note> = told
        .0
        .iter()
        .filter(|n| n.text.contains("anna@") && n.text.contains("closed"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A server of before the rule opens what the company has closed. It is closed again, and the report
/// says by which rule: nobody was suspended.
#[tokio::test]
#[ignore = "needs services"]
async fn a_restore_says_which_rule_closed_a_mailbox_again() {
    let lab = Lab::new().await;
    let w = &lab.w;
    for name in ["anna", "ben"] {
        lab.create(name).await;
    }
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    w.sql_with(format!(
        "INSERT INTO customer.sign_in_rules (customer_id, mailbox_two_step_days, mailbox_networks)
             VALUES ('{}', 14, '{{203.0.113.0/24}}');
         UPDATE mail.mailboxes SET two_step_exempt = true, two_step_due_at = NULL
             WHERE local_part = 'ben';
         UPDATE mail.mailboxes SET networks_exempt = true WHERE local_part = 'anna';
         UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 minute',
             two_step_told_at = now() - interval '2 days' WHERE local_part = 'anna'",
        lab.customer
    ))
    .await;
    w.provision_later().await;
    assert!(w.engine.account("anna@example.com").unwrap().locked);
    let since = now(w).await;
    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("anna@", "waits for two-step sign-in");
    told.about("ben@", "networks");
    assert!(told.0.iter().all(|note| !note.text.contains("suspended")));
    let there = w.engine.account("anna@example.com").unwrap();
    assert!(there.locked);
    let ben = w.engine.account("ben@example.com").unwrap();
    assert_eq!(ben.settings.networks, ["203.0.113.0/24"]);
}

/// The other portal had them already, and what they tell of may be over. It is asked to compare
/// everything instead.
#[tokio::test]
#[ignore = "needs services"]
async fn messages_of_the_backup_are_not_sent_to_the_selling_portal_again() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let (shop, sender, boss) = (Shop::open().await, sender(w), boss(w).await);
    w.call("PUT", "/api/v1/selling-webhook")
        .json(json!({"url": shop.url()}))
        .token(&boss)
        .send()
        .await
        .expect(201);
    let happens = "INSERT INTO audit.audit_logs (id, category, action, resource_type, resource_id)
                   SELECT uuidv7(), 'admin', 'domain.verified', 'domain', uuidv7()
                   FROM generate_series(1, 2)";
    w.sql(happens).await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;
    send_all(&sender).await;
    let first: BTreeSet<String> = shop
        .take()
        .iter()
        .map(|got| got.json()["id"].to_string())
        .collect();
    assert_eq!(first.len(), 2);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let waiting: i64 = lab
        .one("SELECT count(*) FROM infrastructure.webhook_messages WHERE state = 'waiting'")
        .await;
    assert_eq!(waiting, 2, "the backup knows nothing of their arrival");
    let told = Went::back(w, since).finish(w).await;
    told.about("2 messages to the selling portal", "not sent again");

    send_all(&sender).await;
    let later: Vec<Value> = shop.take().iter().map(|got| got.json()).collect();
    assert!(
        later
            .iter()
            .all(|one| !first.contains(&one["id"].to_string())),
        "{later:?}"
    );
    let asked = later
        .iter()
        .filter(|one| one["kind"] == "platform.restored");
    assert_eq!(asked.count(), 1, "{later:?}");
}
