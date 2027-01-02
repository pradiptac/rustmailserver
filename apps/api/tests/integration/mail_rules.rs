//! Mail rules of a company: who may set them, what reaches the mail server, mailboxes that are
//! only for the inside, and copies for a supervisor.

use std::collections::BTreeMap;

use resellermail_notifications::Message;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api_keys::with_api_access,
    domains::{active, id_of},
    mailboxes::{call, create, forward, ready},
    world::{Home, Reply, World},
};

struct Company {
    w: World,
    customer: Uuid,
    /// Of an administrator.
    token: String,
    /// Mailboxes at example.com by the first part.
    people: BTreeMap<&'static str, String>,
}

async fn company() -> Company {
    let (w, customer, token, _) = ready().await;
    let mut people = BTreeMap::new();
    for name in ["anna", "ben", "carla"] {
        let made = create(&w, &token, &format!("{name}@example.com")).await;
        people.insert(name, id_of(made.expect(202).data()));
    }
    w.provision().await;
    Company {
        w,
        customer,
        token,
        people,
    }
}

fn spam(how: &str) -> Value {
    json!({"footer": null, "attachments": null, "names": null, "spam": how})
}

impl Company {
    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.w, &self.token, method, path, body).await
    }
    fn rules(&self) -> String {
        format!("/customers/{}/mail-rules", self.customer)
    }
    fn mailbox(&self, name: &str) -> String {
        format!("/mailboxes/{}", self.people[name])
    }
    fn id(&self, name: &str) -> &str {
        &self.people[name]
    }
    async fn shown(&self) -> Value {
        let reply = self.call("GET", &self.rules(), Value::Null).await;
        reply.expect(200).data().clone()
    }
    async fn sender(&self, sender: &str, kind: &str) -> Reply {
        let path = format!("{}/senders", self.rules());
        let body = json!({"sender": sender, "kind": kind});
        self.call("POST", &path, body).await
    }
    async fn inside(&self, name: &str, on: bool) -> Reply {
        let body = json!({"inside_only": on});
        self.call("PATCH", &self.mailbox(name), body).await
    }
    async fn copies(&self, of: &str, to: &[&str], incoming: bool, outgoing: bool) -> Reply {
        let to: Vec<&str> = to.iter().map(|name| self.id(name)).collect();
        let body =
            json!({"to": to, "incoming": incoming, "outgoing": outgoing, "staff_told": true});
        self.call("PUT", &format!("{}/copies", self.mailbox(of)), body)
            .await
    }
    async fn write(&self) {
        let worker = self.w.rule_worker();
        while worker.run_once().await.unwrap() {}
    }
    /// What the mail server has for example.com: list, key and value.
    fn there(&self) -> BTreeMap<String, String> {
        self.of("example.com")
    }
    fn of(&self, domain: &str) -> BTreeMap<String, String> {
        let all = self.w.engine.company_rules.lock().unwrap();
        let found = all.get(domain).cloned().unwrap_or_default();
        found
            .into_iter()
            .map(|((list, key), value)| (format!("{list} {key}"), value))
            .collect()
    }
    /// The number of somebody in the lists.
    fn number(&self, address: &str) -> String {
        let id = self.w.engine.account(address).unwrap().id;
        resellermail_mail_engine::number_of(&id)
            .unwrap()
            .to_string()
    }
    fn list(&self, name: &str) -> Option<String> {
        self.there().remove(&format!("{name} example.com"))
    }
    async fn to_owners(&self, subject: &str) -> Vec<Message> {
        let mut all = self.w.deliver().await;
        all.retain(|message| message.subject.contains(subject));
        all
    }
    async fn details(&self, action: &str) -> Vec<(String, Value)> {
        sqlx::query_as(
            "SELECT resource_id::text, detail FROM audit.audit_logs WHERE action = $1 ORDER BY id",
        )
        .bind(action)
        .fetch_all(&self.w.root)
        .await
        .unwrap()
    }
    async fn refused(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.w.root)
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn rules_reach_the_mail_server_and_go_again() {
    let c = company().await;
    let fresh = c.shown().await;
    assert_eq!(fresh["footer"], Value::Null);
    assert_eq!(fresh["spam"], "normal");
    assert_eq!(fresh["state"], "active");
    assert_eq!(fresh["changed_at"], Value::Null);
    assert_eq!(fresh["may_change"], true);
    assert!(fresh["suggested_attachments"].as_array().unwrap().len() > 20);

    let all = json!({
        "footer": {"text": "Acme <Ltd>\nConfidential", "everywhere": true},
        "attachments": {"blocked": [".EXE", "js", "exe"]},
        "names": {"action": "junk", "people": [
            {"name": "Ann  Director", "allowed": ["Ann@Home.Example", "anna@example.com"]}]},
        "spam": "strict",
    });
    let set = c.call("PUT", &c.rules(), all.clone()).await.expect(200);
    assert_eq!(set.data()["state"], "pending");
    assert_eq!(
        set.data()["attachments"]["blocked"],
        json!(["exe", "js"]),
        "{}",
        set.body
    );
    assert!(c.there().is_empty());
    c.write().await;
    assert_eq!(c.shown().await["state"], "active");
    let there = c.there();
    let values: Vec<&str> = there.values().map(String::as_str).collect();
    for part in [
        "Acme <Ltd>\r\nConfidential",
        "Acme &lt;Ltd&gt;<br>Confidential",
        "strict",
    ] {
        assert!(values.contains(&part), "{part}: {there:?}");
    }
    assert!(values.iter().any(|value| value.contains("ann director")));

    // The same again is no change: no entry, and no work.
    let again = c.call("PUT", &c.rules(), all).await.expect(200);
    assert_eq!(again.data()["state"], "active");
    assert_eq!(c.details("mail_rules.changed").await.len(), 1);
    // The audit log names no person and no private address.
    let detail = c.details("mail_rules.changed").await[0].1.to_string();
    assert!(!detail.to_lowercase().contains("home.example"), "{detail}");

    for part in ["footer", "attachments", "names", "spam"] {
        let path = format!("{}/off", c.rules());
        c.call("POST", &path, json!({"part": part}))
            .await
            .expect(200);
        c.call("POST", &path, json!({"part": part}))
            .await
            .expect(200);
    }
    assert_eq!(c.details("mail_rules.off").await.len(), 4);
    c.write().await;
    assert_eq!(c.there(), BTreeMap::new(), "nothing stays of no rules");
    // The company itself needs no email about what it did.
    assert!(c.to_owners("rule for your mail").await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_rules_are_refused_and_change_nothing() {
    let c = company().await;
    let with = |part: &str, value: Value| {
        let mut body = spam("normal");
        body[part] = value;
        body
    };
    let one = |name: &str, allowed: Value| {
        with(
            "names",
            json!({"action": "warn", "people": [{"name": name, "allowed": allowed}]}),
        )
    };
    for (body, field) in [
        (with("footer", json!({"text": ""})), "footer.text"),
        (
            with("footer", json!({"text": "x".repeat(1001)})),
            "footer.text",
        ),
        (
            with("attachments", json!({"blocked": []})),
            "attachments.blocked",
        ),
        (
            with("attachments", json!({"blocked": ["a|b"]})),
            "attachments.blocked",
        ),
        (one("Ann", json!(["a@home.example"])), "names.people"),
        (
            one("Ann | Director", json!(["a@home.example"])),
            "names.people",
        ),
        (
            one("Ann = Director", json!(["a@home.example"])),
            "names.people",
        ),
        (one("Ann Director", json!([])), "names.people"),
        (one("Ann Director", json!(["home.example"])), "names.people"),
    ] {
        let reply = c.call("PUT", &c.rules(), body.clone()).await.expect(422);
        let fields = reply.body["error"]["fields"].as_object().unwrap();
        assert!(fields.contains_key(field), "{body}: {}", reply.body);
    }
    // Forgotten is not the same as off.
    for missing in ["footer", "attachments", "names", "spam"] {
        let mut body = spam("normal");
        body.as_object_mut().unwrap().remove(missing);
        c.call("PUT", &c.rules(), body).await.expect(422);
    }
    let many: Vec<String> = (0..101).map(|n| format!("x{n}")).collect();
    let many = with("attachments", json!({"blocked": many}));
    c.call("PUT", &c.rules(), many).await.expect(422);
    assert_eq!(c.shown().await["changed_at"], Value::Null);
}

#[tokio::test]
#[ignore = "needs services"]
async fn senders_are_blocked_and_allowed() {
    let c = company().await;
    let first = c.sender("Shop.Example", "blocked").await.expect(201);
    assert_eq!(first.data()["sender"], "@shop.example");
    let again = c.sender("@shop.example", "blocked").await.expect(200);
    assert_eq!(again.data()["id"], first.data()["id"]);
    c.sender("Good@Shop.Example", "allowed").await.expect(201);
    for (sender, kind) in [
        ("shop.example", "allowed"),
        ("example.com", "blocked"),
        ("anna@example.com", "blocked"),
        ("not a sender", "blocked"),
        ("a|b@shop.example", "blocked"),
        ("", "blocked"),
    ] {
        let reply = c.sender(sender, kind).await.expect(422);
        assert!(
            reply.body["error"]["fields"]["sender"].is_string(),
            "{sender}"
        );
    }
    c.write().await;
    assert_eq!(c.list("blocked").as_deref(), Some("|@shop.example|"));
    assert_eq!(c.list("allowed").as_deref(), Some("|good@shop.example|"));
    let shown = c.shown().await;
    assert_eq!(shown["senders"], json!({"blocked": 1, "allowed": 1}));

    let path = format!("{}/senders", c.rules());
    let found = c
        .call("GET", &format!("{path}?search=GOOD"), Value::Null)
        .await;
    assert_eq!(found.expect(200).data().as_array().unwrap().len(), 1);
    let found = c
        .call("GET", &format!("{path}?kind=blocked"), Value::Null)
        .await;
    assert_eq!(found.expect(200).data()[0]["sender"], "@shop.example");
    // Pages go on where the last one ended.
    let page = c
        .call("GET", &format!("{path}?limit=1"), Value::Null)
        .await
        .expect(200);
    let next = page.body["page"]["next_cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .call("GET", &format!("{path}?limit=1&cursor={next}"), Value::Null)
        .await;
    assert_eq!(page.expect(200).data()[0]["sender"], "@shop.example");

    // The address of a person stands in the log only in short.
    let detail = c.details("mail_rules.sender_added").await[1].1.to_string();
    assert!(!detail.contains("good@shop.example"), "{detail}");

    let one = format!("{path}/{}", first.data()["id"].as_str().unwrap());
    c.call("DELETE", &one, Value::Null).await.expect(204);
    c.call("DELETE", &one, Value::Null).await.expect(204);
    assert_eq!(c.details("mail_rules.sender_removed").await.len(), 1);
    c.write().await;
    assert_eq!(c.list("blocked"), None);

    sqlx::query(
        "INSERT INTO mail.rule_senders (id, customer_id, sender, kind)
         SELECT gen_random_uuid(), $1, '@s' || n || '.example', 'blocked' FROM generate_series(1, 500) n",
    )
    .bind(c.customer)
    .execute(&c.w.root)
    .await
    .unwrap();
    c.sender("late.example", "blocked")
        .await
        .expect_error(409, "CONFLICT");
    c.sender("late.example", "allowed").await.expect(201);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_else_sets_rules_and_those_above_can_end_them() {
    let c = company().await;
    let reseller = c.w.reseller(None).await;
    let stranger = c.w.reseller(None).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(reseller)
        .bind(c.customer)
        .execute(&c.w.root)
        .await
        .unwrap();
    let above =
        c.w.user(Home::Master(reseller), "MASTER_RESELLER_ADMIN")
            .await;
    let above = c.w.sign_in(&above).await;
    let other =
        c.w.user(Home::Master(stranger), "MASTER_RESELLER_ADMIN")
            .await;
    let other = c.w.sign_in(&other).await;
    let neighbour = c.w.customer(Some(reseller)).await;
    let neighbour_admin = c.w.user(Home::Customer(neighbour), "CUSTOMER_ADMIN").await;
    let neighbour_admin = c.w.sign_in_reply(&neighbour_admin).await.token();

    c.call("PUT", &c.rules(), spam("strict")).await.expect(200);
    let sender = c.sender("shop.example", "blocked").await.expect(201);
    c.copies("anna", &["ben"], true, false).await.expect(200);
    c.w.deliver().await;
    let one = format!(
        "{}/senders/{}",
        c.rules(),
        sender.data()["id"].as_str().unwrap()
    );
    let senders = format!("{}/senders", c.rules());
    let copies = format!("{}/copies", c.mailbox("anna"));
    let off = format!("{}/off", c.rules());
    let block = json!({"sender": "x.example", "kind": "blocked"});
    let requests = [
        ("PUT", c.rules(), spam("gentle")),
        ("POST", senders.clone(), block.clone()),
        ("DELETE", one, Value::Null),
        ("PUT", copies.clone(), json!({"to": []})),
    ];
    for token in [&other, &neighbour_admin] {
        for (method, path, body) in &requests {
            call(&c.w, token, method, path, body.clone())
                .await
                .expect(404);
        }
        for path in [&c.rules(), &senders, &copies] {
            call(&c.w, token, "GET", path, Value::Null)
                .await
                .expect(404);
        }
        call(&c.w, token, "POST", &off, json!({"part": "spam"}))
            .await
            .expect(404);
    }
    for (method, path, body) in &requests {
        call(&c.w, &above, method, path, body.clone())
            .await
            .expect_error(403, "FORBIDDEN");
    }
    // The ID of a sender of somebody else says nothing in the own company, and removes nothing.
    let foreign = format!(
        "/customers/{neighbour}/mail-rules/senders/{}",
        sender.data()["id"].as_str().unwrap()
    );
    call(&c.w, &neighbour_admin, "DELETE", &foreign, Value::Null)
        .await
        .expect(204);
    let shown = call(&c.w, &above, "GET", &c.rules(), Value::Null)
        .await
        .expect(200);
    assert_eq!(shown.data()["senders"]["blocked"], 1);
    assert_eq!(shown.data()["may_change"], false);
    let shown = call(&c.w, &above, "GET", &copies, Value::Null)
        .await
        .expect(200);
    assert_eq!(shown.data()["may_change"], false);

    // Nor does a mailbox of another company get copies.
    let domain = active(&c.w, &neighbour_admin, "neighbour.test").await;
    assert!(!domain.is_empty());
    let eve = create(&c.w, &neighbour_admin, "eve@neighbour.test")
        .await
        .expect(202);
    c.w.provision().await;
    let body = json!({"to": [id_of(eve.data())], "incoming": true, "staff_told": true});
    let reply = c.call("PUT", &copies, body).await.expect(422);
    assert!(reply.body["error"]["fields"]["to"].is_string());

    // What does harm can be switched off from above, and the company hears of it.
    for (part, text) in [
        ("spam", "spam filter"),
        ("senders", "blocked and allowed senders"),
        ("copies", "copies of mail"),
    ] {
        call(&c.w, &above, "POST", &off, json!({"part": part}))
            .await
            .expect(200);
        let all = c.w.deliver().await;
        let told = all
            .iter()
            .find(|m| m.subject == "A rule for your mail was switched off");
        assert!(told.unwrap().text.contains(text), "{part}");
        let owner = all
            .iter()
            .any(|m| m.subject.starts_with("Nobody gets copies"));
        assert_eq!(owner, part == "copies");
    }
    let shown = c.shown().await;
    assert_eq!(shown["copied"], 0);
    assert_eq!(shown["senders"]["blocked"], 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_of_the_company_sets_rules_but_no_copies() {
    let c = company().await;
    let boss = c.w.user(Home::Customer(c.customer), "CUSTOMER_ADMIN").await;
    with_api_access(&c.w, c.customer).await;
    let key =
        c.w.api_key(boss.id, &["mailboxes:manage", "mailboxes:read"])
            .await;
    call(&c.w, &key, "PUT", &c.rules(), spam("gentle"))
        .await
        .expect(200);
    let copies = format!("{}/copies", c.mailbox("anna"));
    let body = json!({"to": [c.id("ben")], "incoming": true, "staff_told": true});
    call(&c.w, &key, "PUT", &copies, body)
        .await
        .expect_error(403, "FORBIDDEN");
    let shown = call(&c.w, &key, "GET", &copies, Value::Null)
        .await
        .expect(200);
    assert_eq!(shown.data()["may_change"], false);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_for_the_inside_is_known_by_all_its_addresses() {
    let c = company().await;
    c.inside("carla", true).await.expect(200);
    let aliases = format!("{}/aliases", c.mailbox("carla"));
    let body = json!({"aliases": ["orders"]});
    c.call("PUT", &aliases, body).await.expect(200);
    c.w.provision().await;
    c.write().await;
    let number = c.number("carla@example.com");
    let inside = c.list("inside").unwrap();
    for part in [number.as_str(), "carla@example.com", "orders@example.com"] {
        assert!(inside.contains(&format!("|{part}|")), "{part}: {inside}");
    }
    let shown = c
        .call("GET", &c.mailbox("carla"), Value::Null)
        .await
        .expect(200);
    assert_eq!(shown.data()["inside_only"], true);
    for (filter, count) in [("true", 1), ("false", 2)] {
        let path = format!("/mailboxes?inside_only={filter}");
        let found = c.call("GET", &path, Value::Null).await.expect(200);
        let found = found.data().as_array().unwrap().clone();
        assert_eq!(found.len(), count);
        assert!(
            found
                .iter()
                .all(|one| one["inside_only"] == json!(filter == "true"))
        );
    }
    assert_eq!(c.shown().await["inside_only"], 1);

    // An alias less: a new owner of that name must not be closed for the outside.
    c.call("PUT", &aliases, json!({"aliases": []}))
        .await
        .expect(200);
    c.w.provision().await;
    c.write().await;
    assert!(!c.list("inside").unwrap().contains("orders@"));
    // Closed for a while, and deleted: it stays in the list, and leaves it with the mailbox.
    c.call("DELETE", &c.mailbox("carla"), Value::Null)
        .await
        .expect(200);
    c.w.provision().await;
    c.write().await;
    assert!(c.list("inside").is_some(), "it can still come back");
    c.inside("ben", true).await.expect(200);
    c.inside("ben", false).await.expect(200);
    c.write().await;
    let detail = c.details("mailbox.changed").await;
    assert!(
        detail.iter().any(|(_, d)| d["to"]["inside_only"] == true),
        "{detail:?}"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn strangers_do_not_reach_the_inside_through_a_list() {
    let c = company().await;
    let (anna, carla) = (c.id("anna"), c.id("carla"));
    let list = json!({"address": "all@example.com", "members": [anna, carla], "everyone": true});
    let list = c.call("POST", "/lists", list).await.expect(202);
    let list = format!("/lists/{}", id_of(list.data()));
    let sales = forward(&c.w, &c.token, "sales@example.com", &["carla@example.com"]).await;
    let sales = format!("/forwarders/{}", id_of(sales.expect(202).data()));
    c.w.provision().await;

    let refused = c.inside("carla", true).await.expect_error(409, "CONFLICT");
    let text = refused.body["error"]["message"].as_str().unwrap();
    assert!(
        text.contains("all@example.com") && text.contains("sales@example.com"),
        "{text}"
    );
    let other = json!({"destinations": ["anna@example.com"]});
    c.call("PATCH", &sales, other).await.expect(200);
    // Now only people of the company write to the list.
    c.call("PATCH", &list, json!({"internal_only": true}))
        .await
        .expect(200);
    c.inside("carla", true).await.expect(200);

    // And none of these ways can be opened again.
    let back = json!({"destinations": ["carla@example.com"]});
    let refused = c
        .call("PATCH", &sales, back)
        .await
        .expect_error(409, "CONFLICT");
    assert!(refused.body.to_string().contains("carla@example.com"));
    c.call("PATCH", &list, json!({"internal_only": false}))
        .await
        .expect_error(409, "CONFLICT");
    forward(&c.w, &c.token, "new@example.com", &["carla@example.com"])
        .await
        .expect_error(409, "CONFLICT");
    let open = json!({"address": "open@example.com", "members": [anna]});
    let open = c.call("POST", "/lists", open).await.expect(202);
    let members = format!("/lists/{}/members", id_of(open.data()));
    c.call("PUT", &members, json!({"members": [anna, carla]}))
        .await
        .expect_error(409, "CONFLICT");
    c.inside("carla", false).await.expect(200);
    c.call("PUT", &members, json!({"members": [anna, carla]}))
        .await
        .expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_is_copied_hears_of_it() {
    let c = company().await;
    let path = format!("{}/copies", c.mailbox("anna"));
    let without = json!({"to": [c.id("ben")], "incoming": true});
    let reply = c.call("PUT", &path, without).await.expect(422);
    assert!(reply.body["error"]["fields"]["staff_told"].is_string());
    let reply = c.copies("anna", &["ben"], false, false).await.expect(422);
    assert!(reply.body["error"]["fields"]["incoming"].is_string());
    c.copies("anna", &["anna"], true, true).await.expect(422);
    assert!(c.to_owners("opies of the mail").await.is_empty());

    let set = c.copies("anna", &["ben"], true, true).await.expect(200);
    assert_eq!(set.data()["to"][0]["address"], "ben@example.com");
    assert_eq!(set.data()["state"], "pending");
    let told = c.to_owners("Copies of the mail of anna@example.com").await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].to, "anna@example.com");
    assert!(told[0].text.contains("ben@example.com"));
    assert!(
        told[0]
            .text
            .contains("mail that arrives and mail that you send")
    );
    c.write().await;
    let number = c.number("anna@example.com");
    assert_eq!(
        c.list("copies"),
        Some(format!(
            "|in{number}=ben@example.com|out{number}=ben@example.com|"
        ))
    );
    assert_eq!(c.shown().await["copied"], 1);

    // The same again tells nobody anything.
    c.copies("anna", &["ben"], true, true).await.expect(200);
    assert!(c.to_owners("anna@example.com").await.is_empty());
    c.copies("anna", &["ben", "carla"], true, false)
        .await
        .expect(200);
    let told = c.to_owners("was changed").await;
    assert_eq!(told.len(), 1);
    assert!(told[0].text.contains("carla@example.com"));
    // In a circle, two servers would pass the same message on and on.
    let circle = c.copies("carla", &["anna"], true, false).await.expect(422);
    assert!(circle.body["error"]["fields"]["to"].is_string());

    let entries = c.details("mailbox.copies_changed").await;
    let at = |name: &str| entries.iter().filter(|(id, _)| id == c.id(name)).count();
    assert_eq!((at("anna"), at("ben"), at("carla")), (2, 1, 1));

    c.copies("anna", &[], false, false).await.expect(200);
    assert_eq!(c.to_owners("Nobody gets copies").await.len(), 1);
    c.write().await;
    assert!(c.there().is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_supervisor_who_leaves_gets_nothing_and_stops_no_mail() {
    let c = company().await;
    c.copies("anna", &["ben"], true, false).await.expect(200);
    c.w.provision().await;
    c.write().await;
    assert!(c.list("copies").is_some());
    let suspend = format!("{}/suspend", c.mailbox("ben"));
    c.call("POST", &suspend, json!({"reason": "admin"}))
        .await
        .expect(200);
    c.write().await;
    assert_eq!(c.list("copies"), None);
    let path = format!("{}/copies", c.mailbox("anna"));
    let shown = c.call("GET", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["to"][0]["working"], false);
    let restore = format!("{}/restore", c.mailbox("ben"));
    c.call("POST", &restore, Value::Null).await.expect(200);
    c.w.provision().await;
    c.write().await;
    assert!(c.list("copies").is_some());

    // For good: also the rule is gone, and nobody new with that address gets anything.
    let gone = format!("{}?permanent=true", c.mailbox("ben"));
    c.call("DELETE", &gone, Value::Null).await.expect(200);
    c.write().await;
    assert_eq!(c.list("copies"), None);
    c.w.provision_and_rest().await;
    c.write().await;
    let shown = c.call("GET", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["to"], json!([]));
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_takes_over_an_address_has_no_copies_of_the_person_before() {
    let c = company().await;
    c.copies("anna", &["ben"], true, false).await.expect(200);
    c.copies("carla", &["anna"], true, false).await.expect(200);
    c.w.provision().await;
    c.w.deliver().await;
    let body = json!({"members": [c.id("carla")], "old_mail": false, "reason": "Anna has left"});
    let path = format!("{}/handover", c.mailbox("anna"));
    let reply = c.call("POST", &path, body).await;
    assert!(reply.status.is_success(), "{}", reply.body);
    let left = "SELECT count(*) FROM mail.rule_copies WHERE customer_id = $1";
    assert_eq!(c.w.count(left, c.customer).await, 0);
    // Carla is still there and hears that it has ended.
    let told = c.to_owners("Nobody gets copies").await;
    assert!(told.iter().any(|m| m.to == "carla@example.com"));
    c.w.provision().await;
    c.write().await;
    assert!(c.there().is_empty(), "{:?}", c.there());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_or_a_server_that_fails_leaves_nothing_half_done() {
    let c = company().await;
    c.call("PUT", &c.rules(), spam("strict")).await.expect(200);
    // The server does it, but the answer never comes.
    let worker = c.w.rule_worker();
    c.w.engine
        .cut_off(async { worker.run_once().await.unwrap() })
        .await;
    assert_eq!(c.shown().await["state"], "pending");
    // Meanwhile somebody changes it, and another worker goes on after the lease.
    c.call("PUT", &c.rules(), spam("gentle")).await.expect(200);
    c.write().await;
    assert_eq!(c.list("spam").as_deref(), Some("gentle"));
    assert_eq!(c.shown().await["state"], "active");

    // A server without rules number 4 would let pass what another one refuses. Nothing is
    // written, and the company sees that it has to wait.
    c.refused("UPDATE infrastructure.mail_nodes SET rules_version = 3")
        .await;
    c.call("PUT", &c.rules(), spam("strict")).await.expect(200);
    c.write().await;
    assert_eq!(c.list("spam").as_deref(), Some("gentle"));
    assert_eq!(c.shown().await["state"], "waiting");
    c.refused("UPDATE infrastructure.mail_nodes SET rules_version = 1000")
        .await;
    c.refused("UPDATE mail.rules SET next_run_at = now()").await;
    c.write().await;
    assert_eq!(c.list("spam").as_deref(), Some("strict"));
    assert_eq!(c.shown().await["state"], "active");
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_differs_on_the_server_is_put_right() {
    let c = company().await;
    c.call("PUT", &c.rules(), spam("strict")).await.expect(200);
    c.inside("carla", true).await.expect(200);
    c.write().await;
    let right = c.there();
    let worker = c.w.rule_worker();
    // As after a server came back from a backup, with a domain that is not ours any more.
    {
        let mut all = c.w.engine.company_rules.lock().unwrap();
        let mut old = all.remove("example.com").unwrap();
        old.pop_first();
        all.insert("gone.example".into(), old);
    }
    assert!(worker.compare(crate::world::NODE).await.unwrap());
    assert!(c.of("gone.example").is_empty());
    c.write().await;
    assert_eq!(c.there(), right);
    // Nothing to do: no work is noted.
    assert!(worker.compare(crate::world::NODE).await.unwrap());
    assert!(!worker.run_once().await.unwrap());
    // And one that does not answer is asked again.
    *c.w.engine.fails.lock().unwrap() = Some(resellermail_mail_engine::MailError::Unavailable(
        "down".into(),
    ));
    assert!(!worker.compare(crate::world::NODE).await.unwrap());
}
