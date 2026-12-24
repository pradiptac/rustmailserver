//! Personal permissions of reseller staff, blocks between ranks, cancelled
//! invitations and the user list of one tenant.

use std::{collections::BTreeSet, time::Duration};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    matrix::{Mail, active_domain, mail_in},
    world::{Home, PASSWORD, Reply, Tree, User, World, code, link_token},
};

const RESELLER_GRANTS: [&str; 6] = [
    "audit:read",
    "customers:manage",
    "domains:manage",
    "mailboxes:manage",
    "users:manage",
    "users:support",
];
const MASTER_GRANTS: [&str; 7] = [
    "audit:read",
    "customers:manage",
    "domains:manage",
    "mailboxes:manage",
    "resellers:manage",
    "users:manage",
    "users:support",
];
/// What the role alone includes.
const STAFF_BASIS: [&str; 5] = [
    "customers:read",
    "domains:read",
    "mailboxes:read",
    "resellers:read",
    "users:read",
];

/// `body`: `Value::Null` for none.
async fn send(w: &World, token: &str, method: &str, path: &str, body: Value) -> Reply {
    let mut call = w.call(method, &format!("/api/v1{path}")).token(token);
    if !body.is_null() {
        call = call.json(body);
    }
    let reply = call.send().await;
    assert_ne!(reply.status, 500, "{method} {path}");
    reply
}

async fn get(w: &World, token: &str, path: &str) -> Reply {
    send(w, token, "GET", path, Value::Null).await
}

async fn act(w: &World, token: &str, id: Uuid, what: &str) -> Reply {
    send(w, token, "POST", &format!("/users/{id}/{what}"), json!({})).await
}

async fn grant(w: &World, token: &str, id: Uuid, permissions: &[&str]) -> Reply {
    let body = json!({"permissions": permissions});
    send(w, token, "PUT", &format!("/users/{id}/permissions"), body).await
}

async fn cancel(w: &World, token: &str, id: Uuid) -> Reply {
    send(w, token, "DELETE", &format!("/users/{id}"), Value::Null).await
}

/// `tenant`: kind and ID.
async fn invite(w: &World, token: &str, email: &str, role: &str, tenant: (&str, Uuid)) -> Reply {
    let body = json!({"email": email, "display_name": "Invited", "role": role,
        "tenant": {"kind": tenant.0, "id": tenant.1}});
    send(w, token, "POST", "/users", body).await
}

async fn accept(w: &World, link: &str) -> Reply {
    w.post(
        "/api/v1/auth/invitation/accept",
        json!({"token": link, "password": PASSWORD}),
    )
    .send()
    .await
}

/// A new staff member with these permissions, granted by `admin`.
async fn staff(w: &World, admin: &str, home: Home, permissions: &[&str]) -> (User, String) {
    let user = w.user(home, "RESELLER_STAFF").await;
    grant(w, admin, user.id, permissions).await.expect(200);
    let token = w.sign_in(&user).await;
    (user, token)
}

/// Stops `request` at the counter of failed attempts, which comes after
/// reading the user and before checking the password. Lets it go on after
/// `meanwhile`.
async fn held_at_the_counter(
    w: &World,
    request: impl Future<Output = Reply>,
    meanwhile: impl Future<Output = ()>,
) -> Reply {
    let mut gate = w.root.begin().await.unwrap();
    sqlx::query("LOCK TABLE identity.attempt_delays IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let between = async {
        let waiting = "SELECT EXISTS (SELECT 1 FROM pg_locks
             WHERE NOT granted AND relation = 'identity.attempt_delays'::regclass
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))";
        let mut arrived = false;
        for _ in 0..200 {
            arrived = sqlx::query_scalar(waiting)
                .fetch_one(&w.root)
                .await
                .unwrap();
            if arrived {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(arrived, "the request never reached the counter");
        meanwhile.await;
        gate.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(request, between);
    reply
}

/// A user who has not accepted yet.
async fn invited(w: &World, home: Home, role: &'static str) -> User {
    let user = w.user(home, role).await;
    sqlx::query("UPDATE identity.users SET status = 'invited', password_hash = NULL WHERE id = $1")
        .bind(user.id)
        .execute(&w.root)
        .await
        .unwrap();
    user
}

fn id_of(value: &Value) -> Uuid {
    value["id"].as_str().unwrap().parse().unwrap()
}

fn ids(reply: &Reply) -> Vec<Uuid> {
    reply.data().as_array().unwrap().iter().map(id_of).collect()
}

/// Users with role and permissions, tenants, open sessions and the length of
/// the audit log: unchanged means that nothing happened.
async fn state(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT u::text FROM identity.users u
         UNION ALL SELECT r::text FROM identity.user_roles r
         UNION ALL SELECT p::text FROM identity.user_permissions p
         UNION ALL SELECT c::text FROM customer.customers c
         UNION ALL SELECT r::text FROM reseller.resellers r
         UNION ALL SELECT id::text FROM identity.user_sessions WHERE revoked_at IS NULL
         UNION ALL SELECT m::text FROM identity.mfa_settings m
         UNION ALL SELECT count(*)::text FROM identity.outgoing_emails
         UNION ALL SELECT count(*)::text FROM audit.audit_logs
         ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

// Permissions and their routes ------------------------------------------------

struct Route {
    method: &'static str,
    path: String,
    body: Value,
    /// `None`: open to every staff member.
    needs: Option<&'static str>,
    /// Answer when it is open.
    status: u16,
}

struct Targets {
    /// Tenant of the staff member.
    home: Uuid,
    customer: Uuid,
    person: Uuid,
    invited: Uuid,
    reseller: Uuid,
    domain: Uuid,
    /// In another domain, whose name is this.
    mail: Mail,
    mail_domain: String,
}

/// In an order in which every request succeeds with all permissions.
fn routes(t: &Targets) -> Vec<Route> {
    let route = |needs, method, path: String, body, status| Route {
        method,
        path,
        body,
        needs,
        status,
    };
    let user = |rest: &str| format!("/users/{}{rest}", t.person);
    let customer = |rest: &str| format!("/customers/{}{rest}", t.customer);
    let reseller = |rest: &str| format!("/resellers/{}{rest}", t.reseller);
    let domain = |rest: &str| format!("/domains/{}{rest}", t.domain);
    let mailbox = |rest: &str| format!("/mailboxes/{}{rest}", t.mail.mailbox);
    let forwarder = |rest: &str| format!("/forwarders/{}{rest}", t.mail.forwarder);
    let none = || Value::Null;
    let name = || json!({"name": "New name"});
    let abuse = || json!({"reason": "abuse"});

    let mut all = Vec::new();
    for path in [
        "/me".into(),
        "/users".into(),
        user(""),
        "/customers".into(),
        customer(""),
        "/resellers".into(),
        reseller(""),
        "/domains".into(),
        domain(""),
        "/mailboxes".into(),
        mailbox(""),
        "/forwarders".into(),
        forwarder(""),
        format!("/mailboxes/imports/{}", t.mail.import),
    ] {
        all.push(route(None, "GET", path, none(), 200));
    }
    let needs = Some("audit:read");
    all.push(route(needs, "GET", "/audit-logs".into(), none(), 200));

    let needs = Some("users:support");
    all.extend([
        route(needs, "POST", user("/mfa/reset"), none(), 204),
        route(needs, "DELETE", user("/sessions"), none(), 200),
    ]);

    let needs = Some("users:manage");
    let role = json!({"role": "CUSTOMER_ADMIN"});
    let new_user = json!({"email": format!("new-{}@example.com", t.person.simple()),
        "display_name": "New", "role": "CUSTOMER_STAFF",
        "tenant": {"kind": "customer", "id": t.customer}});
    let waiting = |rest: &str| format!("/users/{}{rest}", t.invited);
    all.extend([
        route(needs, "PATCH", user(""), json!({"display_name": "N"}), 200),
        route(needs, "PUT", user("/role"), role, 200),
        route(needs, "POST", user("/block"), none(), 200),
        route(needs, "POST", user("/restore"), none(), 200),
        route(needs, "POST", "/users".into(), new_user, 201),
        route(needs, "POST", waiting("/invitation"), none(), 202),
        route(needs, "DELETE", waiting(""), none(), 204),
    ]);

    let needs = Some("domains:manage");
    let new = json!({"customer": t.customer, "name": format!("d{}.example", t.person.simple())});
    all.extend([
        route(needs, "POST", "/domains".into(), new, 201),
        route(needs, "POST", domain("/check"), none(), 202),
        route(needs, "POST", domain("/suspend"), abuse(), 200),
        route(needs, "POST", domain("/restore"), none(), 200),
        route(needs, "DELETE", domain(""), none(), 204),
    ]);

    let needs = Some("mailboxes:manage");
    let at = |name: &str| format!("{name}@{}", t.mail_domain);
    let new = json!({"address": at("ben"), "password": PASSWORD});
    let new_forwarder = json!({"address": at("sales"), "destinations": ["out@example.org"]});
    let csv = json!({"csv": format!("address\n{}\n", at("carla"))});
    let aliases = json!({"aliases": ["info"]});
    let password = json!({"password": PASSWORD});
    let destinations = json!({"destinations": ["new@example.org"]});
    all.extend([
        route(needs, "POST", "/mailboxes".into(), new, 202),
        route(needs, "POST", "/mailboxes/import".into(), csv, 202),
        route(
            needs,
            "PATCH",
            mailbox(""),
            json!({"display_name": "N"}),
            200,
        ),
        route(needs, "PUT", mailbox("/aliases"), aliases, 200),
        route(needs, "POST", mailbox("/password"), password, 202),
        route(needs, "POST", mailbox("/suspend"), abuse(), 200),
        route(needs, "POST", mailbox("/restore"), none(), 200),
        route(needs, "DELETE", mailbox(""), none(), 202),
        route(needs, "POST", "/forwarders".into(), new_forwarder, 202),
        route(needs, "PATCH", forwarder(""), destinations, 200),
        route(needs, "DELETE", forwarder(""), none(), 204),
    ]);

    let needs = Some("customers:manage");
    let to = json!({"reseller": t.home});
    all.extend([
        route(needs, "POST", "/customers".into(), name(), 201),
        route(needs, "PATCH", customer(""), name(), 200),
        route(needs, "POST", customer("/suspend"), abuse(), 200),
        route(needs, "POST", customer("/restore"), none(), 200),
        route(needs, "POST", customer("/close"), none(), 200),
        route(needs, "POST", customer("/restore"), none(), 200),
        route(needs, "POST", customer("/move"), to, 200),
    ]);

    let needs = Some("resellers:manage");
    let new_reseller = json!({"kind": "reseller", "name": "New"});
    all.extend([
        route(needs, "POST", "/resellers".into(), new_reseller, 201),
        route(needs, "PATCH", reseller(""), name(), 200),
        route(needs, "POST", reseller("/suspend"), abuse(), 200),
        route(needs, "POST", reseller("/restore"), none(), 200),
        route(needs, "POST", reseller("/close"), none(), 200),
        route(needs, "POST", reseller("/restore"), none(), 200),
    ]);
    all
}

/// Fails if a route checks another permission, or if one permission implies
/// another.
#[tokio::test]
#[ignore = "needs services"]
async fn each_permission_opens_exactly_its_routes() {
    let w = World::new().await;
    let tree = w.tree().await;
    let (master, reseller) = (
        w.sign_in(&tree.master_admin).await,
        w.sign_in(&tree.reseller_admin).await,
    );
    let homes = [
        (
            &master,
            tree.master,
            Home::Master(tree.master),
            &MASTER_GRANTS[..],
        ),
        (
            &reseller,
            tree.reseller,
            Home::Reseller(tree.reseller),
            &RESELLER_GRANTS[..],
        ),
    ];
    let node = w.check_node().await;
    for (admin, home_id, home, grantable) in homes {
        let alone = grantable.iter().map(std::slice::from_ref);
        for granted in alone.chain([&[][..], grantable]) {
            let (_, token) = staff(&w, admin, home, granted).await;
            let customer = w.customer(Some(tree.reseller)).await;
            let domain = active_domain(&w, customer, node).await;
            let with_mail = active_domain(&w, customer, node).await;
            let targets = Targets {
                domain,
                mail: mail_in(&w, customer, with_mail).await,
                mail_domain: sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
                    .bind(with_mail)
                    .fetch_one(&w.root)
                    .await
                    .unwrap(),
                home: home_id,
                customer,
                person: w.user(Home::Customer(customer), "CUSTOMER_STAFF").await.id,
                invited: invited(&w, Home::Customer(customer), "CUSTOMER_STAFF")
                    .await
                    .id,
                // Empty, so that it can be closed.
                reseller: match home {
                    Home::Master(id) => w.reseller(Some(id)).await,
                    _ => home_id,
                },
            };
            for route in routes(&targets) {
                let open = route.needs.is_none_or(|needs| granted.contains(&needs));
                let reply = send(&w, &token, route.method, &route.path, route.body).await;
                let expected = if open {
                    (route.status, "")
                } else {
                    (403, "FORBIDDEN")
                };
                assert_eq!(
                    (reply.status.as_u16(), reply.code()),
                    expected,
                    "{granted:?}: {} {} answered {}",
                    route.method,
                    route.path,
                    reply.body
                );
            }
        }
    }
}

// Granting --------------------------------------------------------------------

// "Only permissions they hold themselves" has no case today: every role that
// can reach a staff member as administrator includes everything grantable there.
#[tokio::test]
#[ignore = "needs services"]
async fn only_administrators_above_grant_permissions() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let platform = w.sign_in(&platform).await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let target = tree.reseller_staff.id;

    for (admin, permission) in [
        (&platform, "users:manage"),
        (&master, "audit:read"),
        (&reseller, "customers:manage"),
    ] {
        let reply = grant(&w, admin, target, &[permission]).await.expect(200);
        assert_eq!(reply.data()["permissions"], json!([permission]));
    }
    let master_staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    for admin in [&platform, &master] {
        grant(&w, admin, master_staff.id, &MASTER_GRANTS)
            .await
            .expect(200);
        grant(&w, admin, master_staff.id, &[]).await.expect(200);
    }

    let (home, above) = (Home::Reseller(tree.reseller), Home::Master(tree.master));
    let (_, colleague) = staff(&w, &reseller, home, &RESELLER_GRANTS).await;
    let (_, staff_above) = staff(&w, &master, above, &MASTER_GRANTS).await;
    let support = w.sign_in(&support).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    let sibling = w.sign_in(&tree.sibling_admin).await;
    let before = state(&w).await;
    for (caller, status, code) in [
        (&support, 403, "FORBIDDEN"),
        (&colleague, 403, "FORBIDDEN"),
        (&staff_above, 403, "FORBIDDEN"),
        (&customer, 404, "NOT_FOUND"),
        (&sibling, 404, "NOT_FOUND"),
    ] {
        for permissions in [&["users:manage"][..], &[]] {
            grant(&w, caller, target, permissions)
                .await
                .expect_error(status, code);
        }
    }
    assert_eq!(state(&w).await, before);
}

/// Every way to act on another user.
fn actions(id: Uuid) -> Vec<(&'static str, String, Value)> {
    let path = |rest: &str| format!("/users/{id}{rest}");
    vec![
        ("PATCH", path(""), json!({"display_name": "Changed"})),
        ("PUT", path("/role"), json!({"role": "RESELLER_STAFF"})),
        (
            "PUT",
            path("/permissions"),
            json!({"permissions": ["users:manage"]}),
        ),
        ("PUT", path("/permissions"), json!({"permissions": []})),
        ("POST", path("/block"), Value::Null),
        ("POST", path("/restore"), Value::Null),
        ("POST", path("/invitation"), Value::Null),
        ("POST", path("/mfa/reset"), Value::Null),
        ("DELETE", path("/sessions"), Value::Null),
        ("DELETE", path(""), Value::Null),
    ]
}

#[tokio::test]
#[ignore = "needs services"]
async fn staff_never_act_on_colleagues_or_administrators() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    for (home, admin, grants, above) in [
        (
            Home::Reseller(tree.reseller),
            &reseller,
            &RESELLER_GRANTS[..],
            vec![tree.reseller_admin.id],
        ),
        (
            Home::Master(tree.master),
            &master,
            &MASTER_GRANTS[..],
            // Also nobody in the resellers below.
            vec![
                tree.master_admin.id,
                tree.reseller_admin.id,
                tree.reseller_staff.id,
            ],
        ),
    ] {
        let (me, token) = staff(&w, admin, home, grants).await;
        let (colleague, _) = staff(&w, admin, home, grants).await;
        let waiting = invited(&w, home, "RESELLER_STAFF").await;
        let blocked = w.user(home, "RESELLER_STAFF").await;
        act(&w, admin, blocked.id, "block").await.expect(200);

        let before = state(&w).await;
        let same_rank = [me.id, colleague.id, waiting.id, blocked.id];
        for victim in same_rank.into_iter().chain(above) {
            for (method, path, body) in actions(victim) {
                let reply = send(&w, &token, method, &path, body).await;
                assert_eq!(
                    (reply.status.as_u16(), reply.code()),
                    (403, "FORBIDDEN"),
                    "{method} {path}: {}",
                    reply.body
                );
            }
        }
        assert_eq!(state(&w).await, before);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn staff_neither_invite_nor_promote_anyone_to_their_own_level() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let (home, above) = (Home::Reseller(tree.reseller), Home::Master(tree.master));
    let (me, token) = staff(&w, &reseller, home, &RESELLER_GRANTS).await;
    let (boss, token_above) = staff(&w, &master, above, &MASTER_GRANTS).await;

    let before = state(&w).await;
    let own = ("reseller", tree.reseller);
    for (caller, role, tenant) in [
        (&token, "RESELLER_STAFF", own),
        (&token, "RESELLER_ADMIN", own),
        (&token_above, "RESELLER_STAFF", ("master", tree.master)),
        (&token_above, "MASTER_RESELLER", ("master", tree.master)),
        (&token_above, "RESELLER_STAFF", own),
        (&token_above, "RESELLER_ADMIN", own),
    ] {
        invite(&w, caller, "x@example.com", role, tenant)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    let set_role = async |token: &str, id: Uuid, role: &str| {
        let path = format!("/users/{id}/role");
        send(&w, token, "PUT", &path, json!({"role": role})).await
    };
    set_role(&token, me.id, "RESELLER_ADMIN")
        .await
        .expect_error(403, "FORBIDDEN");
    set_role(&token_above, boss.id, "MASTER_RESELLER")
        .await
        .expect_error(403, "FORBIDDEN");
    // Nor a customer's user, whose role they may otherwise change.
    for role in ["RESELLER_STAFF", "RESELLER_ADMIN"] {
        set_role(&token, tree.customer_staff.id, role)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    assert_eq!(state(&w).await, before);

    let customer = ("customer", tree.customer);
    invite(&w, &token, "x@example.com", "CUSTOMER_ADMIN", customer)
        .await
        .expect(201);
    set_role(&token, tree.customer_staff.id, "CUSTOMER_ADMIN")
        .await
        .expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn support_agents_do_not_act_on_each_other() {
    let w = World::new().await;
    let me = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let colleague = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let token = w.sign_in(&me).await;
    let before = state(&w).await;
    for (method, path, body) in actions(colleague.id) {
        send(&w, &token, method, &path, body)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    assert_eq!(state(&w).await, before);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_outside_the_list_can_be_granted() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let second = w.user(Home::Platform, "SUPER_ADMIN").await;
    let master_staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    let platform = w.sign_in(&platform).await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let in_reseller = tree.reseller_staff.id;
    let before = state(&w).await;

    // Whoever asks: the platform holds all of these permissions itself.
    for token in [&platform, &admin] {
        for permission in [
            "resellers:manage",
            "resellers:read",
            "customers:read",
            "users:read",
            "mail-nodes:read",
            "mail-queue:manage",
            "users:delete",
            "USERS:MANAGE",
            "users:*",
            "",
        ] {
            // Something valid next to it is not stored either.
            for permissions in [&[permission][..], &["audit:read", permission]] {
                grant(&w, token, in_reseller, permissions)
                    .await
                    .expect_error(422, "VALIDATION_FAILED");
            }
        }
        let path = format!("/users/{in_reseller}/permissions");
        for body in [
            json!({}),
            json!({"permissions": null}),
            json!({"permissions": "audit:read"}),
        ] {
            send(&w, token, "PUT", &path, body)
                .await
                .expect_error(422, "VALIDATION_FAILED");
        }
    }
    for permission in ["resellers:read", "customers:read", "users:read"] {
        grant(&w, &platform, master_staff.id, &[permission])
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    for user in [
        &tree.customer_admin,
        &tree.reseller_admin,
        &tree.master_admin,
        &support,
        &second,
    ] {
        for permission in MASTER_GRANTS {
            let reply = grant(&w, &platform, user.id, &[permission]).await;
            assert_eq!(reply.status, 422, "{permission} for {}", user.role);
        }
    }
    for permission in RESELLER_GRANTS {
        if permission != "mailboxes:manage" {
            let reply = grant(&w, &platform, tree.customer_staff.id, &[permission]).await;
            assert_eq!(reply.status, 422, "{permission} for customer staff");
        }
    }
    assert_eq!(state(&w).await, before);
}

// Effect ----------------------------------------------------------------------

/// The permissions in `/me`, sorted.
async fn own_permissions(w: &World, token: &str) -> Vec<String> {
    let me = get(w, token, "/me").await.expect(200);
    let mut permissions: Vec<String> =
        serde_json::from_value(me.data()["permissions"].clone()).unwrap();
    permissions.sort();
    permissions
}

#[tokio::test]
#[ignore = "needs services"]
async fn permissions_work_and_end_at_once() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    // Permissions need a second factor. One access token for the whole test.
    let (token, _) = w.enable_mfa(&w.sign_in(staff).await).await;
    let search = async || get(&w, &token, "/audit-logs").await;
    let listed = async || {
        let path = format!("/users/{}", staff.id);
        let one = get(&w, &admin, &path).await.expect(200);
        let list = get(&w, &admin, "/users?limit=200").await.expect(200);
        let users = list.data().as_array().unwrap();
        let in_list = users.iter().find(|user| id_of(user) == staff.id).unwrap();
        assert_eq!(in_list, one.data());
        one.data()["permissions"].clone()
    };

    search().await.expect_error(403, "FORBIDDEN");
    assert_eq!(own_permissions(&w, &token).await, STAFF_BASIS);
    assert_eq!(listed().await, json!([]));

    let wanted = ["audit:read", "users:support"];
    grant(&w, &admin, staff.id, &wanted).await.expect(200);
    search().await.expect(200);
    assert_eq!(
        own_permissions(&w, &token).await,
        [
            "audit:read",
            "customers:read",
            "domains:read",
            "mailboxes:read",
            "resellers:read",
            "users:read",
            "users:support"
        ]
    );
    assert_eq!(listed().await, json!(wanted));

    // The list replaces the old one: this takes `audit:read` away.
    grant(&w, &admin, staff.id, &["users:support"])
        .await
        .expect(200);
    search().await.expect_error(403, "FORBIDDEN");
    grant(&w, &admin, staff.id, &[]).await.expect(200);
    assert_eq!(own_permissions(&w, &token).await, STAFF_BASIS);
    assert_eq!(listed().await, json!([]));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_change_of_permissions_is_audited_once() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let id = tree.reseller_staff.id;
    // The same set again, in another order and with a repetition.
    for permissions in [
        &["audit:read", "users:manage"][..],
        &["audit:read", "users:manage"],
        &["users:manage", "audit:read", "users:manage"],
        &["users:manage"],
        &[],
        &[],
    ] {
        grant(&w, &admin, id, permissions).await.expect(200);
    }
    let path = format!("/audit-logs?action=user.permissions_changed&resource={id}");
    let reply = get(&w, &admin, &path).await.expect(200);
    let entries = reply.data().as_array().unwrap();
    let details: Vec<&Value> = entries.iter().rev().map(|entry| &entry["detail"]).collect();
    let email = &tree.reseller_staff.email;
    assert_eq!(
        details,
        [
            &json!({"email": email, "from": [], "to": ["audit:read", "users:manage"]}),
            &json!({"email": email, "from": ["audit:read", "users:manage"], "to": ["users:manage"]}),
            &json!({"email": email, "from": ["users:manage"], "to": []}),
        ]
    );
    for entry in entries {
        assert_eq!(entry["actor_user_id"], json!(tree.reseller_admin.id));
        assert_eq!(entry["reseller_id"], json!(tree.reseller));
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_change_of_role_clears_the_permissions_for_good() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    grant(&w, &admin, staff.id, &RESELLER_GRANTS)
        .await
        .expect(200);
    let path = format!("/users/{}/role", staff.id);
    // The same role is no change.
    let reply = send(&w, &admin, "PUT", &path, json!({"role": "RESELLER_STAFF"})).await;
    assert_eq!(
        reply.expect(200).data()["permissions"],
        json!(RESELLER_GRANTS)
    );
    for role in ["RESELLER_ADMIN", "RESELLER_STAFF"] {
        let reply = send(&w, &admin, "PUT", &path, json!({"role": role})).await;
        assert_eq!(reply.expect(200).data()["permissions"], json!([]), "{role}");
    }
    let token = w.sign_in(staff).await;
    assert_eq!(own_permissions(&w, &token).await, STAFF_BASIS);
    let path = format!("/users/{}", staff.id);
    let reply = get(&w, &admin, &path).await.expect(200);
    assert_eq!(reply.data()["permissions"], json!([]));
}

#[tokio::test]
#[ignore = "needs services"]
async fn me_names_the_tenant() {
    let w = World::new().await;
    let tree = w.tree().await;
    w.sql(
        "UPDATE reseller.resellers SET name = kind || ' name';
         UPDATE customer.customers SET name = 'customer name'",
    )
    .await;
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    for (user, name) in [
        (&platform, Value::Null),
        (&tree.master_admin, json!("master name")),
        (&tree.reseller_staff, json!("reseller name")),
        (&tree.customer_admin, json!("customer name")),
    ] {
        let token = w.sign_in(user).await;
        let me = get(&w, &token, "/me").await.expect(200);
        assert_eq!(me.data()["tenant_name"], name, "{}", user.role);
    }
}

// Second factor ---------------------------------------------------------------

/// The stage in `/me`, and whether a second factor is required.
async fn own_stage(w: &World, token: &str) -> (String, bool) {
    let me = get(w, token, "/me").await.expect(200);
    let data = me.data();
    if data["stage"] != "active" {
        assert_eq!(data["permissions"], json!([]));
    }
    (
        data["stage"].as_str().unwrap().to_owned(),
        data["mfa_required"].as_bool().unwrap(),
    )
}

/// The session can do nothing but set up a second factor.
async fn assert_only_setup(w: &World, token: &str) {
    assert_eq!(own_stage(w, token).await, ("mfa_setup".into(), true));
    // By personal permission, by role, and without any.
    for (method, path) in [
        ("GET", "/audit-logs"),
        ("GET", "/customers"),
        ("GET", "/users"),
        ("GET", "/me/sessions"),
        ("DELETE", "/me/sessions?keep_current=true"),
    ] {
        send(w, token, method, path, Value::Null)
            .await
            .expect_error(403, "MFA_REQUIRED");
    }
    let change = json!({"current_password": PASSWORD, "password": "quartz-meadow-tangent-9"});
    send(w, token, "POST", "/me/password", change)
        .await
        .expect_error(403, "MFA_REQUIRED");
}

async fn begin_setup(w: &World, token: &str, body: Value) -> Reply {
    send(w, token, "POST", "/me/mfa/setup", body).await
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_grant_leaves_open_sessions_only_the_setup() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    let colleague = w
        .user(Home::Reseller(tree.reseller), "RESELLER_STAFF")
        .await;
    let colleague = w.sign_in(&colleague).await;
    let first = w.sign_in_reply(staff).await;
    let (token, other) = (first.token(), w.sign_in_reply(staff).await);
    assert_eq!(own_stage(&w, &token).await, ("active".into(), false));
    w.sql("UPDATE identity.user_sessions SET expires_at = now() + interval '1 day'")
        .await;

    grant(&w, &admin, staff.id, &["audit:read"])
        .await
        .expect(200);
    assert_only_setup(&w, &token).await;
    assert_only_setup(&w, &other.token()).await;
    // A fresh access token does not help, and says what comes next.
    let renewed = w.refresh(&first.cookie().unwrap()).await.expect(200);
    assert_eq!(renewed.data()["stage"], "mfa_setup");
    assert_only_setup(&w, &renewed.token()).await;
    assert_eq!(own_stage(&w, &colleague).await, ("active".into(), false));

    // Nobody typed the password a moment ago, so an open browser is not enough
    // to register a phone.
    begin_setup(&w, &token, json!({}))
        .await
        .expect_error(403, "FORBIDDEN");
    begin_setup(&w, &token, json!({"password": "wrong-password-x"}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let secret = w.begin_mfa(&token, json!({"password": PASSWORD})).await;
    assert_only_setup(&w, &token).await;
    let done = w.confirm_mfa(&token, &secret).await;
    assert_eq!(done.data()["stage"], "active");

    // The session goes on with new tokens. Copies of the old ones are dead.
    assert_eq!(own_stage(&w, &done.token()).await, ("active".into(), true));
    for path in ["/audit-logs", "/customers", "/me/sessions"] {
        get(&w, &done.token(), path).await.expect(200);
    }
    for old in [&token, &renewed.token(), &other.token()] {
        get(&w, old, "/me").await.expect(401);
    }
    for old in [&renewed, &other] {
        w.refresh(&old.cookie().unwrap()).await.expect(401);
    }
    let next = w.refresh(&done.cookie().unwrap()).await.expect(200);
    assert_eq!(next.data()["stage"], "active");
    // It is no new sign-in: neither its end nor the history moves.
    let longer = "SELECT count(*) FROM identity.user_sessions
         WHERE user_id = $1 AND expires_at > now() + interval '2 days'";
    assert_eq!(w.count(longer, staff.id).await, 0);
    let sign_ins = "SELECT count(*) FROM identity.login_history
         WHERE user_id = $1 AND outcome = 'success'";
    assert_eq!(w.count(sign_ins, staff.id).await, 2);
    assert!(w.audited("mfa.enabled", staff.id).await);

    // The next sign-in asks for the code.
    let half = w.login(&staff.email, PASSWORD).await.expect(200);
    assert_eq!(half.data()["stage"], "mfa_pending");
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_permissions_the_session_works_again() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    let signed_in = w.sign_in_reply(staff).await;
    let token = signed_in.token();
    for permissions in [&["audit:read", "users:manage"][..], &["users:manage"]] {
        grant(&w, &admin, staff.id, permissions).await.expect(200);
        assert_only_setup(&w, &token).await;
    }
    grant(&w, &admin, staff.id, &[]).await.expect(200);
    assert_eq!(own_stage(&w, &token).await, ("active".into(), false));
    get(&w, &token, "/customers").await.expect(200);
    get(&w, &token, "/audit-logs")
        .await
        .expect_error(403, "FORBIDDEN");
    let renewed = w.refresh(&signed_in.cookie().unwrap()).await.expect(200);
    assert_eq!(renewed.data()["stage"], "active");

    // Signing out works in between, too.
    grant(&w, &admin, staff.id, &["audit:read"])
        .await
        .expect(200);
    send(&w, &token, "POST", "/auth/logout", Value::Null)
        .await
        .expect(204);
    grant(&w, &admin, staff.id, &[]).await.expect(200);
    get(&w, &token, "/me").await.expect(401);
}

async fn disable(w: &World, token: &str, code: &str) -> Reply {
    let body = json!({"password": PASSWORD, "code": code});
    send(w, token, "POST", "/me/mfa/disable", body).await
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_second_factor_stays_as_long_as_there_are_permissions() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    let (token, secret) = w.enable_mfa(&w.sign_in(staff).await).await;
    grant(&w, &admin, staff.id, &["audit:read"])
        .await
        .expect(200);
    get(&w, &token, "/audit-logs").await.expect(200);
    let refused = disable(&w, &token, &code(&secret, 0)).await;
    let refused = refused.expect_error(403, "FORBIDDEN");
    let message = refused.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("permissions"), "{message}");

    grant(&w, &admin, staff.id, &[]).await.expect(200);
    disable(&w, &token, &code(&secret, 0)).await.expect(204);
    assert_eq!(own_stage(&w, &token).await, ("active".into(), false));
    grant(&w, &admin, staff.id, &["audit:read"])
        .await
        .expect(200);
    assert_only_setup(&w, &token).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_grant_while_the_second_factor_is_turned_off_keeps_it() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    let (token, secret) = w.enable_mfa(&w.sign_in(staff).await).await;
    let current = code(&secret, 0);
    held_at_the_counter(&w, disable(&w, &token, &current), async {
        grant(&w, &admin, staff.id, &["audit:read"])
            .await
            .expect(200);
    })
    .await
    .expect_error(403, "FORBIDDEN");
    get(&w, &token, "/audit-logs").await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_grant_during_a_sign_in_does_not_slip_through() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let staff = &tree.reseller_staff;
    held_at_the_counter(&w, w.login(&staff.email, PASSWORD), async {
        grant(&w, &admin, staff.id, &["audit:read"])
            .await
            .expect(200);
    })
    .await
    .expect_error(401, "INVALID_CREDENTIALS");
    let sessions = "SELECT count(*) FROM identity.user_sessions WHERE user_id = $1";
    assert_eq!(w.count(sessions, staff.id).await, 0);

    let half = w.login(&staff.email, PASSWORD).await.expect(200);
    assert_eq!(half.data()["stage"], "mfa_setup");
    assert_eq!(half.cookie(), None);
    assert_only_setup(&w, &half.token()).await;
    // Here the password was typed a moment ago.
    let secret = w.begin_mfa(&half.token(), json!({})).await;
    let done = w.confirm_mfa(&half.token(), &secret).await;
    get(&w, &done.token(), "/audit-logs").await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_a_reset_the_second_factor_is_set_up_again() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    let platform = w.sign_in(&platform).await;
    let staff = &tree.reseller_staff;
    grant(&w, &platform, staff.id, &["audit:read"])
        .await
        .expect(200);
    // Required by a permission, and by the role.
    for user in [staff, &tree.master_admin] {
        let before = w.sign_in_reply(user).await;
        act(&w, &platform, user.id, "mfa/reset").await.expect(204);
        get(&w, &before.token(), "/me").await.expect(401);
        w.refresh(&before.cookie().unwrap()).await.expect(401);
        let half = w.login(&user.email, PASSWORD).await.expect(200);
        assert_eq!(half.data()["stage"], "mfa_setup", "{}", user.role);
        assert_only_setup(&w, &half.token()).await;
        let token = w.sign_in(user).await;
        get(&w, &token, "/audit-logs").await.expect(200);

        // A session that outlives its second factor gets no further either.
        for sql in [
            "DELETE FROM identity.mfa_recovery_codes WHERE user_id = $1",
            "DELETE FROM identity.mfa_settings WHERE user_id = $1",
        ] {
            sqlx::query(sql)
                .bind(user.id)
                .execute(&w.root)
                .await
                .unwrap();
        }
        assert_only_setup(&w, &token).await;
        let (token, _) = w.enable_mfa(&token).await;
        get(&w, &token, "/audit-logs").await.expect(200);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_setup_is_no_way_in_for_blocked_or_foreign_users() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let sibling = w.sign_in(&tree.sibling_admin).await;
    let staff = &tree.reseller_staff;
    let signed_in = w.sign_in_reply(staff).await;
    let token = signed_in.token();

    // A stranger can neither grant nor push the session into the setup.
    grant(&w, &sibling, staff.id, &["audit:read"])
        .await
        .expect_error(404, "NOT_FOUND");
    assert_eq!(own_stage(&w, &token).await, ("active".into(), false));

    grant(&w, &admin, staff.id, &["audit:read"])
        .await
        .expect(200);
    let secret = w.begin_mfa(&token, json!({"password": PASSWORD})).await;
    // The secret counts only for its owner.
    let confirm = async |token: &str| {
        let body = json!({"code": code(&secret, 0)});
        send(&w, token, "POST", "/me/mfa/confirm", body).await
    };
    confirm(&sibling).await.expect_error(403, "FORBIDDEN");

    let nothing_works = async || {
        for (method, path, body) in [
            ("GET", "/me", Value::Null),
            ("GET", "/customers", Value::Null),
            ("POST", "/me/mfa/setup", json!({"password": PASSWORD})),
        ] {
            send(&w, &token, method, path, body)
                .await
                .expect_error(401, "UNAUTHENTICATED");
        }
        confirm(&token).await.expect_error(401, "UNAUTHENTICATED");
        w.refresh(&signed_in.cookie().unwrap()).await.expect(401);
        w.login(&staff.email, PASSWORD)
            .await
            .expect_error(401, "INVALID_CREDENTIALS");
    };
    let reseller = |what: &str| format!("/resellers/{}/{what}", tree.reseller);
    let reason = json!({"reason": "admin"});
    send(&w, &master, "POST", &reseller("suspend"), reason)
        .await
        .expect(200);
    nothing_works().await;
    send(&w, &master, "POST", &reseller("restore"), Value::Null)
        .await
        .expect(200);
    assert_only_setup(&w, &token).await;

    act(&w, &admin, staff.id, "block").await.expect(200);
    nothing_works().await;
    // The block ended the session for good.
    act(&w, &admin, staff.id, "restore").await.expect(200);
    get(&w, &token, "/me").await.expect(401);
    let confirmed = "SELECT count(*) FROM identity.mfa_settings
         WHERE user_id = $1 AND confirmed_at IS NOT NULL";
    assert_eq!(w.count(confirmed, staff.id).await, 0);
}

// Reach -----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn staff_reach_all_of_their_reseller_and_nothing_else() {
    let w = World::new().await;
    let (tree, foreign) = (w.tree().await, w.tree().await);
    let admin = w.sign_in(&tree.reseller_admin).await;
    let mut customers = BTreeSet::from([tree.customer]);
    for _ in 0..3 {
        customers.insert(w.customer(Some(tree.reseller)).await);
    }
    let home = Home::Reseller(tree.reseller);
    let (me, token) = staff(&w, &admin, home, &RESELLER_GRANTS).await;

    let set = async |path: &str| -> BTreeSet<Uuid> {
        let reply = get(&w, &token, path).await.expect(200);
        ids(&reply).into_iter().collect()
    };
    assert_eq!(set("/customers?limit=200").await, customers);
    assert_eq!(
        set("/resellers?limit=200").await,
        BTreeSet::from([tree.reseller])
    );
    let own_people = BTreeSet::from([
        me.id,
        tree.reseller_admin.id,
        tree.reseller_staff.id,
        tree.customer_admin.id,
        tree.customer_staff.id,
    ]);
    assert_eq!(set("/users?limit=200").await, own_people);
    for id in &customers {
        get(&w, &token, &format!("/customers/{id}"))
            .await
            .expect(200);
    }

    // Something in the log of every foreign tenant.
    for user in [&tree.sibling_admin, &foreign.reseller_admin] {
        w.sign_in(user).await;
    }
    let sibling_customer = w.customer(Some(tree.sibling)).await;
    let before = state(&w).await;
    let entries = get(&w, &token, "/audit-logs?limit=200").await.expect(200);
    for entry in entries.data().as_array().unwrap() {
        let of = |column: &str| entry[column].as_str().map(|id| id.parse::<Uuid>().unwrap());
        assert!(
            of("reseller_id") == Some(tree.reseller)
                || of("customer_id").is_some_and(|id| customers.contains(&id)),
            "{entry}"
        );
    }

    for customer in [sibling_customer, foreign.customer] {
        for (method, rest, body) in [
            ("GET", "", Value::Null),
            ("PATCH", "", json!({"name": "Mine"})),
            ("POST", "/suspend", json!({"reason": "abuse"})),
            ("POST", "/restore", Value::Null),
            ("POST", "/close", Value::Null),
            ("POST", "/move", json!({"reseller": tree.reseller})),
        ] {
            let path = format!("/customers/{customer}{rest}");
            send(&w, &token, method, &path, body)
                .await
                .expect_error(404, "NOT_FOUND");
        }
        get(&w, &token, &format!("/users?customer={customer}"))
            .await
            .expect_error(404, "NOT_FOUND");
        let tenant = ("customer", customer);
        invite(&w, &token, "x@example.com", "CUSTOMER_ADMIN", tenant)
            .await
            .expect_error(404, "NOT_FOUND");
    }
    // The master above is as foreign as anyone else.
    for reseller in [tree.sibling, tree.master, foreign.reseller, foreign.master] {
        for path in [
            format!("/resellers/{reseller}"),
            format!("/customers?reseller={reseller}"),
            format!("/users?reseller={reseller}"),
        ] {
            get(&w, &token, &path).await.expect_error(404, "NOT_FOUND");
        }
        let new = json!({"name": "C", "reseller": reseller});
        send(&w, &token, "POST", "/customers", new)
            .await
            .expect_error(404, "NOT_FOUND");
        let path = format!("/customers/{}/move", tree.customer);
        send(&w, &token, "POST", &path, json!({"reseller": reseller}))
            .await
            .expect_error(404, "NOT_FOUND");
    }
    for user in [
        &tree.master_admin,
        &tree.sibling_admin,
        &tree.sibling_customer_admin,
        &foreign.reseller_staff,
        &foreign.customer_admin,
    ] {
        get(&w, &token, &format!("/users/{}", user.id))
            .await
            .expect_error(404, "NOT_FOUND");
        for (method, path, body) in actions(user.id) {
            send(&w, &token, method, &path, body)
                .await
                .expect_error(404, "NOT_FOUND");
        }
    }
    assert_eq!(state(&w).await, before);
}

// Blocks ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_block_is_lifted_only_from_the_same_height_or_above() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let manage = &["users:manage"][..];
    let (home, above) = (Home::Reseller(tree.reseller), Home::Master(tree.master));
    let (_, staff_a) = staff(&w, &reseller, home, manage).await;
    let (_, staff_b) = staff(&w, &reseller, home, manage).await;
    let (_, master_staff) = staff(&w, &master, above, manage).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    let victim = &tree.customer_staff;

    // Who blocks, one after the other; who then cannot lift it; who can.
    let cases = [
        ("staff over customer", vec![&staff_a], &customer, &staff_b),
        ("admin over staff", vec![&reseller], &staff_a, &master_staff),
        (
            "master's staff over the reseller below",
            vec![&master_staff],
            &reseller,
            &master_staff,
        ),
        (
            "master over its staff",
            vec![&master],
            &master_staff,
            &master,
        ),
        (
            "raised by the admin",
            vec![&staff_a, &reseller],
            &staff_a,
            &reseller,
        ),
        (
            "raised by the master's staff",
            vec![&reseller, &master_staff],
            &reseller,
            &master_staff,
        ),
        (
            "not lowered by a second block from below",
            vec![&reseller, &staff_a],
            &staff_a,
            &reseller,
        ),
    ];
    let path = format!("/users/{}", victim.id);
    for (case, blockers, lower, enough) in cases {
        for blocker in blockers {
            act(&w, blocker, victim.id, "block").await.expect(200);
        }
        let reply = act(&w, lower, victim.id, "restore").await;
        assert_eq!(
            (reply.status.as_u16(), reply.code()),
            (403, "FORBIDDEN"),
            "{case}"
        );
        let user = get(&w, lower, &path).await.expect(200);
        assert_eq!(user.data()["status"], "blocked", "{case}");
        let reply = act(&w, enough, victim.id, "restore").await;
        assert_eq!(reply.status, 200, "{case}: {}", reply.body);
        assert_eq!(reply.data()["status"], "active", "{case}");
    }
}

// Cancelled invitations -------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_cancelled_invitation_leaves_only_its_history() {
    const EMAIL: &str = "someone@example.com";
    let w = World::new().await;
    let (tree, other) = (w.tree().await, w.tree().await);
    let admin = w.sign_in(&tree.reseller_admin).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    let stranger = w.sign_in(&other.master_admin).await;
    let theirs = ("reseller", other.reseller);
    w.deliver().await;

    let tenant = ("customer", tree.customer);
    let reply = invite(&w, &admin, EMAIL, "CUSTOMER_STAFF", tenant).await;
    let id = id_of(reply.expect(201).data());
    let link = link_token(&w.deliver().await[0], "accept-invitation");
    invite(&w, &stranger, EMAIL, "RESELLER_STAFF", theirs)
        .await
        .expect_error(409, "CONFLICT");
    w.login(EMAIL, PASSWORD)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let attempt: Uuid =
        sqlx::query_scalar("SELECT id FROM identity.login_history WHERE user_id = $1")
            .bind(id)
            .fetch_one(&w.root)
            .await
            .unwrap();
    // This email is still waiting when the invitation is cancelled.
    act(&w, &admin, id, "invitation").await.expect(202);
    cancel(&w, &admin, id).await.expect(204);

    let sent = w.deliver().await;
    assert!(sent.is_empty(), "still sent: {}", sent.len());
    accept(&w, &link).await.expect_error(422, "INVALID_LINK");
    get(&w, &admin, &format!("/users/{id}"))
        .await
        .expect_error(404, "NOT_FOUND");
    cancel(&w, &admin, id).await.expect_error(404, "NOT_FOUND");
    let kept = "SELECT count(*) FROM identity.login_history WHERE id = $1 AND user_id IS NULL";
    assert_eq!(w.count(kept, attempt).await, 1);
    for token in [&admin, &customer] {
        let path = format!("/audit-logs?resource={id}");
        let reply = get(&w, token, &path).await.expect(200);
        let entries = reply.data().as_array().unwrap();
        let actions: Vec<&str> = entries
            .iter()
            .map(|entry| entry["action"].as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            ["user.invitation_cancelled", "user.invited", "user.invited"]
        );
        assert_eq!(entries[0]["detail"]["email"], EMAIL);
    }

    // The address is free, also for another tenant.
    let reply = invite(&w, &stranger, EMAIL, "RESELLER_STAFF", theirs).await;
    assert_ne!(id_of(reply.expect(201).data()), id);
    accept(&w, &link).await.expect_error(422, "INVALID_LINK");
    let link = link_token(&w.deliver().await[0], "accept-invitation");
    accept(&w, &link).await.expect(204);
    let token = w.login(EMAIL, PASSWORD).await.expect(200).token();
    let me = get(&w, &token, "/me").await.expect(200);
    assert_eq!(me.data()["tenant"]["id"], json!(other.reseller));
}

#[tokio::test]
#[ignore = "needs services"]
async fn invited_staff_with_permissions_can_be_cancelled_and_invited_again() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let tenant = ("reseller", tree.reseller);
    let again = async || {
        let reply = invite(&w, &admin, "s@example.com", "RESELLER_STAFF", tenant).await;
        let reply = reply.expect(201);
        assert_eq!(reply.data()["permissions"], json!([]));
        id_of(reply.data())
    };
    let id = again().await;
    grant(&w, &admin, id, &RESELLER_GRANTS).await.expect(200);
    cancel(&w, &admin, id).await.expect(204);
    let left = "SELECT count(*) FROM identity.user_permissions WHERE user_id = $1";
    assert_eq!(w.count(left, id).await, 0);
    again().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_blocked_invitation_is_cancelled_only_from_the_same_height_or_above() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let home = Home::Reseller(tree.reseller);
    let (_, staff_token) = staff(&w, &admin, home, &["users:manage"]).await;
    let people = Home::Customer(tree.customer);

    let user = invited(&w, people, "CUSTOMER_STAFF").await;
    act(&w, &staff_token, user.id, "block").await.expect(200);
    cancel(&w, &staff_token, user.id).await.expect(204);

    let user = invited(&w, people, "CUSTOMER_STAFF").await;
    act(&w, &admin, user.id, "block").await.expect(200);
    cancel(&w, &staff_token, user.id)
        .await
        .expect_error(403, "FORBIDDEN");
    get(&w, &admin, &format!("/users/{}", user.id))
        .await
        .expect(200);
    cancel(&w, &admin, user.id).await.expect(204);
}

#[tokio::test]
#[ignore = "needs services"]
async fn accounts_and_strangers_are_safe_from_cancelling() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let root = w.sign_in(&platform).await;
    let support = w.sign_in(&support).await;
    let master = w.sign_in(&tree.master_admin).await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let nobody = w.sign_in(&tree.customer_staff).await;
    let home = Home::Reseller(tree.reseller);
    let others = ["audit:read", "customers:manage", "users:support"];
    let (_, helper) = staff(&w, &admin, home, &others).await;
    let waiting = invited(&w, Home::Customer(tree.customer), "CUSTOMER_STAFF").await;
    act(&w, &admin, tree.customer_admin.id, "block")
        .await
        .expect(200);

    let before = state(&w).await;
    // Whoever has accepted stays, blocked or not.
    for (token, user) in [
        (&admin, &tree.reseller_staff),
        (&admin, &tree.customer_admin),
        (&master, &tree.reseller_admin),
        (&root, &tree.master_admin),
    ] {
        cancel(&w, token, user.id)
            .await
            .expect_error(409, "CONFLICT");
    }
    for (token, own) in [
        (&root, &platform),
        (&master, &tree.master_admin),
        (&admin, &tree.reseller_admin),
    ] {
        cancel(&w, token, own.id)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    for token in [&support, &helper, &nobody] {
        cancel(&w, token, waiting.id)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    assert_eq!(state(&w).await, before);
}

/// The sign-in has read the user but not yet written the history.
#[tokio::test]
#[ignore = "needs services"]
async fn a_sign_in_while_the_invitation_is_cancelled_is_an_ordinary_failure() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let user = invited(&w, Home::Customer(tree.customer), "CUSTOMER_STAFF").await;

    let reply = held_at_the_counter(&w, w.login(&user.email, PASSWORD), async {
        cancel(&w, &admin, user.id).await.expect(204);
    })
    .await;
    reply.expect_error(401, "INVALID_CREDENTIALS");
}

// Users of one tenant ---------------------------------------------------------

/// All pages of a list, in the order they came.
async fn all_pages(w: &World, token: &str, filter: &str) -> Vec<Uuid> {
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let path = format!("/users?limit=2&{filter}{cursor}");
        let page = get(w, token, &path).await.expect(200);
        let items = ids(&page);
        assert!(items.len() <= 2);
        seen.extend(items);
        match page.body["page"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => return seen,
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn users_of_one_tenant_are_listed_alone() {
    let w = World::new().await;
    let (tree, _other): (Tree, Tree) = (w.tree().await, w.tree().await);
    let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let mut tenants = [
        ("reseller", tree.master, vec![tree.master_admin.id]),
        (
            "reseller",
            tree.reseller,
            vec![tree.reseller_admin.id, tree.reseller_staff.id],
        ),
        (
            "customer",
            tree.customer,
            vec![tree.customer_admin.id, tree.customer_staff.id],
        ),
    ];
    let homes = [
        (Home::Master(tree.master), "RESELLER_STAFF"),
        (Home::Reseller(tree.reseller), "RESELLER_STAFF"),
        (Home::Customer(tree.customer), "CUSTOMER_STAFF"),
    ];
    // Three more each, who have not accepted.
    let mut waiting = Vec::new();
    for ((_, _, users), (home, role)) in tenants.iter_mut().zip(homes) {
        let mut new = Vec::new();
        for _ in 0..3 {
            new.push(invited(&w, home, role).await.id);
        }
        users.extend(&new);
        // Newest first.
        users.reverse();
        new.reverse();
        waiting.push(new);
    }
    let empty = w.customer(Some(tree.reseller)).await;

    let root = w.sign_in(&platform).await;
    let support = w.sign_in(&support).await;
    let support = w.opened(&support, tree.customer).await;
    let master = w.sign_in(&tree.master_admin).await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    // Each caller and the first tenant of the list above that they reach.
    for (token, first) in [
        (&root, 0),
        (&support, 2),
        (&master, 0),
        (&reseller, 1),
        (&customer, 2),
    ] {
        for (index, (kind, id, users)) in tenants.iter().enumerate() {
            let filter = format!("{kind}={id}");
            if index < first {
                get(&w, token, &format!("/users?{filter}"))
                    .await
                    .expect_error(404, "NOT_FOUND");
                continue;
            }
            assert_eq!(&all_pages(&w, token, &filter).await, users, "{filter}");
            let only = format!("{filter}&status=invited");
            assert_eq!(all_pages(&w, token, &only).await, waiting[index], "{only}");
            let none = format!("{filter}&status=blocked");
            assert!(all_pages(&w, token, &none).await.is_empty(), "{none}");
        }
        let both = format!(
            "/users?reseller={}&customer={}",
            tree.reseller, tree.customer
        );
        get(&w, token, &both)
            .await
            .expect_error(422, "VALIDATION_FAILED");
        // The ID of one kind does not work as the other.
        for wrong in [
            format!("/users?reseller={}", tree.customer),
            format!("/users?customer={}", tree.reseller),
        ] {
            get(&w, token, &wrong).await.expect_error(404, "NOT_FOUND");
        }
    }
    for token in [&root, &reseller] {
        let filter = format!("customer={empty}");
        assert!(all_pages(&w, token, &filter).await.is_empty());
    }
}
