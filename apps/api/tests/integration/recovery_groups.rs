//! Lists, shared mailboxes, second domains and catch-all after a restore. Nobody gets back
//! what was taken from him, no list for own people is open, and no name reaches somebody else:
//! all that before the first worker looks.

use super::*;

/// Names in a domain, as `news@example.com`.
type Names = Vec<String>;

fn names(list: &[&str]) -> Names {
    list.iter().map(|&name| name.to_owned()).collect()
}

fn catch_all(engine: &FakeEngine, domain: &str) -> Option<String> {
    engine.domains.lock().unwrap()[domain].catch_all.clone()
}

/// Its names in second domains.
fn second_names(engine: &FakeEngine, address: &str) -> Names {
    let account = engine.account(address).map(|a| a.settings.mirrored);
    let names = account
        .or_else(|| engine.mirrored.lock().unwrap().get(address).cloned())
        .unwrap_or_default();
    let domains = engine.domains.lock().unwrap();
    let name_of = |id| domains.values().find(|d| d.id == id).unwrap().name.clone();
    let mut names: Names = names
        .into_iter()
        .map(|name| format!("{}@{}", name.local_part, name_of(name.domain.id)))
        .collect();
    names.sort();
    names
}

fn writers(engine: &FakeEngine, address: &str) -> Option<ListWriters> {
    engine.lookups.lock().unwrap().lists.get(address).cloned()
}

/// The list to which the server lets mail for this name.
fn door(engine: &FakeEngine, address: &str) -> Option<String> {
    let lookups = engine.lookups.lock().unwrap();
    let hidden = lookups.doors.get(address)?;
    let known = engine.hidden_names.lock().unwrap();
    let list = known.iter().find(|(_, name)| *name == hidden);
    Some(list.expect("a list of this name").0.to_string())
}

fn only(domains: &[&str]) -> Option<ListWriters> {
    Some(ListWriters::Only(
        domains.iter().map(|&d| d.into()).collect(),
    ))
}

/// What a server holds, without what tells nothing here.
fn everything(engine: &FakeEngine) -> String {
    let then = ServerThen::of(engine);
    let forwarders = then.forwarders.iter().map(|(address, (_, to))| {
        let to: BTreeSet<&String> = to.iter().collect();
        format!("{address} to {to:?} {:?}\n", second_names(engine, address))
    });
    let accounts = then.accounts.iter().map(|(address, account)| {
        let aliases: BTreeSet<&String> = account.settings.aliases.iter().collect();
        let names = second_names(engine, address);
        let (access, members) = (account.settings.access, &account.members);
        format!("{address} {access:?} {aliases:?} {members:?} {names:?}\n")
    });
    let domains = then
        .domains
        .iter()
        .map(|(name, domain)| format!("{name} {} {:?}\n", domain.enabled, domain.catch_all));
    let all: String = domains.chain(accounts).chain(forwarders).collect();
    let doors = then.lookups.doors.keys();
    let doors: String = doors
        .map(|name| format!("{name} leads to {:?}\n", door(engine, name)))
        .collect();
    format!("{all}{doors}{:#?}", then.lookups)
}

impl Lab {
    /// One more domain of the customer, ready to send.
    async fn domain(&self, name: &str) -> String {
        let token = admin_of(&self.w, self.customer).await;
        let id = active(&self.w, &token, name).await;
        for record in read(&self.w, &token, &id).await["records"]
            .as_array()
            .unwrap()
        {
            self.w.internet.publish(record);
        }
        self.w.provision_later().await;
        self.w.provision().await;
        id
    }
    async fn id(&self, domain: &str) -> String {
        self.one(&format!(
            "SELECT id::text FROM mail.domains WHERE name = '{domain}' AND status = 'active'"
        ))
        .await
    }
    async fn mailbox(&self, address: &str) -> String {
        let body = json!({"address": address, "password": PASSWORD});
        id_of(self.send("POST", "/mailboxes", body).await.data())
    }
    async fn main(&self, second: &str, main: Option<&str>) {
        let path = format!("/domains/{}/main", self.id(second).await);
        match main {
            Some(main) => {
                let body = json!({"main": self.id(main).await});
                self.send("PUT", &path, body).await
            }
            None => self.send("DELETE", &path, Value::Null).await,
        };
        self.w.provision().await;
    }
    async fn catch_all(&self, domain: &str, mailbox: Option<&str>) {
        let path = format!("/domains/{}/catch-all", self.id(domain).await);
        match mailbox {
            Some(mailbox) => self.send("PUT", &path, json!({"mailbox": mailbox})).await,
            None => self.send("DELETE", &path, Value::Null).await,
        };
        self.w.provision().await;
    }
    async fn change_list(&self, id: &str, change: Value) {
        self.send("PATCH", &format!("/lists/{id}"), change).await;
    }
}

// The mail server went back further ------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_older_server_opens_nothing_that_was_closed_since() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna = lab.create("anna").await;
    let ben = lab.create("ben").await;
    for name in ["example.org", "example.net", "example.biz"] {
        lab.domain(name).await;
    }
    let carl = lab.mailbox("carl@example.org").await;
    let dora = lab.mailbox("dora@example.org").await;
    let alias = json!({"aliases": ["office@example.com"]});
    lab.send("PUT", &format!("/mailboxes/{anna}/aliases"), alias)
        .await;
    let news =
        json!({"members": [anna], "destinations": ["x@example.org"], "internal_only": false});
    let news = lab.list("news", news).await;
    let team = lab
        .list(
            "team",
            json!({"members": [anna, ben], "internal_only": true}),
        )
        .await;
    lab.work().await;
    lab.main("example.net", Some("example.com")).await;
    lab.catch_all("example.com", Some(&anna)).await;
    lab.catch_all("example.org", Some(&carl)).await;
    lab.work().await;
    assert_eq!(
        second_names(engine, "anna@example.com"),
        ["anna@example.net", "office@example.net"]
    );
    assert_eq!(
        writers(engine, "news@example.net"),
        Some(ListWriters::Everybody)
    );
    assert_eq!(
        catch_all(engine, "example.net").unwrap(),
        "anna@example.net"
    );
    // One of this name is deleted and made again. The other was cut off before its door.
    let open = json!({"members": [anna], "internal_only": false});
    let again = lab.list("again", open.clone()).await;
    let cut = lab.list("cut", open.clone()).await;
    lab.work().await;
    let mut backup = ServerThen::of(engine);
    assert_eq!(door(engine, "news@example.net").unwrap(), news);
    backup.lookups.doors.remove("cut@example.com").unwrap();
    let since = now(w).await;

    lab.send("DELETE", &format!("/lists/{again}"), Value::Null)
        .await;
    lab.work().await;
    let inside = json!({"members": [ben], "internal_only": true});
    let new = lab.list("again", inside).await;
    lab.change_list(&news, json!({"internal_only": true})).await;
    lab.change_list(&team, json!({"members": [ben]})).await;
    lab.main("example.net", None).await;
    lab.main("example.biz", Some("example.org")).await;
    lab.catch_all("example.com", None).await;
    lab.catch_all("example.org", Some(&dora)).await;
    let none = json!({"aliases": []});
    lab.send("PUT", &format!("/mailboxes/{anna}/aliases"), none)
        .await;
    lab.work().await;
    let right = everything(engine);

    backup.comes_back(engine);
    assert_ne!(everything(engine), right);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    let before = everything(engine);
    went.run(w, false).await;
    assert_eq!(everything(engine), before, "looking changes nothing");
    went.finish(w).await;
    // No worker has looked yet.
    let ours = &["example.biz", "example.com", "example.net", "example.org"];
    assert_eq!(writers(engine, "news@example.com"), only(ours));
    assert_eq!(second_names(engine, "news@example.com"), names(&[]));
    // A name leads to its list as long as it has a door, whatever the list itself says.
    assert_eq!(door(engine, "news@example.com").unwrap(), news);
    for closed in ["news@example.net", "team@example.net", "again@example.com"] {
        assert_eq!(door(engine, closed), None, "{closed}");
    }
    assert_eq!(writers(engine, "news@example.net"), None);
    assert_eq!(door(engine, "cut@example.com").unwrap(), cut);
    assert_eq!(second_names(engine, "anna@example.com"), names(&[]));
    let anna = engine.account("anna@example.com").unwrap();
    assert_eq!(anna.settings.aliases, names(&[]));
    assert_eq!(anna.settings.access, AccountAccess::Full);
    assert_eq!(lab.gets("team").unwrap(), ["ben@example.com"]);
    assert_eq!(catch_all(engine, "example.com"), None);
    assert_eq!(catch_all(engine, "example.net"), None);
    assert_eq!(
        catch_all(engine, "example.org").unwrap(),
        "dora@example.org"
    );

    lab.work().await;
    assert_eq!(door(engine, "again@example.com").unwrap(), new);
    assert_eq!(everything(engine), right);
}

/// Another customer has the name now that was a second one of ours.
#[tokio::test]
#[ignore = "needs services"]
async fn an_older_server_gives_nobody_the_mail_of_the_next_owner() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna = lab.create("anna").await;
    let second = lab.domain("example.net").await;
    lab.main("example.net", Some("example.com")).await;
    lab.catch_all("example.com", Some(&anna)).await;
    let team = json!({"members": [anna], "internal_only": true});
    lab.list("team", team).await;
    lab.work().await;
    assert_eq!(
        second_names(engine, "anna@example.com"),
        ["anna@example.net"]
    );
    let backup = ServerThen::of(engine);
    let since = now(w).await;
    lab.send("DELETE", &format!("/domains/{second}"), Value::Null)
        .await;
    lab.work().await;
    let next = admin_of(w, w.customer(None).await).await;
    active(w, &next, "example.net").await;

    backup.comes_back(engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    let kind = told.about("example.net", "The name is in use again");
    assert_eq!(kind, NoteKind::Decide);
    assert_eq!(engine.has("example.net"), Some(false));
    assert_eq!(catch_all(engine, "example.net"), None);
    assert_eq!(second_names(engine, "anna@example.com"), names(&[]));
    assert_eq!(second_names(engine, "team@example.com"), names(&[]));
    assert_eq!(door(engine, "team@example.net"), None);
    // Those of the next owner are no longer our people.
    assert_eq!(writers(engine, "team@example.com"), only(&["example.com"]));
}

// The platform went back further ----------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_older_platform_takes_over_names_and_catch_all() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna = lab.create("anna").await;
    for name in ["example.org", "example.net", "example.biz", "example.info"] {
        lab.domain(name).await;
    }
    let carl = lab.mailbox("carl@example.org").await;
    let dora = lab.mailbox("dora@example.org").await;
    let emil = lab.mailbox("emil@example.info").await;
    lab.work().await;
    lab.main("example.net", Some("example.com")).await;
    lab.catch_all("example.com", Some(&anna)).await;
    lab.catch_all("example.org", Some(&carl)).await;
    lab.work().await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    // One ends, one begins, one has another mailbox, one is new.
    lab.main("example.net", None).await;
    lab.main("example.biz", Some("example.org")).await;
    lab.catch_all("example.com", None).await;
    lab.catch_all("example.org", Some(&dora)).await;
    lab.catch_all("example.info", Some(&emil)).await;
    // It has its own people now, one with a name that was mirrored.
    let nina = lab.mailbox("nina@example.net").await;
    lab.mailbox("anna@example.net").await;
    lab.w.provision().await;
    lab.catch_all("example.net", Some(&nina)).await;
    lab.work().await;
    let right = everything(engine);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    assert_eq!(everything(engine), right);
    told.about("example.net", "no longer a second name of example.com");
    told.about("example.biz", "a second name of example.org");
    told.about("example.com", "names that nobody has");
    told.about("example.org", "dora@example.org");
    told.about("example.info", "emil@example.info");
    lab.work().await;
    assert_eq!(everything(engine), right);
    assert!(
        !told.0.iter().any(|note| note.kind == NoteKind::Decide),
        "{told:#?}"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_older_platform_knows_again_who_is_in_a_list() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna = lab.create("anna").await;
    let ben = lab.create("ben").await;
    let off = lab.list("off", json!({"everyone": true})).await;
    let on = lab.list("on", json!({"members": [anna]})).await;
    lab.list("same", json!({"everyone": true, "internal_only": false}))
        .await;
    lab.work().await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    lab.change_list(&off, json!({"everyone": false, "members": [ben]}))
        .await;
    lab.change_list(&on, json!({"everyone": true})).await;
    lab.list("new", json!({"everyone": true})).await;
    lab.list("chosen", json!({"members": [anna, ben]})).await;
    lab.work().await;
    let right = everything(engine);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("off@example.com", "Taken over");
    told.about("new@example.com", "Every mailbox is a member");
    lab.work().await;
    assert_eq!(everything(engine), right);
    let all: String = lab
        .one(
            "SELECT string_agg(concat(local_part, ' ', everyone), ', ' ORDER BY local_part)
             FROM mail.mail_forwarders WHERE status = 'active' AND NOT automatic",
        )
        .await;
    assert_eq!(all, "chosen f, new t, off f, on t, same t");
}

/// Domains that only the server knows are given back by a person, with what they had.
#[tokio::test]
#[ignore = "needs services"]
async fn an_unknown_domain_comes_back_with_its_list_and_catch_all() {
    let mut lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    lab.create("anna").await;
    lab.work().await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;
    // One that is a second name, and one with a second name.
    for name in ["example.net", "example.org", "example.biz"] {
        lab.domain(name).await;
    }
    lab.main("example.net", Some("example.com")).await;
    lab.main("example.biz", Some("example.org")).await;
    let carl = lab.mailbox("carl@example.org").await;
    w.provision().await;
    let all = json!({"address": "all@example.org", "everyone": true});
    lab.send("POST", "/lists", all).await;
    lab.catch_all("example.org", Some(&carl)).await;
    lab.work().await;
    let right = everything(engine);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let went = Went::back(w, since);
    let told = went.finish(w).await;
    // Every session has ended.
    lab.boss = platform(w).await;
    told.about("example.net", "was a second name of example.com");
    let all = went.all(w);
    let adopted = all.adopt_domain("example.org", NODE, lab.customer).await;
    let told = Told(adopted.unwrap().notes);
    told.about("example.org", "example.biz");
    for name in ["example.net", "example.biz"] {
        all.adopt_domain(name, NODE, lab.customer).await.unwrap();
    }
    lab.work().await;
    assert_eq!(
        catch_all(engine, "example.org").unwrap(),
        "carl@example.org"
    );
    lab.main("example.net", Some("example.com")).await;
    lab.main("example.biz", Some("example.org")).await;
    lab.work().await;
    assert_eq!(everything(engine), right);
    // The platform had forgotten the list and its secret name. It has a new one on both sides.
    let sql = "SELECT hidden_name FROM mail.mail_forwarders WHERE local_part = 'all'";
    let name: Uuid = sqlx::query_scalar(sql).fetch_one(&w.root).await.unwrap();
    let there = engine.lookups.lock().unwrap().doors["all@example.org"];
    assert_eq!(there, HiddenName::new(name));
}

/// Whoever left a shared mailbox after the backup stays out, however both were then.
#[tokio::test]
#[ignore = "needs services"]
async fn an_older_platform_lets_nobody_in_again() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna = lab.create("anna").await;
    let ben = lab.create("ben").await;
    let away = lab.create("away").await;
    w.provision().await;
    let closed = lab.shared("closed", &[&anna, &ben]).await;
    w.provision().await;
    lab.suspend(&closed).await;
    lab.suspend(&away).await;
    w.provision().await;
    // Not on the server yet at the moment of the backup.
    let carl = lab.create("carl").await;
    let desk = lab.shared("desk", &[&anna, &carl]).await;
    let open = lab.shared("open", &[&anna, &away]).await;
    let backup = PlatformThen::of(w).await;
    let since = now(w).await;

    w.provision().await;
    lab.members(&format!("/mailboxes/{desk}"), &[&anna]).await;
    lab.members(&format!("/mailboxes/{open}"), &[&anna]).await;
    lab.members(&format!("/mailboxes/{closed}"), &[&anna]).await;
    lab.work().await;
    assert_eq!(lab.opens("desk"), ["anna"]);

    backup.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("desk@example.com", "carl no longer can");
    // The server does not have them, so a person has to look before it opens again.
    let kind = told.about("closed@example.com", "anna, ben");
    assert_eq!(kind, NoteKind::Check);
    let kind = told.about("open@example.com", "away");
    assert_eq!(kind, NoteKind::Check);
    lab.work().await;
    assert_eq!(lab.opens("desk"), ["anna"]);
    assert_eq!(lab.opens("open"), ["anna"]);
    assert_eq!(lab.opens("closed"), names(&[]));
    assert_eq!(lab.members_here(&desk).await, "anna");
    assert!(engine.account("carl@example.com").is_some());
}

// Customers who must stay erased ----------------------------------------------------------

/// With lists, a shared mailbox, a second domain, a catch-all and an import. Both went back,
/// so the platform and the mail server have it all again.
#[tokio::test]
#[ignore = "needs services"]
async fn an_erased_customer_leaves_nothing_of_all_this() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna: String = lab.one("SELECT id::text FROM mail.mailboxes").await;
    lab.domain("second-example.com").await;
    lab.main("second-example.com", Some("example.com")).await;
    lab.catch_all("example.com", Some(&anna)).await;
    lab.shared("desk", &[&anna]).await;
    lab.list(
        "team",
        json!({"everyone": true, "destinations": ["zorbax@example.org"]}),
    )
    .await;
    w.sql(
        "INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port,
             state, started_at)
         SELECT gen_random_uuid(), customer_id, id, 'imap', 'imap', 'mail.quillon.example', 993,
             'running', now() FROM mail.domains WHERE name = 'example.com';
         INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
             password_sealed, password_at, state)
         SELECT gen_random_uuid(), j.id, j.customer_id, m.id, 'zorbax', '\\x00', now(), 'running'
         FROM imports.jobs j, mail.mailboxes m WHERE m.local_part = 'anna';
         INSERT INTO trace.deliveries (day, id, mail_node_id, customer_id, holder_id, direction,
             sender, recipient, state, changed_at)
         SELECT current_date, uuidv7(), uuidv7(), customer_id, id, 'sent', 'anna@example.com',
             'somebody@example.org', 'delivered', now() FROM mail.mailboxes;
         INSERT INTO trace.last_sign_ins (mailbox_id, way, customer_id, at)
         SELECT id, 'imap', customer_id, now() FROM mail.mailboxes;
         INSERT INTO trace.unknown_recipients (day, domain_id, customer_id, address, count, last_at)
         SELECT current_date, id, customer_id, 'zorbax@example.com', 1, now()
         FROM mail.domains WHERE name = 'example.com'",
    )
    .await;
    lab.work().await;
    assert_eq!(
        second_names(engine, "team@example.com"),
        ["team@second-example.com"]
    );
    let platform_then = PlatformThen::of(w).await;
    let server_then = ServerThen::of(engine);
    let since = now(w).await;

    lab.main("second-example.com", None).await;
    lab.catch_all("example.com", None).await;
    lab.close().await;
    lab.ask_to_erase().await;
    let gone = recovery_gone::list(w).await;
    lab.is_erased().await;
    let nothing = Lookups::default();
    assert_eq!(*engine.lookups.lock().unwrap(), nothing);

    platform_then.comes_back(w).await;
    platform_was_restored(w).await;
    server_then.comes_back(engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).with(gone).finish(w).await;
    told.about(&lab.customer.to_string(), "had to be erased");
    let passwords: i64 = lab
        .one("SELECT count(*) FROM imports.mailboxes WHERE password_sealed IS NOT NULL")
        .await;
    assert_eq!(passwords, 0);
    // Nobody gets in or gets mail, before any worker looks.
    for name in ["anna", "desk"] {
        assert_eq!(lab.access(name), Some(AccountAccess::Refused), "{name}");
    }
    assert_eq!(lab.opens("desk"), names(&[]));
    assert_eq!(lab.gets("team"), None);
    // The domains have a time of their own. They wait for the addresses, however late those are.
    w.sql(
        "UPDATE mail.mailboxes SET purge_at = now();
         UPDATE mail.domains SET next_run_at = now() WHERE status = 'deleting'",
    )
    .await;
    w.provision_later().await;
    w.provision_later().await;
    assert_eq!(lab.access("anna"), None);
    assert!(engine.has("example.com").is_some());
    lab.a_week_later().await;
    w.sql("UPDATE mail.domains SET next_run_at = now() WHERE status = 'deleting'")
        .await;
    for _ in 0..3 {
        w.provision_later().await;
    }
    lab.is_erased().await;
    assert_eq!(*engine.lookups.lock().unwrap(), nothing);
    assert!(engine.domains.lock().unwrap().is_empty());
}

// The mail log ---------------------------------------------------------------------------

/// What the servers reported after the backup is gone with the database, and they do not
/// report it twice. Nobody may think that nothing happened.
#[tokio::test]
#[ignore = "needs services"]
async fn the_mail_log_says_what_it_lost() {
    let lab = Lab::new().await;
    let w = &lab.w;
    w.sql(
        "INSERT INTO trace.servers (mail_node_id, since, last_at)
         SELECT id, now() - interval '9 days', now() - interval '5 minutes'
         FROM infrastructure.mail_nodes WHERE name = 'node01'",
    )
    .await;
    let since = now(w).await;
    let gaps =
        "SELECT coalesce(string_agg(concat_ws(' ', round(extract(epoch FROM $1 - from_at) / 60),
                    to_at > $1), ', '), '') FROM trace.gaps";
    let gaps = async || -> String {
        let found = sqlx::query_scalar(gaps).bind(since);
        found.fetch_one(&w.root).await.unwrap()
    };

    // Only the mail server: the platform still has everything.
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("node01", "mail log");
    assert_eq!(gaps().await, "");

    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("mail log", "after the platform's last backup");
    assert_eq!(gaps().await, "5 t");
    let known: bool = lab
        .one(
            "SELECT last_at > now() - interval '1 minute' AND since < now() - interval '8 days'
              FROM trace.servers",
        )
        .await;
    assert!(known, "the next event makes no second gap");
}

// A domain on two servers ----------------------------------------------------------------

/// The domain with everything on node01, and a copy of it on node02 from before the last
/// changes. Returns the copy, and what is right.
async fn copied() -> (Lab, Arc<FakeEngine>, Went, String) {
    let (lab, target, went) = on_two().await;
    let w = &lab.w;
    let engine = &w.engine;
    let anna: String = lab
        .one("SELECT id::text FROM mail.mailboxes WHERE local_part = 'anna'")
        .await;
    let dora = lab.create("dora").await;
    w.provision().await;
    let desk = lab.shared("desk", &[&anna, &dora]).await;
    let team = json!({"members": [anna, dora], "internal_only": false});
    let team = lab.list("team", team).await;
    lab.catch_all("example.com", Some(&dora)).await;
    lab.work().await;
    ServerThen::of(engine).comes_back(&target);
    for account in target.accounts.lock().unwrap().values_mut() {
        account.id = format!("t-{}", account.id);
    }
    lab.members(&format!("/mailboxes/{desk}"), &[&anna]).await;
    lab.change_list(&team, json!({"members": [anna], "internal_only": true}))
        .await;
    lab.catch_all("example.com", None).await;
    lab.work().await;
    let right = everything(engine);
    (lab, target, went, right)
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_old_copy_opens_without_the_old_members() {
    let (lab, target, went, right) = copied().await;
    let w = &lab.w;
    // It had moved away from node02 before the changes, so the copy there is old.
    moving(&lab, "opened").await;
    w.sql(
        "UPDATE infrastructure.mail_moves SET source_node_id = target_node_id,
             target_node_id = source_node_id, opened_at = now() - interval '1 day'",
    )
    .await;
    platform_was_restored(w).await;
    went.finish(w).await;
    let all = went.all(w);
    all.settle("example.com", Place::On(TARGET)).await.unwrap();
    assert_eq!(
        target.members("desk@example.com").unwrap(),
        ["anna@example.com"]
    );
    assert_eq!(
        target.forwards("team@example.com").unwrap(),
        ["anna@example.com"]
    );
    assert_eq!(writers(&target, "team@example.com"), only(&["example.com"]));
    assert_eq!(catch_all(&target, "example.com"), None);
    lab.work().await;
    w.provision_on(TARGET, &target).await;
    assert_eq!(everything(&target), right);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_newer_copy_tells_the_platform_what_changed() {
    let (lab, target, went, right) = copied().await;
    let w = &lab.w;
    // The changes were made on node02, and the platform knows neither them nor the move.
    let (old, new) = (ServerThen::of(&target), ServerThen::of(&w.engine));
    new.comes_back(&target);
    old.comes_back(&w.engine);
    w.sql(
        "UPDATE mail.mail_forwarders SET internal_only = false WHERE kind = 'list';
         INSERT INTO mail.list_members (forwarder_id, mailbox_id, domain_id, customer_id)
         SELECT f.id, m.id, m.domain_id, m.customer_id FROM mail.mail_forwarders f, mail.mailboxes m
         WHERE f.kind = 'list' AND m.local_part = 'dora';
         INSERT INTO mail.mailbox_members (mailbox_id, member_id, domain_id, customer_id)
         SELECT g.id, m.id, m.domain_id, m.customer_id FROM mail.mailboxes g, mail.mailboxes m
         WHERE g.kind = 'shared' AND m.local_part = 'dora';
         UPDATE mail.domains SET catch_all_mailbox_id =
             (SELECT id FROM mail.mailboxes WHERE local_part = 'dora')",
    )
    .await;
    platform_was_restored(w).await;
    went.finish(w).await;
    let told = Told(
        went.all(w)
            .settle("example.com", Place::On(TARGET))
            .await
            .unwrap(),
    );
    told.about("desk@example.com", "dora no longer can");
    told.about("team@example.com", "Taken over");
    told.about("example.com", "names that nobody has");
    lab.work().await;
    w.provision_on(TARGET, &target).await;
    assert_eq!(everything(&target), right);
}

/// Nobody has decided yet when the server with the copy goes back.
#[tokio::test]
#[ignore = "needs services"]
async fn a_held_copy_is_corrected_as_well() {
    let (lab, target, went, _) = copied().await;
    let w = &lab.w;
    // The copy was made after that.
    let since: OffsetDateTime = lab.one("SELECT max(created_at) FROM mail.mailboxes").await;
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    node_reports(w, TARGET, Some(since)).await;
    let told = went.finish(w).await;
    assert_eq!(told.about("example.com", "settle"), NoteKind::Decide);
    assert_eq!(
        target.members("desk@example.com").unwrap(),
        ["anna@example.com"]
    );
    assert_eq!(
        target.forwards("team@example.com").unwrap(),
        ["anna@example.com"]
    );
    assert_eq!(writers(&target, "team@example.com"), only(&["example.com"]));
    assert_eq!(catch_all(&target, "example.com"), None);
}
