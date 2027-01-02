//! Another address for a mailbox, and addresses that are given away. Nobody may ever get
//! somebody else's mail, wherever the worker dies.

use std::sync::atomic::AtomicUsize;

use resellermail_mail_engine::{AccountAccess, MailError, closed_name};
use resellermail_mailboxes::Lane;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of, platform, world},
    mailboxes::{call, create, dies_and_is_replaced, forward, publish, ready},
    moves::Dying,
    world::{Home, PASSWORD, Reply, User, World},
};

const ANNA: &str = "anna@example.com";
const BERG: &str = "anna.berg@example.com";
const OTHER_PASSWORD: &str = "harbor-copper-meadow-19";

pub struct Office {
    pub w: World,
    pub customer: Uuid,
    pub token: String,
    pub domain: String,
    pub anna: String,
}

pub async fn office() -> Office {
    let (w, customer, token, domain) = ready().await;
    let anna = id_of(create(&w, &token, ANNA).await.expect(202).data());
    w.provision().await;
    Office {
        w,
        customer,
        token,
        domain,
        anna,
    }
}

impl Office {
    pub async fn post(&self, id: &str, action: &str, body: Value) -> Reply {
        let path = format!("/mailboxes/{id}/{action}");
        call(&self.w, &self.token, "POST", &path, body).await
    }
    pub async fn rename(&self, id: &str, address: &str) -> Reply {
        self.post(id, "address", json!({"address": address})).await
    }
    pub async fn delete(&self, id: &str, query: &str) -> Reply {
        let path = format!("/mailboxes/{id}{query}");
        call(&self.w, &self.token, "DELETE", &path, Value::Null).await
    }
    pub async fn release(&self, id: &str) -> Reply {
        self.delete(id, "?release_address=true").await
    }
    pub async fn set_aliases(&self, id: &str, aliases: &[&str]) -> Reply {
        let path = format!("/mailboxes/{id}/aliases");
        let body = json!({"aliases": aliases});
        call(&self.w, &self.token, "PUT", &path, body).await
    }
    pub async fn show(&self, id: &str) -> Value {
        let path = format!("/mailboxes/{id}");
        let reply = call(&self.w, &self.token, "GET", &path, Value::Null).await;
        reply.expect(200).data().clone()
    }
    /// What the mail server calls it once its address is given away.
    pub fn closed(id: &str) -> String {
        format!("{}@example.com", closed_name(id.parse().unwrap()))
    }
    pub async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
    /// As if the worker were due at once, without its lease.
    pub async fn due(&self) {
        self.w
            .sql(
                "UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL;
                 UPDATE mail.handovers SET next_run_at = now(), leased_until = NULL",
            )
            .await;
    }

    /// Every name that an account has on the mail server is reserved for its mailbox here, or
    /// it is the closed name of that mailbox and opens nothing.
    pub async fn nobody_has_the_mail_of_others(&self) {
        assert_eq!(self.names_of_others().await, []);
    }

    /// Names that an account has on the mail server, but not here, with the mark of the account.
    pub async fn names_of_others(&self) -> Vec<(String, Uuid)> {
        let mut found = Vec::new();
        let reserved: Vec<(String, Uuid)> = sqlx::query_as(
            "SELECT a.local_part || '@' || d.name, a.mailbox_id FROM mail.addresses a
             JOIN mail.domains d ON d.id = a.domain_id WHERE a.mailbox_id IS NOT NULL",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        let accounts = self.w.engine.accounts.lock().unwrap().clone();
        for (address, account) in accounts {
            let mark = account.mark.expect("a mark");
            if address == Self::closed(&mark.to_string()) {
                assert_eq!(account.settings.access, AccountAccess::Refused);
                assert!(account.settings.aliases.is_empty());
                continue;
            }
            let aliases = account.settings.aliases.iter();
            let mut names: Vec<String> = aliases.map(|a| format!("{a}@example.com")).collect();
            names.push(address);
            for name in names {
                if !reserved.contains(&(name.clone(), mark)) {
                    found.push((name, mark));
                }
            }
        }
        found
    }

    /// Runs the worker until it dies after so many polls. `false`: it came to its end.
    pub async fn dies_after(&self, polls: usize) -> bool {
        let worker = self.w.mailbox_worker();
        self.dies(polls, async {
            while worker.run_once(Lane::Urgent).await.unwrap() {}
            while worker.run_once(Lane::Mailboxes).await.unwrap() {}
            while worker.run_once(Lane::OldMail).await.unwrap() {}
            while worker.run_once(Lane::Mailboxes).await.unwrap() {}
        })
        .await
    }

    /// The same with the work for domains, before and after.
    pub async fn all_dies_after(&self, polls: usize) -> bool {
        let domains = self.w.worker();
        let worker = self.w.mailbox_worker();
        self.dies(polls, async {
            domains.rules_once().await.unwrap();
            for _ in 0..2 {
                while domains.run_once().await.unwrap() {}
                while worker.run_once(Lane::Urgent).await.unwrap() {}
                while worker.run_once(Lane::Mailboxes).await.unwrap() {}
            }
        })
        .await
    }

    async fn dies(&self, polls: usize, work: impl Future<Output = ()>) -> bool {
        let polls = AtomicUsize::new(polls);
        let ended = Dying {
            work: Box::pin(work),
            polls: &polls,
        }
        .await;
        !ended
    }
}

// Another address -------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_gets_another_address_and_keeps_the_old_one() {
    let o = office().await;
    let w = &o.w;
    let ben = create(w, &o.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    let body = json!({"address": "support@example.com", "kind": "shared", "members": [o.anna]});
    let support = call(w, &o.token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let support = id_of(support.data());
    let body = json!({"address": "all@example.com", "everyone": true});
    call(w, &o.token, "POST", "/lists", body).await.expect(202);
    let path = format!("/domains/{}/catch-all", o.domain);
    call(w, &o.token, "PUT", &path, json!({"mailbox": o.anna}))
        .await
        .expect(200);
    w.provision().await;
    let before = w.engine.account(ANNA).unwrap();

    let renamed = o.rename(&o.anna, "Anna.Berg@Example.com").await.expect(202);
    assert_eq!(renamed.data()["address"], BERG);
    assert_eq!(renamed.data()["aliases"], json!([ANNA]));
    assert_eq!(renamed.data()["pending"], true);
    assert_eq!(renamed.data()["address_released"], false);
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.provision().await;

    let after = w.engine.account(BERG).unwrap();
    assert_eq!((after.id, after.password), (before.id, before.password));
    assert_eq!(after.settings.aliases, ["anna"]);
    assert_eq!(after.settings.access, AccountAccess::Full);
    assert!(w.engine.account(ANNA).is_none());
    let members = Some(vec![BERG.to_owned()]);
    assert_eq!(w.engine.members("support@example.com"), members);
    let everyone = Some(vec![BERG.to_owned(), "ben@example.com".into()]);
    assert_eq!(w.engine.forwards("all@example.com"), everyone);
    let catch_all = w.engine.domains.lock().unwrap()["example.com"]
        .catch_all
        .clone();
    assert_eq!(catch_all.as_deref(), Some(BERG));
    assert_eq!(o.show(&o.anna).await["pending"], false);
    o.nobody_has_the_mail_of_others().await;

    // One entry with both addresses, and the old one is not free.
    let entries: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM audit.audit_logs WHERE action = 'mailbox.renamed'")
            .fetch_all(&w.root)
            .await
            .unwrap();
    let both = json!({"address": BERG, "from": {"address": ANNA}, "to": {"address": BERG}});
    assert_eq!(entries, [both]);
    create(w, &o.token, ANNA).await.expect(409);
    forward(w, &o.token, ANNA, &["x@example.org"])
        .await
        .expect(409);
    o.rename(&ben, ANNA).await.expect(409);

    // The same address: nothing happens. Back again: they change places.
    o.rename(&o.anna, BERG).await.expect(202);
    assert_eq!(o.count("SELECT count(*) FROM mail.former_names").await, 1);
    let back = o.rename(&o.anna, ANNA).await.expect(202);
    assert_eq!(back.data()["address"], ANNA);
    assert_eq!(back.data()["aliases"], json!([BERG]));
    w.provision().await;
    assert_eq!(
        w.engine.account(ANNA).unwrap().settings.aliases,
        ["anna.berg"]
    );

    // A shared mailbox as well.
    o.rename(&support, "help@example.com").await.expect(202);
    w.provision().await;
    assert_eq!(
        w.engine.members("help@example.com"),
        Some(vec![ANNA.to_owned()])
    );
    // Three in 30 days.
    o.rename(&o.anna, "anna3@example.com").await.expect(202);
    o.rename(&o.anna, "anna4@example.com")
        .await
        .expect_error(409, "CONFLICT");
    w.sql("UPDATE mail.former_names SET until = until - interval '31 days'")
        .await;
    o.rename(&o.anna, "anna4@example.com").await.expect(202);
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_address_is_refused_for_good_reasons() {
    let o = office().await;
    let w = &o.w;
    let ben = create(w, &o.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    // Its account could be there without anybody knowing its ID.
    o.rename(&ben, "ben2@example.com")
        .await
        .expect_error(409, "CONFLICT");
    w.provision().await;
    let other = active(w, &o.token, "example.net").await;
    publish(w, &o.token, &other).await;
    for wrong in [
        "anna",
        "anna2@example.net",
        "a b@example.com",
        "resellermail-closed-1@example.com",
        "resellermail-id-1@example.com",
        "resellermail-list-1@example.com",
    ] {
        let reply = o.rename(&o.anna, wrong).await;
        reply.expect_error(422, "VALIDATION_FAILED");
    }
    o.rename(&o.anna, "ben@example.com").await.expect(409);

    // Strangers do not learn that it exists.
    let body = json!({"address": BERG});
    let path = format!("/mailboxes/{}/address", o.anna);
    let stranger = w.customer(None).await;
    let stranger = admin_of(w, stranger).await;
    let reply = call(w, &stranger, "POST", &path, body.clone()).await;
    reply.expect_error(404, "NOT_FOUND");
    let query = format!("/mailboxes/{}?release_address=true", o.anna);
    let reply = call(w, &stranger, "DELETE", &query, Value::Null).await;
    reply.expect_error(404, "NOT_FOUND");
    let restore = format!("/mailboxes/{}/restore", o.anna);
    let reply = call(w, &stranger, "POST", &restore, body.clone()).await;
    reply.expect_error(404, "NOT_FOUND");
    let master = w.reseller(None).await;
    let reseller = w.reseller(Some(master)).await;
    let user = w.user(Home::Reseller(reseller), "RESELLER_ADMIN").await;
    let user = w.sign_in(&user).await;
    let reply = call(w, &user, "POST", &path, body).await;
    assert!(
        [403, 404].contains(&reply.status.as_u16()),
        "{}",
        reply.body
    );

    // From the plan of a move until the domain is open again. Whoever deletes keeps the address.
    let mine = o.customer;
    for (status, opened) in [("planned", false), ("copying", false), ("opened", true)] {
        w.sql("DELETE FROM infrastructure.mail_moves; DELETE FROM infrastructure.mail_nodes WHERE name = 'node02'")
            .await;
        w.sql_with(format!(
            "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
             SELECT uuidv7(), 'node02', 'node02.example.net', status FROM infrastructure.mail_nodes;
             INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
                 target_node_id, status, close_at, opened_at, clean_at)
             SELECT uuidv7(), d.id, d.customer_id, d.mail_node_id, n.id, '{status}', now(),
                    CASE WHEN {opened} THEN now() END, CASE WHEN {opened} THEN now() END
             FROM mail.domains d, infrastructure.mail_nodes n
             WHERE d.name = 'example.com' AND n.name = 'node02' AND d.customer_id = '{mine}'"
        ))
        .await;
        if opened {
            o.rename(&o.anna, BERG).await.expect(202);
        } else {
            o.rename(&o.anna, BERG).await.expect_error(409, "CONFLICT");
            o.release(&o.anna).await.expect_error(409, "CONFLICT");
        }
    }
    o.delete(&ben, "").await.expect(202);
    o.rename(&ben, "ben2@example.com")
        .await
        .expect_error(409, "CONFLICT");
}

/// In a plan with a number of aliases. One that has none can keep its old address.
#[tokio::test]
#[ignore = "needs services"]
async fn the_old_address_needs_room() {
    let o = office().await;
    for n in 0..100_u32 {
        o.w.sql_with(format!(
            "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, alias)
             SELECT domain_id, customer_id, 'a{n}', id, true FROM mail.mailboxes"
        ))
        .await;
    }
    o.rename(&o.anna, BERG)
        .await
        .expect_error(409, "LIMIT_REACHED");
    // One of its own takes no room.
    o.rename(&o.anna, "a7@example.com").await.expect(202);
    assert_eq!(o.show(&o.anna).await["address"], "a7@example.com");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_domain_follows_a_new_address() {
    let (w, _, token) = world().await;
    let main = active(&w, &token, "example.com").await;
    publish(&w, &token, &main).await;
    let second = active(&w, &token, "example.net").await;
    let anna = id_of(create(&w, &token, ANNA).await.expect(202).data());
    w.provision().await;
    let path = format!("/domains/{second}/main");
    call(&w, &token, "PUT", &path, json!({"main": main}))
        .await
        .expect(200);
    w.provision().await;
    let mirrored = |address: &str| {
        let account = w.engine.account(address).unwrap();
        let names = account.settings.mirrored.into_iter();
        let mut names: Vec<String> = names.map(|name| name.local_part).collect();
        names.sort();
        names
    };
    assert_eq!(mirrored(ANNA), ["anna"]);
    let path = format!("/mailboxes/{anna}/address");
    call(&w, &token, "POST", &path, json!({"address": BERG}))
        .await
        .expect(202);
    w.provision().await;
    assert_eq!(mirrored(BERG), ["anna", "anna.berg"]);
    // Given away in both.
    let path = format!("/mailboxes/{anna}?release_address=true");
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(202);
    w.provision_and_rest().await;
    assert!(mirrored(&Office::closed(&anna)).is_empty());
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mail.addresses WHERE mailbox_id IS NOT NULL")
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(left, 0);
}

// Given away ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn the_address_of_a_deleted_mailbox_goes_to_somebody_else() {
    let o = office().await;
    let w = &o.w;
    let anna = &o.anna;
    let uuid: Uuid = anna.parse().unwrap();
    o.set_aliases(anna, &["info", "sales"]).await.expect(200);
    w.provision().await;
    let account = w.engine.account(ANNA).unwrap().id;
    let gone = o.release(anna).await.expect(202);
    assert_eq!(gone.data()["status"], "deleting");
    assert_eq!(gone.data()["access"], "refused");
    assert_eq!(gone.data()["address_releasing"], true);
    // Not before the mail server says so.
    create(w, &o.token, ANNA).await.expect(409);
    w.provision_and_rest().await;
    let shown = o.show(anna).await;
    assert_eq!(shown["address"], ANNA);
    assert_eq!(shown["address_released"], true);
    assert_eq!(shown["address_releasing"], false);
    assert_eq!(shown["aliases"], json!([]));
    assert!(w.audited("mailbox.address_released", uuid).await);
    assert_eq!(w.engine.account(&Office::closed(anna)).unwrap().id, account);
    o.nobody_has_the_mail_of_others().await;
    // Again: nothing happens. It is closed for everything else.
    o.release(anna).await.expect(202);
    o.rename(anna, BERG).await.expect(409);

    // The address and an alias have new holders.
    let body = json!({"address": ANNA, "password": OTHER_PASSWORD});
    let new = call(w, &o.token, "POST", "/mailboxes", body).await;
    let new = id_of(new.expect(202).data());
    forward(w, &o.token, "info@example.com", &["x@example.org"])
        .await
        .expect(202);
    w.provision_later().await;
    let holder = w.engine.account(ANNA).unwrap();
    assert_ne!(holder.id, account);
    assert_eq!(holder.mark, new.parse().ok());
    o.nobody_has_the_mail_of_others().await;
    let domain: (i32,) = sqlx::query_as("SELECT unknown_mailboxes FROM mail.domains")
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(domain.0, 0, "the closed one is known");

    // The deletion is taken back.
    let empty = json!({});
    for body in [Value::Null, empty, json!({"address": ANNA})] {
        let reply = o.post(anna, "restore", body).await;
        reply.expect_error(409, "ADDRESS_TAKEN");
    }
    o.post(anna, "restore", json!({"address": "anna@example.net"}))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let back = o.post(anna, "restore", json!({"address": BERG})).await;
    let back = back.expect(200);
    assert_eq!(back.data()["address"], BERG);
    // The alias that nobody has taken comes along.
    assert_eq!(back.data()["aliases"], json!(["sales@example.com"]));
    assert_eq!(back.data()["address_released"], false);
    w.provision().await;
    let opened = w.engine.account(BERG).unwrap();
    assert_eq!(opened.id, account);
    assert_eq!(opened.settings.access, AccountAccess::Full);
    assert_eq!(w.engine.account(ANNA).unwrap().mark, new.parse().ok());
    o.nobody_has_the_mail_of_others().await;

    // Destroyed under its closed name; the new holder of its old name stays.
    o.release(anna).await.expect(202);
    w.provision_and_rest().await;
    o.delete(anna, "?permanent=true").await.expect(202);
    w.provision().await;
    assert!(w.engine.account(&Office::closed(anna)).is_none());
    assert!(w.engine.account(ANNA).is_some());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_release_is_taken_back_with_everything() {
    let o = office().await;
    let w = &o.w;
    o.set_aliases(&o.anna, &["info"]).await.expect(200);
    w.provision().await;
    // Before the mail server has done anything: nothing was free.
    o.release(&o.anna).await.expect(202);
    o.post(&o.anna, "restore", json!({"address": BERG}))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    o.post(&o.anna, "restore", Value::Null).await.expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    // Also after it.
    o.delete(&o.anna, "").await.expect(202);
    w.provision().await;
    let left = "SELECT round(extract(epoch FROM purge_at - now()))::int8 FROM mail.mailboxes";
    w.sql("UPDATE mail.mailboxes SET purge_at = now() + interval '1 hour'")
        .await;
    // Of one that was deleted before. Its 30 days do not begin again.
    o.release(&o.anna).await.expect(202);
    assert!(o.count(left).await <= 3600);
    w.provision_and_rest().await;
    assert_eq!(o.show(&o.anna).await["address_released"], true);
    let back = o.post(&o.anna, "restore", json!({})).await.expect(200);
    assert_eq!(back.data()["address"], ANNA);
    assert_eq!(back.data()["aliases"], json!(["info@example.com"]));
    w.provision().await;
    let account = w.engine.account(ANNA).unwrap();
    assert_eq!(account.settings.access, AccountAccess::Full);
    assert_eq!(account.settings.aliases, ["info"]);
    o.nobody_has_the_mail_of_others().await;
}

/// Whoever has the address when the queue tries again gets the mail.
#[tokio::test]
#[ignore = "needs services"]
async fn an_address_is_not_free_while_mail_waits_for_it() {
    let o = office().await;
    let w = &o.w;
    o.set_aliases(&o.anna, &["info"]).await.expect(200);
    w.provision().await;
    let queue = [
        (1, "info@example.com"),
        (2, "joanna@example.com"),
        (3, "anna@example.com.au"),
    ];
    *w.engine.waiting_to.lock().unwrap() = queue.map(|(id, to)| (id, to.to_owned())).into();
    // What it has sent would come back to the address.
    w.engine.waiting.lock().unwrap().insert(9, ANNA.into());
    o.release(&o.anna).await.expect(202);
    w.provision().await;
    assert!(w.engine.waiting.lock().unwrap().is_empty());
    let shown = o.show(&o.anna).await;
    assert_eq!(shown["address_releasing"], true);
    // Closed on the server meanwhile, so the waiting mail goes back.
    assert!(w.engine.account(&Office::closed(&o.anna)).is_some());
    create(w, &o.token, ANNA).await.expect(409);
    let soon =
        "SELECT count(*) FROM mail.mailboxes WHERE next_run_at <= now() + interval '1 minute'";
    assert_eq!(o.count(soon).await, 1);
    // Also after the name has rested.
    w.names_have_rested().await;
    w.provision().await;
    create(w, &o.token, ANNA).await.expect(409);
    assert_eq!(o.count(soon).await, 1);
    w.engine.waiting_to.lock().unwrap().remove(&1);
    o.due().await;
    w.provision().await;
    // The queue also finds longer addresses, and a message can be for both. So what waited when
    // the name had rested has to go, whoever it is for.
    create(w, &o.token, ANNA).await.expect(409);
    // What came later cannot be for a name that the server refuses. Joanna gets mail all day.
    {
        let mut queue = w.engine.waiting_to.lock().unwrap();
        queue.clear();
        queue.insert(4, "joanna@example.com".into());
    }
    o.due().await;
    w.provision().await;
    assert_eq!(o.show(&o.anna).await["address_released"], true);
    create(w, &o.token, ANNA).await.expect(202);
}

/// The queue says which messages have such an address, not which of its people still wait.
#[tokio::test]
#[ignore = "needs services"]
async fn a_message_to_two_similar_addresses_still_waits() {
    let o = office().await;
    let w = &o.w;
    let both = "joanna@example.com anna@example.com";
    w.engine.waiting_to.lock().unwrap().insert(1, both.into());
    o.release(&o.anna).await.expect(202);
    w.provision_and_rest().await;
    let shown = o.show(&o.anna).await;
    assert_eq!(
        shown["address_releasing"], true,
        "mail for anna@ still waits"
    );
    create(w, &o.token, ANNA).await.expect(409);

    // A restore can bring back a queue that nobody has looked at.
    w.sql(FINISHED_RESTORE).await;
    let another = (2, ANNA.to_owned());
    *w.engine.waiting_to.lock().unwrap() = [another].into();
    w.provision_and_rest().await;
    create(w, &o.token, ANNA).await.expect(409);
    w.engine.waiting_to.lock().unwrap().clear();
    o.due().await;
    w.provision().await;
    create(w, &o.token, ANNA).await.expect(202);
}

const FINISHED_RESTORE: &str =
    "INSERT INTO infrastructure.recoveries (servers) VALUES ('[{\"server\": \"platform\"}]');
     UPDATE infrastructure.recoveries SET finished_at = now() WHERE finished_at IS NULL";

// One name of a mailbox that goes on ------------------------------------------------------

/// The old address stays as an alias. Whoever takes that away gives an address away on which
/// this person got mail.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_address_rests_when_it_is_taken_away() {
    let o = office().await;
    let w = &o.w;
    let ben = id_of(
        create(w, &o.token, "ben@example.com")
            .await
            .expect(202)
            .data(),
    );
    o.rename(&o.anna, BERG).await.expect(202);
    w.provision().await;
    let free = async || {
        let first = create(w, &o.token, ANNA).await.status;
        let alias = o.set_aliases(&ben, &["anna"]).await.status;
        let list = forward(w, &o.token, ANNA, &["x@example.org"]).await.status;
        [first, alias, list].map(|status| status != 409)
    };
    let nobody = [false; 3];
    o.set_aliases(&o.anna, &[]).await.expect(200);
    assert_eq!(o.show(&o.anna).await["aliases"], json!([]));
    assert_eq!(free().await, nobody);
    w.provision().await;
    assert!(w.engine.account(BERG).unwrap().settings.aliases.is_empty());
    assert_eq!(free().await, nobody);

    // The same mailbox can have it back at any time, and then nothing rests.
    o.set_aliases(&o.anna, &["anna"]).await.expect(200);
    w.provision_and_rest().await;
    assert_eq!(w.engine.account(BERG).unwrap().settings.aliases, ["anna"]);
    assert_eq!(free().await, nobody);

    // Mail waits for it, and it can be for more people.
    o.set_aliases(&o.anna, &[]).await.expect(200);
    let both = "joanna@example.com anna@example.com";
    w.engine.waiting_to.lock().unwrap().insert(1, both.into());
    w.provision().await;
    for _ in 1..15 {
        o.passes("1 minute").await;
    }
    assert_eq!(free().await, nobody);
    for _ in 0..3 {
        o.passes("1 minute").await;
        assert_eq!(free().await, nobody);
    }
    w.engine.waiting_to.lock().unwrap().clear();
    w.engine
        .waiting_to
        .lock()
        .unwrap()
        .insert(2, "joanna@example.com".into());
    let before: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&w.root)
        .await
        .unwrap();
    o.passes("1 minute").await;
    create(w, &o.token, ANNA).await.expect(202);
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;
    // The mail server could still have reported something of before.
    let holder: Uuid =
        sqlx::query_scalar("SELECT mail.holder_before(id, 'anna', $1) FROM mail.domains")
            .bind(before)
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(holder.to_string(), o.anna);
}

/// An alias that was never anybody's address goes from one colleague to another every day.
#[tokio::test]
#[ignore = "needs services"]
async fn an_ordinary_alias_is_free_at_once() {
    let o = office().await;
    let w = &o.w;
    let ben = id_of(
        create(w, &o.token, "ben@example.com")
            .await
            .expect(202)
            .data(),
    );
    o.set_aliases(&o.anna, &["sales"]).await.expect(200);
    w.provision().await;
    o.set_aliases(&o.anna, &[]).await.expect(200);
    o.set_aliases(&ben, &["sales"]).await.expect(200);
    w.provision().await;
    // What is reported late still counts for the one who had it.
    let holder: Uuid = sqlx::query_scalar(
        "SELECT mail.holder_before(id, 'sales', now() - interval '1 minute') FROM mail.domains",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(holder.to_string(), o.anna);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_name_that_signs_in_to_a_portal_cannot_be_taken_away() {
    let o = office().await;
    let w = &o.w;
    o.rename(&o.anna, BERG).await.expect(202);
    o.set_aliases(&o.anna, &["anna", "sales"]).await.expect(200);
    w.provision().await;
    for name in ["anna", "sales"] {
        let user = Uuid::now_v7();
        let made = "INSERT INTO identity.users (id, tenant_kind, email, display_name, status)
                    VALUES ($1, 'platform', $2, 'Somebody', 'invited')";
        sqlx::query(made)
            .bind(user)
            .bind(format!("{name}@example.com"))
            .execute(&w.root)
            .await
            .unwrap();
        o.set_aliases(&o.anna, &[])
            .await
            .expect_error(409, "CONFLICT");
        assert_eq!(
            o.show(&o.anna).await["aliases"],
            json!(["anna@example.com", "sales@example.com"])
        );
        // Another one can go.
        let left: Vec<&str> = [name].into();
        o.set_aliases(&o.anna, &left).await.expect(200);
        w.sql("UPDATE identity.users SET status = 'blocked' WHERE email LIKE '%@example.com'")
            .await;
        o.set_aliases(&o.anna, &["anna", "sales"]).await.expect(200);
    }
}

/// Whatever becomes of the mailbox meanwhile, the name rests to its end and is free then.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_address_rests_also_when_the_mailbox_goes() {
    for (way, worked_before) in [
        ("?permanent=true", true),
        ("?permanent=true", false),
        ("?release_address=true", true),
    ] {
        let o = office().await;
        let w = &o.w;
        o.rename(&o.anna, BERG).await.expect(202);
        w.provision().await;
        o.set_aliases(&o.anna, &[]).await.expect(200);
        if worked_before {
            w.provision().await;
        }
        o.delete(&o.anna, way).await.expect(202);
        w.provision().await;
        for _ in 0..3 {
            o.passes("2 minutes").await;
        }
        for name in [ANNA, BERG] {
            o.is_taken(name).await;
        }
        // Nor does a restore free it.
        w.sql(FINISHED_RESTORE).await;
        o.passes("2 minutes").await;
        for _ in 0..14 {
            o.is_taken(ANNA).await;
            o.is_taken(BERG).await;
            o.passes("1 minute").await;
        }
        o.passes("2 minutes").await;
        for name in [ANNA, BERG] {
            create(w, &o.token, name).await.expect(202);
        }
        w.provision().await;
        o.nobody_has_the_mail_of_others().await;
    }
}

/// The automatic postmaster@ leads to another mailbox.
#[tokio::test]
#[ignore = "needs services"]
async fn no_contact_address_is_made_from_a_name_that_rests() {
    let o = office().await;
    let w = &o.w;
    let contacts = async || {
        while resellermail_mailboxes::provide_contacts(w.auth.db())
            .await
            .unwrap()
        {}
        o.count("SELECT count(*) FROM mail.addresses WHERE local_part = 'postmaster'")
            .await
    };
    o.rename(&o.anna, "postmaster@example.com")
        .await
        .expect(202);
    o.rename(&o.anna, BERG).await.expect(202);
    w.provision().await;
    o.set_aliases(&o.anna, &[]).await.expect(200);
    w.provision().await;
    assert_eq!(contacts().await, 0);
    w.provision_and_rest().await;
    assert_eq!(contacts().await, 1);
}

// How long a name rests --------------------------------------------------------------------

impl Office {
    /// As if so much time had passed since the last visit of the worker. The clock of the
    /// database stays, so the times go back instead.
    async fn passes(&self, time: &str) {
        self.w
            .sql_with(format!(
                "UPDATE mail.mailboxes SET rest_seen_at = rest_seen_at - interval '{time}',
                     refused_since = refused_since - interval '{time}';
                 UPDATE mail.resting_names SET rest_seen_at = rest_seen_at - interval '{time}'"
            ))
            .await;
        self.due().await;
        self.w.provision().await;
    }
    async fn rested_minutes(&self) -> i64 {
        self.count("SELECT round(extract(epoch FROM max(rested)) / 60)::int8 FROM mail.mailboxes")
            .await
    }
    async fn status(&self, id: &str) -> String {
        sqlx::query_scalar("SELECT status FROM mail.mailboxes WHERE id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
    async fn is_taken(&self, address: &str) {
        create(&self.w, &self.token, address).await.expect(409);
    }
}

/// Whoever began to hand in mail before the address was given away can end that minutes later, and
/// the mail server decides only then who gets it.
#[tokio::test]
#[ignore = "needs services"]
async fn an_address_that_is_given_away_rests_first() {
    let o = office().await;
    let w = &o.w;
    o.set_aliases(&o.anna, &["info"]).await.expect(200);
    w.provision().await;
    o.release(&o.anna).await.expect(202);
    w.provision().await;
    // Closed at once, but free for nobody.
    assert!(w.engine.account(&Office::closed(&o.anna)).is_some());
    for name in [ANNA, "info@example.com"] {
        o.is_taken(name).await;
    }
    for minute in 1..15 {
        o.passes("1 minute").await;
        assert_eq!(o.rested_minutes().await, minute);
        assert_eq!(o.show(&o.anna).await["address_releasing"], true, "{minute}");
    }
    o.is_taken(ANNA).await;
    o.passes("1 minute").await;
    assert_eq!(o.show(&o.anna).await["address_released"], true);
    create(w, &o.token, ANNA).await.expect(202);
    create(w, &o.token, "info@example.com").await.expect(202);
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;
}

/// The end of one deletion changes no list, so it does not begin the rest of the others again.
#[tokio::test]
#[ignore = "needs services"]
async fn mailboxes_that_are_deleted_together_do_not_hold_up_each_other() {
    let o = office().await;
    let w = &o.w;
    let mut ids = vec![o.anna.clone()];
    for name in ["ben", "cara"] {
        let made = create(w, &o.token, &format!("{name}@example.com")).await;
        ids.push(id_of(made.expect(202).data()));
    }
    for list in [
        json!({"address": "all@example.com", "everyone": true}),
        json!({"address": "team@example.com", "members": ids}),
    ] {
        let made = call(w, &o.token, "POST", "/lists", list).await;
        made.expect(202);
    }
    w.provision().await;
    for id in &ids {
        o.delete(id, "?permanent=true").await.expect(202);
    }
    w.provision().await;
    // Until the lists were written without them, no rest begins.
    o.passes("1 minute").await;
    assert_eq!(o.rested_minutes().await, 0);
    let lists = "SELECT sum(revision)::int8 FROM mail.mail_forwarders WHERE kind = 'list'";
    let before = o.count(lists).await;
    w.sql("UPDATE mail.mailboxes SET rested = '14 minutes' WHERE local_part = 'ben'")
        .await;
    o.passes("1 minute").await;
    assert_eq!(o.status(&ids[1]).await, "deleted");
    assert_eq!(o.count(lists).await, before);
    assert_eq!(o.rested_minutes().await, 15);
    let others = "SELECT round(min(extract(epoch FROM rested)) / 60)::int8 FROM mail.mailboxes
                  WHERE status = 'purging'";
    assert_eq!(o.count(others).await, 1);
    assert_eq!(o.count("SELECT count(*) FROM mail.list_members").await, 2);
}

/// Neither a clock that jumps ahead nor a worker that was away ends the rest.
#[tokio::test]
#[ignore = "needs services"]
async fn a_jump_of_the_clock_does_not_shorten_the_rest() {
    let o = office().await;
    let w = &o.w;
    o.release(&o.anna).await.expect(202);
    w.provision().await;
    // Nobody notices a jump of less than a day.
    for (jump, minutes) in [("5 hours", 2), ("18 hours", 4)] {
        o.passes(jump).await;
        assert_eq!(o.rested_minutes().await, minutes, "{jump}");
        o.is_taken(ANNA).await;
    }
    // One of days is noticed, and then the time since the closing says nothing.
    w.clock_moves("10 days").await;
    for _ in 0..2 {
        o.passes("5 days").await;
        o.is_taken(ANNA).await;
        assert!(!w.look_at_clock().await);
    }
    assert_eq!(o.show(&o.anna).await["address_releasing"], true);
    // Back again: no time is lost, and none is won.
    let before = o.rested_minutes().await;
    o.passes("-1 hour").await;
    assert_eq!(o.rested_minutes().await, before);
    o.is_taken(ANNA).await;
    while o.rested_minutes().await < 15 {
        o.passes("1 minute").await;
    }
    assert_eq!(o.show(&o.anna).await["address_released"], true);
}

#[tokio::test]
#[ignore = "needs services"]
async fn whatever_opens_a_mailbox_begins_the_rest_again() {
    let o = office().await;
    let w = &o.w;
    let nearly =
        "UPDATE mail.mailboxes SET rested = interval '14 minutes' WHERE rest_seen_at IS NOT NULL";
    // Taken back while its name rests, and given away once more.
    o.release(&o.anna).await.expect(202);
    w.provision().await;
    w.sql(nearly).await;
    o.post(&o.anna, "restore", Value::Null).await.expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(o.rested_minutes().await, 0);
    o.release(&o.anna).await.expect(202);
    w.provision().await;
    o.passes("2 minutes").await;
    assert_eq!(o.rested_minutes().await, 2);
    o.is_taken(ANNA).await;

    // Somebody opened it on the mail server.
    w.sql(nearly).await;
    {
        let mut accounts = w.engine.accounts.lock().unwrap();
        let account = accounts.get_mut(&Office::closed(&o.anna)).unwrap();
        account.settings.access = AccountAccess::Full;
    }
    o.passes("2 minutes").await;
    assert_eq!(o.rested_minutes().await, 0);
    o.is_taken(ANNA).await;

    // After a restore nobody knows what was open meanwhile.
    w.sql(nearly).await;
    w.sql(FINISHED_RESTORE).await;
    o.passes("2 minutes").await;
    assert_eq!(o.rested_minutes().await, 0);
    o.passes("2 minutes").await;
    assert_eq!(o.rested_minutes().await, 2);
    o.is_taken(ANNA).await;
    w.names_have_rested().await;
    w.provision().await;
    assert_eq!(o.show(&o.anna).await["address_released"], true);
}

/// The mail server writes the address of a member on mail to a list, until it knows that the
/// member is gone.
#[tokio::test]
#[ignore = "needs services"]
async fn the_rest_begins_when_no_list_has_the_address_any_more() {
    let o = office().await;
    let w = &o.w;
    let ben = create(w, &o.token, "ben@example.com").await.expect(202);
    let members = json!([o.anna, id_of(ben.data())]);
    let body = json!({"address": "all@example.com", "members": members});
    call(w, &o.token, "POST", "/lists", body).await.expect(202);
    w.provision().await;
    let away = "UPDATE mail.mail_forwarders SET next_run_at = now() + interval '1 hour'";
    o.release(&o.anna).await.expect(202);
    w.sql(away).await;
    w.provision().await;
    let both = Some(vec![ANNA.to_owned(), "ben@example.com".to_owned()]);
    assert_eq!(w.engine.forwards("all@example.com"), both);
    for _ in 0..3 {
        o.passes("2 minutes").await;
        assert_eq!(o.rested_minutes().await, 0);
    }
    w.sql("UPDATE mail.mail_forwarders SET next_run_at = now()")
        .await;
    w.provision().await;
    o.passes("2 minutes").await;
    o.passes("2 minutes").await;
    assert_eq!(o.rested_minutes().await, 2);
    o.is_taken(ANNA).await;
}

/// The same for one that is destroyed: its mail is gone at once, and its names rest.
#[tokio::test]
#[ignore = "needs services"]
async fn the_address_of_a_destroyed_mailbox_rests_as_well() {
    let o = office().await;
    let w = &o.w;
    o.set_aliases(&o.anna, &["info"]).await.expect(200);
    w.provision().await;
    o.delete(&o.anna, "?permanent=true").await.expect(202);
    w.provision().await;
    assert!(w.engine.account(ANNA).is_none());
    assert_eq!(o.status(&o.anna).await, "purging");
    // There is no way back.
    o.post(&o.anna, "restore", Value::Null).await.expect(409);
    for _ in 1..15 {
        o.passes("1 minute").await;
    }
    for name in [ANNA, "info@example.com"] {
        o.is_taken(name).await;
    }
    // Nor while mail waits for one of its names.
    let waits = (1, "info@example.com".to_owned());
    w.engine.waiting_to.lock().unwrap().extend([waits]);
    o.passes("2 minutes").await;
    assert_eq!(o.status(&o.anna).await, "purging");
    o.is_taken(ANNA).await;
    w.engine.waiting_to.lock().unwrap().remove(&1);
    o.due().await;
    w.provision().await;
    assert_eq!(o.status(&o.anna).await, "deleted");
    let new = id_of(create(w, &o.token, ANNA).await.expect(202).data());
    w.provision().await;
    assert_eq!(w.engine.account(ANNA).unwrap().mark, new.parse().ok());
}

/// After 30 days in which the mail server refused everything nobody waits once more.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_was_closed_for_long_does_not_rest_again() {
    let o = office().await;
    let w = &o.w;
    o.delete(&o.anna, "").await.expect(202);
    w.provision().await;
    // The visit of each day.
    o.passes("25 hours").await;
    assert_eq!(o.status(&o.anna).await, "active");
    // Mail that waits holds it back even now.
    let waits = (1, ANNA.to_owned());
    w.engine.waiting_to.lock().unwrap().extend([waits]);
    w.sql("UPDATE mail.mailboxes SET purge_at = now()").await;
    o.passes("29 days").await;
    assert!(w.engine.account(ANNA).is_none());
    assert_eq!(o.status(&o.anna).await, "purging");
    w.engine.waiting_to.lock().unwrap().remove(&1);
    o.due().await;
    w.provision().await;
    assert_eq!(o.status(&o.anna).await, "deleted");
    create(w, &o.token, ANNA).await.expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_gets_rid_of_a_block_by_giving_the_address_away() {
    let o = office().await;
    let w = &o.w;
    o.delete(&o.anna, "?release_address=true&permanent=true")
        .await
        .expect_error(422, "VALIDATION_FAILED");
    w.sql("UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1")
        .await;
    o.release(&o.anna).await.expect_error(409, "CONFLICT");
    w.sql("UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL")
        .await;
    let boss = platform(w).await;
    let path = format!("/mailboxes/{}/suspend", o.anna);
    call(w, &boss, "POST", &path, json!({"reason": "admin"}))
        .await
        .expect(200);
    o.release(&o.anna).await.expect_error(403, "FORBIDDEN");
    let path = format!("/mailboxes/{}/restore", o.anna);
    call(w, &boss, "POST", &path, Value::Null).await.expect(200);
    o.release(&o.anna).await.expect(202);
    w.provision().await;
}

/// Destroyed under its new address and created again under the old one, it is still blocked. Whoever
/// gets an address that was given away is not.
#[tokio::test]
#[ignore = "needs services"]
async fn a_block_belongs_to_the_mailbox() {
    let o = office().await;
    let w = &o.w;
    o.rename(&o.anna, BERG).await.expect(202);
    w.provision().await;
    w.sql("UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1")
        .await;
    o.delete(&o.anna, "?permanent=true").await.expect(202);
    w.provision_and_rest().await;
    for address in [ANNA, BERG] {
        let again = create(w, &o.token, address).await.expect(202);
        assert_eq!(o.show(&id_of(again.data())).await["access"], "no_sending");
    }
    let blocked = "SELECT count(*) FROM mail.mailboxes
                   WHERE status <> 'deleted' AND sending_blocked_at IS NOT NULL";
    assert_eq!(o.count(blocked).await, 2);

    let ben = "ben@example.com";
    let first = id_of(create(w, &o.token, ben).await.expect(202).data());
    w.provision().await;
    o.release(&first).await.expect(202);
    w.provision_and_rest().await;
    // A move or a restore can find one like this.
    w.sql_with(format!(
        "UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1
         WHERE id = '{first}'"
    ))
    .await;
    o.delete(&first, "?permanent=true").await.expect(202);
    w.provision().await;
    create(w, &o.token, ben).await.expect(202);
    assert_eq!(o.count(blocked).await, 2);
}

/// Without an address it is in no list and no shared mailbox, and comes back into them.
#[tokio::test]
#[ignore = "needs services"]
async fn groups_leave_a_mailbox_without_an_address_out() {
    let o = office().await;
    let w = &o.w;
    let ben = create(w, &o.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    let body =
        json!({"address": "support@example.com", "kind": "shared", "members": [o.anna, ben]});
    call(w, &o.token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let body = json!({"address": "all@example.com", "members": [o.anna, ben]});
    call(w, &o.token, "POST", "/lists", body).await.expect(202);
    w.provision().await;
    // As a hand-over does it: the mailbox itself is not deleted.
    w.sql_with(format!(
        "UPDATE mail.mailboxes SET release_requested_at = now(), revision = revision + 1,
             urgent = true, next_run_at = now() WHERE id = '{}'",
        o.anna
    ))
    .await;
    w.provision().await;
    let only_ben = Some(vec!["ben@example.com".to_owned()]);
    assert_eq!(w.engine.members("support@example.com"), only_ben);
    assert_eq!(w.engine.forwards("all@example.com"), only_ben);
    assert_eq!(o.show(&o.anna).await["address_released"], true);
    assert_eq!(o.show(&o.anna).await["access"], "refused");
    o.nobody_has_the_mail_of_others().await;
}

// The worker ------------------------------------------------------------------------

/// The server did it, and nobody heard of it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_lost_answer_is_recognised() {
    let o = office().await;
    let w = &o.w;
    o.rename(&o.anna, BERG).await.expect(202);
    dies_and_is_replaced(w, Lane::Mailboxes).await;
    assert!(w.engine.account(BERG).is_some());
    assert_eq!(o.show(&o.anna).await["pending"], true);
    // Meanwhile it changes again.
    o.rename(&o.anna, "anna3@example.com").await.expect(202);
    w.provision().await;
    let account = w.engine.account("anna3@example.com").unwrap();
    assert_eq!(account.settings.aliases, ["anna", "anna.berg"]);

    o.release(&o.anna).await.expect(202);
    dies_and_is_replaced(w, Lane::Urgent).await;
    assert!(w.engine.account(&Office::closed(&o.anna)).is_some());
    assert_eq!(o.show(&o.anna).await["address_releasing"], true);
    create(w, &o.token, ANNA).await.expect(409);
    // The server acts on what it had before: nothing is free until it has forgotten that.
    *w.engine.cannot_refresh.lock().unwrap() = Some(MailError::Unavailable("busy".into()));
    o.due().await;
    let worker = w.mailbox_worker();
    while worker.run_once(Lane::Urgent).await.unwrap() {}
    assert_eq!(o.show(&o.anna).await["address_releasing"], true);
    *w.engine.cannot_refresh.lock().unwrap() = None;
    o.due().await;
    w.provision_and_rest().await;
    assert_eq!(o.show(&o.anna).await["address_released"], true);

    // Taken back, and the answer is lost.
    o.post(&o.anna, "restore", Value::Null).await.expect(200);
    dies_and_is_replaced(w, Lane::Mailboxes).await;
    w.provision().await;
    let account = w.engine.account("anna3@example.com").unwrap();
    assert_eq!(account.settings.access, AccountAccess::Full);
    o.nobody_has_the_mail_of_others().await;
}

/// The worker dies after every number of polls, so between all calls to the mail server and the
/// database. Each round: a new address, given away, used by somebody else, taken back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_worker_can_die_anywhere() {
    let mut o = office().await;
    let (user, email): (Uuid, String) = sqlx::query_as("SELECT id, email FROM identity.users")
        .fetch_one(&o.w.root)
        .await
        .unwrap();
    let role = "CUSTOMER_ADMIN";
    let person = User {
        id: user,
        email,
        role,
    };
    let mut address = ANNA.to_owned();
    for round in 1..400 {
        // On a busy machine this takes longer than a session without a new token, or than the
        // own password counts.
        if round % 20 == 0 {
            o.token = o.w.sign_in(&person).await;
        }
        let w = &o.w;
        w.reset_limits(user).await;
        let mut died = false;
        let new = format!("anna{round}@example.com");
        o.rename(&o.anna, &new).await.expect(202);
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.due().await;
        w.provision().await;
        o.set_aliases(&o.anna, &[]).await.expect(200);
        o.due().await;
        w.provision().await;
        assert!(w.engine.account(&new).is_some(), "{round}");
        address.clone_from(&new);

        o.release(&o.anna).await.expect(202);
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.is_taken(&address).await;
        o.due().await;
        w.provision().await;
        w.names_have_rested().await;
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        // Somebody wants the address at this moment.
        let body = json!({"address": address, "password": PASSWORD});
        let early = call(w, &o.token, "POST", "/mailboxes", body.clone()).await;
        let released = o.show(&o.anna).await["address_released"] == true;
        let expected = if released { 202 } else { 409 };
        assert_eq!(early.status.as_u16(), expected, "{round}");
        o.due().await;
        w.provision().await;
        let new = if released {
            early
        } else {
            call(w, &o.token, "POST", "/mailboxes", body).await
        };
        let new = id_of(new.expect(202).data());
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.due().await;
        w.provision().await;
        let holder = w.engine.account(&address).unwrap();
        assert_eq!(holder.mark, new.parse().ok(), "{round}");
        let left: Vec<String> =
            sqlx::query_scalar("SELECT to_json(m)::text FROM mail.mailboxes m WHERE server_work AND status <> 'deleted'")
                .fetch_all(&w.root)
                .await
                .unwrap();
        assert!(left.is_empty(), "{round}: {left:?}");

        o.delete(&new, "?permanent=true").await.expect(202);
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.is_taken(&address).await;
        o.due().await;
        w.provision().await;
        assert_eq!(o.status(&new).await, "purging", "{round}");
        w.names_have_rested().await;
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.due().await;
        w.provision().await;
        o.post(&o.anna, "restore", Value::Null).await.expect(200);
        died |= o.dies_after(round).await;
        o.nobody_has_the_mail_of_others().await;
        o.due().await;
        w.provision().await;
        assert_eq!(w.engine.access(&address), Some(AccountAccess::Full));
        w.sql("DELETE FROM mail.former_names").await;
        if !died {
            assert!(round > 11, "{round}");
            return;
        }
    }
    panic!("the worker never came to its end");
}

// Who has it ------------------------------------------------------------------------

/// What a refusal says at a field, and that the message says the same.
#[track_caller]
fn taken(reply: Reply, field: &str) -> String {
    let error = reply.expect_error(409, "CONFLICT").body["error"].clone();
    let text = error["fields"][field].as_str().expect("a text").to_owned();
    assert_eq!(error["message"], text.as_str());
    assert_eq!(error["fields"].as_object().unwrap().len(), 1);
    text
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_refusal_says_who_has_the_address() {
    let o = office().await;
    let (w, token) = (&o.w, &o.token);
    let make = |body: Value| call(w, token, "POST", "/mailboxes", body);
    let bina = json!({"address": "bina@example.com", "display_name": "Bina Roy",
                      "aliases": ["b.roy"], "password": PASSWORD});
    let bina = id_of(make(bina).await.expect(202).data());
    let team = json!({"address": "team@example.com", "kind": "shared",
                      "display_name": "Sales team", "members": [o.anna]});
    make(team).await.expect(202);
    let all = json!({"address": "all@example.com", "everyone": true});
    call(w, token, "POST", "/lists", all).await.expect(202);
    forward(w, token, "way@example.com", &["x@example.org"])
        .await
        .expect(202);
    w.provision().await;

    let refused = async |name: &str| {
        let address = format!("{name}@example.com");
        let said = taken(create(w, token, &address).await, "address");
        // Everything else that can get an address says the same.
        let list = json!({"address": address, "members": [o.anna]});
        let list = call(w, token, "POST", "/lists", list).await;
        assert_eq!(taken(list, "address"), said);
        let way = forward(w, token, &address, &["x@example.org"]).await;
        assert_eq!(taken(way, "address"), said);
        said
    };
    let in_a_file = async |name: &str, said: &str| {
        let address = format!("{name}@example.com");
        let csv = json!({"csv": format!("address\n{address}\n")});
        let file = call(w, token, "POST", "/mailboxes/import", csv).await;
        let file = file.expect(422);
        assert_eq!(file.body["error"]["fields"]["2.address"], said);
    };
    for (name, text) in [
        ("bina", "bina@example.com is the address of Bina Roy."),
        ("anna", "anna@example.com belongs to another mailbox."),
        (
            "b.roy",
            "b.roy@example.com is an alias of bina@example.com.",
        ),
        (
            "team",
            "team@example.com is the address of the shared mailbox Sales team.",
        ),
        ("all", "all@example.com is the address of a mailing list."),
        ("way", "way@example.com is a forwarding address."),
    ] {
        assert_eq!(refused(name).await, text);
        in_a_file(name, text).await;
    }
    let said = taken(o.rename(&o.anna, "bina@example.com").await, "address");
    assert_eq!(said, "bina@example.com is the address of Bina Roy.");
    let said = taken(o.set_aliases(&o.anna, &["free", "b.roy"]).await, "aliases");
    assert_eq!(said, "b.roy@example.com is an alias of bina@example.com.");
    let body = json!({"address": "new@example.com", "password": PASSWORD, "aliases": ["way", "x"]});
    let said = taken(make(body).await, "aliases");
    assert_eq!(said, "way@example.com is a forwarding address.");

    // Deleted, with its address.
    o.delete(&bina, "").await.expect(202);
    w.provision().await;
    let said = refused("bina").await;
    assert_eq!(
        said,
        "bina@example.com belongs to a deleted mailbox. To give it to somebody new, open that \
         mailbox and choose “Use the address again”."
    );
    let said = refused("b.roy").await;
    assert!(said.starts_with("b.roy@example.com is an alias of the deleted mailbox bina@example"));
    // Being freed, and being destroyed.
    let freed = "bina@example.com is being freed. This usually takes 15 to 30 minutes.";
    o.release(&bina).await.expect(202);
    assert_eq!(refused("bina").await, freed);
    o.post(&bina, "restore", Value::Null).await.expect(200);
    o.delete(&bina, "?permanent=true").await.expect(202);
    assert_eq!(refused("bina").await, freed);
    w.provision().await;
    assert_eq!(refused("bina").await, freed);
    // An old address that rests has no row of its own.
    o.rename(&o.anna, BERG).await.expect(202);
    w.provision().await;
    o.set_aliases(&o.anna, &[]).await.expect(200);
    let said = refused("anna").await;
    assert!(said.starts_with("anna@example.com is being freed."));
}

/// Whoever is no customer of ours, or another one, learns nothing about who has what.
#[tokio::test]
#[ignore = "needs services"]
async fn others_do_not_learn_who_has_an_address() {
    let o = office().await;
    let stranger = o.w.tree().await;
    let token = o.w.sign_in(&stranger.customer_admin).await;
    let reply = create(&o.w, &token, ANNA).await.expect(422);
    assert!(!reply.body.to_string().contains("another mailbox"));
    assert!(reply.body["error"]["fields"]["address"].is_string());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_without_its_address_says_who_has_it_now() {
    let o = office().await;
    let w = &o.w;
    let holder = async || {
        let shown = o.show(&o.anna).await;
        let list = call(w, &o.token, "GET", "/mailboxes", Value::Null).await;
        let list = list.expect(200);
        let row = list.data().as_array().unwrap().iter();
        let row = row.clone().find(|row| row["id"] == o.anna.as_str());
        let row = row.unwrap();
        for field in ["address_with", "address_taken", "came_from"] {
            assert_eq!(row[field], shown[field], "{field}");
        }
        (
            shown["address_with"].clone(),
            shown["address_taken"].clone(),
        )
    };
    let nobody = (Value::Null, json!(false));
    assert_eq!(holder().await, nobody);
    o.release(&o.anna).await.expect(202);
    assert_eq!(holder().await, nobody);
    w.provision_and_rest().await;
    assert_eq!(holder().await, nobody);

    let way = forward(w, &o.token, ANNA, &["x@example.org"]).await;
    let way = id_of(way.expect(202).data());
    assert_eq!(holder().await, (Value::Null, json!(true)));
    let path = format!("/forwarders/{way}");
    call(w, &o.token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    let way = forward(w, &o.token, ANNA, &["x@example.org"]).await;
    let said = taken(way, "address");
    assert!(said.contains("just being deleted"), "{said}");
    w.provision().await;
    assert_eq!(holder().await, nobody);

    let body = json!({"address": "bina@example.com", "display_name": "Bina Roy",
                      "password": PASSWORD, "aliases": ["anna"]});
    let bina = call(w, &o.token, "POST", "/mailboxes", body).await;
    let bina = id_of(bina.expect(202).data());
    let has = json!({"mailbox": bina, "address": "bina@example.com",
                     "display_name": "Bina Roy", "kind": "person"});
    assert_eq!(holder().await, (has, json!(true)));
    let shown = o.show(&bina).await;
    assert_eq!(shown["address_with"], Value::Null);
    assert_eq!(shown["address_taken"], false);
    // The way back names him as well.
    let reply = o.post(&o.anna, "restore", Value::Null).await;
    let reply = reply.expect_error(409, "ADDRESS_TAKEN");
    let said = &reply.body["error"]["fields"]["address"];
    assert_eq!(*said, "anna@example.com is an alias of bina@example.com.");
}
