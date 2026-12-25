//! What a screen shows without a request for each row: figures, names, filters
//! and the search.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    matrix::{Mail, active_domain, mail_in},
    subscriptions::Shop,
    world::{Home, Reply, Tree, World},
};

async fn get(w: &World, token: &str, path: &str) -> Reply {
    w.get(&format!("/api/v1/{path}")).token(token).send().await
}

/// The rows of a list.
async fn rows(w: &World, token: &str, path: &str) -> Vec<Value> {
    let reply = get(w, token, path).await.expect(200);
    reply.data().as_array().unwrap().clone()
}

async fn row(w: &World, token: &str, path: &str, id: Uuid) -> Value {
    let id = id.to_string();
    let rows = rows(w, token, path).await;
    let row = rows.iter().find(|row| row["id"] == id.as_str());
    row.unwrap_or_else(|| panic!("{path}: {rows:?}")).clone()
}

async fn rename(w: &World, table: &'static str, id: Uuid, name: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET name = $2 WHERE id = $1"
    )))
    .bind(id)
    .bind(name)
    .execute(&w.root)
    .await
    .unwrap();
}

async fn name_tenants(w: &World, t: &Tree) {
    rename(w, "reseller.resellers", t.master, "Meridian").await;
    rename(w, "reseller.resellers", t.reseller, "Riverside").await;
    rename(w, "reseller.resellers", t.sibling, "Seaside").await;
    rename(w, "customer.customers", t.customer, "Corner Shop").await;
}

async fn mail(w: &World, customer: Uuid) -> (Uuid, Mail) {
    let node = w.check_node().await;
    let domain = active_domain(w, customer, node).await;
    (domain, mail_in(w, customer, domain).await)
}

/// An alias as `PUT /mailboxes/{id}/aliases` leaves it.
async fn alias(w: &World, mail: Mail, local: &str) {
    sqlx::query(
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, alias)
         SELECT domain_id, customer_id, $2, id, true FROM mail.mailboxes WHERE id = $1",
    )
    .bind(mail.mailbox)
    .bind(local)
    .execute(&w.root)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn rows_name_their_tenants_and_plans() {
    let shop = Shop::new().await;
    let (w, t) = (&shop.w, &shop.t);
    name_tenants(w, t).await;
    let (domain, m) = mail(w, t.customer).await;
    let subscription = shop.subscribed().await;

    let seen = row(w, &shop.master, "resellers", t.reseller).await;
    assert_eq!(seen["parent_name"], "Meridian");
    assert_eq!(seen["customers"], 1);
    assert!(seen["balance_minor"].is_i64());
    let own = row(w, &shop.reseller, "resellers", t.reseller).await;
    assert!(own["parent_name"].is_null() && own["balance_minor"].is_i64());
    let boss = row(w, &shop.boss, "resellers", t.master).await;
    assert!(boss["parent_name"].is_null() && boss["balance_minor"].is_i64());

    // Staff see the reseller, but neither its money nor the plans of customers.
    let staff = w.sign_in(&t.reseller_staff).await;
    let seen = row(w, &staff, "resellers", t.reseller).await;
    assert!(seen["balance_minor"].is_null());
    let seen = row(w, &staff, "customers", t.customer).await;
    assert!(seen["plan_name"].is_null() && seen["subscription_state"].is_null());

    // Everyone knows the plan by the name that their own seller gives it.
    for (token, plan) in [
        (&shop.boss, "Core-S"),
        (&shop.master, "Core-S"),
        (&shop.reseller, "Gold-S"),
    ] {
        let seen = row(w, token, "customers", t.customer).await;
        assert_eq!(seen["reseller_name"], "Riverside");
        assert_eq!(seen["subscription_state"], "active");
        assert_eq!(seen["plan_name"], plan);
        let one = get(w, token, &format!("customers/{}", t.customer)).await;
        assert_eq!(one.expect(200).data()["plan_name"], plan);
        for (path, id) in [
            ("domains", domain),
            ("mailboxes", m.mailbox),
            ("forwarders", m.forwarder),
            ("subscriptions", subscription),
        ] {
            let seen = row(w, token, path, id).await;
            assert_eq!(seen["customer_name"], "Corner Shop", "{path}");
            let one = get(w, token, &format!("{path}/{id}")).await.expect(200);
            assert_eq!(one.data()["customer_name"], "Corner Shop", "{path}");
        }
        assert_eq!(row(w, token, "domains", domain).await["mailboxes"], 1);
    }
    let customer = w.sign_in(&t.customer_admin).await;
    let summary = get(w, &customer, "summary").await.expect(200);
    assert_eq!(summary.data()["subscription"]["plan_name"], "Shop-S");

    let prices = rows(w, &shop.reseller, "prices").await;
    assert!(prices.iter().all(|price| price["buyer_name"].is_null()));
    assert!(prices.iter().any(|p| p["plan_display_name"] == "Shop-S"));
    let own = w
        .post(
            "/api/v1/prices",
            json!({"plan": shop.small, "interval": "month", "customer": t.customer,
                   "base_minor": 5, "extra_mailbox_minor": 1}),
        )
        .token(&shop.reseller)
        .send()
        .await;
    let own = own.expect(201).data().clone();
    assert_eq!(own["buyer_name"], "Corner Shop");
    assert_eq!(own["plan_display_name"], "Gold-S");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_summary_counts_the_scope_of_the_caller() {
    let shop = Shop::new().await;
    let (w, t) = (&shop.w, &shop.t);
    let (_, m) = mail(w, t.customer).await;
    alias(w, m, "info").await;
    shop.subscribed().await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = 1000, checked_at = now()")
        .await;
    let summary = async |token: &str| {
        let reply = get(w, token, "summary").await.expect(200);
        reply.data().clone()
    };

    let boss = summary(&shop.boss).await;
    assert_eq!(boss["kind"], "platform");
    assert_eq!(boss["resellers"]["active"], 3);
    assert_eq!(boss["customers"]["active"], 3);
    assert_eq!(boss["customers"]["new_this_month"], 3);
    assert_eq!(
        boss["payments_this_month"],
        json!({"count": 0, "amount_minor": 0})
    );
    let nodes = &boss["mail_nodes"];
    assert_eq!(
        nodes["up"].as_i64().unwrap() + nodes["down"].as_i64().unwrap(),
        1
    );
    assert!(boss["wallet"].is_null() && boss["usage"].is_null());

    let master = summary(&shop.master).await;
    assert_eq!(master["resellers"]["active"], 2);
    assert_eq!(master["customers"]["active"], 3);
    assert_eq!(master["mailboxes"]["active"], 1);
    assert!(master["mail_nodes"].is_null() && master["payments_this_month"].is_null());

    let reseller = summary(&shop.reseller).await;
    assert_eq!(reseller["kind"], "reseller");
    assert!(reseller["resellers"].is_null());
    assert_eq!(reseller["customers"]["active"], 1);
    // Its only record was never right.
    assert_eq!(reseller["domains"]["active"], 1);
    assert_eq!(reseller["domains"]["problems"], 1);
    // The figure leads to a list of exactly these domains.
    let listed = async |token: &str| rows(w, token, "domains?problems=true").await.len();
    assert_eq!(listed(&shop.reseller).await, 1);
    assert_eq!(listed(&shop.boss).await, 1);
    assert_eq!(reseller["subscriptions"]["active"], 1);
    assert_eq!(reseller["subscriptions"]["renewals_in_7_days"], 0);
    let wallet = get(w, &shop.reseller, &format!("wallets/{}", t.reseller)).await;
    assert_eq!(
        reseller["wallet"]["balance_minor"],
        wallet.expect(200).data()["balance_minor"]
    );
    w.sql("UPDATE mail.domain_dns_records SET state = 'verified'")
        .await;
    w.sql("UPDATE billing.subscriptions SET period_end = billing.today() + 7")
        .await;
    let later = summary(&shop.reseller).await;
    assert_eq!(later["domains"]["problems"], 0);
    assert_eq!(listed(&shop.reseller).await, 0);
    assert_eq!(listed(&shop.boss).await, 0);
    assert_eq!(
        rows(w, &shop.reseller, "domains?problems=false")
            .await
            .len(),
        1
    );
    w.sql("UPDATE mail.domain_dns_records SET failing_since = now() - interval '25 hours'")
        .await;
    assert_eq!(listed(&shop.reseller).await, 1);
    assert_eq!(later["subscriptions"]["renewals_in_7_days"], 1);
    w.sql("UPDATE billing.subscriptions SET cancel_at_period_end = true")
        .await;
    let later = summary(&shop.reseller).await;
    assert_eq!(later["subscriptions"]["renewals_in_7_days"], 0);

    let sibling = summary(&w.sign_in(&t.sibling_admin).await).await;
    assert_eq!(sibling["customers"]["active"], 1);
    assert_eq!(sibling["mailboxes"]["active"], 0);
    assert_eq!(sibling["subscriptions"]["active"], 0);

    let customer = summary(&w.sign_in(&t.customer_admin).await).await;
    assert_eq!(customer["kind"], "customer");
    let usage = &customer["usage"];
    assert_eq!(usage["mailboxes"], 1);
    assert_eq!(usage["mailboxes_included"], 3);
    assert_eq!(usage["storage_used_bytes"], 1000);
    assert_eq!(usage["storage_allotted_bytes"], 1_073_741_824);
    assert!(usage["storage_checked_at"].is_string());
    assert_eq!(usage["aliases"], 1);
    assert_eq!(usage["aliases_included"], 2);
    assert_eq!(usage["forwarders"], 1);
    assert_eq!(usage["forwarders_included"], 2);
    assert_eq!(customer["subscription"]["status"], "active");
    assert!(customer["subscription"]["period_end"].is_string());
    assert_eq!(customer["subscription"]["cancel_at_period_end"], true);
    for block in [
        "resellers",
        "customers",
        "mailboxes",
        "subscriptions",
        "wallet",
    ] {
        assert!(customer[block].is_null(), "{block}");
    }

    // Without a permission there is no figure, and it is no error.
    let nobody = summary(&w.sign_in(&t.customer_staff).await).await;
    assert!(nobody["usage"].is_null() && nobody["subscription"].is_null());
    let staff = summary(&w.sign_in(&t.reseller_staff).await).await;
    assert!(staff["wallet"].is_null() && staff["subscriptions"].is_null());
    assert_eq!(staff["customers"]["active"], 1);
    // Who has left already is not counted as new.
    w.sql("UPDATE customer.customers SET status = 'closed'")
        .await;
    let boss = summary(&shop.boss).await;
    assert_eq!(boss["customers"]["new_this_month"], 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_search_finds_only_what_the_caller_may_see() {
    let w = World::new().await;
    let t = w.tree().await;
    name_tenants(&w, &t).await;
    let other = w.customer(Some(t.sibling)).await;
    rename(&w, "customer.customers", other, "Second Corner").await;
    mail(&w, t.customer).await;
    mail(&w, other).await;
    let names = |hits: &Value, kind: &str, field: &str| -> Vec<String> {
        let hits = hits[kind].as_array().unwrap().iter();
        hits.map(|hit| hit[field].as_str().unwrap().to_owned())
            .collect()
    };
    let find = async |token: &str, text: &str| {
        let reply = get(&w, token, &format!("search?q={text}")).await;
        reply.expect(200).data().clone()
    };

    let master = w.sign_in(&t.master_admin).await;
    let hits = find(&master, "CORNER").await;
    // The one that begins with the text comes first, although it is older.
    assert_eq!(
        names(&hits, "customers", "name"),
        ["Corner Shop", "Second Corner"]
    );
    assert_eq!(
        names(&find(&master, "side").await, "resellers", "name"),
        ["Seaside", "Riverside"]
    );
    // Nobody finds themselves.
    assert!(names(&find(&master, "meridian").await, "resellers", "name").is_empty());
    let hits = find(&master, "anna@").await;
    assert_eq!(hits["mailboxes"].as_array().unwrap().len(), 2);

    let reseller = w.sign_in(&t.reseller_admin).await;
    let hits = find(&reseller, "corner").await;
    assert_eq!(names(&hits, "customers", "name"), ["Corner Shop"]);
    assert!(names(&find(&reseller, "meridian").await, "resellers", "name").is_empty());
    let hits = find(&reseller, "anna").await;
    assert_eq!(names(&hits, "mailboxes", "customer_name"), ["Corner Shop"]);

    // Someone without permissions finds nothing at all.
    let nobody = find(&w.sign_in(&t.customer_staff).await, "anna").await;
    assert!(nobody["mailboxes"].as_array().unwrap().is_empty());

    for _ in 0..6 {
        rename(
            &w,
            "customer.customers",
            w.customer(Some(t.reseller)).await,
            "Many",
        )
        .await;
    }
    let hits = find(&reseller, "many").await;
    assert_eq!(hits["customers"].as_array().unwrap().len(), 5);
    // Signs that mean something to LIKE do not here.
    assert!(
        find(&reseller, "%25%25").await["customers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for text in ["", "a", "%20a%20", &"x".repeat(201)] {
        get(&w, &reseller, &format!("search?q={text}"))
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn wallets_are_listed_and_filtered() {
    let w = World::new().await;
    let t = w.tree().await;
    name_tenants(&w, &t).await;
    crate::subscriptions::fund(&w, t.reseller, 500).await;
    w.sql("UPDATE reseller.reseller_wallets SET credit_limit_minor = 900")
        .await;
    let master = w.sign_in(&t.master_admin).await;
    let owners = async |filter: &str| -> Vec<String> {
        let rows = rows(&w, &master, &format!("wallets{filter}")).await;
        rows.iter()
            .map(|wallet| wallet["reseller_name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(owners("").await, ["Seaside", "Riverside", "Meridian"]);
    assert_eq!(owners("?below_minor=500").await, ["Seaside", "Meridian"]);
    assert_eq!(owners("?below_minor=0").await, [""; 0]);
    assert_eq!(owners("?search=river").await, ["Riverside"]);
    let first = get(&w, &master, "wallets?limit=1").await.expect(200);
    let cursor = first.body["page"]["next_cursor"].as_str().unwrap();
    assert_eq!(
        owners(&format!("?limit=1&cursor={cursor}")).await,
        ["Riverside"]
    );
    let row = &rows(&w, &master, "wallets?search=riverside").await[0];
    assert_eq!(row["balance_minor"], 500);
    assert_eq!(row["credit_limit_minor"], 900);

    let reseller = w.sign_in(&t.reseller_admin).await;
    assert_eq!(rows(&w, &reseller, "wallets").await.len(), 1);
    let customer = w.sign_in(&t.customer_admin).await;
    assert!(rows(&w, &customer, "wallets").await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn aliases_are_listed_across_mailboxes() {
    let w = World::new().await;
    let t = w.tree().await;
    name_tenants(&w, &t).await;
    let (domain, m) = mail(&w, t.customer).await;
    let direct = w.customer(None).await;
    let (_, other) = mail(&w, direct).await;
    for local in ["info", "sales", "help"] {
        alias(&w, m, local).await;
    }
    alias(&w, other, "info").await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    let boss = w.sign_in(&boss).await;
    let master = w.sign_in(&t.master_admin).await;
    let found = async |token: &str, filter: &str| -> Vec<String> {
        let rows = rows(&w, token, &format!("aliases{filter}")).await;
        rows.iter()
            .map(|alias| {
                let address = alias["address"].as_str().unwrap();
                address.split_once('@').unwrap().0.to_owned()
            })
            .collect()
    };
    assert_eq!(found(&boss, "").await, ["info", "help", "sales", "info"]);
    // The platform reads through a different query as soon as it names a tenant.
    for token in [&boss, &master] {
        for filter in [
            format!("customer={}", t.customer),
            format!("reseller={}", t.master),
            format!("domain={domain}"),
        ] {
            assert_eq!(
                found(token, &format!("?{filter}")).await,
                ["help", "sales", "info"]
            );
            let first = get(&w, token, &format!("aliases?limit=2&{filter}")).await;
            let cursor = first.expect(200).body["page"]["next_cursor"].clone();
            let next = format!("?{filter}&limit=2&cursor={}", cursor.as_str().unwrap());
            assert_eq!(found(token, &next).await, ["info"]);
            assert_eq!(
                found(token, &format!("?{filter}&search=HELP@")).await,
                ["help"]
            );
        }
    }
    let row = &rows(&w, &master, "aliases").await[0];
    assert_eq!(row["customer_name"], "Corner Shop");
    assert_eq!(row["mailbox"], m.mailbox.to_string());
    assert!(
        row["mailbox_address"]
            .as_str()
            .unwrap()
            .starts_with("anna@")
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_are_filtered_by_what_a_screen_offers() {
    let shop = Shop::new().await;
    let (w, t) = (&shop.w, &shop.t);

    // Each one searches plans by the name that it sees.
    let plans = async |token: &str, text: &str| {
        let rows = rows(w, token, &format!("plans?search={text}")).await;
        rows.iter()
            .map(|plan| plan["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(plans(&shop.boss, "core-s").await, ["Core-S"]);
    assert_eq!(plans(&shop.reseller, "gold-s").await, ["Gold-S"]);
    assert!(plans(&shop.reseller, "core").await.is_empty());
    let customer = w.sign_in(&t.customer_admin).await;
    assert_eq!(plans(&customer, "SHOP").await.len(), 2);
    assert!(plans(&customer, "gold").await.is_empty());

    let count = async |token: &str, path: &str| rows(w, token, path).await.len();
    assert_eq!(count(&shop.master, "users?role=RESELLER_STAFF").await, 1);
    let staff = &t.reseller_staff.email[..20];
    assert_eq!(count(&shop.boss, "users?search=TEST%20USER").await, 9);
    let search = format!("users?search={}", staff.to_uppercase());
    assert_eq!(count(&shop.boss, &search).await, 1);
    assert_eq!(count(&shop.master, &search).await, 1);
    let reseller = format!("users?reseller={}&role=RESELLER_ADMIN", t.reseller);
    assert_eq!(count(&shop.master, &reseller).await, 1);

    let day = "2027-01-05";
    sqlx::query(
        r#"INSERT INTO billing.documents (id, kind, number, issued_on, buyer_reseller_id, seller,
               buyer, place_of_supply, net_minor, cgst_minor, sgst_minor, igst_minor, total_minor)
           SELECT uuidv7(), 'invoice', 'F/' || row_number() OVER (), d, $1, p, p, '27',
                  1, 0, 0, 0, 1
           FROM unnest(ARRAY['2027-01-04', '2027-01-05', '2027-01-06']::date[]) d,
                (SELECT '{"legal_name": "N", "address": "A", "state_code": "27"}'::jsonb) x (p)"#,
    )
    .bind(t.master)
    .execute(&w.root)
    .await
    .unwrap();
    for (filter, expected) in [
        (format!("from={day}"), 2),
        (format!("to={day}"), 2),
        (format!("from={day}&to={day}"), 1),
        (format!("reseller={}", t.master), 3),
        (format!("reseller={}", t.reseller), 0),
        (format!("customer={}", t.customer), 0),
        (format!("from={day}&kind=credit_note"), 0),
    ] {
        for token in [&shop.boss, &shop.master] {
            let path = format!("invoices?{filter}");
            assert_eq!(count(token, &path).await, expected, "{path}");
        }
    }
    get(w, &shop.boss, "invoices?from=yesterday")
        .await
        .expect_error(422, "VALIDATION_FAILED");

    sqlx::query(
        "INSERT INTO billing.payments (id, provider, provider_payment_id, amount_minor, currency,
             outcome, created_at)
         VALUES (uuidv7(), 'razorpay', 'p1', 5, 'INR', 'unmatched', '2026-01-01T00:00:00Z'),
                (uuidv7(), 'razorpay', 'p2', 5, 'INR', 'unmatched', '2026-02-01T00:00:00Z')",
    )
    .execute(&w.root)
    .await
    .unwrap();
    for (filter, expected) in [
        ("", 2),
        ("?from=2026-02-01T00:00:00Z", 1),
        ("?to=2026-02-01T00:00:00Z", 1),
        ("?outcome=applied", 0),
    ] {
        assert_eq!(
            count(&shop.boss, &format!("payments{filter}")).await,
            expected
        );
    }

    // The log of one tenant, without those above and below it.
    w.post(
        &format!("/api/v1/customers/{}/suspend", t.customer),
        json!({"reason": "admin"}),
    )
    .token(&shop.master)
    .send()
    .await
    .expect(200);
    for token in [&shop.boss, &shop.master] {
        let of = async |filter: &str| {
            let path = format!("audit-logs?customer={}{filter}", t.customer);
            rows(w, token, &path).await
        };
        let entries = of("&action=customer.suspended").await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["actor_name"], "Test User");
        assert_eq!(
            of("&category=admin&action=customer.suspended").await.len(),
            1
        );
        assert!(
            of("&category=security&action=customer.suspended")
                .await
                .is_empty()
        );
        let above = format!(
            "audit-logs?reseller={}&action=customer.suspended",
            t.reseller
        );
        assert!(rows(w, token, &above).await.is_empty());
        let both = format!("audit-logs?reseller={}&customer={}", t.reseller, t.customer);
        get(w, token, &both)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    // The customer reads that it happened, but not who above did it.
    w.sql(
        "UPDATE customer.customers SET status = 'active', status_rank = NULL,
               suspension_reason = NULL",
    )
    .await;
    let customer = w.sign_in(&t.customer_admin).await;
    let entries = rows(w, &customer, "audit-logs?action=customer.suspended").await;
    assert_eq!(entries.len(), 1);
    assert!(entries[0]["actor_name"].is_null() && entries[0]["actor_email"].is_null());
}

#[tokio::test]
#[ignore = "needs services"]
async fn screens_learn_what_the_caller_may_grant() {
    let w = World::new().await;
    let t = w.tree().await;
    let admin = w.sign_in(&t.reseller_admin).await;
    let permissions = async |token: &str, user: Uuid| {
        let reply = get(&w, token, &format!("users/{user}/permissions")).await;
        reply.expect(200).data().clone()
    };
    let all = permissions(&admin, t.reseller_staff.id).await;
    assert_eq!(all["granted"], json!([]));
    let grantable = all["grantable"].clone();
    assert!(
        grantable
            .as_array()
            .unwrap()
            .contains(&json!("billing:manage"))
    );
    assert!(
        !grantable
            .as_array()
            .unwrap()
            .contains(&json!("resellers:manage"))
    );
    // The answer is what the change accepts.
    let set = async |token: &str, user: Uuid, permissions: &Value| {
        w.call("PUT", &format!("/api/v1/users/{user}/permissions"))
            .token(token)
            .json(json!({"permissions": permissions}))
            .send()
            .await
    };
    set(&admin, t.reseller_staff.id, &grantable)
        .await
        .expect(200);
    let after = permissions(&admin, t.reseller_staff.id).await;
    assert_eq!(
        after["granted"].as_array().unwrap().len(),
        grantable.as_array().unwrap().len()
    );

    // Staff who may manage users give customers' staff only what they have.
    set(
        &admin,
        t.reseller_staff.id,
        &json!(["users:manage", "billing:read"]),
    )
    .await
    .expect(200);
    let staff = w.sign_in(&t.reseller_staff).await;
    let few = permissions(&staff, t.customer_staff.id).await;
    assert_eq!(few["grantable"], json!(["mailboxes:read", "billing:read"]));
    // Nobody can give an administrator or themselves more.
    for user in [t.reseller_admin.id, t.reseller_staff.id] {
        assert_eq!(permissions(&staff, user).await["grantable"], json!([]));
    }

    let roles = async |token: &str, filter: &str| -> Vec<String> {
        let rows = rows(&w, token, &format!("roles{filter}")).await;
        rows.iter()
            .map(|role| role["role"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        roles(&admin, "").await,
        ["RESELLER_ADMIN", "RESELLER_STAFF"]
    );
    assert!(roles(&staff, "").await.is_empty());
    let of_customer = format!("?customer={}", t.customer);
    for token in [&admin, &staff] {
        assert_eq!(
            roles(token, &of_customer).await,
            ["CUSTOMER_ADMIN", "CUSTOMER_STAFF"]
        );
    }
    let rows = rows(&w, &staff, &format!("roles{of_customer}")).await;
    assert_eq!(
        rows[1]["permissions"],
        json!(["mailboxes:read", "billing:read"])
    );
    let nobody = w.sign_in(&t.customer_staff).await;
    get(&w, &nobody, "roles")
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_says_what_a_mail_program_needs() {
    let shop = Shop::new().await;
    let (w, t) = (&shop.w, &shop.t);
    let (_, m) = mail(w, t.customer).await;
    let path = format!("mailboxes/{}/connection", m.mailbox);
    let seen = async |token: &str| get(w, token, &path).await.expect(200).data().clone();
    let plain = seen(&shop.reseller).await;
    let ports: Vec<_> = plain["servers"].as_array().unwrap().iter().collect();
    assert_eq!(
        ports,
        [
            &json!({"protocol": "imap", "host": "mail.test", "port": 993, "encryption": "tls"}),
            &json!({"protocol": "pop3", "host": "mail.test", "port": 995, "encryption": "tls"}),
            &json!({"protocol": "smtp", "host": "mail.test", "port": 465, "encryption": "tls"}),
            &json!({"protocol": "smtp", "host": "mail.test", "port": 587, "encryption": "starttls"}),
        ]
    );
    let mailbox = get(w, &shop.reseller, &format!("mailboxes/{}", m.mailbox)).await;
    assert_eq!(plain["username"], mailbox.expect(200).data()["address"]);
    // Everybody sees the webmail under the brand of the customer.
    w.call("PUT", &format!("/api/v1/brands/{}", t.reseller))
        .token(&shop.reseller)
        .json(json!({"name": "Acme Hosting", "color": "#123456", "subdomain": "acme"}))
        .send()
        .await
        .expect(200);
    let own = w.sign_in(&t.customer_admin).await;
    let brand = get(w, &own, "me/brand").await.expect(200).data().clone();
    assert_ne!(brand["webmail_url"], plain["webmail_url"]);
    for token in [&own, &shop.reseller, &shop.boss] {
        assert_eq!(seen(token).await["webmail_url"], brand["webmail_url"]);
    }
}
