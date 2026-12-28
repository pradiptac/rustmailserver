//! Another address for a mailbox, and addresses that are given away. Nobody may ever get
//! somebody else's mail, wherever the worker dies.

use std::sync::atomic::AtomicUsize;

use resellermail_mail_engine::{AccountAccess, MailError, closed_name};
use resellermail_mailboxes::Lane;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of, platform, world},
    mailboxes::{call, create, dies_and_is_replaced, forward, publish, ready},
    moves::Dying,
    world::{Home, PASSWORD, Reply, World},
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
    o.rename(&o.anna, BERG).await.expect_error(409, "CONFLICT");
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
    w.provision().await;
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
    w.provision().await;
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
    w.provision().await;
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
    w.provision().await;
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
    w.engine.waiting_to.lock().unwrap().remove(&1);
    o.due().await;
    w.provision().await;
    // That of longer addresses is somebody else's.
    assert_eq!(o.show(&o.anna).await["address_released"], true);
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
    w.provision().await;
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
    w.provision().await;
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
    w.provision().await;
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
    let o = office().await;
    let w = &o.w;
    let user: Uuid = sqlx::query_scalar("SELECT id FROM identity.users")
        .fetch_one(&w.root)
        .await
        .unwrap();
    let mut address = ANNA.to_owned();
    for round in 1..400 {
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
