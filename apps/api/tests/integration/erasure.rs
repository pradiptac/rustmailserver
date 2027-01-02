//! Erasing the personal data of a closed customer, and handing it out.

use resellermail_rbac::Db;
use resellermail_tenants::{ExportError, erase_customers, export_customer};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::world::{Home, Reply, World};

const REASON: &str = "The customer asked for it";

struct Scene {
    w: World,
    customer: Uuid,
    owner: String,
    platform: String,
    db: Db,
}

impl Scene {
    /// A customer with all kinds of records in which Quillon, Zorbax or 203.0.113.77 occur.
    async fn new() -> Self {
        let w = World::new().await;
        let t = w.tree().await;
        w.check_node().await;
        let customer = t.customer;
        let owner = w.sign_in(&t.customer_admin).await;
        let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
        let platform = w.sign_in(&platform).await;
        let db = Db::new(w.app.clone());
        let s = Self {
            w,
            customer,
            owner,
            platform,
            db,
        };
        let change = json!({"name": "Quillon Traders", "contact_email": "me@quillon.example",
                            "contact_phone": "+91 98 7654 3210"});
        let path = format!("/customers/{customer}");
        s.call(&s.platform, "PATCH", &path, change)
            .await
            .expect(200);
        s.call(&s.owner, "PATCH", "/me", json!({"display_name": "zorbax"}))
            .await
            .expect(200);
        crate::domains::active(&s.w, &s.owner, "quillon.example").await;
        let body = json!({"address": "zorbax@quillon.example", "password": "a long enough secret 5",
                          "display_name": "Zorbax Quillon"});
        s.call(&s.owner, "POST", "/mailboxes", body)
            .await
            .expect(202);
        let body =
            json!({"address": "all@quillon.example", "destinations": ["zorbax@elsewhere.test"]});
        s.call(&s.owner, "POST", "/forwarders", body)
            .await
            .expect(202);
        let body = json!({"address": "office@quillon.example", "kind": "shared", "members": []});
        s.call(&s.owner, "POST", "/mailboxes", body)
            .await
            .expect(202);
        s.w.provision().await;
        // The worker makes postmaster@ and abuse@.
        while resellermail_mailboxes::provide_contacts(&s.db)
            .await
            .unwrap()
        {}
        s.w.provision().await;
        s.w.deliver().await;
        sqlx::query(
            "INSERT INTO mail.program_dns_records (domain_id, customer_id, name, value, state, found)
             SELECT id, customer_id, '_imaps._tcp.' || name, '0 1 993 x.test', 'incorrect',
                    ARRAY['mail.zorbax.test']
             FROM mail.domains WHERE customer_id = $1
             ON CONFLICT (domain_id, name) DO UPDATE SET found = excluded.found",
        )
        .bind(customer)
        .execute(&s.w.root)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE audit.audit_logs SET ip = '203.0.113.77' WHERE actor_user_id IN
                 (SELECT id FROM identity.users WHERE customer_id = $1)",
        )
        .bind(customer)
        .execute(&s.w.root)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO identity.support_grants (id, user_id, customer_id, reason, expires_at)
             SELECT uuidv7(), u.id, $1, 'Zorbax called about mail', now() + interval '1 minute'
             FROM identity.users u WHERE u.tenant_kind = 'platform' LIMIT 1",
        )
        .bind(customer)
        .execute(&s.w.root)
        .await
        .unwrap();
        s.moved_in().await;
        s
    }

    /// An import of old mail, and lines of the mail log.
    async fn moved_in(&self) {
        crate::charging::plan(&self.w).await;
        for sql in [
            "INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port)
             SELECT uuidv7(), customer_id, id, 'imap', 'imap', 'imap.quillon.example', 993
             FROM mail.domains WHERE customer_id = $1",
            "INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user)
             SELECT uuidv7(), j.id, $1, m.id, 'zorbax@old.test'
             FROM imports.jobs j, mail.mailboxes m
             WHERE j.customer_id = $1 AND m.customer_id = $1 AND m.local_part = 'zorbax'",
            "INSERT INTO imports.folders (import_mailbox_id, customer_id, name, path, generation)
             SELECT id, $1, 'Zorbax/' || n, ARRAY['Zorbax', n::text], 1
             FROM imports.mailboxes, generate_series(1, 3) n WHERE customer_id = $1",
            "INSERT INTO billing.given_plans (customer_id, plan_id, mailboxes)
             SELECT $1, id, 300 FROM billing.plans LIMIT 1",
            "UPDATE customer.customers SET external_id = 'quillon-1' WHERE id = $1",
            "INSERT INTO imports.microsoft_tenants (customer_id, tenant) VALUES ($1, uuidv7())",
            "INSERT INTO mail.mailbox_absences (mailbox_id, customer_id, subject, body)
             SELECT id, $1, 'Zorbax is away', 'Ask Quillon' FROM mail.mailboxes
             WHERE customer_id = $1 AND local_part = 'zorbax'",
            "INSERT INTO trace.deliveries (day, id, mail_node_id, customer_id, holder_id,
                 direction, sender, recipient, state, changed_at)
             SELECT current_date, uuidv7(), uuidv7(), $1, id, 'sent', 'zorbax@quillon.example',
                 'somebody@example.org', 'delivered', now()
             FROM mail.mailboxes, generate_series(1, 3) WHERE customer_id = $1",
            "INSERT INTO trace.sign_ins (day, mailbox_id, customer_id, way, result, address,
                 app_password, count, first_at, last_at)
             SELECT current_date, id, $1, 'imap', 'ok', '203.0.113.77', 'Phone of Zorbax', 1,
                 now(), now()
             FROM mail.mailboxes WHERE customer_id = $1",
            "INSERT INTO trace.last_sign_ins (mailbox_id, way, customer_id, at)
             SELECT id, 'imap', $1, now() FROM mail.mailboxes WHERE customer_id = $1",
            "INSERT INTO trace.sign_in_countries (mailbox_id, customer_id, country, first_at,
                 last_at, new_at, way)
             SELECT id, $1, 'IN', now(), now(), now(), 'imap' FROM mail.mailboxes
             WHERE customer_id = $1",
            "INSERT INTO trace.wrong_networks (mailbox_id, customer_id, since, last_at, count, way)
             SELECT id, $1, now(), now(), 3, 'imap' FROM mail.mailboxes WHERE customer_id = $1",
            "INSERT INTO trace.refused_addresses (hour, address, customer_id, count, networks, last_at)
             VALUES (date_trunc('hour', now()), '203.0.113.77', $1, 3, 1, now())",
            "INSERT INTO mail.handovers (mailbox_id, shared_id, domain_id, customer_id, folder,
                 old_mail, next_run_at)
             SELECT p.id, s.id, p.domain_id, $1, 'Zorbax Quillon', 'done', 'infinity'
             FROM mail.mailboxes p JOIN mail.mailboxes s ON s.domain_id = p.domain_id
             WHERE p.customer_id = $1 AND p.kind = 'person' AND s.kind = 'shared'",
            "INSERT INTO trace.unknown_recipients (day, domain_id, customer_id, address, count,
                 last_at)
             SELECT current_date, id, $1, 'zorbaxx@quillon.example', 1, now()
             FROM mail.domains WHERE customer_id = $1",
        ] {
            let done = sqlx::query(sql)
                .bind(self.customer)
                .execute(&self.w.root)
                .await
                .unwrap();
            assert!(done.rows_affected() > 0, "{sql}");
        }
    }

    async fn call(&self, token: &str, method: &str, path: &str, body: Value) -> Reply {
        crate::mailboxes::call(&self.w, token, method, path, body).await
    }

    async fn erase(&self, token: &str, name: &str) -> Reply {
        let path = format!("/customers/{}/erase", self.customer);
        let body = json!({"name": name, "reason": REASON});
        self.call(token, "POST", &path, body).await
    }

    /// Every table, except those of the database itself.
    async fn everything(&self) -> Vec<(String, String)> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I.%I', table_schema, table_name) FROM information_schema.tables
             WHERE table_type = 'BASE TABLE'
               AND table_schema NOT IN ('pg_catalog', 'information_schema')",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        let mut all = Vec::new();
        for table in tables {
            let sql = sqlx::AssertSqlSafe(format!("SELECT t::text FROM {table} t"));
            let rows: Vec<String> = sqlx::query_scalar(sql)
                .fetch_all(&self.w.root)
                .await
                .unwrap();
            all.extend(rows.into_iter().map(|row| (table.clone(), row)));
        }
        all
    }

    async fn naming(&self) -> Vec<(String, String)> {
        let mut all = self.everything().await;
        all.retain(|(_, row)| {
            let row = row.to_lowercase();
            // Fewer digits of the phone number would also be found in hashes and times.
            ["quillon", "zorbax", "203.0.113.77", "98 7654", "9876543"]
                .iter()
                .any(|name| row.contains(name))
        });
        all
    }

    async fn close_and_empty(&self) {
        let path = format!("/customers/{}/close", self.customer);
        self.call(&self.platform, "POST", &path, Value::Null)
            .await
            .expect(200);
        // As the workers leave them.
        for sql in [
            "DELETE FROM mail.addresses WHERE customer_id = $1",
            "DELETE FROM mail.domain_dns_records WHERE customer_id = $1",
            "UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now(), password_hash = NULL
             WHERE customer_id = $1",
            "UPDATE mail.mail_forwarders SET status = 'deleted', deleted_at = now(),
                 engine_id = NULL, on_server = false WHERE customer_id = $1",
            "UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false
             WHERE customer_id = $1",
        ] {
            sqlx::query(sql)
                .bind(self.customer)
                .execute(&self.w.root)
                .await
                .unwrap();
        }
    }

    async fn work(&self) {
        // A refused request gives its lock back shortly after its answer, and the work
        // leaves out a customer that is locked. This waits for the lock.
        sqlx::query("SELECT FROM customer.customers FOR NO KEY UPDATE")
            .execute(&self.w.root)
            .await
            .unwrap();
        let mut pieces = 0;
        while erase_customers(&self.db).await.unwrap() {
            pieces += 1;
            assert!(pieces < 50, "does not end");
        }
    }
}

/// The private address of one of its mailboxes.
const OUTSIDE: &str =
    "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, usable_from)
     SELECT id, customer_id, 'private@quillon.example', now()
     FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1";

#[tokio::test]
#[ignore = "needs services"]
async fn a_closed_customer_is_erased_everywhere() {
    let s = Scene::new().await;
    assert!(s.naming().await.len() > 10);
    let entries = "SELECT count(*) FROM audit.audit_logs";
    let count = async || -> i64 {
        sqlx::query_scalar(entries)
            .fetch_one(&s.w.root)
            .await
            .unwrap()
    };
    let path = format!("/customers/{}", s.customer);

    let open = s.erase(&s.platform, "Quillon Traders").await;
    open.expect_error(409, "CONFLICT");
    let close = format!("{path}/close");
    s.call(&s.platform, "POST", &close, Value::Null)
        .await
        .expect(200);
    let mail = s.erase(&s.platform, "Quillon Traders").await;
    assert!(
        mail.expect_error(409, "CONFLICT")
            .body
            .to_string()
            .contains("still has mail")
    );
    // Links and emails for owners of its mailboxes, who have no account.
    for row in [
        "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at)
         SELECT sha256(id::text::bytea), id, customer_id, 'invite', 'private@quillon.example', now()
         FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1",
        "INSERT INTO mail.mailbox_sessions (token_hash, mailbox_id, customer_id, expires_at)
         SELECT sha256(id::text::bytea), id, customer_id, now()
         FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1",
        "INSERT INTO mail.mailbox_recovery_codes (mailbox_id, code_hash, customer_id)
         SELECT id, sha256(id::text::bytea), customer_id
         FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1",
        "INSERT INTO mail.mailbox_phones (mailbox_id, customer_id)
         SELECT id, customer_id FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1",
        "INSERT INTO mail.mailbox_security (mailbox_id, customer_id)
         SELECT id, customer_id FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1",
        "INSERT INTO mail.rules (customer_id, footer) VALUES ($1, 'Quillon Traders')",
        "INSERT INTO mail.rule_senders (id, customer_id, sender, kind)
         VALUES (gen_random_uuid(), $1, 'private@quillon.example', 'blocked')",
        "INSERT INTO mail.rule_names VALUES ($1, 1, 'Quillon', '{private@quillon.example}')",
        "INSERT INTO mail.rule_copies (mailbox_id, to_mailbox_id, customer_id, incoming, outgoing)
         SELECT a.id, b.id, $1, true, true FROM mail.mailboxes a JOIN mail.mailboxes b ON b.id > a.id
         WHERE a.customer_id = $1 AND b.customer_id = $1 LIMIT 1",
        "INSERT INTO identity.outgoing_emails (id, kind, customer_id, status, finished_at)
         VALUES (gen_random_uuid(), 'message', $1, 'done', now())",
        OUTSIDE,
        "UPDATE mail.mailboxes SET invited_to = 'private@quillon.example' WHERE id =
             (SELECT id FROM mail.mailboxes WHERE customer_id = $1 LIMIT 1)",
    ] {
        let done = sqlx::query(row).bind(s.customer).execute(&s.w.root).await;
        assert_eq!(done.unwrap().rows_affected(), 1);
    }
    s.close_and_empty().await;
    s.erase(&s.platform, "Quillon").await.expect(422);
    s.work().await;
    assert!(s.naming().await.len() > 10, "nobody asked for it yet");

    let before = count().await;
    let asked = s.erase(&s.platform, " Quillon Traders ").await.expect(202);
    assert!(asked.data()["erase_requested_at"].is_string());
    assert!(asked.data()["erased_at"].is_null());
    s.erase(&s.platform, "Quillon Traders")
        .await
        .expect_error(409, "CONFLICT");
    s.work().await;

    let left = s.naming().await;
    assert!(left.is_empty(), "{left:#?}");
    // Of these not even the numbers stay.
    let of_customer = s.customer.to_string();
    let mut everything = s.everything().await;
    everything.retain(|(table, row)| {
        (table.starts_with("imports.")
            || table.starts_with("trace.")
            || table.starts_with("mail.rule")
            || [
                "mail.mailbox_links",
                "mail.mailbox_phones",
                "mail.mailbox_recovery",
                "mail.mailbox_recovery_codes",
                "mail.mailbox_security",
                "mail.mailbox_sessions",
                "identity.outgoing_emails",
            ]
            .contains(&table.as_str()))
            && row.contains(&of_customer)
    });
    assert!(everything.is_empty(), "{everything:#?}");
    // What happened, when and by which ID is still there.
    assert_eq!(count().await, before + 2, "asked, and done");
    let reasons = "SELECT count(*) FROM audit.audit_logs WHERE detail->>'reason' = $1";
    let reasons: i64 = sqlx::query_scalar(reasons)
        .bind(REASON)
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    assert_eq!(reasons, 1);
    let kept = "SELECT count(*) FROM audit.audit_logs WHERE action = 'mailbox.created'
                AND detail->>'address' = 'erased' AND actor_user_id IS NOT NULL AND ip IS NULL";
    let kept: i64 = sqlx::query_scalar(kept).fetch_one(&s.w.root).await.unwrap();
    assert_eq!(kept, 2, "both mailboxes");

    let customer = s
        .call(&s.platform, "GET", &path, Value::Null)
        .await
        .expect(200);
    assert!(customer.data()["erased_at"].is_string());
    let name = customer.data()["name"].as_str().unwrap().to_owned();
    assert!(name.starts_with("Erased customer "), "{name}");
    for (method, path, body) in [
        ("POST", format!("{path}/restore"), Value::Null),
        ("PATCH", path.clone(), json!({"name": "Back"})),
        (
            "POST",
            format!("{path}/erase"),
            json!({"name": name, "reason": REASON}),
        ),
    ] {
        let refused = s.call(&s.platform, method, &path, body).await;
        refused.expect_error(409, "CONFLICT");
    }
    s.work().await;
    assert_eq!(count().await, before + 2, "only once");
}

/// The restore of a mail server brings mailboxes back that were deleted since.
#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_whose_mail_came_back_does_not_stop_the_others() {
    let s = Scene::new().await;
    s.close_and_empty().await;
    let asked = s.erase(&s.platform, "Quillon Traders").await;
    asked.expect(202);
    let mailboxes = async |change: &'static str| {
        let sql = format!("UPDATE mail.mailboxes SET {change} WHERE customer_id = $1");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(s.customer)
            .execute(&s.w.root)
            .await
            .unwrap();
    };
    mailboxes("status = 'active', deleted_at = NULL").await;
    let next = s.w.tree().await.customer;
    sqlx::query(
        "UPDATE customer.customers SET status = 'closed', erase_requested_at = now() WHERE id = $1",
    )
    .bind(next)
    .execute(&s.w.root)
    .await
    .unwrap();
    let erased = async |id: Uuid| -> bool {
        sqlx::query_scalar("SELECT erased_at IS NOT NULL FROM customer.customers WHERE id = $1")
            .bind(id)
            .fetch_one(&s.w.root)
            .await
            .unwrap()
    };

    s.work().await;
    assert!(erased(next).await);
    assert!(!erased(s.customer).await, "it has mail");

    mailboxes("status = 'deleted', deleted_at = now()").await;
    s.work().await;
    assert!(erased(s.customer).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn other_customers_and_invoices_are_not_touched() {
    let s = Scene::new().await;
    let other = s.w.customer(None).await;
    let admin = s.w.user(Home::Customer(other), "CUSTOMER_ADMIN").await;
    s.w.sign_in(&admin).await;
    sqlx::query(
        "INSERT INTO billing.profiles (id, customer_id, legal_name, address, state_code)
         VALUES (uuidv7(), $1, 'Quillon Private Limited', 'Kolkata', '19')",
    )
    .bind(s.customer)
    .execute(&s.w.root)
    .await
    .unwrap();
    let all = s.everything().await;
    let of_other = |rows: &[(String, String)]| -> Vec<(String, String)> {
        let ids = [other.to_string(), admin.id.to_string()];
        let rows = rows.iter();
        rows.filter(|(_, row)| ids.iter().any(|id| row.contains(id)))
            .cloned()
            .collect()
    };
    let before = of_other(&all);
    assert!(before.len() > 4);
    s.close_and_empty().await;
    s.erase(&s.platform, "Quillon Traders").await.expect(202);
    s.work().await;
    assert_eq!(of_other(&s.everything().await), before);
    // Without an invoice nothing needs the billing address.
    assert!(s.naming().await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn invoices_and_their_address_stay() {
    let s = Scene::new().await;
    for sql in [
        "INSERT INTO billing.profiles (id, customer_id, legal_name, address, state_code)
         VALUES (uuidv7(), $1, 'Quillon Private Limited', 'Kolkata', '19')",
        "INSERT INTO billing.documents (id, kind, number, issued_on, buyer_customer_id, seller,
             buyer, place_of_supply, net_minor, cgst_minor, sgst_minor, igst_minor, total_minor)
         VALUES (uuidv7(), 'invoice', 'A-1', current_date, $1, '{}',
             '{\"legal_name\": \"Quillon Private Limited\"}', '19', 100, 9, 9, 0, 118)",
    ] {
        let done = sqlx::query(sql).bind(s.customer).execute(&s.w.root).await;
        done.unwrap();
    }
    s.close_and_empty().await;
    s.erase(&s.platform, "Quillon Traders").await.expect(202);
    s.work().await;
    let mut tables: Vec<_> = s
        .naming()
        .await
        .into_iter()
        .map(|(table, _)| table)
        .collect();
    tables.sort();
    let billing = ["documents", "profile_versions", "profiles"];
    assert_eq!(tables, billing.map(|name| format!("billing.{name}")));
}

#[tokio::test]
#[ignore = "needs services"]
async fn data_is_handed_out_without_secrets() {
    let s = Scene::new().await;
    let done = sqlx::query(OUTSIDE).bind(s.customer).execute(&s.w.root);
    assert_eq!(done.await.unwrap().rows_affected(), 1);
    let mut out = Vec::new();
    export_customer(&s.db, s.customer, &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    let all: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(all["customer"][0]["name"], "Quillon Traders");
    assert_eq!(all["users"][0]["display_name"], "zorbax");
    assert_eq!(all["mailboxes"][0]["local_part"], "zorbax");
    let forwarders = all["forwarding_addresses"].as_array().unwrap();
    assert_eq!(forwarders[0]["destinations"][0], "zorbax@elsewhere.test");
    assert_eq!(forwarders[0]["automatic"], false);
    assert_eq!(forwarders.len(), 3, "with postmaster@ and abuse@");
    assert_eq!(forwarders[1]["automatic"], true);
    let records = &all["dns_records_for_mail_programs"];
    assert_eq!(records[0]["found"][0], "mail.zorbax.test");
    for part in [
        "sign_ins",
        "sessions",
        "audit_log",
        "domains",
        "visits_of_support",
        "outside_addresses_of_mailboxes",
    ] {
        assert!(!all[part].as_array().unwrap().is_empty(), "{part}");
    }
    for secret in ["argon2", "password_hash", "secret", "token", "\\\\x"] {
        assert!(!text.contains(secret), "{secret}");
    }
    assert!(s.w.audited("customer.exported", s.customer).await);
    // Nobody else is in it.
    let other = s.w.customer(None).await;
    let mut out = Vec::new();
    export_customer(&s.db, other, &mut out).await.unwrap();
    assert!(
        !String::from_utf8(out)
            .unwrap()
            .to_lowercase()
            .contains("quillon")
    );
    let nobody = export_customer(&s.db, Uuid::now_v7(), &mut Vec::new()).await;
    assert!(matches!(nobody, Err(ExportError::NotFound)));
}
