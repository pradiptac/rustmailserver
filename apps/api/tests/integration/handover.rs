//! Somebody has left: colleagues get the address and, if wanted, the old mail. Whatever happens
//! to the worker, nothing is lost or there twice, nobody gets mail of others, and the closed
//! mailbox never stays open.

use std::time::{Duration, Instant};

use resellermail_mail_engine::{AccountAccess, MailError};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of},
    internet::LETTER_BYTES,
    mailboxes::{call, create, publish},
    new_addresses::{Office, office},
    two_step_dates::opens_an_invitation,
    world::{Home, PASSWORD, Reply},
};

const ANNA: &str = "anna@example.com";
const REASON: &str = "Open orders of customers";

struct Colleagues {
    o: Office,
    ben: String,
    carl: String,
}

/// Anna leaves, Ben and Carl stay.
async fn colleagues() -> Colleagues {
    let o = office().await;
    let mut ids = Vec::new();
    for name in ["ben", "carl"] {
        let made = create(&o.w, &o.token, &format!("{name}@example.com")).await;
        ids.push(id_of(made.expect(202).data()));
    }
    o.set_aliases(&o.anna, &["sales", "a.berg"])
        .await
        .expect(200);
    o.w.provision().await;
    let [ben, carl] = ids.try_into().unwrap();
    Colleagues { o, ben, carl }
}

impl Colleagues {
    async fn hand_over(&self, body: Value) -> Reply {
        self.o.post(&self.o.anna, "handover", body).await
    }
    fn with_old_mail(&self) -> Value {
        json!({"members": [self.ben, self.carl], "old_mail": true, "reason": REASON})
    }
    async fn undo(&self, address: &str) -> Reply {
        let path = format!("/mailboxes/{}/handover", self.o.anna);
        let body = json!({"address_for_shared": address});
        call(&self.o.w, &self.o.token, "DELETE", &path, body).await
    }
    /// With another address for Anna.
    async fn undo_as(&self, address: &str) -> Reply {
        let path = format!("/mailboxes/{}/handover", self.o.anna);
        let body = json!({"address_for_shared": "team@example.com", "address": address});
        call(&self.o.w, &self.o.token, "DELETE", &path, body).await
    }
    async fn anna(&self) -> Value {
        self.o.show(&self.o.anna).await
    }
    async fn shared(&self) -> String {
        self.anna().await["handed_over"]["to"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    /// On the mail server.
    fn number(&self) -> String {
        let accounts = self.o.w.engine.accounts.lock().unwrap();
        let mark = self.o.anna.parse().ok();
        let mut all = accounts.values();
        all.find(|found| found.mark == mark).unwrap().id.clone()
    }
    /// So many old messages: four in each second, and the first two are the same.
    fn write(&self, count: usize) {
        let mail = (0..count).map(|number| {
            let text = format!("letter {}", number.max(1));
            let folder = if number % 3 == 0 { "Inbox" } else { "Work" };
            (i64::try_from(number / 4).unwrap(), text, folder.to_owned())
        });
        let mail = mail.collect();
        let mut letters = self.o.w.engine.letters.lock().unwrap();
        letters.mail.insert(self.number(), mail);
    }
    /// What the shared mailbox has, sorted.
    fn copies(&self, address: &str) -> Vec<(i64, String, String)> {
        let id = self.o.w.engine.account(address).expect("shared").id;
        let letters = self.o.w.engine.letters.lock().unwrap();
        let mut found = letters.mail.get(&id).cloned().unwrap_or_default();
        found.sort();
        found
    }
    /// The same as in the closed mailbox, each once.
    fn all_copied(&self, address: &str) {
        let letters = self.o.w.engine.letters.lock().unwrap();
        let mut old = letters.mail.get(&self.number()).unwrap().clone();
        drop(letters);
        for letter in &mut old {
            letter.2 = format!("anna@example.com/{}", letter.2);
        }
        old.sort();
        assert_eq!(self.copies(address), old);
    }
    /// The workers die again and again, and then live. `true`: they died.
    async fn nothing_unknown_dies(&self, polls: usize) -> bool {
        let (o, w) = (&self.o, &self.o.w);
        let mut died = false;
        for _ in 0..4 {
            died |= o.all_dies_after(polls).await;
            self.nobody_else_gets_her_mail(polls);
            w.sql("UPDATE mail.domains SET leased_until = NULL").await;
            o.due().await;
        }
        for _ in 0..3 {
            w.provision().await;
            self.nobody_else_gets_her_mail(polls);
            o.due().await;
        }
        w.provision().await;
        let domains = w.engine.domains.lock().unwrap();
        for name in ["example.com", "example.net"] {
            let carl = format!("carl@{name}");
            assert_eq!(domains[name].catch_all, Some(carl), "{polls}");
        }
        died
    }
    /// Each of her names is at a mailbox, or mail to it is refused.
    fn nobody_else_gets_her_mail(&self, polls: usize) {
        let domains = self.o.w.engine.domains.lock().unwrap().clone();
        let accounts = self.o.w.engine.accounts.lock().unwrap();
        for (domain, name) in [
            ("example.com", "anna"),
            ("example.com", "sales"),
            ("example.net", "anna"),
            ("example.net", "sales"),
        ] {
            let id = &domains[domain].id;
            let known = accounts.iter().any(|(address, account)| {
                if domain == "example.com" {
                    let aliases = &account.settings.aliases;
                    *address == format!("{name}@{domain}") || aliases.iter().any(|a| a == name)
                } else {
                    let names = &account.settings.mirrored;
                    let mut names = names.iter();
                    names.any(|one| one.local_part == name && one.domain.id == *id)
                }
            });
            let catch_all = &domains[domain].catch_all;
            assert!(
                known || catch_all.is_none(),
                "{polls}: {name}@{domain} goes to {catch_all:?}"
            );
        }
    }
    fn nothing_is_open(&self) {
        let letters = self.o.w.engine.letters.lock().unwrap();
        assert!(letters.open.is_empty(), "{:?}", letters.open);
    }
    fn closed(&self) -> String {
        Office::closed(&self.o.anna)
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn colleagues_get_the_address_and_everything_sent_to_it() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let count = "SELECT mail.counted_mailboxes(customer_id, 1000) FROM mail.mailboxes LIMIT 1";
    let counted = o.count(count).await;
    // Mail from outside waits, and mail of Anna to outside.
    let waits = std::iter::once((7, ANNA.to_owned()));
    w.engine.waiting_to.lock().unwrap().extend(waits.clone());
    w.engine.waiting.lock().unwrap().extend(waits);

    let body = json!({"members": [c.ben], "old_mail": false, "display_name": "Sales"});
    let reply = c.hand_over(body).await.expect(202).data().clone();
    assert_eq!(reply["address"], ANNA);
    assert_eq!(reply["address_releasing"], true);
    let shared = reply["handed_over"]["to"].as_str().unwrap().to_owned();
    assert_eq!(reply["handed_over"]["address"], ANNA);
    assert_eq!(reply["handed_over"]["old_mail"], "none");
    assert_eq!(reply["handed_over"]["total"], Value::Null);
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;

    let account = w.engine.account(ANNA).expect("the shared mailbox");
    assert_eq!(account.mark, shared.parse().ok());
    assert_eq!(account.members.unwrap(), ["ben@example.com"]);
    assert_eq!(account.settings.access, AccountAccess::Full);
    assert_eq!(account.settings.aliases, ["a.berg", "sales"]);
    assert_eq!(account.settings.display_name.as_deref(), Some("Sales"));
    assert_eq!(w.engine.access(&c.closed()), Some(AccountAccess::Refused));
    // The waiting mail goes to the new holder, and nothing is cancelled.
    assert_eq!(w.engine.waiting.lock().unwrap().len(), 1);

    let anna = c.anna().await;
    assert_eq!(anna["address_released"], true);
    assert_eq!(anna["pending"], false);
    let found = o.show(&shared).await;
    assert_eq!(
        (&found["kind"], &found["members"]),
        (&json!("shared"), &json!(1))
    );
    assert_eq!(
        found["aliases"],
        json!(["a.berg@example.com", "sales@example.com"])
    );
    assert_eq!(found["quota_bytes"], anna["quota_bytes"]);
    assert_eq!(found["handed_over"], Value::Null);
    assert_eq!(o.count(count).await, counted, "the person counts on");
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM audit.audit_logs WHERE action = 'mailbox.handed_over'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(detail["members"], json!(["ben@example.com"]));
    assert_eq!(detail["old_mail"], false);
    // Nothing was ever opened.
    assert_eq!(w.engine.letters.lock().unwrap().opened, 0);

    // It is closed for every other change.
    for (action, body) in [
        ("handover", json!({"members": [c.ben], "old_mail": false})),
        ("password", json!({"password": PASSWORD})),
        ("address", json!({"address": "x@example.com"})),
    ] {
        o.post(&o.anna, action, body).await.expect(409);
    }
}

/// An address rests before strangers get it, but not before colleagues do: they are meant to have
/// what is still on its way. Afterwards the rest counts for strangers as always.
#[tokio::test]
#[ignore = "needs services"]
async fn colleagues_need_no_rest_and_strangers_still_do() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let waits = (7, ANNA.to_owned());
    w.engine.waiting_to.lock().unwrap().extend([waits.clone()]);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    w.provision().await;
    let shared = c.shared().await;
    assert_eq!(w.engine.account(ANNA).unwrap().mark, shared.parse().ok());
    let rested = "SELECT count(*) FROM mail.mailboxes WHERE rested >= mail.name_rest()";
    assert_eq!(o.count(rested).await, 0);

    // Nor does taking it back wait.
    c.undo("team@example.com").await.expect(202);
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    assert_eq!(w.engine.account(ANNA).unwrap().mark, o.anna.parse().ok());
    assert_eq!(o.count(rested).await, 0);

    // Now both go to whoever comes.
    w.engine.waiting_to.lock().unwrap().remove(&7);
    for path in [
        format!("/mailboxes/{}?release_address=true", o.anna),
        format!("/mailboxes/{shared}?permanent=true"),
    ] {
        call(w, &o.token, "DELETE", &path, Value::Null)
            .await
            .expect(202);
    }
    w.provision().await;
    o.due().await;
    w.provision().await;
    assert!(w.engine.account("team@example.com").is_none());
    for address in [ANNA, "sales@example.com", "team@example.com"] {
        create(w, &o.token, address).await.expect(409);
    }
    w.provision_and_rest().await;
    for address in [ANNA, "sales@example.com", "team@example.com"] {
        create(w, &o.token, address).await.expect(202);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_address_is_never_free_for_others_in_between() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    let taken = async || {
        create(w, &o.token, ANNA).await.expect(409);
        create(w, &o.token, "sales@example.com").await.expect(409);
    };
    taken().await;
    let worker = w.mailbox_worker();
    let mut steps = 0;
    while worker
        .run_once(resellermail_mailboxes::Lane::Urgent)
        .await
        .unwrap()
    {
        taken().await;
        steps += 1;
    }
    assert!(steps >= 2, "{steps}");
    taken().await;
    assert!(w.engine.account(ANNA).unwrap().members.is_some());
}

#[tokio::test]
#[ignore = "needs services"]
async fn old_mail_is_copied_and_the_mailbox_closed_again() {
    let c = colleagues().await;
    let w = &c.o.w;
    c.write(41);
    let before = w.engine.account(ANNA).unwrap();
    c.hand_over(c.with_old_mail()).await.expect(202);
    assert_eq!(c.anna().await["handed_over"]["old_mail"], "waiting");
    w.provision().await;
    c.all_copied(ANNA);
    c.nothing_is_open();
    let handed = c.anna().await["handed_over"].clone();
    assert_eq!(handed["old_mail"], "done");
    assert_eq!(
        (&handed["copied"], &handed["total"]),
        (&json!(41), &json!(41))
    );
    assert_eq!(handed["unreadable"], 1);
    assert_eq!(handed["old_mail_problem"], Value::Null);
    // Only the colleagues can open the shared mailbox, and Anna's password is gone.
    let members = w.engine.members(ANNA).unwrap();
    assert_eq!(members, ["ben@example.com", "carl@example.com"]);
    let after = w.engine.account(&c.closed()).unwrap();
    assert_ne!(after.password, before.password);
    assert_eq!(after.settings.access, AccountAccess::Refused);
    let log: String = sqlx::query_scalar(
        "SELECT detail->>'reason' FROM audit.audit_logs WHERE action = 'mailbox.handed_over'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(log, REASON);
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_requests_change_nothing() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let other = active(w, &o.token, "example.net").await;
    publish(w, &o.token, &other).await;
    let dora = create(w, &o.token, "dora@example.net").await.expect(202);
    let dora = id_of(dora.data());
    let body = json!({"address": "team@example.com", "kind": "shared", "members": [c.ben]});
    let team = call(w, &o.token, "POST", "/mailboxes", body).await;
    let team = id_of(team.expect(202).data());
    w.provision().await;
    let many: Vec<Uuid> = (0..21).map(|_| Uuid::now_v7()).collect();
    for (field, body) in [
        ("members", json!({"members": [], "old_mail": false})),
        ("members", json!({"members": [o.anna], "old_mail": false})),
        (
            "members",
            json!({"members": [c.ben, dora], "old_mail": false}),
        ),
        ("members", json!({"members": [team], "old_mail": false})),
        ("members", json!({"members": many, "old_mail": false})),
        ("reason", json!({"members": [c.ben], "old_mail": true})),
        (
            "reason",
            json!({"members": [c.ben], "old_mail": true, "reason": "abc "}),
        ),
        (
            "reason",
            json!({"members": [c.ben], "old_mail": true, "reason": "x".repeat(501)}),
        ),
        (
            "display_name",
            json!({"members": [c.ben], "old_mail": false, "display_name": "x".repeat(201)}),
        ),
    ] {
        let reply = c.hand_over(body.clone()).await.expect(422);
        let fields = reply.body["error"]["fields"].as_object().cloned();
        assert!(
            fields.unwrap_or_default().contains_key(field),
            "{body}: {}",
            reply.body
        );
    }
    let good = json!({"members": [c.ben], "old_mail": false});
    o.post(&team, "handover", good.clone()).await.expect(409);
    c.undo("anna2@example.com").await.expect(409);
    for (sql, back) in [
        (
            "UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 10 WHERE local_part = 'anna'",
            "UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL",
        ),
        (
            "UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 10",
            "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET suspension_reason = 'abuse', suspension_rank = 10
             WHERE local_part = 'anna'",
            "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL",
        ),
    ] {
        w.sql(sql).await;
        c.hand_over(good.clone()).await.expect(409);
        w.sql(back).await;
    }
    // Suspended by somebody above.
    w.sql(
        "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 100
         WHERE local_part = 'anna'",
    )
    .await;
    c.hand_over(good.clone()).await.expect(403);
    w.sql("UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL")
        .await;
    // So full that a copy cannot fit into the largest mailbox of the plan.
    w.sql("UPDATE mail.mailboxes SET used_bytes = quota_bytes * 1000 WHERE local_part = 'anna'")
        .await;
    let reply = c.hand_over(c.with_old_mail()).await.expect(422);
    assert!(reply.body["error"]["fields"]["old_mail"].is_string());
    assert_eq!(o.count("SELECT count(*) FROM mail.handovers").await, 0);
    assert_eq!(
        o.count("SELECT count(*) FROM mail.mailboxes WHERE kind = 'shared'")
            .await,
        1
    );
    o.delete(&o.anna, "").await.expect(202);
    c.hand_over(good).await.expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_those_who_manage_the_customer_can_do_it_and_the_customer_hears_of_others() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let stranger = w.tree().await;
    let body = json!({"members": [c.ben], "old_mail": false});
    let path = format!("/mailboxes/{}/handover", o.anna);
    let undo = json!({"address_for_shared": "anna2@example.com"});
    for user in [&stranger.customer_admin, &stranger.reseller_admin] {
        let token = w.sign_in(user).await;
        call(w, &token, "POST", &path, body.clone())
            .await
            .expect(404);
        call(w, &token, "DELETE", &path, undo.clone())
            .await
            .expect(404);
    }
    w.deliver().await;
    // Their own customer does it: no email.
    c.hand_over(body.clone()).await.expect(202);
    w.provision().await;
    // A member of somebody else is unknown.
    c.undo("anna2@example.com").await.expect(202);
    o.due().await;
    w.provision().await;
    assert_eq!(w.deliver().await.len(), 0);

    let operator = w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = w.sign_in(&operator).await;
    admin_of(w, o.customer).await;
    w.deliver().await;
    call(w, &token, "POST", &path, c.with_old_mail())
        .await
        .expect(202);
    let emails = w.deliver().await;
    assert!(!emails.is_empty());
    for email in &emails {
        for part in [
            ANNA,
            "ben@example.com",
            "the operator of the platform",
            "copy",
        ] {
            assert!(email.text.contains(part), "{part}: {}", email.text);
        }
    }
    w.provision().await;
    let undo = json!({"address_for_shared": "anna3@example.com"});
    call(w, &token, "DELETE", &path, undo).await.expect(202);
    let back = w.deliver().await;
    assert_eq!(back.len(), emails.len());
    assert!(
        back[0].text.contains("anna3@example.com"),
        "{}",
        back[0].text
    );
}

/// The mailbox of the person and the shared one know each other, as long as one can go back.
#[tokio::test]
#[ignore = "needs services"]
async fn both_mailboxes_name_the_other_one() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let path = format!("/mailboxes/{}", o.anna);
    let name = json!({"display_name": "Anna Berg"});
    call(w, &o.token, "PATCH", &path, name).await.expect(200);
    let body = json!({"members": [c.ben], "old_mail": false, "display_name": "Orders"});
    let handed = c.hand_over(body).await.expect(202);
    // On the way, colleagues are told where it goes.
    assert_eq!(handed.data()["address_with"], Value::Null);
    let reply = create(w, &o.token, ANNA)
        .await
        .expect_error(409, "CONFLICT");
    let text = reply.body["error"]["fields"]["address"].to_string();
    assert!(text.contains("is being handed over"), "{text}");
    w.provision().await;
    let shared = c.shared().await;
    let anna = c.anna().await;
    let holder = json!({"mailbox": shared, "address": ANNA, "display_name": "Orders",
                        "kind": "shared"});
    assert_eq!(anna["address_with"], holder);
    assert_eq!(anna["address_taken"], true);
    assert_eq!(anna["came_from"], Value::Null);
    let from = json!({"mailbox": o.anna, "address": ANNA, "display_name": "Anna Berg",
                      "at": anna["handed_over"]["at"]});
    assert_eq!(o.show(&shared).await["came_from"], from);
    let list = call(w, &o.token, "GET", "/mailboxes?kind=shared", Value::Null).await;
    assert_eq!(list.expect(200).data()[0]["came_from"], from);

    // Deleted, it has to be restored before anything can be taken back.
    o.delete(&o.anna, "").await.expect(202);
    assert_eq!(o.show(&shared).await["came_from"], Value::Null);
    o.post(&o.anna, "restore", Value::Null).await.expect(200);
    assert_eq!(o.show(&shared).await["came_from"], from);
    c.undo("team@example.com").await.expect(202);
    assert_eq!(o.show(&shared).await["came_from"], Value::Null);
    let anna = c.anna().await;
    assert_eq!(anna["address_with"], Value::Null);
    assert_eq!(anna["address_taken"], false);
}

// Taken back ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn the_person_gets_the_address_back_and_the_shared_mailbox_stays() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    c.write(9);
    c.hand_over(c.with_old_mail()).await.expect(202);
    w.provision().await;
    let shared = c.shared().await;
    for (address, field) in [
        ("ben@example.com", "in use"),
        ("sales@example.com", "in use"),
        (ANNA, "in use"),
        ("anna@example.net", "same domain"),
        ("no address", "complete"),
    ] {
        let reply = c.undo(address).await.expect(422);
        let text = reply.body["error"]["fields"]["address_for_shared"].to_string();
        assert!(text.contains(field), "{address}: {}", reply.body);
    }
    assert!(!c.anna().await["handed_over"].is_null());

    let reply = c.undo("Anna-Team@example.com").await.expect(202);
    assert_eq!(reply.data()["handed_over"], Value::Null);
    assert_eq!(reply.data()["address_released"], false);
    assert_eq!(reply.data()["address"], ANNA);
    o.due().await;
    w.provision().await;
    o.due().await;
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;
    let team = w.engine.account("anna-team@example.com").unwrap();
    assert_eq!(team.mark, shared.parse().ok());
    assert!(team.settings.aliases.is_empty());
    assert_eq!(
        team.members.unwrap(),
        ["ben@example.com", "carl@example.com"]
    );
    c.all_copied("anna-team@example.com");
    let anna = w.engine.account(ANNA).unwrap();
    assert_eq!(anna.mark, o.anna.parse().ok());
    assert_eq!(anna.settings.access, AccountAccess::Full);
    assert_eq!(anna.settings.aliases, ["a.berg", "sales"]);
    let path = format!("/mailboxes/{}/password", o.anna);
    call(w, &o.token, "POST", &path, json!({"password": PASSWORD}))
        .await
        .expect(202);
    // And once more, with another shared mailbox.
    w.provision().await;
    c.hand_over(c.with_old_mail()).await.expect(202);
    w.provision().await;
    c.all_copied(ANNA);
    assert_ne!(c.shared().await, shared);
}

#[tokio::test]
#[ignore = "needs services"]
async fn taken_back_at_any_moment() {
    // Before the mail server knows of it.
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let password = w.engine.account(ANNA).unwrap().password;
    c.hand_over(c.with_old_mail()).await.expect(202);
    let shared = c.shared().await;
    c.undo("team@example.com").await.expect(202);
    w.provision().await;
    o.nobody_has_the_mail_of_others().await;
    let anna = w.engine.account(ANNA).unwrap();
    assert_eq!((anna.mark, anna.password), (o.anna.parse().ok(), password));
    assert_eq!(anna.settings.access, AccountAccess::Full);
    assert_eq!(o.show(&shared).await["address"], "team@example.com");
    assert!(
        w.engine
            .account("team@example.com")
            .unwrap()
            .members
            .is_some()
    );

    // In the middle of the copy, while the mailbox is open.
    c.write(30);
    c.hand_over(c.with_old_mail()).await.expect(202);
    w.engine.letters.lock().unwrap().works_for = Some(12);
    w.engine.letters.lock().unwrap().fails = Some(MailError::Unavailable("gone".into()));
    *w.engine.cannot_shut.lock().unwrap() = true;
    w.provision().await;
    assert_eq!(w.engine.letters.lock().unwrap().open.len(), 1, "stays open");
    let handed = c.anna().await["handed_over"].clone();
    assert_eq!(handed["old_mail"], "copying");
    c.undo("team2@example.com").await.expect(202);
    // The usual work does not touch it before it is closed.
    o.due().await;
    w.provision().await;
    assert_eq!(w.engine.access(&c.closed()), Some(AccountAccess::Refused));
    c.hand_over(c.with_old_mail()).await.expect(409);
    *w.engine.cannot_shut.lock().unwrap() = false;
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    c.nothing_is_open();
    assert_eq!(o.count("SELECT count(*) FROM mail.handovers").await, 0);
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    let team = w.engine.members("team2@example.com").unwrap();
    assert_eq!(team, ["ben@example.com", "carl@example.com"]);
    let copied = c.copies("team2@example.com").len();
    assert!((1..30).contains(&copied), "what was copied stays: {copied}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn taken_back_after_the_shared_mailbox_changed() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body.clone()).await.expect(202);
    w.provision().await;
    let shared = c.shared().await;
    // It has a name of its own, and somebody else has one of the aliases.
    o.rename(&shared, "office@example.com").await.expect(202);
    w.provision().await;
    let aliases = ["anna", "a.berg"];
    o.set_aliases(&shared, &aliases).await.expect(200);
    o.set_aliases(&c.carl, &["sales"]).await.expect(200);
    assert_eq!(
        c.anna().await["handed_over"]["address"],
        "office@example.com"
    );
    c.undo("office@example.com").await.expect(202);
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    o.nobody_has_the_mail_of_others().await;
    let office = o.show(&shared).await;
    assert_eq!(
        (&office["address"], &office["aliases"]),
        (&json!("office@example.com"), &json!([]))
    );
    assert_eq!(c.anna().await["aliases"], json!(["a.berg@example.com"]));

    // It is destroyed, and somebody new has the address.
    c.hand_over(body.clone()).await.expect(202);
    w.provision().await;
    let shared = c.shared().await;
    o.delete(&shared, "?permanent=true").await.expect(202);
    w.provision_and_rest().await;
    let new = create(w, &o.token, ANNA).await.expect(202);
    c.undo("other@example.com").await.expect(409);
    o.delete(&id_of(new.data()), "?permanent=true")
        .await
        .expect(202);
    w.provision_and_rest().await;
    let back = c.undo("other@example.com").await.expect(202);
    assert_eq!(back.data()["address"], ANNA);
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));

    // Nobody gets rid of a block for abuse in this way.
    c.hand_over(body).await.expect(202);
    w.provision().await;
    w.sql("UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 10 WHERE kind = 'shared'")
        .await;
    c.undo("other@example.com").await.expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn somebody_new_has_the_address_and_the_old_mail_is_still_reached() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    // Another address is only for when hers is lost.
    let early = c.undo_as("anna.b@example.com").await.expect(422);
    assert!(early.body["error"]["fields"]["address"].is_string());
    w.provision().await;
    let early = c.undo_as("anna.b@example.com").await.expect(422);
    assert!(early.body["error"]["fields"]["address"].is_string());

    let shared = c.shared().await;
    o.delete(&shared, "?permanent=true").await.expect(202);
    w.provision_and_rest().await;
    create(w, &o.token, ANNA).await.expect(202);
    w.provision().await;
    c.undo("team@example.com")
        .await
        .expect_error(409, "ADDRESS_TAKEN");
    for (address, text) in [
        ("anna.b@example.net", "same domain"),
        ("no address", "complete"),
    ] {
        let reply = c.undo_as(address).await.expect(422);
        let said = reply.body["error"]["fields"]["address"].to_string();
        assert!(said.contains(text), "{address}: {}", reply.body);
    }
    c.undo_as("ben@example.com")
        .await
        .expect_error(409, "ADDRESS_TAKEN");
    let back = c.undo_as("Anna.B@example.com").await.expect(202);
    assert_eq!(back.data()["address"], "anna.b@example.com");
    assert_eq!(back.data()["handed_over"], Value::Null);
    let aliases = json!(["a.berg@example.com", "sales@example.com"]);
    assert_eq!(back.data()["aliases"], aliases);
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    o.nobody_has_the_mail_of_others().await;
    let anna = w.engine.account("anna.b@example.com").unwrap();
    assert_eq!(anna.mark, o.anna.parse().ok());
    assert_eq!(anna.settings.access, AccountAccess::Full);
}

#[tokio::test]
#[ignore = "needs services"]
async fn somebody_new_has_the_address_that_the_shared_mailbox_gave_away() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    w.provision().await;
    let shared = c.shared().await;
    o.delete(&shared, "?release_address=true").await.expect(202);
    w.provision_and_rest().await;
    create(w, &o.token, ANNA).await.expect(202);
    c.undo("team@example.com")
        .await
        .expect_error(409, "ADDRESS_TAKEN");
    let back = c.undo_as("anna.b@example.com").await.expect(202);
    assert_eq!(back.data()["address"], "anna.b@example.com");
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    o.nobody_has_the_mail_of_others().await;
}

/// After a wrong clock each table is corrected on its own, in several steps.
#[tokio::test]
#[ignore = "needs services"]
async fn the_names_are_found_whatever_the_clock_did() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    w.provision().await;
    w.sql(
        "UPDATE mail.former_names SET until = now() - interval '1 hour' * random();
         UPDATE mail.mailboxes SET address_free_at = now() WHERE address_free_at IS NOT NULL",
    )
    .await;
    let shared = c.shared().await;
    let back = c.undo("team@example.com").await.expect(202);
    let aliases = json!(["a.berg@example.com", "sales@example.com"]);
    assert_eq!(back.data()["aliases"], aliases);
    let team = o.show(&shared).await;
    assert_eq!(
        (&team["address"], &team["aliases"]),
        (&json!("team@example.com"), &json!([]))
    );
    for _ in 0..2 {
        o.due().await;
        w.provision().await;
    }
    o.nobody_has_the_mail_of_others().await;

    // Also when only the address was given away, and a name from before stays away.
    o.set_aliases(&o.anna, &["sales"]).await.expect(200);
    w.provision().await;
    o.delete(&o.anna, "?release_address=true").await.expect(202);
    w.provision_and_rest().await;
    w.sql("UPDATE mail.former_names SET until = now() - interval '1 hour' * random()")
        .await;
    let back = o.post(&o.anna, "restore", json!({})).await.expect(200);
    assert_eq!(back.data()["aliases"], json!(["sales@example.com"]));
    // What was the person's for a while does not come back to the colleagues.
    w.provision().await;
    o.set_aliases(&o.anna, &[]).await.expect(200);
    o.delete(&shared, "?release_address=true").await.expect(202);
    w.provision_and_rest().await;
    let back = o.post(&shared, "restore", json!({})).await.expect(200);
    assert_eq!(back.data()["aliases"], json!([]));
}

/// The copy replaces the password in the moment in which somebody takes the hand-over back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs services"]
async fn the_password_goes_while_it_is_taken_back() {
    let c = colleagues().await;
    c.hand_over(c.with_old_mail()).await.expect(202);
    let w = &c.o.w;
    let mut copy = w.root.begin().await.unwrap();
    sqlx::query("UPDATE mail.handovers SET password_gone = true")
        .execute(&mut *copy)
        .await
        .unwrap();
    let (undone, ()) = tokio::join!(c.undo("team@example.com"), async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        copy.commit().await.unwrap();
    });
    undone.expect(202);
    let waits = "SELECT count(*) FROM mail.mailboxes WHERE awaiting_password";
    assert_eq!(c.o.count(waits).await, 1);
}

/// The copy replaces the password and ends two-step sign-in. Whoever comes back has to hear that
/// the new password alone opens everything.
#[tokio::test]
#[ignore = "needs services"]
async fn whoever_comes_back_hears_that_two_step_sign_in_is_off() {
    for by_link in [true, false] {
        let c = colleagues().await;
        let w = &c.o.w;
        let secret = Some("JBSWY3DPEHPK3PXP".to_owned());
        {
            let mut accounts = w.engine.accounts.lock().unwrap();
            let anna = accounts.get_mut(ANNA).unwrap();
            (anna.two_step, anna.two_step_secret) = (true, secret);
        }
        w.provision_later().await;
        let on = "SELECT count(*) FROM mail.mailboxes WHERE id = $1 AND two_step";
        let id: Uuid = c.o.anna.parse().unwrap();
        assert_eq!(w.count(on, id).await, 1);
        c.write(2);
        c.hand_over(c.with_old_mail()).await.expect(202);
        for _ in 0..3 {
            w.provision_later().await;
        }
        w.deliver().await;
        c.undo("team@example.com").await.expect(202);
        assert_eq!(w.count(on, id).await, 0);
        w.provision_later().await;
        w.deliver().await;
        if by_link {
            opens_an_invitation(w, &c.o.token, &c.o.anna).await;
        } else {
            let body = json!({"password": "harbour-quilt-meadow-77"});
            c.o.post(&c.o.anna, "password", body).await.expect(202);
            w.provision_later().await;
        }
        assert!(!w.engine.account(ANNA).unwrap().two_step);
        let sent = w.deliver().await;
        let told = sent
            .iter()
            .find(|one| one.to == ANNA && one.text.contains("Two-step sign-in is off"));
        let told = told.unwrap_or_else(|| panic!("nobody says it: {by_link}"));
        assert!(told.text.contains("/mailbox/security"));
    }
}

// The worker and the mail server fail -----------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_worker_can_die_at_every_step() {
    // First every step, then in larger ones, as there are hundreds.
    let mut steps = (1..60).chain((60..).step_by(7)).enumerate();
    loop {
        // A sign-in is good for ten minutes only.
        let c = colleagues().await;
        let (o, w) = (&c.o, &c.o.w);
        c.write(17);
        w.sql("UPDATE billing.plans SET shared_mailboxes = 1000")
            .await;
        for (deaths, polls) in steps.by_ref().take(20) {
            c.hand_over(c.with_old_mail()).await.expect(202);
            let mut died = false;
            // Dies again and again at the same place, and then lives.
            for _ in 0..3 {
                died |= o.dies_after(polls).await;
                o.nobody_has_the_mail_of_others().await;
                // Open only for the worker, and the database knows.
                let open = !w.engine.letters.lock().unwrap().open.is_empty();
                let known = o
                    .count("SELECT count(*) FROM mail.handovers WHERE open_there")
                    .await;
                assert!(!open || known == 1, "{polls}");
                if o.count("SELECT count(*) FROM mail.handovers WHERE address_moved_at IS NULL")
                    .await
                    == 0
                {
                    create(w, &o.token, ANNA).await.expect(409);
                }
                o.due().await;
            }
            for _ in 0..2 {
                w.provision().await;
                o.due().await;
            }
            w.provision().await;
            c.nothing_is_open();
            c.all_copied(ANNA);
            let handed = c.anna().await["handed_over"].clone();
            assert_eq!(handed["old_mail"], "done", "{polls}");
            assert_eq!(handed["copied"], 17, "{polls}");
            assert_eq!(w.engine.members(ANNA).unwrap().len(), 2, "{polls}");

            let shared = c.shared().await;
            c.undo("team@example.com").await.expect(202);
            for _ in 0..3 {
                died |= o.dies_after(polls).await;
                // Until the mail server has the new address of the shared mailbox, mail still goes to
                // the colleagues, who had it until now. Nobody else gets any.
                let still: Vec<_> = o.names_of_others().await;
                let had = [ANNA, "a.berg@example.com", "sales@example.com"];
                for (name, holder) in &still {
                    assert_eq!(holder.to_string(), shared, "{polls}: {name}");
                    assert!(had.contains(&name.as_str()), "{polls}: {name}");
                }
                let moved = w.engine.account("team@example.com").is_some();
                assert!(!moved || still.is_empty(), "{polls}: {still:?}");
                o.due().await;
            }
            for _ in 0..2 {
                w.provision().await;
                o.due().await;
            }
            w.provision().await;
            o.nobody_has_the_mail_of_others().await;
            assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full), "{polls}");
            c.nothing_is_open();
            assert_eq!(
                o.count("SELECT count(*) FROM mail.mailboxes WHERE server_work")
                    .await,
                0
            );
            o.delete(&shared, "?permanent=true").await.expect(202);
            w.provision_and_rest().await;
            w.sql("DELETE FROM mail.former_names; DELETE FROM mail.mailboxes WHERE status = 'deleted'")
                .await;
            if !died {
                assert!(deaths > 60, "{deaths}");
                return;
            }
        }
    }
}

/// The mail server gives mail to names that nobody has to the mailbox for that. So there must be
/// none while an address goes from one mailbox to another, wherever the worker dies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn mail_in_between_never_goes_to_the_mailbox_for_unknown_names() {
    let mut steps = (1..30).chain((30..).step_by(4));
    loop {
        // A sign-in is good for ten minutes only.
        let begun = Instant::now();
        let c = colleagues().await;
        let (o, w) = (&c.o, &c.o.w);
        w.sql("UPDATE billing.plans SET shared_mailboxes = 1000")
            .await;
        let second = active(w, &o.token, "example.net").await;
        let path = format!("/domains/{second}/main");
        call(w, &o.token, "PUT", &path, json!({"main": o.domain}))
            .await
            .expect(200);
        let path = format!("/domains/{}/catch-all", o.domain);
        call(w, &o.token, "PUT", &path, json!({"mailbox": c.carl}))
            .await
            .expect(200);
        w.provision_later().await;
        for polls in steps.by_ref().take(15) {
            let body = json!({"members": [c.ben], "old_mail": false});
            c.hand_over(body).await.expect(202);
            let mut died = c.nothing_unknown_dies(polls).await;
            let shared = c.shared().await;
            c.undo("team@example.com").await.expect(202);
            died |= c.nothing_unknown_dies(polls).await;
            o.delete(&shared, "?permanent=true").await.expect(202);
            w.provision_and_rest().await;
            w.sql("DELETE FROM mail.former_names; DELETE FROM mail.mailboxes WHERE status = 'deleted'")
                .await;
            if !died {
                assert!(polls > 60, "{polls}");
                return;
            }
            if begun.elapsed() > Duration::from_secs(300) {
                break;
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn unknown_names_have_their_mailbox_during_all_other_work() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let path = format!("/domains/{}/catch-all", o.domain);
    call(w, &o.token, "PUT", &path, json!({"mailbox": c.carl}))
        .await
        .expect(200);
    w.provision_later().await;
    let settings = "SELECT settings_revision FROM mail.domains";
    let before = o.count(settings).await;
    // Whoever gives a name away for good has no mail in between.
    o.rename(&o.anna, "anna.b@example.com").await.expect(202);
    w.provision().await;
    o.delete(&o.anna, "?release_address=true").await.expect(202);
    w.provision_and_rest().await;
    o.post(&o.anna, "restore", json!({})).await.expect(200);
    w.provision().await;
    assert_eq!(o.count(settings).await, before);

    // The domain is off on the mail server and waits for its mailboxes: they do not wait for it.
    let body = json!({"members": [c.ben], "old_mail": false});
    c.hand_over(body).await.expect(202);
    w.sql("UPDATE mail.domains SET engine_enabled = false, next_run_at = 'infinity'")
        .await;
    w.provision().await;
    let arrived = "SELECT count(*) FROM mail.handovers WHERE address_moved_at IS NOT NULL";
    assert_eq!(o.count(arrived).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_copy_waits_for_what_goes_first() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    c.write(20);
    c.hand_over(c.with_old_mail()).await.expect(202);
    let unavailable = MailError::Unavailable("no answer".into());
    {
        let mut letters = w.engine.letters.lock().unwrap();
        (letters.works_for, letters.fails) = (Some(7), Some(unavailable));
    }
    w.provision().await;
    c.nothing_is_open();
    let waits = "SELECT extract(epoch FROM next_run_at - now())::bigint FROM mail.handovers";
    assert!(o.count(waits).await >= 6, "the server may still work on it");
    // The shared mailbox is suspended, the domain is, or a move closes it soon.
    let shared = c.shared().await;
    let quiet = async |what: &str| {
        w.engine.letters.lock().unwrap().fails = None;
        let before = w.engine.letters.lock().unwrap().opened;
        o.due().await;
        w.provision().await;
        assert_eq!(w.engine.letters.lock().unwrap().opened, before, "{what}");
        assert_eq!(
            c.anna().await["handed_over"]["old_mail"],
            "copying",
            "{what}"
        );
        c.nothing_is_open();
    };
    let reason = json!({"reason": "admin"});
    o.post(&shared, "suspend", reason).await.expect(200);
    quiet("suspended").await;
    o.post(&shared, "restore", Value::Null).await.expect(200);
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    quiet("moving").await;
    w.sql("UPDATE mail.domains SET moving_since = NULL").await;
    // Deleting the closed mailbox does not stop it, and waits for it.
    o.delete(&o.anna, "?permanent=true").await.expect(202);
    o.due().await;
    let worker = w.mailbox_worker();
    while worker
        .run_once(resellermail_mailboxes::Lane::Urgent)
        .await
        .unwrap()
    {}
    assert!(w.engine.account(&c.closed()).is_some());
    w.provision().await;
    assert_eq!(c.copies(ANNA).len(), 20);
    c.nothing_is_open();
    o.due().await;
    w.provision().await;
    assert!(
        w.engine.account(&c.closed()).is_none(),
        "now it is destroyed"
    );
    assert_eq!(o.count("SELECT count(*) FROM mail.handovers").await, 0);
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_copy_that_cannot_be_made_ends_with_a_reason() {
    type Change = fn(&mut crate::internet::Letters);
    let cases: [(&str, i64, Change); 4] = [
        ("encrypted", 0, |letters| letters.encrypted = true),
        ("full", 8, |letters| letters.used = 0),
        ("messages_refused", 19, |letters| {
            letters.refused = vec!["letter 5".into()];
        }),
        ("other", 0, |letters| {
            letters.fails = Some(MailError::Conflict("no".into()));
        }),
    ];
    for (problem, copied, change) in cases {
        let c = colleagues().await;
        let (o, w) = (&c.o, &c.o.w);
        c.write(20);
        change(&mut w.engine.letters.lock().unwrap());
        c.hand_over(c.with_old_mail()).await.expect(202);
        if problem == "full" {
            // Room for the first eight below 90 percent, which come together, and not for the next.
            w.sql("UPDATE mail.mailboxes SET quota_bytes = 10485760 WHERE kind = 'shared'")
                .await;
            w.engine.letters.lock().unwrap().used = 9_437_184 - 9 * LETTER_BYTES;
        }
        for _ in 0..8 {
            w.provision().await;
            o.due().await;
        }
        let handed = c.anna().await["handed_over"].clone();
        assert_eq!(handed["old_mail"], "failed", "{problem}");
        assert_eq!(handed["old_mail_problem"], problem);
        c.nothing_is_open();
        let found = c.copies(ANNA).len();
        assert_eq!(i64::try_from(found).unwrap(), copied, "{problem}");
        // It works on, and can be taken back.
        assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
        c.undo("team@example.com").await.expect(202);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_shared_mailbox_can_go_during_the_copy() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    c.write(20);
    c.hand_over(c.with_old_mail()).await.expect(202);
    {
        let mut letters = w.engine.letters.lock().unwrap();
        letters.fails = Some(MailError::Unavailable("no answer".into()));
    }
    w.provision().await;
    o.delete(&c.shared().await, "").await.expect(202);
    w.engine.letters.lock().unwrap().fails = None;
    o.due().await;
    w.provision().await;
    let handed = c.anna().await["handed_over"].clone();
    assert_eq!(handed["old_mail_problem"], "shared_deleted");
    c.nothing_is_open();
    // Restoring a deleted mailbox that was handed over opens nothing.
    o.delete(&o.anna, "").await.expect(202);
    let other = json!({"address": "x@example.com"});
    o.post(&o.anna, "restore", other).await.expect(422);
    let back = o.post(&o.anna, "restore", Value::Null).await.expect(200);
    assert!(!back.data()["handed_over"].is_null());
    o.due().await;
    w.provision().await;
    assert_eq!(w.engine.access(&c.closed()), Some(AccountAccess::Refused));
}

/// Whoever gets the address could ask for a new password of the portal, and would get in as the
/// person who has left.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_gets_an_address_that_signs_in_to_a_portal() {
    let c = colleagues().await;
    let (o, w) = (&c.o, &c.o.w);
    let new_mail = json!({"members": [c.ben], "old_mail": false});
    // Of the provider, so the customer does not see this person in the portal.
    let user = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let is = async |email: &str, status: &str| {
        sqlx::query("UPDATE identity.users SET email = $2, status = $3 WHERE id = $1")
            .bind(user.id)
            .bind(email)
            .bind(status)
            .execute(&w.root)
            .await
            .unwrap();
    };
    for email in [ANNA, "anna+portal@example.com", "sales@example.com"] {
        is(email, "active").await;
        for reply in [
            c.hand_over(new_mail.clone()).await,
            o.release(&o.anna).await,
        ] {
            let refused = reply.expect(409);
            let message = refused.body["error"]["message"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(message.contains("portal"), "{email}: {message}");
        }
        let anna = c.anna().await;
        assert_eq!(anna["status"], "active", "{email}");
        assert_eq!(anna["handed_over"], Value::Null, "{email}");
    }
    // Other people, and whoever is blocked: that password cannot be replaced.
    is("anna@example.org", "active").await;
    is(ANNA, "blocked").await;
    c.hand_over(new_mail).await.expect(202);
}
