use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    matrix::active_domain,
    world::{Call, Home, PASSWORD, Reply, User, World, link_token, random_ip},
};

async fn get(w: &World, token: &str, path: &str) -> Reply {
    let path = format!("/api/v1/{path}");
    w.get(&path).token(token).send().await
}

async fn post(w: &World, token: &str, path: &str, body: Value) -> Reply {
    let path = format!("/api/v1/{path}");
    w.post(&path, body).token(token).send().await
}

async fn patch(w: &World, token: &str, path: &str, body: Value) -> Reply {
    let path = format!("/api/v1/{path}");
    w.call("PATCH", &path).json(body).token(token).send().await
}

async fn suspend(w: &World, token: &str, tenant: &str, reason: &str) -> Reply {
    let path = format!("{tenant}/suspend");
    post(w, token, &path, json!({"reason": reason})).await
}

async fn restore(w: &World, token: &str, tenant: &str) -> Reply {
    post(w, token, &format!("{tenant}/restore"), json!({})).await
}

async fn close(w: &World, token: &str, tenant: &str) -> Reply {
    post(w, token, &format!("{tenant}/close"), json!({})).await
}

async fn move_to(w: &World, token: &str, customer: Uuid, reseller: Option<Uuid>) -> Reply {
    let path = format!("customers/{customer}/move");
    post(w, token, &path, json!({"reseller": reseller})).await
}

async fn allow(w: &World, admin: &str, user: &User, permissions: &[&str]) {
    w.call("PUT", &format!("/api/v1/users/{}/permissions", user.id))
        .json(json!({"permissions": permissions}))
        .token(admin)
        .send()
        .await
        .expect(200);
}

async fn platform(w: &World) -> String {
    w.sign_in(&w.user(Home::Platform, "SUPER_ADMIN").await)
        .await
}

fn id_of(reply: &Reply) -> Uuid {
    reply.data()["id"].as_str().unwrap().parse().unwrap()
}

/// Everything the caller can read in the audit log about one thing, newest first.
async fn history(w: &World, token: &str, resource: Uuid) -> Vec<Value> {
    let path = format!("audit-logs?limit=200&resource={resource}");
    let reply = get(w, token, &path).await.expect(200);
    reply.data().as_array().unwrap().clone()
}

fn actions(entries: &[Value]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry["action"].as_str().unwrap())
        .collect()
}

/// IDs in a list, which fits on one page in these tests.
async fn listed(w: &World, token: &str, path: &str) -> Vec<String> {
    let reply = get(w, token, path).await.expect(200);
    assert!(reply.body["page"]["next_cursor"].is_null());
    reply
        .data()
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn owner(w: &World, customer: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT reseller_id FROM customer.customers WHERE id = $1")
        .bind(customer)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// Number of tenants, to see that a refused request created none.
async fn tenants(w: &World) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM reseller.resellers)
              + (SELECT count(*) FROM customer.customers)",
    )
    .fetch_one(&w.root)
    .await
    .unwrap()
}

// Create and edit -------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn new_tenants_belong_to_the_caller_unless_another_parent_is_named() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;

    let created = post(&w, &reseller, "customers", json!({"name": "C"}))
        .await
        .expect(201);
    assert_eq!(created.data()["reseller"], json!(tree.reseller));
    assert_eq!(created.data()["status"], "active");
    let created = post(&w, &master, "customers", json!({"name": "C"}))
        .await
        .expect(201);
    assert_eq!(created.data()["reseller"], json!(tree.master));
    let body = json!({"name": "C", "reseller": tree.sibling});
    let created = post(&w, &master, "customers", body).await.expect(201);
    assert_eq!(created.data()["reseller"], json!(tree.sibling));
    let created = post(&w, &platform, "customers", json!({"name": "C"}))
        .await
        .expect(201);
    assert!(created.data()["reseller"].is_null());

    let body = json!({"name": "R", "kind": "reseller", "parent": tree.master});
    let created = post(&w, &platform, "resellers", body).await.expect(201);
    assert_eq!(created.data()["parent"], json!(tree.master));
    let body = json!({"name": "R", "kind": "reseller"});
    let created = post(&w, &platform, "resellers", body).await.expect(201);
    assert!(created.data()["parent"].is_null());
    let body = json!({"name": "M", "kind": "master"});
    let created = post(&w, &platform, "resellers", body).await.expect(201);
    assert_eq!(created.data()["kind"], "master");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_master_creates_resellers_below_itself() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    allow(&w, &master, &staff, &["resellers:manage"]).await;
    let staff = w.sign_in(&staff).await;
    for (token, body) in [
        (&master, json!({"name": "R", "kind": "reseller"})),
        (
            &master,
            json!({"name": "R", "kind": "reseller", "parent": tree.master}),
        ),
        (&staff, json!({"name": "R", "kind": "reseller"})),
    ] {
        let created = post(&w, token, "resellers", body).await.expect(201);
        let id = id_of(&created);
        assert_eq!(created.data()["kind"], "reseller");
        let parent: Option<Uuid> =
            sqlx::query_scalar("SELECT parent_id FROM reseller.resellers WHERE id = $1")
                .bind(id)
                .fetch_one(&w.root)
                .await
                .unwrap();
        assert_eq!(parent, Some(tree.master));
        get(&w, &master, &format!("resellers/{id}"))
            .await
            .expect(200);
        assert!(w.audited("reseller.created", id).await);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_the_platform_creates_masters_and_only_masters_have_resellers() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let before = tenants(&w).await;
    let new =
        |kind: &str, parent: Option<Uuid>| json!({"name": "R", "kind": kind, "parent": parent});

    for body in [new("master", None), new("master", Some(tree.master))] {
        post(&w, &master, "resellers", body)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    for kind in ["master", "reseller"] {
        post(&w, &reseller, "resellers", new(kind, None))
            .await
            .expect_error(403, "FORBIDDEN");
    }
    for (token, body) in [
        (&platform, new("reseller", Some(tree.reseller))),
        (&master, new("reseller", Some(tree.reseller))),
        (&platform, new("master", Some(tree.master))),
    ] {
        let refused = post(&w, token, "resellers", body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
        assert!(refused.body["error"]["fields"]["parent"].is_string());
    }
    assert_eq!(tenants(&w).await, before);
}

#[tokio::test]
#[ignore = "needs services"]
async fn names_and_contacts_are_checked() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let before = tenants(&w).await;
    let bad = [
        ("name", " ".to_owned()),
        ("name", "a\nb".to_owned()),
        ("name", "ä".repeat(201)),
        ("contact_email", "nonsense".to_owned()),
        ("contact_email", "a@b.test\r\nBcc: c@d.test".to_owned()),
        ("contact_phone", "call me".to_owned()),
        ("contact_phone", "123".to_owned()),
        ("contact_phone", "1".repeat(31)),
    ];
    for (list, existing) in [("resellers", tree.reseller), ("customers", tree.customer)] {
        let one = format!("{list}/{existing}");
        for (field, value) in &bad {
            let mut body = json!({"name": "N", "kind": "reseller"});
            body[field] = json!(value);
            for refused in [
                post(&w, &platform, list, body).await,
                patch(&w, &platform, &one, json!({*field: value})).await,
            ] {
                let refused = refused.expect_error(422, "VALIDATION_FAILED");
                assert!(
                    refused.body["error"]["fields"][field].is_string(),
                    "{}",
                    refused.body
                );
            }
        }
        post(&w, &platform, list, json!({"kind": "reseller"}))
            .await
            .expect_error(422, "VALIDATION_FAILED");
        let body = json!({"name": format!(" {} ", "ä".repeat(200)), "kind": "reseller",
            "contact_email": "", "contact_phone": " "});
        let created = post(&w, &platform, list, body).await.expect(201);
        assert_eq!(created.data()["name"], "ä".repeat(200));
        assert!(created.data()["contact_email"].is_null());
        assert!(created.data()["contact_phone"].is_null());
        assert_eq!(history(&w, &platform, existing).await, Vec::<Value>::new());
    }
    assert_eq!(tenants(&w).await, before + 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_edit_changes_only_the_named_fields_and_is_audited() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let actor = get(&w, &platform, "me").await.expect(200).data()["id"].clone();
    for (list, kind) in [("resellers", "reseller"), ("customers", "customer")] {
        let body = json!({"name": " Acme ", "kind": "reseller", "parent": tree.master,
            "reseller": tree.master, "contact_email": "Info@Acme.test",
            "contact_phone": "+91 (22) 1234-5678"});
        let created = post(&w, &platform, list, body).await.expect(201);
        let id = id_of(&created);
        let path = format!("{list}/{id}");
        let fields = |reply: &Reply| {
            let data = reply.data();
            json!([data["name"], data["contact_email"], data["contact_phone"]])
        };
        let full = json!(["Acme", "info@acme.test", "+91 (22) 1234-5678"]);
        assert_eq!(fields(&created), full);

        for (change, expected) in [
            (
                json!({"name": "Beta"}),
                json!(["Beta", "info@acme.test", "+91 (22) 1234-5678"]),
            ),
            (
                json!({"contact_email": ""}),
                json!(["Beta", null, "+91 (22) 1234-5678"]),
            ),
            (json!({"contact_phone": " "}), json!(["Beta", null, null])),
        ] {
            let changed = patch(&w, &platform, &path, change).await.expect(200);
            assert_eq!(fields(&changed), expected);
            let read = get(&w, &platform, &path).await.expect(200);
            assert_eq!(fields(&read), expected);
        }

        let entries = history(&w, &platform, id).await;
        let changed = format!("{kind}.changed");
        assert_eq!(
            actions(&entries),
            [
                &changed,
                &changed,
                &changed,
                format!("{kind}.created").as_str()
            ]
        );
        for entry in &entries {
            assert_eq!(entry["actor_user_id"], actor);
            assert_eq!(entry["resource_type"], kind);
            assert_eq!(entry[format!("{kind}_id")], json!(id));
        }
        assert_eq!(entries[3]["detail"]["name"], "Acme");
        let detail = &entries[2]["detail"];
        assert_eq!(detail["from"]["name"], "Acme");
        assert_eq!(detail["to"]["name"], "Beta");
        let detail = &entries[1]["detail"];
        assert_eq!(detail["from"]["contact_email"], "info@acme.test");
        assert!(detail["to"]["contact_email"].is_null());
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_new_below_a_reseller_that_does_not_work() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let (stopped, closed) = (
        w.reseller(Some(tree.master)).await,
        w.reseller(Some(tree.master)).await,
    );
    let (stopped_master, closed_master) = (w.reseller(None).await, w.reseller(None).await);
    let active_below = w.reseller(Some(stopped_master)).await;
    for id in [stopped, stopped_master] {
        suspend(&w, &platform, &format!("resellers/{id}"), "admin")
            .await
            .expect(200);
    }
    for id in [closed, closed_master] {
        close(&w, &platform, &format!("resellers/{id}"))
            .await
            .expect(200);
    }
    let before = tenants(&w).await;
    for reseller in [stopped, closed, stopped_master, closed_master, active_below] {
        let body = json!({"name": "C", "reseller": reseller});
        post(&w, &platform, "customers", body)
            .await
            .expect_error(409, "CONFLICT");
        move_to(&w, &platform, tree.customer, Some(reseller))
            .await
            .expect_error(409, "CONFLICT");
    }
    for parent in [stopped_master, closed_master] {
        let body = json!({"name": "R", "kind": "reseller", "parent": parent});
        post(&w, &platform, "resellers", body)
            .await
            .expect_error(409, "CONFLICT");
    }
    assert_eq!(tenants(&w).await, before);
    assert_eq!(owner(&w, tree.customer).await, Some(tree.reseller));
    assert!(history(&w, &platform, tree.customer).await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_search_for_text_the_database_cannot_hold_is_refused() {
    let w = World::new().await;
    let platform = platform(&w).await;
    for list in ["resellers", "customers"] {
        let reply = get(&w, &platform, &format!("{list}?search=%00")).await;
        assert!(reply.status.is_client_error(), "{list}: {}", reply.status);
    }
}

// Status ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_changes_their_own_tenant() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    let all = ["resellers:manage", "customers:manage"];
    allow(&w, &master, &staff, &all).await;
    let staff = w.sign_in(&staff).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    for (token, own) in [
        (&master, format!("resellers/{}", tree.master)),
        (&staff, format!("resellers/{}", tree.master)),
        (&reseller, format!("resellers/{}", tree.reseller)),
        (&customer, format!("customers/{}", tree.customer)),
    ] {
        for refused in [
            suspend(&w, token, &own, "admin").await,
            restore(&w, token, &own).await,
            close(&w, token, &own).await,
            patch(&w, token, &own, json!({"name": "New"})).await,
        ] {
            refused.expect_error(403, "FORBIDDEN");
        }
    }
    let changed: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM reseller.resellers WHERE status <> 'active' OR name <> 'R')
              + (SELECT count(*) FROM customer.customers WHERE status <> 'active' OR name <> 'C')",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(changed, 0);
}

/// `ladder`: tokens from the lowest rank to the highest.
async fn check_ranks(w: &World, tenant: &str, ladder: &[&String]) {
    let status = async || {
        let reply = get(w, ladder[0], tenant).await.expect(200);
        let data = reply.data();
        json!([data["status"], data["suspension_reason"]])
    };
    for (rank, setter) in ladder.iter().enumerate() {
        for closing in [false, true] {
            let expected = if closing {
                close(w, setter, tenant).await.expect(200);
                json!(["closed", null])
            } else {
                suspend(w, setter, tenant, "abuse").await.expect(200);
                json!(["suspended", "abuse"])
            };
            for lower in &ladder[..rank] {
                restore(w, lower, tenant)
                    .await
                    .expect_error(403, "FORBIDDEN");
                close(w, lower, tenant).await.expect_error(403, "FORBIDDEN");
                let again = suspend(w, lower, tenant, "admin").await;
                if closing {
                    again.expect_error(409, "CONFLICT");
                } else {
                    again.expect_error(403, "FORBIDDEN");
                }
                assert_eq!(status().await, expected);
            }
            // The same rank can lift it, and every higher one.
            for higher in &ladder[rank..] {
                restore(w, higher, tenant).await.expect(200);
                assert_eq!(status().await, json!(["active", null]));
                if closing {
                    close(w, setter, tenant).await.expect(200);
                } else {
                    suspend(w, setter, tenant, "abuse").await.expect(200);
                }
            }
            restore(w, setter, tenant).await.expect(200);
        }
    }
    // Someone higher takes over a suspension and a closure from below.
    for pair in ladder.windows(2) {
        let [lower, higher] = pair else { panic!() };
        suspend(w, lower, tenant, "billing").await.expect(200);
        suspend(w, higher, tenant, "abuse").await.expect(200);
        assert_eq!(status().await, json!(["suspended", "abuse"]));
        restore(w, lower, tenant)
            .await
            .expect_error(403, "FORBIDDEN");
        restore(w, higher, tenant).await.expect(200);
        close(w, lower, tenant).await.expect(200);
        close(w, higher, tenant).await.expect(200);
        restore(w, lower, tenant)
            .await
            .expect_error(403, "FORBIDDEN");
        restore(w, higher, tenant).await.expect(200);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customers_status_is_not_undone_from_below() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let master = w.sign_in(&tree.master_admin).await;
    let master_staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    for staff in [&tree.reseller_staff, &master_staff] {
        allow(&w, &master, staff, &["customers:manage"]).await;
    }
    let ladder = [
        &w.sign_in(&tree.reseller_staff).await,
        &w.sign_in(&tree.reseller_admin).await,
        &w.sign_in(&master_staff).await,
        &master,
        &platform,
    ];
    check_ranks(&w, &format!("customers/{}", tree.customer), &ladder).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_resellers_status_is_not_undone_from_below() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let master = w.sign_in(&tree.master_admin).await;
    let staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    allow(&w, &master, &staff, &["resellers:manage"]).await;
    let ladder = [&w.sign_in(&staff).await, &master, &platform];
    let empty = w.reseller(Some(tree.master)).await;
    check_ranks(&w, &format!("resellers/{empty}"), &ladder).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_suspension_stops_everyone_below_and_a_restore_brings_them_back() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let mut sessions = Vec::new();
    for user in tree.users() {
        sessions.push((user, w.sign_in_reply(user).await));
    }
    let below_customer = [tree.customer_admin.id, tree.customer_staff.id];
    let below_reseller = [
        tree.reseller_admin.id,
        tree.reseller_staff.id,
        tree.customer_admin.id,
        tree.customer_staff.id,
    ];
    let everyone: Vec<Uuid> = tree.users().iter().map(|user| user.id).collect();
    for (tenant, below) in [
        (format!("customers/{}", tree.customer), &below_customer[..]),
        (format!("resellers/{}", tree.reseller), &below_reseller[..]),
        (format!("resellers/{}", tree.master), &everyone[..]),
    ] {
        suspend(&w, &platform, &tenant, "billing").await.expect(200);
        for (user, session) in &sessions {
            let stopped = below.contains(&user.id);
            get(&w, &session.token(), "me")
                .await
                .expect(if stopped { 401 } else { 200 });
            if stopped {
                w.refresh(&session.cookie().unwrap()).await.expect(401);
                // From another address, because sign-ins are limited per address.
                w.post(
                    "/api/v1/auth/login",
                    json!({"email": user.email, "password": PASSWORD}),
                )
                .from(random_ip())
                .send()
                .await
                .expect_error(401, "INVALID_CREDENTIALS");
            }
        }
        restore(&w, &platform, &tenant).await.expect(200);
        for (user, session) in &sessions {
            get(&w, &session.token(), "me").await.expect(200);
            if below.contains(&user.id) {
                w.login(&user.email, PASSWORD).await.expect(200);
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_reason_of_a_suspension_is_shown_until_it_ends() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let empty = w.reseller(Some(tree.master)).await;
    for (kind, id) in [("reseller", empty), ("customer", tree.customer)] {
        let path = format!("{kind}s/{id}");
        for body in [json!({}), json!({"reason": null}), json!({"reason": "x"})] {
            post(&w, &platform, &format!("{path}/suspend"), body)
                .await
                .expect_error(422, "VALIDATION_FAILED");
        }
        let shown = async || {
            let one = get(&w, &platform, &path).await.expect(200);
            let list = get(&w, &platform, &format!("{kind}s")).await.expect(200);
            let listed = list.data().as_array().unwrap();
            let listed = listed.iter().find(|t| t["id"] == json!(id)).unwrap();
            assert_eq!(listed, one.data());
            json!([one.data()["status"], one.data()["suspension_reason"]])
        };
        assert_eq!(shown().await, json!(["active", null]));
        for reason in ["billing", "admin", "abuse"] {
            suspend(&w, &platform, &path, reason).await.expect(200);
            assert_eq!(shown().await, json!(["suspended", reason]));
        }
        restore(&w, &platform, &path).await.expect(200);
        assert_eq!(shown().await, json!(["active", null]));
        suspend(&w, &platform, &path, "abuse").await.expect(200);
        close(&w, &platform, &path).await.expect(200);
        assert_eq!(shown().await, json!(["closed", null]));
        // A closed tenant stays closed until someone restores it.
        suspend(&w, &platform, &path, "abuse")
            .await
            .expect_error(409, "CONFLICT");
        assert_eq!(shown().await, json!(["closed", null]));

        let entries = history(&w, &platform, id).await;
        let suspended = format!("{kind}.suspended");
        assert_eq!(
            actions(&entries),
            [
                format!("{kind}.closed").as_str(),
                &suspended,
                format!("{kind}.restored").as_str(),
                &suspended,
                &suspended,
                &suspended,
            ]
        );
        assert_eq!(entries[1]["detail"]["reason"], "abuse");
        assert_eq!(entries[5]["detail"]["reason"], "billing");
    }
}

/// Otherwise a program that stops a company for an unpaid bill and lets it go
/// again would free whoever was blocked for abuse in between.
#[tokio::test]
#[ignore = "needs services"]
async fn another_reason_does_not_replace_abuse_and_a_key_does_not_end_it() {
    let w = World::new().await;
    let tree = w.tree().await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    let platform = w.sign_in(&boss).await;
    let all = [
        "customers:manage",
        "resellers:manage",
        "domains:manage",
        "mailboxes:manage",
    ];
    let key = w.api_key(boss.id, &all).await;
    let node = w.check_node().await;
    let domain = active_domain(&w, tree.customer, node).await;
    let name: String = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
        .bind(domain)
        .fetch_one(&w.root)
        .await
        .unwrap();
    let body = json!({"address": format!("anna@{name}"), "password": PASSWORD});
    let made = post(&w, &platform, "mailboxes", body).await.expect(202);
    let mailbox = made.data()["id"].as_str().unwrap().to_owned();
    let empty = w.reseller(Some(tree.master)).await;
    for path in [
        format!("mailboxes/{mailbox}"),
        format!("domains/{domain}"),
        format!("customers/{}", tree.customer),
        format!("resellers/{empty}"),
    ] {
        suspend(&w, &platform, &path, "abuse").await.expect(200);
        for credential in [&platform, &key] {
            for reason in ["billing", "admin"] {
                suspend(&w, credential, &path, reason)
                    .await
                    .expect_error(409, "CONFLICT");
            }
            suspend(&w, credential, &path, "abuse").await.expect(200);
        }
        restore(&w, &key, &path)
            .await
            .expect_error(403, "FORBIDDEN");
        let shown = get(&w, &platform, &path).await.expect(200);
        assert_eq!(shown.data()["suspension_reason"], "abuse", "{path}");
        // Someone who is signed in ends it. What a key suspended, a key can let go.
        restore(&w, &platform, &path).await.expect(200);
        suspend(&w, &key, &path, "billing").await.expect(200);
        restore(&w, &key, &path).await.expect(200);
    }
    // Closing in between hides the reason, but does not end it.
    let path = format!("customers/{}", tree.customer);
    suspend(&w, &platform, &path, "abuse").await.expect(200);
    close(&w, &platform, &path).await.expect(200);
    restore(&w, &key, &path)
        .await
        .expect_error(403, "FORBIDDEN");
    restore(&w, &platform, &path).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_closes_only_without_open_tenants_and_reopens_from_the_top() {
    let w = World::new().await;
    let platform = platform(&w).await;
    let master_id = w.reseller(None).await;
    let reseller_id = w.reseller(Some(master_id)).await;
    let customer_id = w.customer(Some(reseller_id)).await;
    let user = w.user(Home::Customer(customer_id), "CUSTOMER_ADMIN").await;
    let session = w.sign_in(&user).await;
    let master = format!("resellers/{master_id}");
    let reseller = format!("resellers/{reseller_id}");
    let customer = format!("customers/{customer_id}");

    for (parent, child) in [(&reseller, &customer), (&master, &reseller)] {
        close(&w, &platform, parent)
            .await
            .expect_error(409, "CONFLICT");
        suspend(&w, &platform, child, "billing").await.expect(200);
        close(&w, &platform, parent)
            .await
            .expect_error(409, "CONFLICT");
        let unchanged = get(&w, &platform, parent).await.expect(200);
        assert_eq!(unchanged.data()["status"], "active");
        close(&w, &platform, child).await.expect(200);
    }
    // A customer directly under the master counts as well.
    let direct = w.customer(Some(master_id)).await;
    close(&w, &platform, &master)
        .await
        .expect_error(409, "CONFLICT");
    close(&w, &platform, &format!("customers/{direct}"))
        .await
        .expect(200);
    close(&w, &platform, &master).await.expect(200);

    get(&w, &session, "me").await.expect(401);
    for child in [&customer, &reseller] {
        restore(&w, &platform, child)
            .await
            .expect_error(409, "CONFLICT");
        let unchanged = get(&w, &platform, child).await.expect(200);
        assert_eq!(unchanged.data()["status"], "closed");
    }
    for tenant in [&master, &reseller, &customer] {
        get(&w, &session, "me").await.expect(401);
        restore(&w, &platform, tenant).await.expect(200);
    }
    // Nothing was deleted.
    get(&w, &session, "me").await.expect(200);
}

// Moving ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_moved_customer_belongs_to_the_new_reseller_only() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let old_admin = w.sign_in(&tree.reseller_admin).await;
    let all = ["customers:manage", "users:manage", "audit:read"];
    allow(&w, &old_admin, &tree.reseller_staff, &all).await;
    let old_staff = w.sign_in(&tree.reseller_staff).await;
    let new_admin = w.sign_in(&tree.sibling_admin).await;
    let customer_user = w.sign_in(&tree.customer_admin).await;
    let path = format!("customers/{}", tree.customer);

    // History made by the people of the old reseller, from their own address.
    let office = random_ip();
    let rename = |token: &str, path: &str, body: Value, request: &str| {
        w.call("PATCH", &format!("/api/v1/{path}"))
            .json(body)
            .token(token)
            .header("x-request-id", request)
            .from(office)
    };
    let user_path = format!("users/{}", tree.customer_staff.id);
    let requests = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
    rename(&old_admin, &path, json!({"name": "Acme"}), &requests[0])
        .send()
        .await
        .expect(200);
    let body = json!({"display_name": "Renamed"});
    rename(&old_staff, &user_path, body, &requests[1])
        .send()
        .await
        .expect(200);
    let before = history(&w, &old_admin, tree.customer).await;
    assert_eq!(before[0]["ip"], office.to_string());
    assert_eq!(before[0]["actor_email"], tree.reseller_admin.email);
    assert_eq!(before[0]["request_id"], requests[0]);
    get(&w, &new_admin, &path).await.expect(404);

    let moved = move_to(&w, &master, tree.customer, Some(tree.sibling))
        .await
        .expect(200);
    assert_eq!(moved.data()["reseller"], json!(tree.sibling));

    let (users, customer) = (
        [tree.customer_admin.id, tree.customer_staff.id],
        tree.customer.to_string(),
    );
    for token in [&old_admin, &old_staff] {
        let me = get(&w, token, "me").await.expect(200);
        assert_eq!(me.data()["tenant"]["id"], json!(tree.reseller));
        get(&w, token, &path).await.expect_error(404, "NOT_FOUND");
        patch(&w, token, &path, json!({"name": "Mine"}))
            .await
            .expect_error(404, "NOT_FOUND");
        close(&w, token, &path).await.expect_error(404, "NOT_FOUND");
        move_to(&w, token, tree.customer, Some(tree.reseller))
            .await
            .expect_error(404, "NOT_FOUND");
        assert!(!listed(&w, token, "customers").await.contains(&customer));
        get(&w, token, &format!("users?customer={customer}"))
            .await
            .expect_error(404, "NOT_FOUND");
        let visible = listed(&w, token, "users").await;
        for user in users {
            get(&w, token, &format!("users/{user}"))
                .await
                .expect_error(404, "NOT_FOUND");
            assert!(!visible.contains(&user.to_string()));
            assert!(history(&w, token, user).await.is_empty());
        }
        // One entry is left, and it does not say who has the customer now.
        let left = history(&w, token, tree.customer).await;
        assert_eq!(actions(&left), ["customer.moved_away"]);
        assert_eq!(left[0]["reseller_id"], json!(tree.reseller));
        assert_eq!(left[0]["detail"]["name"], "Acme");
        assert!(left[0]["actor_email"].is_null() && left[0]["ip"].is_null());
        let log = get(&w, token, "audit-logs?limit=200").await.expect(200);
        let log = log.body.to_string();
        assert!(!log.contains(&tree.sibling.to_string()));
        assert_eq!(log.matches("customer.").count(), 1, "{log}");
    }

    get(&w, &new_admin, &path).await.expect(200);
    assert!(
        listed(&w, &new_admin, "customers")
            .await
            .contains(&customer)
    );
    let visible = listed(&w, &new_admin, &format!("users?customer={customer}")).await;
    for user in users {
        assert!(visible.contains(&user.to_string()));
        get(&w, &new_admin, &format!("users/{user}"))
            .await
            .expect(200);
    }
    let entries = history(&w, &new_admin, tree.customer).await;
    assert_eq!(actions(&entries), ["customer.moved", "customer.changed"]);
    let renamed = history(&w, &new_admin, tree.customer_staff.id).await;
    assert_eq!(actions(&renamed), ["user.renamed"]);
    for entry in entries.iter().chain(&renamed) {
        for hidden in ["actor_email", "ip", "request_id"] {
            assert!(entry[hidden].is_null(), "{hidden}: {entry}");
        }
    }
    let log = get(&w, &new_admin, "audit-logs?limit=200")
        .await
        .expect(200)
        .body
        .to_string();
    for hidden in [
        tree.reseller.to_string(),
        tree.reseller_admin.email.clone(),
        tree.reseller_staff.email.clone(),
        tree.master_admin.email.clone(),
        office.to_string(),
        requests[0].clone(),
        requests[1].clone(),
    ] {
        assert!(!log.contains(&hidden), "{hidden} in {log}");
    }
    // The customer's own people are visible to the new reseller.
    assert!(log.contains(&tree.customer_admin.email));
    patch(&w, &new_admin, &path, json!({"name": "Now ours"}))
        .await
        .expect(200);

    // The users of the customer notice nothing.
    let me = get(&w, &customer_user, "me").await.expect(200);
    assert_eq!(me.data()["tenant"]["id"], json!(tree.customer));
    listed(&w, &customer_user, "users").await;
    w.login(&tree.customer_admin.email, PASSWORD)
        .await
        .expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_move_does_not_reveal_earlier_owners() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let platform = platform(&w).await;
    for (id, name) in [(a.reseller, "First Owner"), (a.sibling, "Second Owner")] {
        patch(
            &w,
            &platform,
            &format!("resellers/{id}"),
            json!({"name": name}),
        )
        .await
        .expect(200);
    }
    for to in [a.sibling, b.reseller] {
        move_to(&w, &platform, a.customer, Some(to))
            .await
            .expect(200);
    }
    let token = w.sign_in(&b.reseller_admin).await;
    let entries = history(&w, &token, a.customer).await;
    assert_eq!(actions(&entries), ["customer.moved"; 2]);
    let log = get(&w, &token, "audit-logs?limit=200").await.expect(200);
    let log = log.body.to_string();
    for hidden in [
        a.reseller.to_string(),
        a.sibling.to_string(),
        "First Owner".into(),
        "Second Owner".into(),
    ] {
        assert!(!log.contains(&hidden), "{hidden} in {log}");
    }
    // The platform can still follow the customer.
    let away: Vec<Value> = history(&w, &platform, a.customer)
        .await
        .into_iter()
        .filter(|entry| entry["action"] == "customer.moved_away")
        .map(|entry| entry["reseller_id"].clone())
        .collect();
    assert_eq!(away, [json!(a.sibling), json!(a.reseller)]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_does_not_lift_a_suspension_from_above() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let master = w.sign_in(&tree.master_admin).await;
    let session = w.sign_in(&tree.customer_admin).await;
    let reseller = format!("resellers/{}", tree.reseller);
    let customer = format!("customers/{}", tree.customer);
    let refused = async || {
        for to in [tree.sibling, tree.master] {
            move_to(&w, &master, tree.customer, Some(to))
                .await
                .expect_error(403, "FORBIDDEN");
        }
        assert_eq!(owner(&w, tree.customer).await, Some(tree.reseller));
        let entries = history(&w, &platform, tree.customer).await;
        assert!(!json!(entries).to_string().contains("customer.moved"));
        get(&w, &session, "me").await.expect(401);
    };

    suspend(&w, &platform, &reseller, "abuse").await.expect(200);
    refused().await;
    close(&w, &platform, &customer).await.expect(200);
    close(&w, &platform, &reseller).await.expect(200);
    refused().await;
    restore(&w, &platform, &reseller).await.expect(200);
    restore(&w, &platform, &customer).await.expect(200);

    // The master's own suspension does not bind it.
    suspend(&w, &master, &reseller, "billing").await.expect(200);
    move_to(&w, &master, tree.customer, Some(tree.sibling))
        .await
        .expect(200);
    get(&w, &session, "me").await.expect(200);
    // Nor is the platform bound by its own.
    let sibling = format!("resellers/{}", tree.sibling);
    suspend(&w, &platform, &sibling, "abuse").await.expect(200);
    move_to(&w, &platform, tree.customer, Some(tree.master))
        .await
        .expect(200);
    get(&w, &session, "me").await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_the_platform_moves_between_trees_and_to_itself() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let platform = platform(&w).await;
    let master = w.sign_in(&a.master_admin).await;
    let reseller = w.sign_in(&a.reseller_admin).await;
    let customer_user = w.sign_in(&a.customer_admin).await;

    for foreign in [b.master, b.reseller, Uuid::now_v7()] {
        move_to(&w, &master, a.customer, Some(foreign))
            .await
            .expect_error(404, "NOT_FOUND");
    }
    move_to(&w, &master, b.customer, Some(a.reseller))
        .await
        .expect_error(404, "NOT_FOUND");
    for above in [a.sibling, a.master] {
        move_to(&w, &reseller, a.customer, Some(above))
            .await
            .expect_error(404, "NOT_FOUND");
    }
    for token in [&master, &reseller] {
        move_to(&w, token, a.customer, None)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    assert_eq!(owner(&w, a.customer).await, Some(a.reseller));
    assert_eq!(owner(&w, b.customer).await, Some(b.reseller));
    // Inside its tree a master can move, also to itself.
    move_to(&w, &master, a.customer, Some(a.master))
        .await
        .expect(200);
    assert_eq!(owner(&w, a.customer).await, Some(a.master));

    // To another tree: the previous master keeps nothing but the notes.
    move_to(&w, &platform, a.customer, Some(b.reseller))
        .await
        .expect(200);
    get(&w, &customer_user, "me").await.expect(200);
    get(&w, &master, &format!("customers/{}", a.customer))
        .await
        .expect_error(404, "NOT_FOUND");
    get(&w, &master, &format!("users/{}", a.customer_admin.id))
        .await
        .expect_error(404, "NOT_FOUND");
    let left = history(&w, &master, a.customer).await;
    assert_eq!(actions(&left), ["customer.moved_away"; 2]);
    assert_eq!(left[0]["reseller_id"], json!(a.master));
    assert_eq!(left[1]["reseller_id"], json!(a.reseller));
    let new_master = w.sign_in(&b.master_admin).await;
    get(&w, &new_master, &format!("customers/{}", a.customer))
        .await
        .expect(200);

    // To the platform.
    let moved = move_to(&w, &platform, a.customer, None).await.expect(200);
    assert!(moved.data()["reseller"].is_null());
    assert_eq!(owner(&w, a.customer).await, None);
    get(&w, &new_master, &format!("customers/{}", a.customer))
        .await
        .expect_error(404, "NOT_FOUND");
    get(&w, &customer_user, "me").await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_without_a_target_field_is_refused() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = platform(&w).await;
    let path = format!("customers/{}/move", tree.customer);
    for body in [
        json!({}),
        json!({"to": tree.sibling}),
        json!({"reseller": ""}),
    ] {
        post(&w, &platform, &path, body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    assert_eq!(owner(&w, tree.customer).await, Some(tree.reseller));
    assert!(history(&w, &platform, tree.customer).await.is_empty());
}

// Races -----------------------------------------------------------------------

const RESELLER: &str = "SELECT 1 FROM reseller.resellers WHERE id = $1 FOR UPDATE";
const CUSTOMER: &str = "SELECT 1 FROM customer.customers WHERE id = $1 FOR UPDATE";
const USER: &str = "SELECT 1 FROM identity.users WHERE id = $1 FOR UPDATE";

/// Waits until this many statements of this test wait for a lock.
async fn wait_for_locks(w: &World, wanted: i64) {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&w.root)
        .await
        .unwrap();
        if waiting >= wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("fewer than {wanted} statements wait for a lock");
}

/// Two requests at once that need the same row. Both are under way before
/// either gets it; PostgreSQL then serves `first` before `second`.
async fn at_once(
    w: &World,
    row: &'static str,
    id: Uuid,
    first: Call<'_>,
    second: Call<'_>,
) -> (Reply, Reply) {
    let mut holder = w.root.begin().await.unwrap();
    sqlx::query(row)
        .bind(id)
        .execute(&mut *holder)
        .await
        .unwrap();
    let second = async {
        wait_for_locks(w, 1).await;
        second.send().await
    };
    let release = async {
        wait_for_locks(w, 2).await;
        holder.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(first.send(), second, release);
    (first, second)
}

/// Closes a reseller while another request puts something open below it, in
/// both orders. `prepare` returns the reseller, that request and its success.
async fn check_closing(
    w: &World,
    token: &str,
    prepare: impl AsyncFn() -> (Uuid, String, Value, u16),
) {
    for close_first in [false, true] {
        let (reseller, path, body, success) = prepare().await;
        let close = w
            .post(&format!("/api/v1/resellers/{reseller}/close"), json!({}))
            .token(token);
        let other = w.post(&format!("/api/v1/{path}"), body).token(token);
        if close_first {
            let (closed, other) = at_once(w, RESELLER, reseller, close, other).await;
            closed.expect(200);
            other.expect_error(409, "CONFLICT");
        } else {
            let (other, closed) = at_once(w, RESELLER, reseller, other, close).await;
            other.expect(success);
            closed.expect_error(409, "CONFLICT");
        }
        let open_below_closed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM reseller.resellers r
             WHERE r.status = 'closed' AND (
                 EXISTS (SELECT 1 FROM customer.customers c
                         WHERE c.reseller_id = r.id AND c.status <> 'closed')
                 OR EXISTS (SELECT 1 FROM reseller.resellers s
                            WHERE s.parent_id = r.id AND s.status <> 'closed'))",
        )
        .fetch_one(&w.root)
        .await
        .unwrap();
        assert_eq!(open_below_closed, 0);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_created_below_a_reseller_that_closes() {
    let w = World::new().await;
    let platform = platform(&w).await;
    check_closing(&w, &platform, async || {
        let reseller = w.reseller(None).await;
        let body = json!({"name": "C", "reseller": reseller});
        (reseller, "customers".into(), body, 201)
    })
    .await;
    check_closing(&w, &platform, async || {
        let master = w.reseller(None).await;
        let body = json!({"name": "R", "kind": "reseller", "parent": master});
        (master, "resellers".into(), body, 201)
    })
    .await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_moved_into_a_reseller_that_closes() {
    let w = World::new().await;
    let platform = platform(&w).await;
    let from = w.reseller(None).await;
    check_closing(&w, &platform, async || {
        let (reseller, customer) = (w.reseller(None).await, w.customer(Some(from)).await);
        let path = format!("customers/{customer}/move");
        (reseller, path, json!({"reseller": reseller}), 200)
    })
    .await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_restored_below_a_reseller_that_closes() {
    let w = World::new().await;
    let platform = platform(&w).await;
    check_closing(&w, &platform, async || {
        let reseller = w.reseller(None).await;
        let customer = format!("customers/{}", w.customer(Some(reseller)).await);
        close(&w, &platform, &customer).await.expect(200);
        (reseller, format!("{customer}/restore"), json!({}), 200)
    })
    .await;
    check_closing(&w, &platform, async || {
        let master = w.reseller(None).await;
        let below = format!("resellers/{}", w.reseller(Some(master)).await);
        close(&w, &platform, &below).await.expect(200);
        (master, format!("{below}/restore"), json!({}), 200)
    })
    .await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_moves_at_once_happen_one_after_the_other() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let platform = platform(&w).await;
    let master = w.sign_in(&a.master_admin).await;
    let path = format!("/api/v1/customers/{}/move", a.customer);
    let to = |token: &str, id: Uuid| w.post(&path, json!({"reseller": id})).token(token);

    let (first, second) = at_once(
        &w,
        CUSTOMER,
        a.customer,
        to(&master, a.sibling),
        to(&platform, a.master),
    )
    .await;
    assert_eq!(first.expect(200).data()["reseller"], json!(a.sibling));
    assert_eq!(second.expect(200).data()["reseller"], json!(a.master));
    assert_eq!(owner(&w, a.customer).await, Some(a.master));
    // The second move knows the owner that the first one left behind.
    let away: Vec<Value> = history(&w, &platform, a.customer)
        .await
        .into_iter()
        .filter(|entry| entry["action"] == "customer.moved_away")
        .map(|entry| entry["reseller_id"].clone())
        .collect();
    assert_eq!(away, [json!(a.sibling), json!(a.reseller)]);

    // A customer that has just left the tree is no longer the master's to move.
    let (first, second) = at_once(
        &w,
        CUSTOMER,
        a.customer,
        to(&platform, b.reseller),
        to(&master, a.sibling),
    )
    .await;
    first.expect(200);
    second.expect_error(404, "NOT_FOUND");
    assert_eq!(owner(&w, a.customer).await, Some(b.reseller));
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_invitation_is_either_accepted_or_cancelled() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    w.deliver().await;
    for accept_first in [true, false] {
        let email = format!("{}@example.com", Uuid::new_v4().simple());
        let body = json!({"email": email, "display_name": "New", "role": "RESELLER_STAFF"});
        let user = id_of(&post(&w, &admin, "users", body).await.expect(201));
        let link = link_token(&w.deliver().await[0], "accept-invitation");
        let accept = w.post(
            "/api/v1/auth/invitation/accept",
            json!({"token": link, "password": PASSWORD}),
        );
        let cancel = w
            .call("DELETE", &format!("/api/v1/users/{user}"))
            .token(&admin);
        let path = format!("users/{user}");
        if accept_first {
            let (accepted, cancelled) = at_once(&w, USER, user, accept, cancel).await;
            accepted.expect(204);
            cancelled.expect_error(409, "CONFLICT");
            let user = get(&w, &admin, &path).await.expect(200);
            assert_eq!(user.data()["status"], "active");
            w.login(&email, PASSWORD).await.expect(200);
        } else {
            let (cancelled, accepted) = at_once(&w, USER, user, cancel, accept).await;
            cancelled.expect(204);
            accepted.expect_error(422, "INVALID_LINK");
            get(&w, &admin, &path).await.expect_error(404, "NOT_FOUND");
            w.login(&email, PASSWORD).await.expect(401);
        }
    }
}
