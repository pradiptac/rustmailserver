//! Mailboxes, aliases, forwarding addresses and imports, with the worker.

use std::time::Duration;

use resellermail_mail_engine::{
    AccountAccess, AccountCredential, AccountUses, CredentialKind, MailError,
};
use resellermail_mailboxes::Lane;
use resellermail_provisioning_worker::{Workers, work};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{act, active, admin_of, id_of, platform, read, world},
    world::{Home, PASSWORD, Reply, User, World},
};

const GIB: i64 = 1024 * 1024 * 1024;

/// `body`: `Value::Null` for none.
pub async fn call(w: &World, token: &str, method: &str, path: &str, body: Value) -> Reply {
    let mut call = w.call(method, &format!("/api/v1{path}")).token(token);
    if !body.is_null() {
        call = call.json(body);
    }
    let reply = call.send().await;
    assert_ne!(reply.status, 500, "{method} {path}");
    reply
}

pub async fn create(w: &World, token: &str, address: &str) -> Reply {
    let body = json!({"address": address, "password": PASSWORD});
    call(w, token, "POST", "/mailboxes", body).await
}

pub async fn forward(w: &World, token: &str, address: &str, to: &[&str]) -> Reply {
    let body = json!({"address": address, "destinations": to});
    call(w, token, "POST", "/forwarders", body).await
}

async fn show(w: &World, token: &str, id: &str) -> Value {
    let reply = call(w, token, "GET", &format!("/mailboxes/{id}"), Value::Null).await;
    reply.expect(200).data().clone()
}

/// An action without or with a reason.
async fn mailbox(w: &World, token: &str, id: &str, action: &str, body: Value) -> Reply {
    call(w, token, "POST", &format!("/mailboxes/{id}/{action}"), body).await
}

async fn remove(w: &World, token: &str, id: &str, query: &str) -> Reply {
    let path = format!("/mailboxes/{id}{query}");
    call(w, token, "DELETE", &path, Value::Null).await
}

fn because(reason: &str) -> Value {
    json!({"reason": reason})
}

/// Publishes all records, so that mailboxes may send.
pub async fn publish(w: &World, token: &str, domain: &str) {
    for record in read(w, token, domain).await["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
    w.provision_later().await;
    w.provision().await;
}

/// A customer with the domain example.com, ready to send.
pub async fn ready() -> (World, Uuid, String, String) {
    let (w, customer, token) = world().await;
    let domain = active(&w, &token, "example.com").await;
    publish(&w, &token, &domain).await;
    (w, customer, token, domain)
}

/// The same with a mailbox anna@example.com on the server.
pub async fn with_anna() -> (World, Uuid, String, String) {
    let (w, customer, token, _) = ready().await;
    let anna = create(&w, &token, "anna@example.com").await.expect(202);
    w.provision().await;
    (w, customer, token, id_of(anna.data()))
}

/// The customer and its mailbox anna@example.com.
pub async fn with_mailbox() -> (World, Uuid, Uuid) {
    let (w, customer, _, anna) = with_anna().await;
    (w, customer, anna.parse().unwrap())
}

const ANNA: &str = "anna@example.com";

async fn column(w: &World, id: &str, column: &str) -> Option<String> {
    let sql = format!("SELECT ({column})::text FROM mail.mailboxes WHERE id = $1");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&w.root)
        .await
        .unwrap()
}

fn calls(w: &World, start: &str) -> usize {
    let calls = w.engine.calls.lock().unwrap();
    calls.iter().filter(|call| call.starts_with(start)).count()
}

/// All that audit entries say.
async fn audit_text(w: &World) -> String {
    let rows: Vec<String> = sqlx::query_scalar("SELECT t::text FROM audit.audit_logs t")
        .fetch_all(&w.root)
        .await
        .unwrap();
    rows.join("\n")
}

/// The worker dies in every lane while the server works; another continues.
pub async fn dies_and_is_replaced(w: &World, lane: Lane) {
    *w.engine.hangs.lock().unwrap() = true;
    let worker = w.mailbox_worker();
    let step = tokio::time::timeout(Duration::from_millis(400), worker.run_once(lane));
    let step = step.await;
    let calls = w.engine.calls.lock().unwrap().clone();
    assert!(step.is_err(), "the worker finished: {step:?} {calls:?}");
    *w.engine.hangs.lock().unwrap() = false;
    // Until its lease ends nobody else touches the row.
    assert!(!w.mailbox_worker().run_once(lane).await.unwrap());
    w.sql(
        "UPDATE mail.mailboxes SET leased_until = NULL;
         UPDATE mail.mail_forwarders SET leased_until = NULL",
    )
    .await;
}

/// As for domains: a block, a destroyed mailbox and a deleted forwarding address
/// count only when the mail server no longer acts on the old state.
#[tokio::test]
#[ignore = "needs services"]
async fn nothing_counts_before_the_server_forgets_the_old_state() {
    let (w, _, token, id) = with_anna().await;
    w.provision().await;
    let again = async |lane: Lane| {
        w.sql(
            "UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL;
             UPDATE mail.mail_forwarders SET next_run_at = now(), leased_until = NULL",
        )
        .await;
        assert!(w.mailbox_worker().run_once(lane).await.unwrap());
    };
    let refresh = |error: Option<MailError>| *w.engine.cannot_refresh.lock().unwrap() = error;
    let mailbox_state = async || -> (String, bool, bool, bool) {
        sqlx::query_as(
            "SELECT status, urgent, server_work, unconfirmed FROM mail.mailboxes WHERE id = $1::uuid",
        )
        .bind(&id)
        .fetch_one(&w.root)
        .await
        .unwrap()
    };

    mailbox(&w, &token, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    refresh(Some(MailError::Forbidden("sysActionCreate".into())));
    again(Lane::Urgent).await;
    assert_eq!(mailbox_state().await, ("active".into(), true, true, true));
    refresh(None);
    again(Lane::Urgent).await;
    assert_eq!(
        mailbox_state().await,
        ("active".into(), false, false, false)
    );
    assert!(!*w.engine.stale.lock().unwrap());
    let refreshes = calls(&w, "refresh");
    w.provision_later().await;
    assert_eq!(calls(&w, "refresh"), refreshes);

    remove(&w, &token, &id, "?permanent=true").await.expect(202);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    assert!(w.engine.account(ANNA).is_none());
    refresh(Some(MailError::Unavailable("lost".into())));
    again(Lane::Urgent).await;
    assert_eq!(mailbox_state().await.0, "purging");
    refresh(None);
    again(Lane::Urgent).await;
    assert_eq!(mailbox_state().await.0, "purging");
    w.names_have_rested().await;
    again(Lane::Urgent).await;
    assert_eq!(mailbox_state().await.0, "deleted");

    let body = json!({"address": "team@example.com", "destinations": ["x@example.org"]});
    let team = call(&w, &token, "POST", "/forwarders", body)
        .await
        .expect(202);
    let path = format!("/forwarders/{}", team.data()["id"].as_str().unwrap());
    w.provision().await;
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    dies_and_is_replaced(&w, Lane::Rest).await;
    assert_eq!(w.engine.forwards("team@example.com"), None);
    let forwarder = async || -> (String, bool) {
        sqlx::query_as("SELECT status, unconfirmed FROM mail.mail_forwarders")
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    refresh(Some(MailError::Unauthorized));
    again(Lane::Rest).await;
    assert_eq!(forwarder().await, ("deleting".into(), true));
    refresh(None);
    again(Lane::Rest).await;
    assert_eq!(forwarder().await, ("deleted".into(), false));
}

// Creating ---------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_goes_from_request_to_sending() {
    let (w, customer, token) = world().await;
    let domain = active(&w, &token, "example.com").await;
    let body = json!({"address": " Anna@EXAMPLE.com", "password": PASSWORD,
        "display_name": "Anna Berg", "quota_bytes": 2 * GIB, "aliases": ["info", "Sales@example.com"]});
    let reply = call(&w, &token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let made = reply.data();
    let id = id_of(made);
    assert_eq!(made["address"], ANNA);
    assert_eq!(made["customer"], json!(customer));
    assert_eq!(made["domain"], json!(domain));
    assert_eq!(made["display_name"], "Anna Berg");
    assert_eq!(made["quota_bytes"], 2 * GIB);
    assert_eq!(
        made["aliases"],
        json!(["info@example.com", "sales@example.com"])
    );
    assert_eq!(
        (&made["status"], &made["pending"]),
        (&json!("provisioning"), &json!(true))
    );
    assert!(!reply.body.to_string().contains(PASSWORD));
    let hash = column(&w, &id, "password_hash").await.unwrap();
    assert!(hash.starts_with("$argon2id$"));
    assert!(w.engine.account(ANNA).is_none());

    w.provision().await;
    let account = w.engine.account(ANNA).unwrap();
    assert_eq!(account.password, hash);
    assert_eq!(account.settings.display_name.as_deref(), Some("Anna Berg"));
    assert_eq!(account.settings.aliases, ["info", "sales"]);
    assert_eq!(account.settings.quota_bytes, 2 * GIB as u64);
    // DNS is not right yet.
    assert_eq!(account.settings.access, AccountAccess::NoSending);
    let shown = show(&w, &token, &id).await;
    assert_eq!(
        (&shown["status"], &shown["pending"]),
        (&json!("active"), &json!(false))
    );
    assert_eq!(shown["access"], "no_sending");
    // The hash is on the server and needed nowhere else.
    assert_eq!(column(&w, &id, "password_hash").await, None);

    publish(&w, &token, &domain).await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(show(&w, &token, &id).await["access"], "full");
    // Records that break later stop nobody.
    let seen = std::mem::take(&mut w.internet.zones.lock().unwrap().seen);
    assert!(!seen[0].is_empty());
    w.provision_later().await;
    assert_eq!(read(&w, &token, &domain).await["dns_ok"], false);
    w.provision_later().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));

    assert!(w.audited("mailbox.created", id.parse().unwrap()).await);
    let audit = audit_text(&w).await;
    assert!(!audit.contains(PASSWORD) && !audit.contains("argon2"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_requests_create_nothing() {
    let (w, _, token, _) = ready().await;
    let other = admin_of(&w, w.customer(None).await).await;
    active(&w, &other, "example.org").await;
    let request = |field: &str, value: Value| {
        let mut body = json!({"address": ANNA, "password": PASSWORD});
        body[field] = value;
        body
    };
    for (field, value) in [
        ("address", json!("anna")),
        ("address", json!("a+b@example.com")),
        ("address", json!("anna@unknown.example")),
        ("password", json!("short")),
        ("password", json!("anna@example.com")),
        ("quota_bytes", json!(0)),
        ("quota_bytes", json!(-GIB)),
        ("quota_bytes", json!(10 * GIB + 1)),
        ("display_name", json!("a\nb")),
        ("aliases", json!(["info@example.org"])),
        ("aliases", json!(["anna"])),
    ] {
        let reply = call(
            &w,
            &token,
            "POST",
            "/mailboxes",
            request(field, value.clone()),
        )
        .await;
        let reply = reply.expect(422);
        assert!(
            reply.body["error"]["fields"][field].is_string(),
            "{field}: {value}"
        );
    }
    // The domain of someone else looks the same as one that does not exist.
    let foreign = create(&w, &token, "anna@example.org").await.expect(422);
    let unknown = create(&w, &token, "anna@unknown.example").await.expect(422);
    assert_eq!(foreign.body, unknown.body);
    let foreign = forward(&w, &token, "a@example.org", &["b@example.net"])
        .await
        .expect(422);
    assert_eq!(foreign.body, unknown.body);
    // Not proven yet, suspended, or of a suspended customer.
    let claim = json!({"name": "example.net"});
    call(&w, &token, "POST", "/domains", claim)
        .await
        .expect(201);
    create(&w, &token, "anna@example.net").await.expect(409);
    let boss = platform(&w).await;
    w.sql("UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 1 WHERE name = 'example.com'")
        .await;
    create(&w, &boss, ANNA).await.expect(409);
    w.sql(
        "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL;
           UPDATE customer.customers SET status = 'suspended', suspension_reason = 'billing'",
    )
    .await;
    create(&w, &boss, ANNA).await.expect(409);
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM mail.mailboxes) + (SELECT count(*) FROM mail.addresses)
              + (SELECT count(*) FROM mail.mail_forwarders)",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_address_exists_once_whatever_it_is_for() {
    let (w, _, token, _) = ready().await;
    let body = json!({"address": ANNA, "password": PASSWORD, "aliases": ["info"]});
    let anna = call(&w, &token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let anna = id_of(anna.data());
    forward(&w, &token, "team@example.com", &["x@example.org"])
        .await
        .expect(202);
    for taken in [ANNA, "INFO@example.com", "team@example.com"] {
        create(&w, &token, taken).await.expect(409);
        forward(&w, &token, taken, &["x@example.org"])
            .await
            .expect(409);
    }
    let path = format!("/mailboxes/{anna}/aliases");
    let aliases = |names: Value| call(&w, &token, "PUT", &path, json!({"aliases": names}));
    aliases(json!(["info", "team"])).await.expect(409);
    // A refused list leaves the old one.
    assert_eq!(
        show(&w, &token, &anna).await["aliases"],
        json!(["info@example.com"])
    );
    aliases(json!(["sales"])).await.expect(200);
    let ben = create(&w, &token, "info@example.com").await.expect(202);
    assert_eq!(ben.data()["aliases"], json!([]));
    w.provision().await;
    assert_eq!(w.engine.account(ANNA).unwrap().settings.aliases, ["sales"]);

    // At the same moment only one gets it.
    for _ in 0..5 {
        let name = format!("n{}@example.com", Uuid::now_v7().simple());
        let (a, b, c) = tokio::join!(
            create(&w, &token, &name),
            create(&w, &token, &name),
            forward(&w, &token, &name, &["x@example.org"])
        );
        let mut codes = [a, b, c].map(|reply| reply.status.as_u16());
        codes.sort_unstable();
        assert_eq!(codes, [202, 409, 409]);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_repeated_request_creates_nothing_twice() {
    let (w, _, token, _) = ready().await;
    let send = async |path: &str, body: Value, key: &str| {
        let call = w.post(&format!("/api/v1{path}"), body).token(&token);
        call.header("idempotency-key", key).send().await
    };
    let anna = json!({"address": ANNA, "password": PASSWORD});
    let (a, b) = tokio::join!(
        send("/mailboxes", anna.clone(), "k1"),
        send("/mailboxes", anna.clone(), "k1")
    );
    let id = a.expect(202).data()["id"].clone();
    assert_eq!(b.expect(202).data()["id"], id);
    w.provision().await;
    let again = send("/mailboxes", anna.clone(), "k1").await.expect(202);
    assert_eq!(
        (&again.data()["id"], &again.data()["status"]),
        (&id, &json!("active"))
    );
    let ben = json!({"address": "ben@example.com", "password": PASSWORD});
    send("/mailboxes", ben.clone(), "k1").await.expect(409);
    send("/mailboxes", ben, "").await.expect(422);
    send("/mailboxes", anna, "k2").await.expect(409);

    let team = json!({"address": "team@example.com", "destinations": ["x@example.org"]});
    let first = send("/forwarders", team.clone(), "k1").await.expect(202);
    let second = send("/forwarders", team, "k1").await.expect(202);
    assert_eq!(first.data()["id"], second.data()["id"]);
    let count = "SELECT count(*) FROM mail.addresses WHERE $1 IS NOT NULL";
    assert_eq!(w.count(count, Uuid::nil()).await, 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn limits_hold_under_parallel_requests() {
    let (w, customer, token, domain) = ready().await;
    for sql in [
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, next_run_at)
         SELECT gen_random_uuid(), $1, $2, 'n' || n, 1, now() + interval '1 day'
         FROM generate_series(1, 199) n",
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, next_run_at)
         SELECT gen_random_uuid(), $1, $2, 'f' || n, '{x@example.org}', now() + interval '1 day'
         FROM generate_series(1, 19) n",
    ] {
        sqlx::query(sql)
            .bind(customer)
            .bind(domain.parse::<Uuid>().unwrap())
            .execute(&w.root)
            .await
            .unwrap();
    }
    let (a, b) = tokio::join!(
        create(&w, &token, "a@example.com"),
        create(&w, &token, "b@example.com")
    );
    let mut codes = [a, b].map(|reply| reply.status.as_u16());
    codes.sort_unstable();
    assert_eq!(codes, [202, 409]);
    let (a, b) = tokio::join!(
        forward(&w, &token, "c@example.com", &["x@example.org"]),
        forward(&w, &token, "d@example.com", &["x@example.org"])
    );
    let mut codes = [a, b].map(|reply| reply.status.as_u16());
    codes.sort_unstable();
    assert_eq!(codes, [202, 409]);
}

// Access ------------------------------------------------------------------------

/// Every combination, against the rule in words.
#[tokio::test]
#[ignore = "needs services"]
async fn the_strictest_rule_decides() {
    let w = World::new().await;
    let reasons = [None, Some("billing"), Some("admin"), Some("abuse")];
    let mut cases = Vec::new();
    for own in reasons {
        for deleted in [false, true] {
            for status in ["active", "suspended", "closed"] {
                for customer in reasons {
                    for unpaid in [false, true] {
                        for sending in [false, true] {
                            cases.push((own, deleted, status, customer, unpaid, sending));
                        }
                    }
                }
            }
        }
    }
    for case in cases {
        let (own, deleted, status, customer, unpaid, sending) = case;
        let access: String =
            sqlx::query_scalar("SELECT mail.mailbox_access($1, $2, $3, $4, $5, $6)")
                .bind(own)
                .bind(deleted)
                .bind(status)
                .bind(customer)
                .bind(unpaid)
                .bind(sending)
                .fetch_one(&w.root)
                .await
                .unwrap();
        let abuse = own == Some("abuse") || (status != "active" && customer == Some("abuse"));
        let expected = if deleted || abuse {
            "refused"
        } else if own.is_some() || status != "active" || unpaid {
            "blocked"
        } else if sending {
            "full"
        } else {
            "no_sending"
        };
        assert_eq!(access, expected, "{case:?}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_status_of_the_customer_reaches_its_mail() {
    let w = World::new().await;
    w.check_node().await;
    let master = w.reseller(None).await;
    let reseller = w.reseller(Some(master)).await;
    let customer = w.customer(Some(reseller)).await;
    let boss = platform(&w).await;
    let token = admin_of(&w, customer).await;
    let domain = active(&w, &token, "example.com").await;
    publish(&w, &token, &domain).await;
    let anna = id_of(create(&w, &token, ANNA).await.expect(202).data());
    forward(&w, &token, "team@example.com", &["x@example.org"])
        .await
        .expect(202);
    w.provision().await;
    let status = async |path: &str, body: Value| {
        call(&w, &boss, "POST", path, body).await.expect(200);
        w.provision().await;
        (
            w.engine.access(ANNA).unwrap(),
            w.engine.forwards("team@example.com").is_some(),
        )
    };
    let of_customer = |action: &str| format!("/customers/{customer}/{action}");
    use AccountAccess::{Blocked, Full, Refused};
    for (reason, access, forwards) in [
        ("billing", Blocked, true),
        ("abuse", Refused, false),
        ("admin", Blocked, true),
    ] {
        let after = status(&of_customer("suspend"), because(reason)).await;
        assert_eq!(after, (access, forwards), "{reason}");
        assert_eq!(
            status(&of_customer("restore"), Value::Null).await,
            (Full, true)
        );
    }
    assert_eq!(
        status(&of_customer("close"), Value::Null).await,
        (Blocked, true)
    );
    assert_eq!(show(&w, &boss, &anna).await["access"], "blocked");
    assert_eq!(
        status(&of_customer("restore"), Value::Null).await,
        (Full, true)
    );
    // Closing does not soften a block for abuse.
    status(&of_customer("suspend"), because("abuse")).await;
    assert_eq!(
        status(&of_customer("close"), Value::Null).await,
        (Refused, false)
    );
    assert_eq!(
        status(&of_customer("restore"), Value::Null).await,
        (Full, true)
    );
    // Mail of the customers of a suspended reseller keeps working.
    let path = format!("/resellers/{reseller}/suspend");
    assert_eq!(status(&path, because("abuse")).await, (Full, true));
    w.provision_later().await;
    assert_eq!(w.engine.access(ANNA), Some(Full));
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_lifts_a_suspension_from_above() {
    let (w, customer, token, id) = with_anna().await;
    let boss = platform(&w).await;
    mailbox(&w, &token, &id, "suspend", because("admin"))
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Blocked));
    let shown = show(&w, &token, &id).await;
    assert_eq!(
        (&shown["status"], &shown["access"]),
        (&json!("suspended"), &json!("blocked"))
    );
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));

    mailbox(&w, &boss, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Refused));
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(403);
    mailbox(&w, &token, &id, "suspend", because("billing"))
        .await
        .expect(403);
    // Deleting and creating it again would lift it as well.
    remove(&w, &token, &id, "").await.expect(403);
    remove(&w, &token, &id, "?permanent=true").await.expect(403);
    // Deleted by the platform and restored by the customer: still suspended.
    remove(&w, &boss, &id, "").await.expect(202);
    let restored = mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(200);
    assert_eq!(restored.data()["status"], "suspended");
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Refused));
    mailbox(&w, &boss, &id, "restore", Value::Null)
        .await
        .expect(200);

    // A customer that the platform suspended: its reseller cannot remove traces.
    let reseller = w.reseller(None).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $2 WHERE id = $1")
        .bind(customer)
        .bind(reseller)
        .execute(&w.root)
        .await
        .unwrap();
    let above = w.user(Home::Master(reseller), "MASTER_RESELLER").await;
    let above = w.sign_in(&above).await;
    let path = format!("/customers/{customer}/suspend");
    call(&w, &boss, "POST", &path, because("abuse"))
        .await
        .expect(200);
    remove(&w, &above, &id, "?permanent=true").await.expect(403);
    remove(&w, &boss, &id, "?permanent=true").await.expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn staff_of_a_customer_work_with_a_permission_of_their_own() {
    let (w, customer, token, id) = with_anna().await;
    let staff: User = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await;
    let path = format!("/users/{}/permissions", staff.id);
    let grant = async |permissions: Value| {
        let body = json!({"permissions": permissions});
        call(&w, &token, "PUT", &path, body).await.expect(200);
    };
    // Permissions need a second factor. One access token for the whole test.
    let (own, _) = w.enable_mfa(&w.sign_in(&staff).await).await;
    call(&w, &own, "GET", "/mailboxes", Value::Null)
        .await
        .expect(403);
    grant(json!(["mailboxes:read"])).await;
    show(&w, &own, &id).await;
    create(&w, &own, "ben@example.com").await.expect(403);
    grant(json!(["mailboxes:read", "mailboxes:manage"])).await;
    create(&w, &own, "ben@example.com").await.expect(202);
    call(&w, &own, "GET", "/domains", Value::Null)
        .await
        .expect(403);
}

// Passwords ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_password_is_hashed_audited_and_first_in_line() {
    let (w, _, token, id) = with_anna().await;
    let old = w.engine.account(ANNA).unwrap().password;
    let set = |text: &str| mailbox(&w, &token, &id, "password", json!({"password": text}));
    for weak in ["short", "anna@example.com", "password1234"] {
        let reply = set(weak).await.expect(422);
        assert!(reply.body["error"]["fields"]["password"].is_string());
    }
    let reply = set("harbor-copper-meadow-19").await.expect(202);
    assert_eq!(reply.data()["pending"], true);
    assert!(!reply.body.to_string().contains("argon2"));
    assert_eq!(column(&w, &id, "urgent").await.as_deref(), Some("true"));
    assert!(w.mailbox_worker().run_once(Lane::Urgent).await.unwrap());
    let new = w.engine.account(ANNA).unwrap().password;
    assert!(new.starts_with("$argon2id$") && new != old);
    assert_eq!(column(&w, &id, "password_hash").await, None);
    assert_eq!(column(&w, &id, "urgent").await.as_deref(), Some("false"));
    assert_eq!(show(&w, &token, &id).await["pending"], false);
    assert!(
        w.audited("mailbox.password_reset", id.parse().unwrap())
            .await
    );
    // The customer sees who did it.
    let log = call(&w, &token, "GET", "/audit-logs", Value::Null)
        .await
        .expect(200);
    assert!(log.body.to_string().contains("mailbox.password_reset"));
    let audit = audit_text(&w).await;
    assert!(!audit.contains("harbor") && !audit.contains("argon2"));
}

// Changing ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn name_and_size_change_within_limits() {
    let (w, _, token, id) = with_anna().await;
    let path = format!("/mailboxes/{id}");
    let change = |body: Value| call(&w, &token, "PATCH", &path, body);
    change(json!({"display_name": "Anna", "quota_bytes": 5 * GIB}))
        .await
        .expect(200);
    w.provision().await;
    let settings = w.engine.account(ANNA).unwrap().settings;
    assert_eq!(settings.display_name.as_deref(), Some("Anna"));
    assert_eq!(settings.quota_bytes, 5 * GIB as u64);

    w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut(ANNA)
        .unwrap()
        .used_bytes = 3 * GIB as u64;
    w.provision_later().await;
    let shown = show(&w, &token, &id).await;
    assert_eq!(shown["used_bytes"], 3 * GIB);
    assert!(shown["checked_at"].is_string());
    change(json!({"quota_bytes": 2 * GIB})).await.expect(422);
    change(json!({"quota_bytes": 11 * GIB})).await.expect(422);
    let shown = change(json!({"display_name": ""})).await.expect(200);
    assert_eq!(shown.data()["display_name"], Value::Null);
    assert_eq!(shown.data()["quota_bytes"], 5 * GIB);
    let usage: (i64, i64) =
        sqlx::query_as("SELECT used_bytes, quota_bytes FROM mail.mailbox_usage_snapshots")
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(usage, (3 * GIB, 5 * GIB));
    // Only the last 90 days stay.
    w.sql("UPDATE mail.mailbox_usage_snapshots SET day = day - 91")
        .await;
    w.provision_later().await;
    let count = "SELECT count(*) FROM mail.mailbox_usage_snapshots WHERE $1 IS NOT NULL";
    assert_eq!(w.count(count, Uuid::nil()).await, 1);
}

// Deleting ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_deleted_mailbox_can_be_restored_for_thirty_days() {
    let (w, _, token, id) = with_anna().await;
    let uuid: Uuid = id.parse().unwrap();
    let gone = remove(&w, &token, &id, "").await.expect(202);
    assert_eq!(gone.data()["status"], "deleting");
    assert_eq!(gone.data()["access"], "refused");
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Refused));
    // Its address is not free, and nothing else can be done with it.
    create(&w, &token, ANNA).await.expect(409);
    mailbox(&w, &token, &id, "password", json!({"password": PASSWORD}))
        .await
        .expect(409);
    mailbox(&w, &token, &id, "suspend", because("admin"))
        .await
        .expect(409);
    let path = format!("/mailboxes/{id}");
    call(&w, &token, "PATCH", &path, json!({"display_name": "A"}))
        .await
        .expect(409);

    let left = "round(extract(epoch FROM purge_at - now()) / 3600)";
    assert_eq!(column(&w, &id, left).await.as_deref(), Some("720"));
    // Deleting again does not start the 30 days anew.
    w.sql("UPDATE mail.mailboxes SET purge_at = now() + interval '1 hour'")
        .await;
    remove(&w, &token, &id, "").await.expect(202);
    assert_eq!(column(&w, &id, left).await.as_deref(), Some("1"));
    w.provision_later().await;
    assert!(w.engine.account(ANNA).is_some());
    // The worker comes back when the time is up, not a day later.
    let next = column(&w, &id, "next_run_at <= purge_at + interval '1 second'").await;
    assert_eq!(next.as_deref(), Some("true"));

    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    w.provision_later().await;
    assert!(w.engine.account(ANNA).is_some());

    remove(&w, &token, &id, "").await.expect(202);
    w.sql("UPDATE mail.mailboxes SET purge_at = now()").await;
    w.provision_later().await;
    assert!(w.engine.account(ANNA).is_none());
    w.provision_and_rest().await;
    call(&w, &token, "GET", &path, Value::Null)
        .await
        .expect(404);
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(404);
    for action in [
        "mailbox.deletion_requested",
        "mailbox.deletion_cancelled",
        "mailbox.deleted",
    ] {
        assert!(w.audited(action, uuid).await, "{action}");
    }
    let again = create(&w, &token, ANNA).await.expect(202);
    assert_ne!(id_of(again.data()), id);
}

/// With a wrong clock the 30 days seem to be over.
#[tokio::test]
#[ignore = "needs services"]
async fn mail_is_not_destroyed_while_the_clock_may_be_wrong() {
    let (w, _, token, id) = with_anna().await;
    let ben = create(&w, &token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    w.provision().await;
    remove(&w, &token, &id, "").await.expect(202);
    w.sql("UPDATE mail.mailboxes SET purge_at = now() - interval '335 days' WHERE purge_at IS NOT NULL")
        .await;
    w.clock_jumps().await;
    // Before the monitoring worker has looked at the clock, and after it.
    for _ in 0..2 {
        w.provision_later().await;
        assert!(w.engine.account(ANNA).is_some());
        assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Refused));
        assert_eq!(column(&w, &id, "status").await.as_deref(), Some("active"));
        // It is looked at again, but not all the time.
        let next =
            "next_run_at BETWEEN now() + interval '59 minutes' AND now() + interval '61 minutes'";
        assert_eq!(column(&w, &id, next).await.as_deref(), Some("true"));
        assert!(!w.look_at_clock().await);
    }
    // What a person orders now does not wait.
    remove(&w, &token, &ben, "?permanent=true")
        .await
        .expect(202);
    w.provision().await;
    assert!(w.engine.account("ben@example.com").is_none());

    // And it can still be taken back. After that it is an ordinary deletion again.
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(200);
    remove(&w, &token, &id, "").await.expect(202);
    w.sql("UPDATE mail.mailboxes SET purge_at = now() WHERE status <> 'deleted'")
        .await;
    w.provision_later().await;
    assert!(w.engine.account(ANNA).is_some());
    w.waiting_is_over().await;
    w.provision_later().await;
    assert!(w.engine.account(ANNA).is_none());
    w.provision_and_rest().await;
    assert_eq!(column(&w, &id, "status").await.as_deref(), Some("deleted"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn permanent_deletion_happens_at_once_and_only_on_request() {
    let (w, customer, token, id) = with_anna().await;
    let boss = platform(&w).await;
    // Whatever happens to the customer, mail stays.
    for action in ["suspend", "close"] {
        let body = if action == "close" {
            Value::Null
        } else {
            because("billing")
        };
        let path = format!("/customers/{customer}/{action}");
        call(&w, &boss, "POST", &path, body).await.expect(200);
        w.sql("UPDATE customer.customers SET updated_at = now() - interval '5 years'")
            .await;
        w.provision_later().await;
        assert!(w.engine.account(ANNA).is_some(), "{action}");
    }
    let path = format!("/customers/{customer}/restore");
    call(&w, &boss, "POST", &path, Value::Null)
        .await
        .expect(200);
    let token_again = admin_of(&w, customer).await;
    drop(token);
    remove(&w, &token_again, &id, "").await.expect(202);
    // Also one that is already in its 30 days.
    remove(&w, &token_again, &id, "?permanent=true")
        .await
        .expect(202);
    w.provision().await;
    assert!(w.engine.account(ANNA).is_none());
    w.provision_and_rest().await;
    assert_eq!(column(&w, &id, "status").await.as_deref(), Some("deleted"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_in_use_cannot_be_deleted() {
    let (w, _, token, id) = with_anna().await;
    let domain = show(&w, &token, &id).await["domain"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/domains/{domain}");
    let delete = || call(&w, &token, "DELETE", &path, Value::Null);
    delete().await.expect(409);
    remove(&w, &token, &id, "").await.expect(202);
    delete().await.expect(409);
    remove(&w, &token, &id, "?permanent=true").await.expect(202);
    w.provision().await;
    // Its address is not free yet, and the next owner of the domain could use it.
    delete().await.expect(409);
    w.provision_and_rest().await;
    let team = forward(&w, &token, "team@example.com", &["x@example.org"])
        .await
        .expect(202);
    delete().await.expect(409);
    let team = format!("/forwarders/{}", id_of(team.data()));
    call(&w, &token, "DELETE", &team, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    // A new mailbox and the deletion at the same moment: never both.
    let (made, gone) = tokio::join!(create(&w, &token, ANNA), delete());
    let codes = (made.status.as_u16(), gone.status.as_u16());
    assert!(
        [(202, 409), (409, 204), (422, 204)].contains(&codes),
        "{codes:?}"
    );
}

// The worker ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_is_replaced_at_every_step() {
    let (w, _, token, _) = ready().await;
    let id = id_of(create(&w, &token, ANNA).await.expect(202).data());
    // The server created it, and nobody heard of it.
    dies_and_is_replaced(&w, Lane::Mailboxes).await;
    assert!(w.engine.account(ANNA).is_some());
    assert_eq!(column(&w, &id, "engine_id").await, None);
    // Meanwhile the password changes.
    let first = w.engine.account(ANNA).unwrap().password;
    let body = json!({"password": "harbor-copper-meadow-19"});
    mailbox(&w, &token, &id, "password", body.clone())
        .await
        .expect(202);
    dies_and_is_replaced(&w, Lane::Mailboxes).await;
    w.provision().await;
    let account = w.engine.account(ANNA).unwrap();
    assert_ne!(account.password, first);
    assert_eq!(account.settings.access, AccountAccess::Full);
    assert_eq!(show(&w, &token, &id).await["status"], "active");

    mailbox(&w, &token, &id, "password", body).await.expect(202);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    w.provision().await;
    assert_eq!(column(&w, &id, "password_hash").await, None);

    // Suspended, but the answer is lost, and then the decision is reversed.
    mailbox(&w, &token, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Refused));
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));

    remove(&w, &token, &id, "?permanent=true").await.expect(202);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    assert_eq!(show(&w, &token, &id).await["status"], "purging");
    // No way back once it has begun.
    mailbox(&w, &token, &id, "restore", Value::Null)
        .await
        .expect(409);
    w.provision_and_rest().await;
    assert_eq!(column(&w, &id, "status").await.as_deref(), Some("deleted"));

    // Created without anybody knowing, then deleted: it does not stay behind.
    let id = id_of(create(&w, &token, ANNA).await.expect(202).data());
    dies_and_is_replaced(&w, Lane::Mailboxes).await;
    remove(&w, &token, &id, "?permanent=true").await.expect(202);
    w.provision().await;
    assert!(w.engine.account(ANNA).is_none());

    // The same for a forwarding address.
    let team = "team@example.com";
    let made = forward(&w, &token, team, &["x@example.org"])
        .await
        .expect(202);
    let path = format!("/forwarders/{}", id_of(made.data()));
    dies_and_is_replaced(&w, Lane::Rest).await;
    assert!(w.engine.forwards(team).is_some());
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    dies_and_is_replaced(&w, Lane::Rest).await;
    w.provision().await;
    assert_eq!(w.engine.forwards(team), None);
    call(&w, &token, "GET", &path, Value::Null)
        .await
        .expect(404);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_change_during_the_work_is_not_lost() {
    let (w, _, token, id) = with_anna().await;
    let path = format!("/mailboxes/{id}");
    call(&w, &token, "PATCH", &path, json!({"display_name": "First"}))
        .await
        .expect(200);
    *w.engine.slow.lock().unwrap() = Some(Duration::from_millis(400));
    let worker = w.mailbox_worker();
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        mailbox(&w, &token, &id, "suspend", because("abuse"))
            .await
            .expect(200);
        let body = json!({"password": "harbor-copper-meadow-19"});
        mailbox(&w, &token, &id, "password", body).await.expect(202);
    };
    let (done, ()) = tokio::join!(worker.run_once(Lane::Mailboxes), meanwhile);
    assert!(done.unwrap());
    *w.engine.slow.lock().unwrap() = None;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(show(&w, &token, &id).await["pending"], true);
    let before = w.engine.account(ANNA).unwrap().password;
    // Due at once, still urgent, and without waiting for a day.
    assert!(w.mailbox_worker().run_once(Lane::Urgent).await.unwrap());
    let account = w.engine.account(ANNA).unwrap();
    assert_eq!(account.settings.access, AccountAccess::Refused);
    assert_ne!(account.password, before);
    assert_eq!(show(&w, &token, &id).await["pending"], false);

    // Each of the two on its own stays urgent as well.
    for action in ["restore", "password", "suspend"] {
        let change = json!({"display_name": action});
        call(&w, &token, "PATCH", &path, change).await.expect(200);
        *w.engine.slow.lock().unwrap() = Some(Duration::from_millis(400));
        let worker = w.mailbox_worker();
        let meanwhile = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let body = match action {
                "password" => json!({"password": PASSWORD}),
                "suspend" => because("admin"),
                _ => Value::Null,
            };
            let reply = mailbox(&w, &token, &id, action, body).await;
            assert!(reply.status.is_success());
        };
        let (done, ()) = tokio::join!(worker.run_once(Lane::Mailboxes), meanwhile);
        assert!(done.unwrap());
        *w.engine.slow.lock().unwrap() = None;
        let urgent = w.mailbox_worker().run_once(Lane::Urgent).await.unwrap();
        assert_eq!(urgent, action != "restore", "{action}");
        w.provision().await;
        assert_eq!(show(&w, &token, &id).await["pending"], false);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn while_the_server_is_down_nothing_is_lost() {
    let (w, _, token, _) = ready().await;
    let boss = platform(&w).await;
    *w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("down".into()));
    let id = id_of(create(&w, &token, ANNA).await.expect(202).data());
    forward(&w, &token, "team@example.com", &["x@example.org"])
        .await
        .expect(202);
    w.provision().await;
    w.provision_later().await;
    let shown = show(&w, &token, &id).await;
    assert_eq!(
        (&shown["status"], &shown["last_error"]),
        (&json!("provisioning"), &Value::Null)
    );
    assert!(show(&w, &boss, &id).await["last_error"].is_string());
    assert_eq!(column(&w, &id, "failures").await.as_deref(), Some("2"));
    let wait = "extract(epoch FROM next_run_at - now())::int BETWEEN 15 AND 20";
    assert_eq!(column(&w, &id, wait).await.as_deref(), Some("true"));

    *w.engine.fails.lock().unwrap() = None;
    w.provision_later().await;
    assert_eq!(show(&w, &boss, &id).await["last_error"], Value::Null);
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    assert!(w.engine.forwards("team@example.com").is_some());
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_workers_do_everything_once() {
    let (w, _, token, _) = ready().await;
    for n in 0..8 {
        create(&w, &token, &format!("n{n}@example.com"))
            .await
            .expect(202);
    }
    let run = async || {
        let worker = w.mailbox_worker();
        while worker.run_once(Lane::Mailboxes).await.unwrap() {}
    };
    tokio::join!(run(), run(), run());
    assert_eq!(calls(&w, "create n"), 8);
    assert_eq!(w.engine.accounts.lock().unwrap().len(), 8);
}

#[tokio::test]
#[ignore = "needs services"]
async fn blocking_does_not_wait_behind_an_import() {
    let (w, _, token, id) = with_anna().await;
    let other = admin_of(&w, w.customer(None).await).await;
    active(&w, &other, "example.org").await;
    let rows: String = (0..60).map(|n| format!("n{n}@example.org\n")).collect();
    let csv = json!({"csv": format!("address\n{rows}")});
    call(&w, &other, "POST", "/mailboxes/import", csv)
        .await
        .expect(202);
    w.sql("UPDATE mail.mailboxes SET next_run_at = now() - interval '1 hour' WHERE import_id IS NOT NULL")
        .await;
    *w.engine.slow.lock().unwrap() = Some(Duration::from_millis(200));
    let running = tokio::spawn(work(
        vec![Workers {
            domains: w.worker(),
            mailboxes: w.mailbox_worker(),
            absences: w.absence_worker(),
            name: "node01".into(),
        }],
        Duration::from_millis(50),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    mailbox(&w, &token, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    // Overtaking shows in the number of imported mailboxes, not in the time, which
    // depends on how busy this machine is.
    let refused = async {
        while w.engine.access(ANNA) != Some(AccountAccess::Refused) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let blocked = tokio::time::timeout(Duration::from_secs(30), refused).await;
    let imported = w.engine.accounts.lock().unwrap().len();
    running.abort();
    blocked.expect("the mailbox was not blocked");
    assert!(imported < 30, "blocked only after {imported} imports");
}

// Comparison ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn differences_on_the_server_are_corrected_or_reported() {
    let (w, _, token, id) = with_anna().await;
    let boss = platform(&w).await;
    let domain = show(&w, &token, &id).await["domain"]
        .as_str()
        .unwrap()
        .to_owned();
    // Someone changed the server by hand.
    {
        let mut accounts = w.engine.accounts.lock().unwrap();
        let account = accounts.get_mut(ANNA).unwrap();
        account.settings.quota_bytes = 1;
        account.settings.access = AccountAccess::Refused;
        let mut stranger = account.clone();
        stranger.id = "x".into();
        accounts.insert("stranger@example.com".into(), stranger);
    }
    w.sql("UPDATE mail.domains SET mailboxes_compared_at = now() - interval '25 hours'")
        .await;
    w.provision_later().await;
    let settings = w.engine.account(ANNA).unwrap().settings;
    assert_eq!(
        (settings.quota_bytes, settings.access),
        (GIB as u64, AccountAccess::Full)
    );
    assert_eq!(read(&w, &boss, &domain).await["unknown_mailboxes"], 1);
    assert_eq!(
        read(&w, &token, &domain).await["unknown_mailboxes"],
        Value::Null
    );
    // Reported, not touched.
    assert!(w.engine.account("stranger@example.com").is_some());
    // Once a day is enough.
    let before = calls(&w, "list");
    w.provision_later().await;
    assert_eq!(calls(&w, "list"), before);

    w.engine.accounts.lock().unwrap().clear();
    for _ in 0..3 {
        w.provision_later().await;
    }
    // An empty mailbox would hide that mail was lost.
    assert!(w.engine.account(ANNA).is_none());
    assert_eq!(calls(&w, "create anna"), 1);
    assert!(show(&w, &boss, &id).await["missing_since"].is_string());
    assert_eq!(show(&w, &boss, &id).await["last_error"], "missing");
    assert_eq!(show(&w, &token, &id).await["missing_since"], Value::Null);
    // It can still be deleted.
    remove(&w, &token, &id, "?permanent=true").await.expect(202);
    w.provision_later().await;
    w.provision_and_rest().await;
    assert_eq!(column(&w, &id, "status").await.as_deref(), Some("deleted"));
}

// Forwarding addresses ----------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_forwarding_address_is_created_changed_and_deleted() {
    let (w, _, token, _) = ready().await;
    let to = ["B@Example.org", "anna@example.com"];
    let made = forward(&w, &token, "Team@example.com", &to)
        .await
        .expect(202);
    let id = id_of(made.data());
    assert_eq!(made.data()["address"], "team@example.com");
    assert_eq!(
        made.data()["destinations"],
        json!(["anna@example.com", "b@example.org"])
    );
    w.provision().await;
    let forwards = || w.engine.forwards("team@example.com");
    assert_eq!(forwards().unwrap(), ["anna@example.com", "b@example.org"]);

    let path = format!("/forwarders/{id}");
    let change = |to: Value| call(&w, &token, "PATCH", &path, json!({"destinations": to}));
    let six: Vec<String> = (0..6).map(|n| format!("n{n}@example.org")).collect();
    for wrong in [
        json!([]),
        json!(["nobody"]),
        json!(["team@example.com"]),
        json!(six),
    ] {
        let reply = change(wrong).await.expect(422);
        assert!(reply.body["error"]["fields"]["destinations"].is_string());
    }
    change(json!(["c@example.org"])).await.expect(200);
    w.provision().await;
    assert_eq!(forwards().unwrap(), ["c@example.org"]);

    // No chains, from either end.
    forward(&w, &token, "all@example.com", &["team@example.com"])
        .await
        .expect(422);
    change(json!(["all@example.com"])).await.expect(200);
    forward(&w, &token, "all@example.com", &["x@example.org"])
        .await
        .expect(422);
    change(json!(["c@example.org"])).await.expect(200);
    forward(&w, &token, "all@example.com", &["x@example.org"])
        .await
        .expect(202);
    change(json!(["all@example.com"])).await.expect(422);

    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    change(json!(["d@example.org"])).await.expect(409);
    create(&w, &token, "team@example.com").await.expect(409);
    w.provision().await;
    assert_eq!(forwards(), None);
    call(&w, &token, "GET", &path, Value::Null)
        .await
        .expect(404);
    create(&w, &token, "team@example.com").await.expect(202);
    let uuid = id.parse().unwrap();
    for action in ["created", "changed", "deletion_requested", "deleted"] {
        assert!(
            w.audited(&format!("forwarder.{action}"), uuid).await,
            "{action}"
        );
    }
}

// Import ------------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_import_creates_all_or_nothing() {
    let (w, _, token, _) = ready().await;
    let anna = json!({"address": ANNA, "password": PASSWORD, "aliases": ["sales"]});
    call(&w, &token, "POST", "/mailboxes", anna)
        .await
        .expect(202);
    let import = async |csv: &str, key: &str| {
        let call = w
            .post("/api/v1/mailboxes/import", json!({"csv": csv}))
            .token(&token);
        call.header("idempotency-key", key).send().await
    };
    let wrong = "address,password,quota_mb,aliases\n\
                 ben@example.com,orbit-lantern-violet-42,,\n\
                 anna@example.com,,,\n\
                 carla@example.com,short,,\n\
                 dora@unknown.example,,,\n\
                 eva@example.com,,99999,\n\
                 finn@example.com,,,anna\n";
    let count = "SELECT count(*) FROM mail.mailboxes WHERE $1 IS NOT NULL";
    // Everything at once, whether the form of a row is wrong, its address, its
    // password, or what the subscription does not allow.
    let fields = |reply: &Reply| {
        let fields = reply.body["error"]["fields"].as_object().unwrap();
        fields.keys().cloned().collect::<Vec<_>>()
    };
    let form = wrong.to_owned() + "g g@example.com,,,\n";
    let all = [
        "3.address",
        "4.password",
        "5.address",
        "6.quota_mb",
        "7.aliases",
    ];
    assert_eq!(fields(&import(wrong, "k0").await.expect(422)), all);
    let with_form = [&all[..], &["8.address"]].concat();
    assert_eq!(fields(&import(&form, "k0").await.expect(422)), with_form);
    // Nothing but addresses that cannot be used.
    let reply = import("address\nx@unknown.example\n", "k0").await;
    assert_eq!(fields(&reply.expect(422)), ["2.address"]);
    let wrong = wrong
        .replace("99999", "500")
        .replace(",,,anna", ",,,info")
        .replace("dora@unknown.example", "dora@example.com")
        .replace("anna@", "gina@");
    assert_eq!(
        fields(&import(&wrong, "k0").await.expect(422)),
        ["4.password"]
    );
    assert_eq!(w.count(count, Uuid::nil()).await, 1);
    assert_eq!(calls(&w, "create"), 1); // the domain

    let right = wrong.replace("short", "");
    let (a, b) = tokio::join!(import(&right, "k1"), import(&right, "k1"));
    let (a, b) = (a.expect(202), b.expect(202));
    assert_eq!(a.data()["id"], b.data()["id"]);
    // Only the one that created them has the passwords.
    let (first, second) = if a.data()["mailboxes"] == json!([]) {
        (b, a)
    } else {
        (a, b)
    };
    assert_eq!(second.data()["mailboxes"], json!([]));
    let made = first.data()["mailboxes"].as_array().unwrap().clone();
    assert_eq!(made.len(), 6);
    assert_eq!(
        (
            first.data()["total"].as_i64(),
            first.data()["done"].as_i64()
        ),
        (Some(6), Some(0))
    );
    assert_eq!(made[0]["password"], Value::Null);
    let generated = made[1]["password"].as_str().unwrap().to_owned();
    assert!(generated.len() > 20);
    import(&right, "k2").await.expect(422);
    import("address\nx@example.com\n", "k1").await.expect(409);

    // As many rows, but others.
    let others = right.replace("eva@", "ida@");
    import(&others, "k1").await.expect(409);

    w.provision_later().await;
    let id = first.data()["id"].as_str().unwrap();
    let path = format!("/mailboxes/imports/{id}");
    let state = call(&w, &token, "GET", &path, Value::Null)
        .await
        .expect(200);
    assert_eq!(state.data()["done"], 6);
    let path = format!("/mailboxes?import={id}&limit=200");
    let list = call(&w, &token, "GET", &path, Value::Null)
        .await
        .expect(200);
    assert_eq!(list.data().as_array().unwrap().len(), 6);
    let eva = w.engine.account("eva@example.com").unwrap();
    assert_eq!(eva.settings.quota_bytes, 500 * 1024 * 1024);
    assert!(w.audited("mailbox.imported", id.parse().unwrap()).await);
    assert!(!audit_text(&w).await.contains(&generated));
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_import_stays_with_one_customer_and_its_limit() {
    let (w, _, token, _) = ready().await;
    let other = admin_of(&w, w.customer(None).await).await;
    active(&w, &other, "example.org").await;
    let boss = platform(&w).await;
    let import = |token: &str, csv: String| {
        let body = json!({"csv": csv});
        let call = w.post("/api/v1/mailboxes/import", body).token(token);
        async move { call.send().await }
    };
    let both = "address\na@example.com\nb@example.org\n".to_owned();
    let reply = import(&token, both.clone()).await.expect(422);
    assert!(reply.body["error"]["fields"]["3.address"].is_string());
    let reply = import(&boss, both).await.expect(422);
    assert!(reply.body["error"]["fields"]["csv"].is_string());

    create(&w, &token, ANNA).await.expect(202);
    let rows: String = (0..200).map(|n| format!("n{n}@example.com\n")).collect();
    import(&token, format!("address\n{rows}")).await.expect(409);
    let count = "SELECT count(*) FROM mail.mailboxes WHERE $1 IS NOT NULL";
    assert_eq!(w.count(count, Uuid::nil()).await, 1);
    act(&w, &boss, "00000000-0000-0000-0000-000000000000", "check")
        .await
        .expect(404);
}

// Found in the security review ----------------------------------------------------------

/// The worker holds a mailbox and then writes something that belongs to the
/// customer, while the customer is suspended.
#[tokio::test]
#[ignore = "needs services"]
async fn suspending_a_customer_does_not_deadlock_with_its_mailboxes() {
    let (w, customer, _, id) = with_anna().await;
    let boss = platform(&w).await;
    let id: Uuid = id.parse().unwrap();
    w.sql("DELETE FROM mail.mailbox_usage_snapshots").await;
    let mut tx = w.root.begin().await.unwrap();
    sqlx::query("SELECT id FROM mail.mailboxes WHERE id = $1 FOR NO KEY UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let path = format!("/customers/{customer}/suspend");
    let suspend = call(&w, &boss, "POST", &path, because("abuse"));
    let worker = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        sqlx::query("INSERT INTO mail.mailbox_usage_snapshots VALUES ($1, $2, current_date, 1, 1)")
            .bind(id)
            .bind(customer)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(suspend, worker);
    reply.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn repeated_requests_do_not_push_others_back() {
    let (w, _, token, id) = with_anna().await;
    for _ in 0..3 {
        mailbox(&w, &token, &id, "suspend", because("admin"))
            .await
            .expect(200);
        w.provision().await;
        assert_eq!(
            column(&w, &id, "revision = applied_revision")
                .await
                .unwrap(),
            "true"
        );
    }
    let count = "SELECT count(*) FROM audit.audit_logs
                 WHERE resource_id = $1 AND action = 'mailbox.suspended'";
    assert_eq!(w.count(count, id.parse().unwrap()).await, 1);
    assert_eq!(column(&w, &id, "revision").await.as_deref(), Some("2"));

    // Outside its own lane, urgent work waits its turn.
    let ben = id_of(
        create(&w, &token, "ben@example.com")
            .await
            .expect(202)
            .data(),
    );
    mailbox(&w, &token, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    assert!(w.mailbox_worker().run_once(Lane::Mailboxes).await.unwrap());
    assert_eq!(show(&w, &token, &ben).await["pending"], false);
    assert_eq!(show(&w, &token, &id).await["pending"], true);
}

async fn soon_due(w: &World, table: &str) -> i64 {
    let sql = format!(
        "SELECT count(*) FROM {table}
         WHERE next_run_at - now() BETWEEN interval '30 s' AND interval '1 min'"
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(&w.root)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn blocking_follows_soon_after_an_outage() {
    let (w, customer, token, id) = with_anna().await;
    let boss = platform(&w).await;
    let domain = show(&w, &token, &id).await["domain"]
        .as_str()
        .unwrap()
        .to_owned();
    forward(&w, &token, "team@example.com", &["x@example.org"])
        .await
        .expect(202);
    w.provision().await;
    *w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("down".into()));
    let path = format!("/customers/{customer}/suspend");
    call(&w, &boss, "POST", &path, because("abuse"))
        .await
        .expect(200);
    let path = format!("/domains/{domain}/suspend");
    call(&w, &boss, "POST", &path, because("abuse"))
        .await
        .expect(200);
    w.sql("UPDATE mail.domains SET failures = 9; UPDATE mail.mailboxes SET failures = 9; UPDATE mail.mail_forwarders SET failures = 9")
        .await;
    w.provision().await;
    let soon = "next_run_at - now() BETWEEN interval '30 s' AND interval '1 min'";
    assert_eq!(column(&w, &id, soon).await.as_deref(), Some("true"));
    assert_eq!(soon_due(&w, "mail.mail_forwarders").await, 1);
    assert_eq!(soon_due(&w, "mail.domains").await, 1);
    // What only the server can clear up needs no attempt every minute.
    *w.engine.fails.lock().unwrap() = Some(MailError::Forbidden("no".into()));
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    w.provision().await;
    assert_eq!(column(&w, &id, soon).await.as_deref(), Some("false"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_disappears_from_a_suspended_domain_or_mailbox() {
    let (w, _, token, id) = with_anna().await;
    let boss = platform(&w).await;
    let path = format!("/mailboxes/{id}/aliases");
    let aliases = |names: Value| call(&w, &token, "PUT", &path, json!({"aliases": names}));
    aliases(json!(["info"])).await.expect(200);
    mailbox(&w, &boss, &id, "suspend", because("abuse"))
        .await
        .expect(200);
    // A new mailbox with this name would work again.
    aliases(json!([])).await.expect(403);
    aliases(json!(["info", "sales"])).await.expect(200);
    mailbox(&w, &boss, &id, "restore", Value::Null)
        .await
        .expect(200);

    let domain = show(&w, &token, &id).await["domain"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/domains/{domain}/suspend");
    call(&w, &boss, "POST", &path, because("abuse"))
        .await
        .expect(200);
    remove(&w, &token, &id, "?permanent=true").await.expect(403);
    aliases(json!([])).await.expect(403);
    remove(&w, &boss, &id, "?permanent=true").await.expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn extensions_do_not_hide_a_chain() {
    let (w, _, token, _) = ready().await;
    forward(&w, &token, "a@example.com", &["a+x@example.com"])
        .await
        .expect(422);
    forward(&w, &token, "a@example.com", &["b+x@example.com"])
        .await
        .expect(202);
    forward(&w, &token, "b@example.com", &["x@example.org"])
        .await
        .expect(422);
    forward(&w, &token, "c@example.com", &["a+y+z@example.com"])
        .await
        .expect(422);
    forward(&w, &token, "c@example.com", &["x+y@example.org"])
        .await
        .expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_refused_forwarding_address_can_be_corrected_and_deleted() {
    let (w, _, token, _) = ready().await;
    for wrong in ["a..b@example.org", ".a@example.org", "a.@example.org"] {
        forward(&w, &token, "team@example.com", &[wrong])
            .await
            .expect(422);
    }
    let made = async |address: &str| {
        let made = forward(&w, &token, address, &["a@example.refused"])
            .await
            .expect(202);
        format!("/forwarders/{}", id_of(made.data()))
    };
    let (team, all) = (
        made("team@example.com").await,
        made("all@example.com").await,
    );
    w.provision().await;
    // Whoever entered it can see that it is wrong.
    let shown = call(&w, &token, "GET", &team, Value::Null)
        .await
        .expect(200);
    assert_eq!(shown.data()["last_error"], "invalid_input");
    call(&w, &token, "DELETE", &team, Value::Null)
        .await
        .expect(204);
    let body = json!({"destinations": ["a@example.org"]});
    call(&w, &token, "PATCH", &all, body).await.expect(200);
    w.provision().await;
    call(&w, &token, "GET", &team, Value::Null)
        .await
        .expect(404);
    assert_eq!(w.engine.forwards("team@example.com"), None);
    assert_eq!(
        w.engine.forwards("all@example.com").unwrap(),
        ["a@example.org"]
    );

    // The server has the address from elsewhere: ours goes, the other stays.
    let other = (Uuid::now_v7(), vec!["x@example.org".to_owned()]);
    w.engine
        .forwarders
        .lock()
        .unwrap()
        .insert("new@example.com".into(), other);
    let new = forward(&w, &token, "new@example.com", &["y@example.org"])
        .await
        .expect(202);
    let new = format!("/forwarders/{}", id_of(new.data()));
    w.provision().await;
    call(&w, &token, "DELETE", &new, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    call(&w, &token, "GET", &new, Value::Null).await.expect(404);
    assert_eq!(
        w.engine.forwards("new@example.com").unwrap(),
        ["x@example.org"]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_import_for_two_customers_locks_neither() {
    let (w, _, _, _) = ready().await;
    let customer = w.customer(None).await;
    let other = admin_of(&w, customer).await;
    active(&w, &other, "example.org").await;
    let boss = platform(&w).await;
    let mut tx = w.root.begin().await.unwrap();
    sqlx::query("SELECT id FROM customer.customers FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let csv = json!({"csv": "address\na@example.com\nb@example.org\n"});
    let import = call(&w, &boss, "POST", "/mailboxes/import", csv);
    let reply = tokio::time::timeout(Duration::from_secs(3), import).await;
    let reply = reply.expect("waits for a lock").expect(422);
    assert!(reply.body["error"]["fields"]["csv"].is_string());
}

/// Without the row policies of the database, which would otherwise hide a
/// missing filter in a query.
#[tokio::test]
#[ignore = "needs services"]
async fn queries_alone_separate_the_mail_of_tenants() {
    let w = World::new().await;
    let t = w.tree().await;
    w.check_node().await;
    let owner = w.sign_in(&t.customer_admin).await;
    let domain = active(&w, &owner, "example.com").await;
    let anna = id_of(create(&w, &owner, ANNA).await.expect(202).data());
    let to = ["x@example.org"];
    let team = forward(&w, &owner, "team@example.com", &to)
        .await
        .expect(202);
    let team = id_of(team.data());
    let csv = json!({"csv": "address\nben@example.com\n"});
    let import = call(&w, &owner, "POST", "/mailboxes/import", csv.clone())
        .await
        .expect(202);
    let import = id_of(import.data());
    w.sql(
        "DO $$ DECLARE t regclass; BEGIN
           FOREACH t IN ARRAY ARRAY['mail.mailboxes', 'mail.addresses', 'mail.mail_forwarders',
               'mail.mailbox_imports', 'mail.mailbox_usage_snapshots', 'mail.domains',
               'customer.customers', 'reseller.resellers']::regclass[] LOOP
             EXECUTE format('ALTER TABLE %s DISABLE ROW LEVEL SECURITY', t);
           END LOOP; END $$",
    )
    .await;
    for user in [
        &t.sibling_admin,
        &t.sibling_customer_admin,
        &t.master_customer_admin,
    ] {
        let token = w.sign_in(user).await;
        let (one, other) = (format!("/mailboxes/{anna}"), format!("/forwarders/{team}"));
        for (method, path, body) in [
            ("GET", one.clone(), Value::Null),
            ("PATCH", one.clone(), json!({"display_name": "x"})),
            ("DELETE", one.clone(), Value::Null),
            ("PUT", format!("{one}/aliases"), json!({"aliases": []})),
            (
                "POST",
                format!("{one}/password"),
                json!({"password": PASSWORD}),
            ),
            ("POST", format!("{one}/suspend"), because("abuse")),
            ("POST", format!("{one}/restore"), Value::Null),
            ("GET", format!("/mailboxes/imports/{import}"), Value::Null),
            ("GET", other.clone(), Value::Null),
            ("PATCH", other.clone(), json!({"destinations": to})),
            ("DELETE", other, Value::Null),
            (
                "GET",
                format!("/mailboxes?customer={}", t.customer),
                Value::Null,
            ),
            (
                "GET",
                format!("/forwarders?customer={}", t.customer),
                Value::Null,
            ),
        ] {
            let reply = call(&w, &token, method, &path, body).await;
            assert_eq!(reply.status, 404, "{method} {path}");
        }
        for path in [
            "/mailboxes".to_owned(),
            "/forwarders".into(),
            format!("/mailboxes?domain={domain}"),
            format!("/mailboxes?import={import}"),
            format!("/forwarders?domain={domain}"),
        ] {
            let list = call(&w, &token, "GET", &path, Value::Null).await;
            assert_eq!(list.expect(200).data(), &json!([]), "{path}");
        }
        create(&w, &token, "new@example.com").await.expect(422);
        forward(&w, &token, "new@example.com", &to)
            .await
            .expect(422);
        let reply = call(&w, &token, "POST", "/mailboxes/import", csv.clone()).await;
        assert!(reply.expect(422).body["error"]["fields"]["2.address"].is_string());
    }
    assert_eq!(show(&w, &owner, &anna).await["status"], "provisioning");
}

/// Whoever sets a password can read the mail, so the customer hears of it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_password_from_outside_is_told_to_the_customer() {
    const NEW: &str = "another good passphrase 77";
    let w = World::new().await;
    let t = w.tree().await;
    w.check_node().await;
    let owner = w.sign_in(&t.customer_admin).await;
    active(&w, &owner, "example.com").await;
    let anna = create(&w, &owner, ANNA).await;
    let path = format!("/mailboxes/{}/password", id_of(anna.expect(202).data()));
    w.deliver().await;
    let body = json!({"password": NEW, "remove_two_step": true});
    call(&w, &owner, "POST", &path, body.clone())
        .await
        .expect(202);
    assert_eq!(w.deliver().await.len(), 0, "they did it themselves");

    let staff = w.user(Home::Customer(t.customer), "CUSTOMER_ADMIN").await;
    let operator = w.user(Home::Platform, "SUPER_ADMIN").await;
    for (user, who) in [
        (&t.reseller_admin, "your provider"),
        (&operator, "the operator of the platform"),
    ] {
        let token = w.sign_in(user).await;
        w.deliver().await;
        call(&w, &token, "POST", &path, body.clone())
            .await
            .expect(202);
        let emails = w.deliver().await;
        let mut to: Vec<_> = emails.iter().map(|email| email.to.clone()).collect();
        to.sort();
        let mut admins = [t.customer_admin.email.clone(), staff.email.clone()];
        admins.sort();
        assert_eq!(to, admins);
        for email in &emails {
            let text = &email.text;
            assert!(text.contains(ANNA), "{text}");
            assert!(text.contains(who) && text.contains("Two-step"), "{text}");
            assert!(!text.contains(NEW));
        }
    }
}

// What it may be used for, and app passwords ------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn uses_can_be_switched_off_and_on() {
    let (w, _, token, anna) = with_anna().await;
    let path = format!("/mailboxes/{anna}");
    let new = json!({"active_sync": true, "imap": true, "pop3": false, "manage_sieve": true, "dav": true, "sending": true});
    assert_eq!(show(&w, &token, &anna).await["allowed"], new);
    let used = || w.engine.account(ANNA).unwrap().settings.allowed;
    let default = AccountUses {
        pop3: false,
        ..AccountUses::ALL
    };
    assert_eq!(used(), default);

    // Only what is named changes, and it goes before other work.
    let body = json!({"allowed": {"sending": false}});
    let reply = call(&w, &token, "PATCH", &path, body.clone()).await;
    let changed = reply.expect(200).data().clone();
    let off = json!({"active_sync": true, "imap": true, "pop3": false, "manage_sieve": true, "dav": true, "sending": false});
    assert_eq!(
        (&changed["allowed"], &changed["pending"]),
        (&off, &json!(true))
    );
    assert_eq!(column(&w, &anna, "urgent").await.unwrap(), "true");
    w.provision().await;
    let no_sending = AccountUses {
        sending: false,
        ..default
    };
    assert_eq!(used(), no_sending);
    let entry = audit_text(&w).await;
    assert!(entry.contains("allowed"), "{entry}");

    // The same again is no work: each change closes connections.
    let revision = column(&w, &anna, "revision").await;
    let same = call(&w, &token, "PATCH", &path, body).await.expect(200);
    assert_eq!(same.data()["pending"], false);
    assert_eq!(column(&w, &anna, "revision").await, revision);

    // A suspension leaves the choice alone, also one made meanwhile.
    mailbox(&w, &token, &anna, "suspend", because("admin"))
        .await
        .expect(200);
    let body = json!({"allowed": {"imap": false}});
    call(&w, &token, "PATCH", &path, body).await.expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Blocked));
    mailbox(&w, &token, &anna, "restore", Value::Null)
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.access(ANNA), Some(AccountAccess::Full));
    let wanted = AccountUses {
        imap: false,
        ..no_sending
    };
    assert_eq!(used(), wanted);

    // Someone changed the server by hand.
    w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut(ANNA)
        .unwrap()
        .settings
        .allowed = AccountUses::ALL;
    w.provision_later().await;
    assert_eq!(used(), wanted);

    // Chosen from the start.
    let body =
        json!({"address": "ben@example.com", "password": PASSWORD, "allowed": {"pop3": true}});
    let ben = call(&w, &token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let all = json!({"active_sync": true, "imap": true, "pop3": true, "manage_sieve": true, "dav": true, "sending": true});
    assert_eq!(ben.data()["allowed"], all);
    let body = json!({"allowed": {"webmail": false}});
    call(&w, &token, "PATCH", &path, body).await.expect(422);
}

/// The owner of the mailbox makes app passwords and turns two-step sign-in on.
fn owner_adds(w: &World, description: &str) {
    let mut accounts = w.engine.accounts.lock().unwrap();
    let account = accounts.get_mut(ANNA).unwrap();
    account.two_step = true;
    account.credentials.push(AccountCredential {
        id: description.trim_end_matches('\0').into(),
        kind: CredentialKind::AppPassword,
        description: description.into(),
        created_at: time::OffsetDateTime::from_unix_timestamp(1_800_000_000).ok(),
        expires_at: None,
    });
}

async fn app_passwords(w: &World, token: &str, method: &str, id: &str) -> Reply {
    call(
        w,
        token,
        method,
        &format!("/mailboxes/{id}/app-passwords"),
        Value::Null,
    )
    .await
}

#[tokio::test]
#[ignore = "needs services"]
async fn app_passwords_are_listed_and_revoked() {
    let (w, _, token, anna) = with_anna().await;
    let list = async || {
        let reply = app_passwords(&w, &token, "GET", &anna).await.expect(200);
        reply.data().clone()
    };
    let first = list().await;
    assert_eq!(
        (&first["items"], &first["two_step"]),
        (&json!([]), &json!(false))
    );
    assert_eq!(first["checking"], false);

    // A text that the database cannot store must not stop the worker.
    owner_adds(&w, "phone\u{0}");
    // Fresh enough: no further look at the server.
    assert_eq!(list().await["checking"], false);
    w.sql("UPDATE mail.mailboxes SET checked_at = now() - interval '2 minutes'")
        .await;
    let old = list().await;
    assert_eq!(
        (&old["items"], &old["checking"]),
        (&json!([]), &json!(true))
    );
    w.provision().await;
    let seen = list().await;
    let phone = json!([{"id": "phone", "kind": "app_password", "description": "phone",
        "created_at": "2027-01-15T08:00:00Z", "expires_at": null}]);
    assert_eq!(seen["items"], phone);
    assert_eq!(
        (&seen["two_step"], &seen["checking"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(show(&w, &token, &anna).await["two_step"], "on");

    // Failing work keeps its pause, whoever looks.
    w.sql("UPDATE mail.mailboxes SET checked_at = now() - interval '2 minutes', failures = 1")
        .await;
    assert_eq!(list().await["checking"], false);
    w.sql("UPDATE mail.mailboxes SET failures = 0").await;

    let reply = app_passwords(&w, &token, "DELETE", &anna).await.expect(202);
    assert_eq!(reply.data()["pending"], true);
    assert_eq!(list().await["revoking"], true);
    dies_and_is_replaced(&w, Lane::Urgent).await;
    // One that the owner makes meanwhile goes as well.
    owner_adds(&w, "tablet");
    w.provision().await;
    let after = list().await;
    assert_eq!(
        (&after["items"], &after["revoking"]),
        (&json!([]), &json!(false))
    );
    // Neither the password nor the two-step sign-in is touched.
    let account = w.engine.account(ANNA).unwrap();
    assert!(account.credentials.is_empty() && account.two_step);
    assert_eq!(calls(&w, "password"), 0);
    // Done once and not again.
    let revoked = calls(&w, "revoke");
    owner_adds(&w, "new");
    w.provision_later().await;
    assert_eq!(calls(&w, "revoke"), revoked);
    assert_eq!(list().await["items"][0]["description"], "new");
    let id = anna.parse().unwrap();
    assert!(w.audited("mailbox.app_passwords_revoked", id).await);

    // Works for a blocked mailbox, and not for a deleted one.
    mailbox(&w, &token, &anna, "suspend", because("abuse"))
        .await
        .expect(200);
    app_passwords(&w, &token, "DELETE", &anna).await.expect(202);
    w.provision().await;
    assert_eq!(list().await["items"], json!([]));
    remove(&w, &token, &anna, "").await.expect(202);
    app_passwords(&w, &token, "DELETE", &anna).await.expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reset_removes_two_step_only_when_asked() {
    let (w, _, token, anna) = with_anna().await;
    let two_step = || w.engine.account(ANNA).unwrap().two_step;
    let reset = async |body: Value| {
        mailbox(&w, &token, &anna, "password", body)
            .await
            .expect(202);
    };
    owner_adds(&w, "phone");
    reset(json!({"password": "violet-lantern-orbit-77"})).await;
    w.provision().await;
    assert!(two_step());
    assert!(w.engine.account(ANNA).unwrap().credentials.is_empty());
    assert_eq!(show(&w, &token, &anna).await["two_step"], "on");

    // Asked for once, a second reset before the worker comes does not undo it.
    reset(json!({"password": "violet-lantern-orbit-78", "remove_two_step": true})).await;
    reset(json!({"password": "violet-lantern-orbit-79"})).await;
    w.provision().await;
    assert!(!two_step());
    assert_eq!(show(&w, &token, &anna).await["two_step"], "off");
    assert!(audit_text(&w).await.contains("remove_two_step"));
    // It does not stay for the next one.
    owner_adds(&w, "phone");
    reset(json!({"password": "violet-lantern-orbit-80"})).await;
    w.provision().await;
    assert!(two_step());
}

// postmaster@ and abuse@ --------------------------------------------------------

/// As in the running worker: the addresses first, then their way to the server.
async fn contacts(w: &World) -> [Option<Vec<String>>; 2] {
    while resellermail_mailboxes::provide_contacts(w.auth.db())
        .await
        .unwrap()
    {}
    w.provision_later().await;
    w.provision_later().await;
    ["postmaster@example.com", "abuse@example.com"].map(|address| w.engine.forwards(address))
}

async fn forwarder_named(w: &World, token: &str, address: &str) -> Option<Value> {
    let path = format!("/forwarders?search={address}");
    let reply = call(w, token, "GET", &path, Value::Null).await.expect(200);
    reply.data().as_array().unwrap().first().cloned()
}

#[tokio::test]
#[ignore = "needs services"]
async fn strangers_reach_somebody_in_every_domain() {
    let (w, _, token, domain) = ready().await;
    let to = |address: &str| Some(vec![address.to_owned()]);
    let (postmaster, abuse) = ("postmaster@example.com", "abuse@example.com");
    assert_eq!(contacts(&w).await, [None, None], "nobody could read them");

    let anna = id_of(create(&w, &token, ANNA).await.expect(202).data());
    assert_eq!(contacts(&w).await, [to(ANNA), to(ANNA)]);
    let shown = forwarder_named(&w, &token, postmaster).await.unwrap();
    assert_eq!(
        (
            &shown["automatic"],
            &shown["destinations"],
            &shown["pending"]
        ),
        (&json!(true), &json!([ANNA]), &json!(false))
    );
    // Nothing more to do, and no surprise in what the subscription counts.
    let again = resellermail_mailboxes::provide_contacts(w.auth.db()).await;
    assert!(!again.unwrap());
    let summary = call(&w, &token, "GET", "/summary", Value::Null).await;
    assert_eq!(summary.expect(200).data()["usage"]["forwarders"], 0);

    // Another destination makes the address the customer's own.
    let own = forwarder_named(&w, &token, abuse).await.unwrap();
    let path = format!("/forwarders/{}", id_of(&own));
    let elsewhere = json!({"destinations": ["it@example.org"]});
    let changed = call(&w, &token, "PATCH", &path, elsewhere).await;
    assert_eq!(changed.expect(200).data()["automatic"], false);
    assert_eq!(contacts(&w).await, [to(ANNA), to("it@example.org")]);
    // It can be given back, and the automatic one cannot be deleted.
    let automatic = format!("/forwarders/{}", id_of(&shown));
    call(&w, &token, "DELETE", &automatic, Value::Null)
        .await
        .expect(409);
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    assert_eq!(contacts(&w).await, [to(ANNA), to(ANNA)]);

    // The mailbox behind it is deleted, restored, or closed for abuse.
    let ben = id_of(
        create(&w, &token, "ben@example.com")
            .await
            .expect(202)
            .data(),
    );
    remove(&w, &token, &anna, "").await.expect(202);
    assert_eq!(
        contacts(&w).await,
        [to("ben@example.com"), to("ben@example.com")]
    );
    mailbox(&w, &token, &anna, "restore", Value::Null)
        .await
        .expect(200);
    assert_eq!(contacts(&w).await, [to(ANNA), to(ANNA)]);
    mailbox(&w, &token, &anna, "suspend", because("abuse"))
        .await
        .expect(200);
    assert_eq!(
        contacts(&w).await,
        [to("ben@example.com"), to("ben@example.com")]
    );
    mailbox(&w, &token, &anna, "restore", Value::Null)
        .await
        .expect(200);

    // What the customer makes of the names wins, also when the subscription allows no
    // further forwarding address.
    w.sql(
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, next_run_at)
         SELECT gen_random_uuid(), customer_id, id, 'f' || n, '{x@example.org}', now() + interval '1 day'
         FROM mail.domains, generate_series(1, 20) n",
    )
    .await;
    forward(&w, &token, "team@example.com", &[ANNA])
        .await
        .expect(409);
    let mine = forward(&w, &token, abuse, &["it@example.org"]).await;
    assert_eq!(mine.expect(202).data()["automatic"], false);
    w.sql("DELETE FROM mail.mail_forwarders WHERE local_part ~ '^f[0-9]+$'")
        .await;
    let csv = json!({"csv": format!("address\n{postmaster}\n")});
    for how in ["one", "import"] {
        let post = if how == "one" {
            id_of(create(&w, &token, postmaster).await.expect(202).data())
        } else {
            let made = call(&w, &token, "POST", "/mailboxes/import", csv.clone()).await;
            id_of(&made.expect(202).data()["mailboxes"][0])
        };
        assert_eq!(contacts(&w).await, [None, to("it@example.org")]);
        assert!(w.engine.account(postmaster).is_some());
        remove(&w, &token, &post, "?permanent=true")
            .await
            .expect(202);
        // The name is free once the mail server has destroyed the mailbox, and it has rested.
        contacts(&w).await;
        w.provision_and_rest().await;
        contacts(&w).await;
        assert_eq!(contacts(&w).await, [to(ANNA), to("it@example.org")]);
    }
    let path = format!("/mailboxes/{anna}/aliases");
    for (aliases, wanted) in [(json!(["postmaster"]), None), (json!([]), to(ANNA))] {
        let body = json!({"aliases": aliases});
        call(&w, &token, "PUT", &path, body).await.expect(200);
        assert_eq!(contacts(&w).await, [wanted, to("it@example.org")]);
    }

    // During a move nothing changes on either server.
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    let while_moving = resellermail_mailboxes::provide_contacts(w.auth.db()).await;
    assert!(!while_moving.unwrap());
    w.sql("UPDATE mail.domains SET moving_since = NULL").await;

    // The domain can go with them. A mailbox that waits for its end still holds it.
    for id in [&anna, &ben] {
        remove(&w, &token, id, "?permanent=true").await.expect(202);
    }
    let mine = forwarder_named(&w, &token, abuse).await.unwrap();
    let path = format!("/forwarders/{}", id_of(&mine));
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    // The contact addresses still lead to a mailbox that is gone.
    contacts(&w).await;
    w.provision_and_rest().await;
    let domain = format!("/domains/{domain}");
    // The last mailbox is gone, so nobody is left who could read them.
    assert!(forwarder_named(&w, &token, postmaster).await.is_none());
    call(&w, &token, "DELETE", &domain, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.provision().await;
    let left = "SELECT count(*) FROM mail.mail_forwarders WHERE status <> 'deleted' AND id <> $1";
    assert_eq!(w.count(left, Uuid::nil()).await, 0);
    assert!(audit_text(&w).await.contains(postmaster));
}

/// Our own two addresses are on their way out because the last mailbox has gone. Nobody could
/// delete them, so they must not hold the domain meanwhile.
#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_can_go_after_its_last_mailbox() {
    let (w, _, token, domain) = ready().await;
    let anna = create(&w, &token, ANNA).await.expect(202);
    let anna = id_of(anna.data());
    w.provision().await;
    contacts(&w).await;
    remove(&w, &token, &anna, "?permanent=true")
        .await
        .expect(202);
    w.provision().await;
    resellermail_mailboxes::provide_contacts(w.auth.db())
        .await
        .unwrap();
    let leaving =
        "SELECT count(*) FROM mail.mail_forwarders WHERE status = 'deleting' AND id <> $1";
    assert_eq!(w.count(leaving, Uuid::nil()).await, 2);
    let path = format!("/domains/{domain}");
    // The address of the mailbox does, until it has rested. Whoever adds the domain next could
    // make the same address.
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(409);
    w.provision_later().await;
    w.provision_and_rest().await;
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    w.provision_later().await;
    w.provision_later().await;
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.provision().await;
    let left =
        "SELECT (SELECT count(*) FROM mail.mail_forwarders WHERE status <> 'deleted' AND id <> $1)
                     + (SELECT count(*) FROM mail.domains WHERE status <> 'deleted')";
    assert_eq!(w.count(left, Uuid::nil()).await, 0);
}
