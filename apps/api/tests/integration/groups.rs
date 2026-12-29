//! Shared mailboxes and lists: who is in them, what they may not do, and what the worker
//! does when somebody leaves.

use std::time::Duration;

use resellermail_mail_engine::{AccountAccess, HiddenName, ListWriters};
use resellermail_mailboxes::Lane;
use resellermail_tenants::export_customer;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of, platform},
    mailboxes::{call, create, dies_and_is_replaced, forward, publish, ready},
    world::{PASSWORD, World},
};

const SUPPORT: &str = "support@example.com";
const ALL: &str = "all@example.com";

struct Office {
    w: World,
    customer: Uuid,
    token: String,
    domain: String,
    anna: String,
    ben: String,
}

/// A customer with anna@ and ben@example.com on the server.
async fn office() -> Office {
    let (w, customer, token, domain) = ready().await;
    let anna = id_of(
        create(&w, &token, "anna@example.com")
            .await
            .expect(202)
            .data(),
    );
    let ben = id_of(
        create(&w, &token, "ben@example.com")
            .await
            .expect(202)
            .data(),
    );
    w.provision().await;
    Office {
        w,
        customer,
        token,
        domain,
        anna,
        ben,
    }
}

impl Office {
    async fn call(&self, method: &str, path: &str, body: Value) -> crate::world::Reply {
        call(&self.w, &self.token, method, path, body).await
    }
    async fn support(&self, members: &[&str]) -> String {
        let body = json!({"address": SUPPORT, "kind": "shared", "members": members});
        let made = self.call("POST", "/mailboxes", body).await.expect(202);
        self.w.provision().await;
        id_of(made.data())
    }
    async fn list(&self, body: Value) -> String {
        let made = self.call("POST", "/lists", body).await.expect(202);
        self.w.provision().await;
        id_of(made.data())
    }
    async fn members(&self, path: &str) -> Vec<String> {
        let reply = self.call("GET", path, Value::Null).await.expect(200);
        let members = reply.data()["members"].as_array().unwrap().iter();
        members
            .map(|m| format!("{} {}", m["address"].as_str().unwrap(), m["active"]))
            .collect()
    }
    fn can_open(&self) -> Vec<String> {
        let mut members = self.w.engine.members(SUPPORT).expect("a shared mailbox");
        members.sort();
        members
    }
    fn gets(&self, address: &str) -> Option<Vec<String>> {
        let mut to = self.w.engine.forwards(address)?;
        to.sort();
        Some(to)
    }
    fn writers(&self, address: &str) -> Option<ListWriters> {
        self.w
            .engine
            .lookups
            .lock()
            .unwrap()
            .lists
            .get(address)
            .cloned()
    }
    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_shared_mailbox_is_opened_by_its_members_only() {
    let o = office().await;
    let id = o.support(&[&o.anna]).await;
    let path = format!("/mailboxes/{id}");
    let shown = o.call("GET", &path, Value::Null).await.expect(200);
    let shown = shown.data();
    assert_eq!(shown["kind"], "shared");
    assert_eq!(shown["status"], "active");
    assert_eq!(shown["members"], 1);
    assert_eq!(
        shown["allowed"],
        json!({"active_sync": false, "imap": true, "pop3": false, "manage_sieve": false, "dav": true,
            "sending": true})
    );
    assert_eq!(o.can_open(), ["anna@example.com"]);
    let account = o.w.engine.account(SUPPORT).unwrap();
    assert_eq!(account.password, "");
    assert_eq!(account.settings.access, AccountAccess::Full);
    // Nothing that belongs to a sign-in.
    for (method, rest, body) in [
        ("POST", "/password", json!({"password": PASSWORD})),
        ("GET", "/app-passwords", Value::Null),
        ("DELETE", "/app-passwords", Value::Null),
        ("GET", "/connection", Value::Null),
    ] {
        o.call(method, &format!("{path}{rest}"), body)
            .await
            .expect(409);
    }
    for allowed in [
        json!({"imap": false}),
        json!({"pop3": true}),
        json!({"manage_sieve": true}),
    ] {
        let body = json!({"allowed": allowed});
        o.call("PATCH", &path, body).await.expect(422);
    }
    let body = json!({"allowed": {"sending": false}, "display_name": "Help"});
    o.call("PATCH", &path, body).await.expect(200);
    o.w.provision().await;
    let account = o.w.engine.account(SUPPORT).unwrap();
    assert!(!account.settings.allowed.sending);
    assert_eq!(account.settings.display_name.as_deref(), Some("Help"));

    // Ben instead of Anna, and then nobody.
    let members = format!("{path}/members");
    let reply = o
        .call("PUT", &members, json!({"members": [o.ben]}))
        .await
        .expect(200);
    assert_eq!(reply.data()["most"], 20);
    o.w.provision().await;
    assert_eq!(o.can_open(), ["ben@example.com"]);
    o.call("PUT", &members, json!({"members": []}))
        .await
        .expect(200);
    o.w.provision().await;
    assert!(o.can_open().is_empty());
    assert_eq!(o.w.engine.access(SUPPORT), Some(AccountAccess::Full));
    // The same once more changes nothing.
    let revision = "SELECT revision FROM mail.mailboxes WHERE kind = 'shared'";
    let before = o.count(revision).await;
    o.call("PUT", &members, json!({"members": []}))
        .await
        .expect(200);
    assert_eq!(o.count(revision).await, before);
    // Both people are in the history.
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM audit.audit_logs WHERE action = 'mailbox.members_changed'
         ORDER BY id LIMIT 1",
    )
    .fetch_one(&o.w.root)
    .await
    .unwrap();
    let text = detail.to_string();
    for word in [SUPPORT, "anna@example.com", "ben@example.com"] {
        assert!(text.contains(word), "{text}");
    }
    let filtered = async |kind: &str| {
        let path = format!("/mailboxes?kind={kind}");
        let reply = o.call("GET", &path, Value::Null).await.expect(200);
        reply.data().as_array().unwrap().len()
    };
    assert_eq!((filtered("shared").await, filtered("person").await), (1, 2));

    // A person has no members.
    let path = format!("/mailboxes/{}/members", o.anna);
    o.call("GET", &path, Value::Null).await.expect(409);
    o.call("PUT", &path, json!({"members": [o.ben]}))
        .await
        .expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn members_are_people_of_the_same_domain() {
    let o = office().await;
    let other = active(&o.w, &o.token, "other.com").await;
    publish(&o.w, &o.token, &other).await;
    let far = id_of(
        create(&o.w, &o.token, "far@other.com")
            .await
            .expect(202)
            .data(),
    );
    let stranger = o.w.customer(None).await;
    let theirs = admin_of(&o.w, stranger).await;
    let foreign = active(&o.w, &theirs, "foreign.com").await;
    publish(&o.w, &theirs, &foreign).await;
    let eve = id_of(
        create(&o.w, &theirs, "eve@foreign.com")
            .await
            .expect(202)
            .data(),
    );
    let shared = o.support(&[]).await;
    let members = format!("/mailboxes/{shared}/members");
    let many: Vec<Uuid> = (0..21).map(|_| Uuid::now_v7()).collect();
    for wrong in [
        json!([far]),
        json!([eve]),
        json!([shared]),
        json!([Uuid::now_v7()]),
        json!([o.anna, eve]),
        json!(many),
    ] {
        let reply = o.call("PUT", &members, json!({"members": wrong})).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body.to_string().contains("members"), "{}", reply.body);
        let body = json!({"address": "x@example.com", "kind": "shared", "members": wrong});
        o.call("POST", "/mailboxes", body).await.expect(422);
    }
    // Of a list as well, except that a shared mailbox may be one.
    for wrong in [json!([far]), json!([eve]), json!([Uuid::now_v7()])] {
        let body = json!({"address": ALL, "members": wrong});
        o.call("POST", "/lists", body).await.expect(422);
    }
    let list = o
        .list(json!({"address": ALL, "members": [shared, o.anna]}))
        .await;
    let to = format!("/lists/{list}/members");
    o.call("PUT", &to, json!({"members": [eve]}))
        .await
        .expect(422);
    // Strangers see and change nothing.
    for (method, path, body) in [
        ("GET", members.as_str(), Value::Null),
        ("PUT", &members, json!({"members": []})),
        ("GET", &to, Value::Null),
        ("PUT", &to, json!({"members": []})),
        (
            "PATCH",
            &format!("/lists/{list}"),
            json!({"everyone": true}),
        ),
        ("DELETE", &format!("/lists/{list}"), Value::Null),
    ] {
        call(&o.w, &theirs, method, path, body).await.expect(404);
    }
    for body in [
        json!({"address": "x@example.com", "kind": "shared", "password": PASSWORD}),
        json!({"address": "x@example.com"}),
        json!({"address": "x@example.com", "password": PASSWORD, "members": [o.anna]}),
        json!({"address": "x@example.com", "kind": "shared", "allowed": {"pop3": true}}),
        json!({"address": "x@example.com", "kind": "robot"}),
    ] {
        o.call("POST", "/mailboxes", body).await.expect(422);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_is_suspended_or_deleted_leaves_at_once_and_comes_back() {
    let o = office().await;
    let shared = o.support(&[&o.anna, &o.ben]).await;
    let chosen = o
        .list(json!({"address": "team@example.com", "members": [o.anna, o.ben]}))
        .await;
    o.list(json!({"address": ALL, "everyone": true})).await;
    let both = ["anna@example.com", "ben@example.com"];
    let state = || {
        let all = o.gets(ALL);
        assert_eq!(all, o.gets("team@example.com"));
        assert_eq!(o.can_open(), all.unwrap_or_default());
        o.can_open()
    };
    assert_eq!(state(), both);
    let anna = format!("/mailboxes/{}", o.anna);
    let reason = json!({"reason": "admin"});
    o.call("POST", &format!("{anna}/suspend"), reason.clone())
        .await
        .expect(200);
    // Before anything else that waits, as when the person is locked out.
    while o.w.mailbox_worker().run_once(Lane::Urgent).await.unwrap() {}
    assert_eq!(o.can_open(), ["ben@example.com"]);
    o.w.provision().await;
    assert_eq!(state(), ["ben@example.com"]);
    let shown = o.members(&format!("/mailboxes/{shared}/members")).await;
    assert_eq!(shown, ["anna@example.com false", "ben@example.com true"]);
    o.call("POST", &format!("{anna}/restore"), Value::Null)
        .await
        .expect(200);
    o.w.provision().await;
    assert_eq!(state(), both);

    o.call("DELETE", &anna, Value::Null).await.expect(202);
    o.w.provision().await;
    assert_eq!(state(), ["ben@example.com"]);
    o.call("POST", &format!("{anna}/restore"), Value::Null)
        .await
        .expect(200);
    o.w.provision().await;
    assert_eq!(state(), both);
    // Nobody left: the shared mailbox takes mail, the lists do not swallow any.
    let ben = format!("/mailboxes/{}", o.ben);
    for path in [&anna, &ben] {
        o.call("POST", &format!("{path}/suspend"), reason.clone())
            .await
            .expect(200);
    }
    o.w.provision().await;
    assert!(state().is_empty());
    assert_eq!(o.gets(ALL), None);
    assert_eq!(o.w.engine.access(SUPPORT), Some(AccountAccess::Full));
    for path in [&anna, &ben] {
        o.call("POST", &format!("{path}/restore"), Value::Null)
            .await
            .expect(200);
    }
    o.w.provision().await;
    assert_eq!(state(), both);

    // Destroyed: gone for good, also for somebody new of the same name.
    let path = format!("{anna}?permanent=true");
    o.call("DELETE", &path, Value::Null).await.expect(202);
    o.w.provision_and_rest().await;
    let shown = o.members(&format!("/lists/{chosen}/members")).await;
    assert_eq!(shown, ["ben@example.com true"]);
    create(&o.w, &o.token, "anna@example.com").await.expect(202);
    o.w.provision().await;
    assert_eq!(o.can_open(), ["ben@example.com"]);
    assert_eq!(o.gets("team@example.com").unwrap(), ["ben@example.com"]);
    assert_eq!(o.gets(ALL).unwrap(), both);

    // A suspended customer: nobody opens anything, and all is as before after that.
    let boss = platform(&o.w).await;
    let path = format!("/customers/{}", o.customer);
    call(
        &o.w,
        &boss,
        "POST",
        &format!("{path}/suspend"),
        json!({"reason": "admin"}),
    )
    .await
    .expect(200);
    o.w.provision().await;
    assert!(o.can_open().is_empty());
    call(&o.w, &boss, "POST", &format!("{path}/restore"), Value::Null)
        .await
        .expect(200);
    o.w.provision().await;
    assert_eq!(o.can_open(), ["ben@example.com"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_shared_mailbox_can_be_suspended_blocked_and_destroyed() {
    let o = office().await;
    let id = o.support(&[&o.anna]).await;
    let path = format!("/mailboxes/{id}");
    for (reason, access) in [
        ("admin", AccountAccess::Blocked),
        ("abuse", AccountAccess::Refused),
    ] {
        let boss = platform(&o.w).await;
        let body = json!({"reason": reason});
        call(&o.w, &boss, "POST", &format!("{path}/suspend"), body)
            .await
            .expect(200);
        o.w.provision().await;
        assert_eq!(o.w.engine.access(SUPPORT), Some(access));
        assert!(o.can_open().is_empty(), "{reason}");
        call(&o.w, &boss, "POST", &format!("{path}/restore"), Value::Null)
            .await
            .expect(200);
        o.w.provision().await;
        assert_eq!(o.can_open(), ["anna@example.com"]);
    }
    // Stopped from sending: still read, and allowed again without a password.
    let boss = platform(&o.w).await;
    let block = format!("{path}/sending-block");
    call(&o.w, &boss, "POST", &block, json!({"reason": "Spam"}))
        .await
        .expect(200);
    o.w.provision().await;
    let access = o.w.engine.access(SUPPORT);
    assert!(
        matches!(access, Some(AccountAccess::NoSending)),
        "{access:?}"
    );
    assert_eq!(o.can_open(), ["anna@example.com"]);
    call(&o.w, &boss, "DELETE", &block, Value::Null)
        .await
        .expect(204);
    o.w.provision().await;
    assert_eq!(o.w.engine.access(SUPPORT), Some(AccountAccess::Full));

    o.call("DELETE", &path, Value::Null).await.expect(202);
    o.w.provision().await;
    assert!(o.can_open().is_empty());
    o.call("DELETE", &format!("{path}?permanent=true"), Value::Null)
        .await
        .expect(202);
    o.w.provision_and_rest().await;
    assert!(o.w.engine.account(SUPPORT).is_none());
    assert_eq!(
        o.count("SELECT count(*) FROM mail.mailbox_members").await,
        0
    );
    assert_eq!(
        o.w.engine.access("anna@example.com"),
        Some(AccountAccess::Full)
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_between_mailbox_and_members_is_replaced() {
    let o = office().await;
    let body = json!({"address": SUPPORT, "kind": "shared", "members": [o.anna, o.ben]});
    let id = id_of(o.call("POST", "/mailboxes", body).await.expect(202).data());
    // Made, and nobody heard of it.
    dies_and_is_replaced(&o.w, Lane::Mailboxes).await;
    assert_eq!(o.can_open(), [""; 0]);
    // The next one finds it and dies during the settings, the third during the members.
    o.w.sql("UPDATE mail.mailboxes SET engine_id = NULL WHERE kind = 'shared'")
        .await;
    dies_and_is_replaced(&o.w, Lane::Mailboxes).await;
    o.w.provision().await;
    assert_eq!(o.can_open(), ["anna@example.com", "ben@example.com"]);
    let accounts = o.w.engine.accounts.lock().unwrap().len();
    assert_eq!(accounts, 3);

    let members = format!("/mailboxes/{id}/members");
    o.call("PUT", &members, json!({"members": [o.ben]}))
        .await
        .expect(200);
    dies_and_is_replaced(&o.w, Lane::Urgent).await;
    o.w.provision().await;
    assert_eq!(o.can_open(), ["ben@example.com"]);

    let made = o
        .call("POST", "/lists", json!({"address": ALL, "everyone": true}))
        .await;
    let list = id_of(made.expect(202).data());
    dies_and_is_replaced(&o.w, Lane::Rest).await;
    dies_and_is_replaced(&o.w, Lane::Rest).await;
    o.w.provision().await;
    assert_eq!(o.gets(ALL).unwrap().len(), 2);
    o.call("DELETE", &format!("/lists/{list}"), Value::Null)
        .await
        .expect(204);
    dies_and_is_replaced(&o.w, Lane::Rest).await;
    o.w.provision().await;
    assert_eq!((o.gets(ALL), o.writers(ALL)), (None, None));
    o.call("GET", &format!("/lists/{list}"), Value::Null)
        .await
        .expect(404);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_list_reaches_its_members_and_a_few_others() {
    let o = office().await;
    let outside = json!(["partner@other.example"]);
    let body = json!({"address": ALL, "members": [o.anna], "destinations": outside});
    let list = o.list(body).await;
    let path = format!("/lists/{list}");
    let shown = o.call("GET", &path, Value::Null).await.expect(200);
    let shown = shown.data();
    assert_eq!(shown["members"], 1);
    assert_eq!(shown["internal_only"], false);
    assert_eq!(shown["everyone"], false);
    assert_eq!(shown["pending"], false);
    assert_eq!(
        o.gets(ALL).unwrap(),
        ["anna@example.com", "partner@other.example"]
    );
    assert_eq!(o.writers(ALL), Some(ListWriters::Everybody));

    // Everybody, also who comes later; and by itself only for people of the customer.
    o.call(
        "PATCH",
        &path,
        json!({"everyone": true, "internal_only": true, "destinations": []}),
    )
    .await
    .expect(200);
    o.w.provision().await;
    assert_eq!(
        o.gets(ALL).unwrap(),
        ["anna@example.com", "ben@example.com"]
    );
    let Some(ListWriters::Only(domains)) = o.writers(ALL) else {
        panic!("open to everybody");
    };
    assert_eq!(Vec::from_iter(domains), ["example.com"]);
    create(&o.w, &o.token, "carl@example.com").await.expect(202);
    o.support(&[&o.anna]).await;
    o.w.provision().await;
    // A shared mailbox is nobody.
    assert_eq!(o.gets(ALL).unwrap().len(), 3);
    let other = active(&o.w, &o.token, "other.com").await;
    o.w.provision().await;
    let Some(ListWriters::Only(domains)) = o.writers(ALL) else {
        panic!("open to everybody");
    };
    assert_eq!(Vec::from_iter(domains), ["example.com", "other.com"]);
    o.call("DELETE", &format!("/domains/{other}"), Value::Null)
        .await
        .expect(204);
    o.w.provision().await;
    let Some(ListWriters::Only(domains)) = o.writers(ALL) else {
        panic!("open to everybody");
    };
    assert_eq!(Vec::from_iter(domains), ["example.com"]);
    o.call(
        "PUT",
        &format!("{path}/members"),
        json!({"members": [o.ben]}),
    )
    .await
    .expect(409);
    // The chosen one is still there.
    o.call("PATCH", &path, json!({"everyone": false}))
        .await
        .expect(200);
    o.w.provision().await;
    assert_eq!(o.gets(ALL).unwrap(), ["anna@example.com"]);
    o.call(
        "PUT",
        &format!("{path}/members"),
        json!({"members": [o.ben]}),
    )
    .await
    .expect(200);
    o.w.provision().await;
    assert_eq!(o.gets(ALL).unwrap(), ["ben@example.com"]);
    // Both in one request, with somebody else than before.
    let all_of_them = json!({"everyone": true});
    o.call("PATCH", &path, all_of_them).await.expect(200);
    let both = json!({"everyone": true, "members": [o.anna]});
    o.call("PATCH", &path, both).await.expect(422);
    let one = json!({"members": [o.anna]});
    o.call("PATCH", &path, one).await.expect(422);
    let chosen = json!({"everyone": false, "members": [o.anna]});
    o.call("PATCH", &path, chosen).await.expect(200);
    o.w.provision().await;
    assert_eq!(o.gets(ALL).unwrap(), ["anna@example.com"]);
    let belongs = format!("/mailboxes/{}/memberships", o.anna);
    let reply = o.call("GET", &belongs, Value::Null).await.expect(200);
    assert_eq!(reply.data()["lists"], json!([{"id": list, "address": ALL}]));
    assert_eq!(reply.data()["shared"][0]["address"], SUPPORT);
    assert_eq!(reply.data()["catch_all"], Value::Null);
    // A list for nobody would swallow mail.
    o.call("PUT", &format!("{path}/members"), json!({"members": []}))
        .await
        .expect(422);
    o.call("POST", "/lists", json!({"address": "x@example.com"}))
        .await
        .expect(422);
    let body = json!({"address": "x@example.com", "everyone": true, "members": [o.anna]});
    o.call("POST", "/lists", body).await.expect(422);

    // It is no forwarding address, although it counts as one.
    let as_forwarder = format!("/forwarders/{list}");
    let shown = o.call("GET", &as_forwarder, Value::Null).await.expect(200);
    assert_eq!(shown.data()["kind"], "list");
    let body = json!({"destinations": ["x@example.org"]});
    o.call("PATCH", &as_forwarder, body).await.expect(409);
    o.call("DELETE", &as_forwarder, Value::Null)
        .await
        .expect(409);
    let sales = id_of(
        forward(&o.w, &o.token, "sales@example.com", &["x@example.org"])
            .await
            .expect(202)
            .data(),
    );
    o.w.provision().await;
    assert_eq!(o.writers("sales@example.com"), None);
    o.call("GET", &format!("/lists/{sales}"), Value::Null)
        .await
        .expect(404);
    o.call("DELETE", &format!("/lists/{sales}"), Value::Null)
        .await
        .expect(404);
    let reply = o.call("GET", "/lists", Value::Null).await.expect(200);
    assert_eq!(reply.data().as_array().unwrap().len(), 1);

    // The same request again gives the same list.
    let again = async || {
        let body = json!({"address": "twice@example.com", "everyone": true});
        let request = o.w.post("/api/v1/lists", body).token(&o.token);
        let reply = request.header("Idempotency-Key", "k-1").send().await;
        id_of(reply.expect(202).data())
    };
    assert_eq!(again().await, again().await);
    o.call("DELETE", &path, Value::Null).await.expect(204);
    o.w.provision().await;
    assert_eq!((o.gets(ALL), o.writers(ALL)), (None, None));
    assert_eq!(o.count("SELECT count(*) FROM mail.list_members").await, 0);
    let ended = "SELECT count(*) FROM audit.audit_logs WHERE action = 'list.deleted'";
    assert_eq!(o.count(ended).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn no_list_leads_to_another() {
    let o = office().await;
    let list = o.list(json!({"address": ALL, "members": [o.anna]})).await;
    forward(&o.w, &o.token, "sales@example.com", &["x@example.org"])
        .await
        .expect(202);
    for to in [
        ALL,
        "all+x@example.com",
        "ALL@example.com",
        "sales@example.com",
        "sales+a@example.com",
    ] {
        let body = json!({"address": "more@example.com", "destinations": [to]});
        o.call("POST", "/lists", body).await.expect(422);
        let body = json!({"destinations": [to]});
        o.call("PATCH", &format!("/lists/{list}"), body)
            .await
            .expect(422);
        let reply = forward(&o.w, &o.token, "more@example.com", &[to]).await;
        reply.expect(422);
    }
    // Nor does an address become a list to which something leads already.
    forward(&o.w, &o.token, "info@example.com", &["later@example.com"])
        .await
        .expect(202);
    for address in ["later@example.com"] {
        let body = json!({"address": address, "members": [o.anna]});
        let reply = o.call("POST", "/lists", body).await;
        assert!(
            [409, 422].contains(&reply.status.as_u16()),
            "{}",
            reply.body
        );
    }
    let body = json!({"address": "anna@example.com", "everyone": true});
    o.call("POST", "/lists", body).await.expect(409);
    let body = json!({"address": ALL, "kind": "shared"});
    o.call("POST", "/mailboxes", body).await.expect(409);
    let six: Vec<String> = (0..6).map(|n| format!("x{n}@example.org")).collect();
    let body = json!({"address": "many@example.com", "destinations": six});
    o.call("POST", "/lists", body).await.expect(422);
    let many: Vec<Uuid> = (0..501).map(|_| Uuid::now_v7()).collect();
    let body = json!({"address": "many@example.com", "members": many});
    o.call("POST", "/lists", body).await.expect(422);
}

/// The mail server passes such mail on without asking who wrote it, so it never gets there.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_reaches_a_list_of_another_customer_through_his_own_addresses() {
    let o = office().await;
    let second = active(&o.w, &o.token, "example.net").await;
    let path = format!("/domains/{second}/main");
    let main = json!({"main": o.domain});
    o.call("PUT", &path, main).await.expect(200);
    let first = o.list(json!({"address": ALL, "members": [o.anna]})).await;

    let customer = o.w.customer(None).await;
    let token = admin_of(&o.w, customer).await;
    active(&o.w, &token, "other.example").await;
    let made = create(&o.w, &token, "eve@other.example").await;
    let eve = id_of(made.expect(202).data());
    let targets = [
        ALL,
        "All+x@example.com",
        "all@example.net",
        "all+y@example.net",
    ];
    let outside = "x@outside.test";
    let mut to = targets.to_vec();
    to.push(outside);
    let made = forward(&o.w, &token, "way@other.example", &to).await;
    let way = format!("/forwarders/{}", id_of(made.expect(202).data()));
    let body = json!({"address": "round@other.example", "members": [eve], "destinations": targets});
    let made = call(&o.w, &token, "POST", "/lists", body).await;
    let round = format!("/lists/{}", id_of(made.expect(202).data()));
    // This one is not a list yet.
    let made = forward(
        &o.w,
        &token,
        "early@other.example",
        &["later@example.com", outside],
    )
    .await;
    let early = format!("/forwarders/{}", id_of(made.expect(202).data()));
    o.w.provision().await;
    assert_eq!(o.gets("way@other.example").unwrap(), [outside]);
    assert_eq!(
        o.gets("round@other.example").unwrap(),
        ["eve@other.example"]
    );
    assert_eq!(o.gets("early@other.example").unwrap().len(), 2);
    let shown = async |path: &str| {
        let reply = call(&o.w, &token, "GET", path, Value::Null).await;
        let data = reply.expect(200).data().clone();
        let mut left: Vec<String> = serde_json::from_value(data["left_out"].clone()).unwrap();
        left.sort();
        assert!(!data.to_string().contains(&o.customer.to_string()));
        left
    };
    assert_eq!(shown(&way).await.len(), 4);
    assert_eq!(shown(&round).await.len(), 4);
    assert!(shown(&early).await.is_empty());

    // Made later, the list closes the way that was there before.
    let later = o
        .list(json!({"address": "later@example.com", "members": [o.ben]}))
        .await;
    o.w.provision().await;
    assert_eq!(o.gets("early@other.example").unwrap(), [outside]);
    assert_eq!(shown(&early).await, ["later@example.com"]);
    // Without the list, the address is one like any other.
    o.call("DELETE", &format!("/lists/{later}"), Value::Null)
        .await
        .expect(204);
    o.call("DELETE", &format!("/lists/{first}"), Value::Null)
        .await
        .expect(204);
    o.w.provision().await;
    o.w.provision().await;
    assert_eq!(o.gets("early@other.example").unwrap().len(), 2);
    assert_eq!(o.gets("way@other.example").unwrap().len(), 5);
    assert!(shown(&way).await.is_empty());

    // A forwarding address that leads only there keeps its mail to itself.
    let all = o.list(json!({"address": ALL, "members": [o.anna]})).await;
    let made = forward(&o.w, &token, "only@other.example", &[ALL]).await;
    let only = format!("/forwarders/{}", id_of(made.expect(202).data()));
    o.w.provision().await;
    assert_eq!(o.gets("only@other.example").unwrap_or_default().len(), 0);
    assert_eq!(shown(&only).await, [ALL]);
    // Nothing else of the first customer changed by it.
    assert_eq!(o.gets(ALL).unwrap(), ["anna@example.com"]);
    o.call("GET", &format!("/lists/{all}"), Value::Null)
        .await
        .expect(200);
    call(&o.w, &token, "GET", &format!("/lists/{all}"), Value::Null)
        .await
        .expect(404);
}

impl Office {
    /// What the server calls a list, as the database has it.
    async fn hidden(&self, list: &str) -> Uuid {
        sqlx::query_scalar("SELECT hidden_name FROM mail.mail_forwarders WHERE id = $1")
            .bind(list.parse::<Uuid>().unwrap())
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
    fn door(&self, address: &str) -> Option<HiddenName> {
        let lookups = self.w.engine.lookups.lock().unwrap();
        lookups.doors.get(address).copied()
    }
}

/// Who knows it writes past the rules of the list, so nothing that people can read has it.
#[tokio::test]
#[ignore = "needs services"]
async fn what_the_server_calls_a_list_is_told_to_nobody() {
    let o = office().await;
    let list = o.list(json!({"address": ALL, "members": [o.anna]})).await;
    let path = format!("/lists/{list}");
    let hidden = o.hidden(&list).await;
    assert_ne!(hidden.to_string(), list);
    assert_eq!(o.door(ALL), Some(HiddenName::new(hidden)));

    let more = json!({"members": [o.anna, o.ben], "internal_only": true});
    let mut told = vec![o.call("PATCH", &path, more).await.data().to_string()];
    o.w.provision().await;
    let main = format!("/domains/{}", o.domain);
    for path in [
        &path,
        "/lists",
        "/forwarders",
        "/mailboxes",
        "/audit-logs",
        &main,
    ] {
        let reply = o.call("GET", path, Value::Null).await.expect(200);
        told.push(reply.data().to_string());
    }
    let mut out = Vec::new();
    export_customer(o.w.auth.db(), o.customer, &mut out)
        .await
        .unwrap();
    told.push(String::from_utf8(out).unwrap());
    let audit: Vec<String> = sqlx::query_scalar("SELECT to_jsonb(a)::text FROM audit.audit_logs a")
        .fetch_all(&o.w.root)
        .await
        .unwrap();
    told.extend(audit);
    let (long, short) = (hidden.to_string(), hidden.simple().to_string());
    for text in &told {
        assert!(!text.contains(&long) && !text.contains(&short), "{text}");
        assert!(!text.contains("hidden_name"), "{text}");
    }
}

/// A list from the time when its name on the server came from its ID gets the new one by itself.
#[tokio::test]
#[ignore = "needs services"]
async fn a_list_with_its_old_name_gets_the_new_one() {
    let o = office().await;
    let list = o.list(json!({"address": ALL, "members": [o.anna]})).await;
    let id: Uuid = list.parse().unwrap();
    let new = HiddenName::new(o.hidden(&list).await);
    let old = HiddenName::new(id);
    let engine = &o.w.engine;
    engine.hidden_names.lock().unwrap().insert(id, old);
    for door in engine.lookups.lock().unwrap().doors.values_mut() {
        *door = old;
    }
    // What the migration does with each list.
    sqlx::query("UPDATE mail.mail_forwarders SET next_run_at = now() WHERE id = $1")
        .bind(id)
        .execute(&o.w.root)
        .await
        .unwrap();
    o.w.provision().await;
    assert_eq!(o.door(ALL), Some(new));
    assert_eq!(engine.hidden_names.lock().unwrap().get(&id), Some(&new));
    assert_eq!(o.gets(ALL).unwrap(), ["anna@example.com"]);
}

/// Wherever a person gives an address, also at the domains of others.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_can_enter_what_the_server_calls_a_list() {
    let o = office().await;
    let list = o.list(json!({"address": ALL, "members": [o.anna]})).await;
    let name = format!("ReSellerMail-List-{}", o.hidden(&list).await.simple());
    let own = format!("{name}@example.com");
    let tagged = format!("{name}+x@example.com");
    let foreign = format!("{name}@other.example");
    let mut tries = vec![
        (
            "POST",
            "/mailboxes".to_owned(),
            json!({"address": own, "kind": "shared", "members": []}),
        ),
        (
            "PUT",
            format!("/mailboxes/{}/aliases", o.anna),
            json!({"aliases": [name]}),
        ),
        (
            "POST",
            "/lists".into(),
            json!({"address": own, "members": [o.anna]}),
        ),
        (
            "POST",
            "/forwarders".into(),
            json!({"address": own, "destinations": ["x@outside.test"]}),
        ),
    ];
    for to in [&own, &tagged, &foreign] {
        let way = json!({"address": "way@example.com", "destinations": [to]});
        tries.push(("POST", "/forwarders".into(), way));
        let round =
            json!({"address": "round@example.com", "members": [o.anna], "destinations": [to]});
        tries.push(("POST", "/lists".into(), round));
        tries.push((
            "PATCH",
            format!("/lists/{list}"),
            json!({"destinations": [to]}),
        ));
    }
    let mut replies = Vec::new();
    for (method, path, body) in tries {
        let what = format!("{method} {path} {body}");
        replies.push((what, o.call(method, &path, body).await));
    }
    replies.push(("mailbox".into(), create(&o.w, &o.token, &own).await));
    let csv = json!({"csv": format!("address\n{own}\n")});
    replies.push(("csv".into(), o.call("POST", "/mailboxes/import", csv).await));
    for (what, reply) in replies {
        let refused = reply.expect(422).body.to_string();
        assert!(refused.contains("are reserved"), "{what}: {refused}");
    }
    assert_eq!(o.gets(ALL).unwrap(), ["anna@example.com"]);
}

/// 5 are included, as if the customer had a plan with 3 mailboxes.
#[tokio::test]
#[ignore = "needs services"]
async fn shared_mailboxes_beyond_the_included_count() {
    let o = office().await;
    o.w.sql(
        "INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders,
             aliases, api_access, shared_mailboxes)
         VALUES ('00000000-0000-0000-0000-000000000001', 'Three', 3, 1073741824, 5, 2, 5, true, 2),
                ('00000000-0000-0000-0000-000000000002', 'None', 3, 1073741824, 5, 2, 5, true, 0);
         INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day)
         SELECT uuidv7(), id, '00000000-0000-0000-0000-000000000001', 'month', 'active',
                billing.today(), billing.today() + 30, 1 FROM customer.customers",
    )
    .await;
    let share = async |name: &str| {
        let body = json!({"address": format!("{name}@example.com"), "kind": "shared"});
        o.call("POST", "/mailboxes", body).await
    };
    let used = async || {
        let reply = o.call("GET", "/summary", Value::Null).await.expect(200);
        let usage = reply.data()["usage"].clone();
        [
            "mailboxes",
            "mailboxes_included",
            "shared_mailboxes",
            "shared_mailboxes_included",
        ]
        .map(|field| usage[field].as_i64().unwrap())
    };
    for name in ["s1", "s2"] {
        share(name).await.expect(202);
    }
    assert_eq!(used().await, [2, 3, 2, 2]);
    // The third takes the last mailbox, whoever is first.
    let (a, b) = tokio::join!(share("s3"), share("s4"));
    let mut codes = [a, b].map(|reply| reply.status.as_u16());
    codes.sort_unstable();
    assert_eq!(codes, [202, 409]);
    assert_eq!(used().await, [3, 3, 3, 2]);
    create(&o.w, &o.token, "carl@example.com").await.expect(409);
    // In the history as well.
    resellermail_tenants::record_usage(o.w.auth.db())
        .await
        .unwrap();
    let kept = "SELECT mailboxes::bigint FROM tenant.usage_daily WHERE mailboxes > 0";
    assert_eq!(o.count(kept).await, 3);
    // Room comes back with a shared one as with a person.
    let ben = format!("/mailboxes/{}?permanent=true", o.ben);
    o.call("DELETE", &ben, Value::Null).await.expect(202);
    o.w.provision_and_rest().await;
    assert_eq!(used().await, [2, 3, 3, 2]);

    // Lists are forwarding addresses: 2 for a domain.
    o.list(json!({"address": ALL, "everyone": true})).await;
    forward(&o.w, &o.token, "f@example.com", &["x@example.org"])
        .await
        .expect(202);
    let body = json!({"address": "third@example.com", "everyone": true});
    o.call("POST", "/lists", body).await.expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn many_changes_at_once_do_not_wait_for_each_other() {
    let o = office().await;
    let shared = o.support(&[&o.anna, &o.ben]).await;
    o.list(json!({"address": ALL, "everyone": true})).await;
    let boss = platform(&o.w).await;
    let w = &o.w;
    for round in 0..15 {
        let verb = if round % 2 == 0 { "suspend" } else { "restore" };
        let body = if round % 2 == 0 {
            json!({"reason": "admin"})
        } else {
            Value::Null
        };
        let (anna, ben) = (
            format!("/mailboxes/{}/{verb}", o.anna),
            format!("/mailboxes/{}/{verb}", o.ben),
        );
        let customer = format!("/customers/{}/{verb}", o.customer);
        let members = format!("/mailboxes/{shared}/members");
        let work = tokio::time::timeout(Duration::from_secs(10), w.provision());
        let (a, b, c, d, e) = tokio::join!(
            call(w, &boss, "POST", &anna, body.clone()),
            call(w, &boss, "POST", &ben, body.clone()),
            call(w, &boss, "POST", &customer, body),
            call(
                w,
                &boss,
                "PUT",
                &members,
                json!({"members": [o.ben, o.anna]})
            ),
            work,
        );
        // `call` refuses a 500, which is what a deadlock would be.
        for reply in [a, b, c, d] {
            assert!(
                [200, 409].contains(&reply.status.as_u16()),
                "{}",
                reply.body
            );
        }
        e.unwrap();
    }
    let deadlocks: i64 = o
        .count("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .await;
    assert_eq!(deadlocks, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn strange_accounts_are_not_counted_and_lost_ones_are() {
    let o = office().await;
    o.support(&[&o.anna]).await;
    o.w.sql("UPDATE mail.domains SET mailboxes_compared_at = NULL")
        .await;
    o.w.provision_later().await;
    let unknown = "SELECT sum(unknown_mailboxes) FROM mail.domains";
    assert_eq!(o.count(unknown).await, 0);
    // An entry for a list that nobody has any more goes.
    let entry = ("old@example.com".to_owned(), ListWriters::Everybody);
    o.w.engine.lookups.lock().unwrap().lists.extend([entry]);
    o.list(json!({"address": ALL, "everyone": true})).await;
    o.w.sql("UPDATE mail.domains SET mailboxes_compared_at = NULL")
        .await;
    o.w.provision_later().await;
    assert_eq!(o.writers("old@example.com"), None);
    assert!(o.writers(ALL).is_some());
    o.w.engine.accounts.lock().unwrap().remove(SUPPORT);
    o.w.sql("UPDATE mail.domains SET mailboxes_compared_at = NULL")
        .await;
    o.w.provision_later().await;
    let missing = "SELECT count(*) FROM mail.mailboxes
                   WHERE missing_since IS NOT NULL AND kind = 'shared'";
    assert_eq!(o.count(missing).await, 1);
    // The domain of a shared mailbox cannot go before it.
    o.call("DELETE", &format!("/domains/{}", o.domain), Value::Null)
        .await
        .expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn strangers_reach_a_person_before_a_shared_mailbox() {
    let (w, _, token, _) = ready().await;
    let body = json!({"address": SUPPORT, "kind": "shared"});
    call(&w, &token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    w.provision().await;
    let contact = || w.engine.forwards("postmaster@example.com");
    resellermail_mailboxes::provide_contacts(w.auth.db())
        .await
        .unwrap();
    w.provision().await;
    assert_eq!(contact().unwrap(), [SUPPORT]);
    create(&w, &token, "anna@example.com").await.expect(202);
    w.provision().await;
    resellermail_mailboxes::provide_contacts(w.auth.db())
        .await
        .unwrap();
    w.provision().await;
    assert_eq!(contact().unwrap(), ["anna@example.com"]);
}

/// Who is in what belongs to the data that a customer can take along.
#[tokio::test]
#[ignore = "needs services"]
async fn members_are_in_the_export_of_a_customer() {
    let o = office().await;
    let support = o.support(&[&o.anna]).await;
    let list = o
        .list(json!({"address": ALL, "members": [o.ben, support]}))
        .await;
    let mut out = Vec::new();
    export_customer(o.w.auth.db(), o.customer, &mut out)
        .await
        .unwrap();
    let all: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        all["members_of_shared_mailboxes"],
        json!([{"mailbox_id": support, "member_id": o.anna}])
    );
    let of_list = all["members_of_lists"].as_array().unwrap();
    assert_eq!(of_list.len(), 2);
    for id in [&o.ben, &support] {
        assert!(of_list.contains(&json!({"list_id": list, "mailbox_id": id})));
    }
    let other = o.w.customer(None).await;
    let mut out = Vec::new();
    export_customer(o.w.auth.db(), other, &mut out)
        .await
        .unwrap();
    let all: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(all["members_of_lists"], json!([]));
    assert_eq!(all["members_of_shared_mailboxes"], json!([]));
}
