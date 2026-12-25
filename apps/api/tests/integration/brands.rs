//! Brands, seen by a reseller who wants to pass for somebody else.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    database::scoped,
    world::{
        ADMIN_PORTAL, BRANDS, Home, PASSWORD, PORTAL, RESELLER_PORTAL, Reply, Tree, User, WEBMAIL,
        World, link_token,
    },
};

/// Carries a comment with a script.
pub const PNG: &[u8] = include_bytes!("../../../../crates/brands/samples/rgba.png");
const JPEG: &[u8] = include_bytes!("../../../../crates/brands/samples/baseline.jpg");
const SVG: &[u8] = b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>";

fn origin(subdomain: &str) -> String {
    format!("https://{subdomain}.{BRANDS}")
}

fn brand(name: &str, subdomain: Option<&str>) -> Value {
    json!({"name": name, "color": "#1D4ED8", "subdomain": subdomain})
}

async fn put(w: &World, token: &str, of: Uuid, body: Value) -> Reply {
    w.call("PUT", &format!("/api/v1/brands/{of}"))
        .token(token)
        .json(body)
        .send()
        .await
}

async fn public(w: &World, host: &str) -> Reply {
    w.get(&format!("/api/v1/brand?host={host}"))
        .send()
        .await
        .expect(200)
}

async fn refresh_from(w: &World, cookie: &str, origin: &str) -> Reply {
    w.call("POST", "/api/v1/auth/refresh")
        .header("cookie", &format!("__Host-rm_refresh={cookie}"))
        .header("origin", origin)
        .send()
        .await
}

/// The email about a new password for this user, asked for by somebody who
/// forges everything a request says about itself.
async fn reset_mail(w: &World, user: &User) -> resellermail_notifications::Message {
    w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
        .header("host", "evil.test")
        .header("origin", "https://evil.test")
        .header("referer", "https://evil.test/")
        .header("forwarded", "host=evil.test")
        .header("x-forwarded-host", "evil.test")
        .header("x-forwarded-proto", "http")
        .send()
        .await
        .expect(202);
    let mut sent = w.deliver().await;
    assert_eq!(sent.len(), 1);
    sent.remove(0)
}

struct Branded {
    tree: Tree,
    reseller: String,
    master: String,
    platform: String,
}

/// The master is Northwind, its reseller Acme, the sibling has no brand.
async fn branded(w: &World) -> Branded {
    let tree = w.tree().await;
    let reseller = w.sign_in(&tree.reseller_admin).await;
    let master = w.sign_in(&tree.master_admin).await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let platform = w.sign_in(&admin).await;
    put(
        w,
        &master,
        tree.master,
        brand("Northwind", Some("northwind")),
    )
    .await
    .expect(200);
    put(
        w,
        &reseller,
        tree.reseller,
        brand("Acme Hosting", Some("acme")),
    )
    .await
    .expect(200);
    Branded {
        tree,
        reseller,
        master,
        platform,
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn customers_see_the_nearest_brand() {
    let w = World::new().await;
    let b = branded(&w).await;
    let shown = async |token: &str| {
        let reply = w.get("/api/v1/me/brand").token(token).send().await;
        let data = reply.expect(200).data().clone();
        ["name", "portal_url", "webmail_url"].map(|field| data[field].as_str().unwrap().to_owned())
    };
    let mine = async |user: &User| shown(&w.sign_in(user).await).await;
    let is = |name: &str, url: &str, webmail: &str| [name, url, webmail].map(str::to_owned);
    let t = &b.tree;
    assert_eq!(
        mine(&t.customer_admin).await,
        is("Acme Hosting", &origin("acme"), &origin("acme-mail"))
    );
    // Without a brand of its own the one of the master.
    let northwind = is("Northwind", &origin("northwind"), &origin("northwind-mail"));
    assert_eq!(mine(&t.sibling_customer_admin).await, northwind);
    assert_eq!(mine(&t.master_customer_admin).await, northwind);
    // Those who sell use their portal, under the name of the platform.
    let seller = is("ResellerMail", RESELLER_PORTAL, WEBMAIL);
    assert_eq!(mine(&t.reseller_staff).await, seller);
    assert_eq!(shown(&b.master).await, seller);
    let direct = w.customer(None).await;
    let direct = w.user(Home::Customer(direct), "CUSTOMER_ADMIN").await;
    assert_eq!(mine(&direct).await, is("ResellerMail", PORTAL, WEBMAIL));

    // The platform has a brand as well.
    let platform = async |token: &str, body: Value| {
        w.call("PUT", "/api/v1/brands/platform")
            .token(token)
            .json(body)
            .send()
            .await
    };
    platform(&b.platform, brand("Contoso Cloud", None))
        .await
        .expect(200);
    assert_eq!(mine(&direct).await, is("Contoso Cloud", PORTAL, WEBMAIL));
    assert_eq!(mine(&t.customer_admin).await[0], "Acme Hosting");
    platform(&b.platform, brand("Contoso Cloud", Some("contoso")))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    for token in [&b.reseller, &b.master] {
        w.get("/api/v1/brands/platform")
            .token(token)
            .send()
            .await
            .expect_error(404, "NOT_FOUND");
        platform(token, brand("Mine", None))
            .await
            .expect_error(404, "NOT_FOUND");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_the_reseller_itself_and_the_platform_change_a_brand() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    // The master sees it and can do no more.
    let path = format!("/api/v1/brands/{}", t.reseller);
    let seen = w.get(&path).token(&b.master).send().await.expect(200);
    assert_eq!(seen.data()["own"]["name"], "Acme Hosting");
    put(&w, &b.master, t.reseller, brand("Taken over", None))
        .await
        .expect_error(403, "FORBIDDEN");
    for method in ["DELETE", "PUT"] {
        w.call(method, &format!("{path}/logo"))
            .token(&b.master)
            .file("image/png", PNG)
            .send()
            .await
            .expect_error(403, "FORBIDDEN");
    }
    put(
        &w,
        &b.platform,
        t.reseller,
        brand("Acme Post", Some("acme")),
    )
    .await
    .expect(200);
    assert!(w.audited("brand.changed", t.reseller).await);

    // The row policies alone.
    let mut tx = scoped(&w, &format!("reseller:{}", t.master)).await;
    let changed = sqlx::query("UPDATE reseller.brands SET name = 'X' WHERE reseller_id = $1")
        .bind(t.reseller)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 0);
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM reseller.brands")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(seen, 2);
    drop(tx);
    for scope in [
        format!("customer:{}", t.customer),
        format!("reseller:{}", t.sibling),
    ] {
        let mut tx = scoped(&w, &scope).await;
        for table in ["brands", "subdomains", "brand_blocks", "support_contacts"] {
            let sql = format!("SELECT count(*) FROM reseller.{table}");
            let seen: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(seen, 0, "{table}");
        }
        // The function answers only about what is in the scope.
        let foreign: i64 =
            sqlx::query_scalar("SELECT count(*) FROM reseller.applicable_brand(NULL, $1)")
                .bind(t.reseller)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(foreign, 0);
    }
    // Nobody switches a brand off or gives an address back by himself.
    for (sql, code) in [
        (
            "INSERT INTO reseller.brand_blocks (reseller_id, reason, blocked_by)
             VALUES ($1, 'x', $1)",
            "42501",
        ),
        (
            "DELETE FROM reseller.subdomains WHERE reseller_id = $1",
            "42501",
        ),
        ("UPDATE reseller.subdomains SET reseller_id = $1", "42501"),
        (
            "INSERT INTO reseller.brands (reseller_id, name, name_key, color)
             VALUES (NULL, 'x', $1::text, '#000000')",
            "42501",
        ),
    ] {
        let mut tx = scoped(&w, &format!("reseller:{}", t.reseller)).await;
        let refused = sqlx::query(sql).bind(t.reseller).execute(&mut *tx).await;
        let error = refused.unwrap_err();
        let found = error.as_database_error().unwrap().code().unwrap();
        assert_eq!(found, code, "{sql}: {error}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn staff_need_the_permission() {
    let w = World::new().await;
    let tree = w.tree().await;
    let staff = w.sign_in(&tree.reseller_staff).await;
    let body = brand("Acme Hosting", None);
    put(&w, &staff, tree.reseller, body.clone())
        .await
        .expect_error(403, "FORBIDDEN");
    sqlx::query(
        "INSERT INTO identity.user_permissions (user_id, role, tenant_kind, permission, granted_by)
         VALUES ($1, 'RESELLER_STAFF', 'reseller', 'branding:manage', $2)",
    )
    .bind(tree.reseller_staff.id)
    .bind(tree.reseller_admin.id)
    .execute(&w.root)
    .await
    .unwrap();
    let staff = w.sign_in(&tree.reseller_staff).await;
    put(&w, &staff, tree.reseller, body).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_brand_cannot_imitate_another() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    let attacker = w.sign_in(&t.sibling_admin).await;
    for (field, body) in [
        ("name", brand("Acme Hosting", None)),
        ("name", brand("ACME-HOSTING", None)),
        ("name", brand("Acrne H0st1ng", None)),
        ("name", brand("\u{c1}cme Hosting", None)),
        // The address of another brand as a name, and the reverse.
        ("name", brand("Acme", None)),
        ("subdomain", brand("Other", Some("acme-hosting"))),
        ("name", brand("ResellerMail", None)),
        ("name", brand("Reseller Mail Billing", None)),
        ("name", brand("Support", None)),
        ("name", brand("\u{410}cme Hosting", None)),
        ("name", brand("Acme\r\nBcc: x@evil.test", None)),
        ("name", brand("Acme <a@bank.test>", None)),
        ("name", brand("<script>alert(1)</script>", None)),
        ("name", brand("login.bank.test", None)),
        ("subdomain", brand("Other", Some("acme"))),
        ("subdomain", brand("Other", Some("acrne"))),
        // The webmail of the other brand, and what looks like it.
        ("subdomain", brand("Other", Some("acme-mail"))),
        ("subdomain", brand("Other", Some("acmemail"))),
        ("subdomain", brand("Other", Some("other-mail"))),
        ("subdomain", brand("Other", Some("webmail"))),
        ("subdomain", brand("Other", Some("admin"))),
        ("subdomain", brand("Other", Some("mx1"))),
        ("subdomain", brand("Other", Some("xn--cme-6cd"))),
        ("subdomain", brand("Other", Some("a.acme"))),
        ("subdomain", brand("Other", Some("resellermail-login"))),
        ("color", json!({"name": "Other", "color": "#777777"})),
        (
            "color",
            json!({"name": "Other", "color": "red;background:url(//evil.test)"}),
        ),
    ] {
        let reply = put(&w, &attacker, t.sibling, body.clone()).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(
            !reply.body["error"]["fields"][field].is_null(),
            "{body} {}",
            reply.body
        );
    }
    // Two at the same moment: one gets the name.
    let (one, two) = tokio::join!(
        put(
            &w,
            &attacker,
            t.sibling,
            brand("Fabrikam", Some("fabrikam"))
        ),
        put(&w, &b.master, t.master, brand("Fabrikam", Some("fabrikam")))
    );
    let mut codes = [one.status.as_u16(), two.status.as_u16()];
    codes.sort_unstable();
    assert_eq!(codes, [200, 422]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_address_stays_with_its_reseller() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    let acme = |subdomain| brand("Acme Hosting", subdomain);
    let changed = put(&w, &b.reseller, t.reseller, acme(Some("acme-post")))
        .await
        .expect(200);
    assert_eq!(changed.data()["subdomains"][0]["name"], "acme-post");
    assert_eq!(changed.data()["subdomains"][1]["current"], false);

    // The old one still leads to the same brand, and says where it is now.
    let old = public(&w, &format!("acme.{BRANDS}")).await;
    assert_eq!(old.data()["name"], "Acme Hosting");
    assert_eq!(old.data()["portal_url"], origin("acme-post"));

    // Also after the brand has gone from it and the reseller was closed.
    put(&w, &b.reseller, t.reseller, acme(None))
        .await
        .expect(200);
    sqlx::query("UPDATE reseller.resellers SET status = 'closed' WHERE id = $1")
        .bind(t.reseller)
        .execute(&w.root)
        .await
        .unwrap();
    let attacker = w.sign_in(&t.sibling_admin).await;
    for name in ["acme", "acme-post"] {
        put(&w, &attacker, t.sibling, brand("Other", Some(name)))
            .await
            .expect_error(422, "VALIDATION_FAILED");
        let check = w
            .get(&format!("/api/v1/subdomains?name={name}"))
            .token(&attacker)
            .send()
            .await
            .expect(200);
        assert_eq!(check.data()["free"], false);
        // Not whose it is.
        assert!(!check.body.to_string().contains(&t.reseller.to_string()));
    }

    // Only a few for each.
    for name in ["one-x", "two-x", "three-x", "four-x", "five-x"] {
        put(&w, &attacker, t.sibling, brand("Other", Some(name)))
            .await
            .expect(200);
    }
    put(&w, &attacker, t.sibling, brand("Other", Some("six-x")))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    // Going back is always possible.
    let back = put(&w, &attacker, t.sibling, brand("Other", Some("two-x")))
        .await
        .expect(200);
    assert_eq!(back.data()["subdomains"][0]["name"], "two-x");
}

#[tokio::test]
#[ignore = "needs services"]
async fn says_whether_an_address_is_free() {
    let w = World::new().await;
    let b = branded(&w).await;
    let check = async |name: &str| {
        w.get(&format!("/api/v1/subdomains?name={name}"))
            .token(&b.reseller)
            .send()
            .await
    };
    let free = check("fabrikam").await.expect(200);
    assert_eq!(free.data()["free"], true);
    assert_eq!(free.data()["url"], origin("fabrikam"));
    assert_eq!(check("acme").await.data()["free"], true, "one's own");
    for name in ["northwind", "login", "new-mail", "xn--a", "A", ""] {
        let reply = check(name).await.expect(200);
        assert_eq!(reply.data()["free"], false, "{name}");
        assert!(reply.data()["reason"].is_string());
    }
    // Nobody can go through a dictionary.
    let mut last = 200;
    for _ in 0..70 {
        last = check("fabrikam").await.status.as_u16();
    }
    assert_eq!(last, 429);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_public_look_depends_on_the_host_alone() {
    let w = World::new().await;
    let b = branded(&w).await;
    let acme = public(&w, &format!("acme.{BRANDS}")).await;
    assert_eq!(acme.data()["name"], "Acme Hosting");
    assert_eq!(acme.data()["is_brand"], true);
    assert_eq!(acme.data()["colors"]["color"], "#1d4ed8");
    assert_eq!(acme.data()["colors"]["text_color"], "#ffffff");
    assert_eq!(acme.data()["portal_url"], origin("acme"));
    assert_eq!(acme.headers["cache-control"], "public, max-age=60");
    for id in [b.tree.reseller, b.tree.master] {
        assert!(!acme.body.to_string().contains(&id.to_string()));
    }
    // The headers say something else than the parameter: only that counts, or a
    // cache would keep one brand under the address of another.
    let forged = w
        .get(&format!("/api/v1/brand?host=acme.{BRANDS}"))
        .header("host", &format!("northwind.{BRANDS}"))
        .header("x-forwarded-host", &format!("northwind.{BRANDS}"))
        .header("origin", &origin("northwind"))
        .send()
        .await;
    assert_eq!(forged.body, acme.body);

    assert_eq!(
        public(&w, &format!("ACME.{BRANDS}:443")).await.data()["name"],
        "Acme Hosting"
    );
    let unknown = public(&w, "evil.test").await;
    assert_eq!(unknown.data()["name"], "ResellerMail");
    assert_eq!(unknown.data()["is_brand"], false);
    for host in [
        "",
        BRANDS,
        &format!("nobody.{BRANDS}"),
        &format!("x.acme.{BRANDS}"),
        &format!("acme.{BRANDS}.evil.test"),
        &format!("acme.{BRANDS}@evil.test"),
        "%27%20OR%201=1--",
    ] {
        // Not even whether an address was ever used.
        assert_eq!(public(&w, host).await.body, unknown.body, "{host}");
    }
    let customers = public(&w, "portal.test").await;
    assert_eq!(customers.data()["portal_url"], PORTAL);
    assert_eq!(customers.data()["is_brand"], false);
    // Everything else stays out of caches.
    let me = w.get("/api/v1/me/brand").token(&b.reseller).send().await;
    assert_eq!(me.headers["cache-control"], "no-store");
    let error = w.get("/api/v1/brand?host=%00").send().await;
    assert_eq!(error.expect(422).headers["cache-control"], "no-store");
}

#[tokio::test]
#[ignore = "needs services"]
async fn sessions_continue_only_at_our_portals() {
    let w = World::new().await;
    let b = branded(&w).await;
    // An address without a brand is none of ours either.
    sqlx::query(
        "INSERT INTO reseller.subdomains (name, name_key, reseller_id, current)
         VALUES ('empty', 'empty', $1, true)",
    )
    .bind(b.tree.sibling)
    .execute(&w.root)
    .await
    .unwrap();
    let signed_in = w.sign_in_reply(&b.tree.customer_admin).await;
    let mut cookie = signed_in.cookie().unwrap();
    for bad in [
        &origin("nobody"),
        &origin("empty"),
        &origin("x.acme"),
        // Webmail shares nothing with the portals.
        &origin("acme-mail"),
        WEBMAIL,
        &format!("https://{BRANDS}"),
        &format!("http://acme.{BRANDS}"),
        &format!("https://acme.{BRANDS}:8443"),
        &format!("https://acme.{BRANDS}/"),
        &format!("https://acme.{BRANDS}.evil.test"),
        &format!("https://acme{BRANDS}"),
        "null",
        "",
    ] {
        refresh_from(&w, &cookie, bad)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    for good in [
        PORTAL,
        ADMIN_PORTAL,
        RESELLER_PORTAL,
        &origin("acme"),
        &origin("northwind"),
    ] {
        let reply = refresh_from(&w, &cookie, good).await.expect(200);
        // The cookie belongs to this host alone.
        let sent = reply.headers["set-cookie"].to_str().unwrap().to_lowercase();
        assert!(!sent.contains("domain"), "{sent}");
        for part in ["; httponly", "; secure", "; samesite=strict"] {
            assert!(sent.contains(part), "{sent}");
        }
        cookie = reply.cookie().unwrap();
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn emails_lead_to_the_portal_of_the_recipient() {
    let w = World::new().await;
    let b = branded(&w).await;
    w.deliver().await;
    let t = &b.tree;
    let staff = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let direct = w.customer(None).await;
    let direct = w.user(Home::Customer(direct), "CUSTOMER_ADMIN").await;
    let (acme, northwind) = (origin("acme"), origin("northwind"));
    for (user, portal, name) in [
        (&staff, ADMIN_PORTAL, None),
        (&t.master_admin, RESELLER_PORTAL, None),
        (&t.reseller_staff, RESELLER_PORTAL, None),
        (&t.customer_admin, &acme, Some("Acme Hosting")),
        (&t.sibling_customer_admin, &northwind, Some("Northwind")),
        (&direct, PORTAL, None),
    ] {
        let mail = reset_mail(&w, user).await;
        assert!(
            mail.text
                .contains(&format!("{portal}/reset-password#token=")),
            "{} {}",
            user.role,
            mail.text
        );
        assert!(!mail.text.contains("evil"));
        assert_eq!(mail.from_name.as_deref(), name);
        let product = name.unwrap_or("ResellerMail");
        assert_eq!(mail.subject, format!("Reset your {product} password"));
        if name.is_some() {
            assert!(!mail.text.contains("ResellerMail"), "{}", mail.text);
        }
    }

    // Invited by somebody who cannot see the reseller: another customer admin.
    let customer = w.sign_in(&t.customer_admin).await;
    w.deliver().await;
    w.post(
        "/api/v1/users",
        json!({"email": "new@acme.test", "display_name": "N", "role": "CUSTOMER_STAFF",
               "tenant": {"kind": "customer", "id": t.customer}}),
    )
    .token(&customer)
    .header("host", "evil.test")
    .header("origin", "https://evil.test")
    .send()
    .await
    .expect(201);
    let mail = w.deliver().await.remove(0);
    assert_eq!(mail.subject, "Your Acme Hosting account");
    assert!(
        mail.text
            .contains(&format!("{acme}/accept-invitation#token="))
    );
    assert!(!mail.text.contains("ResellerMail"), "{}", mail.text);
    // The link works.
    w.post(
        "/api/v1/auth/invitation/accept",
        json!({"token": link_token(&mail, "accept-invitation"), "password": PASSWORD}),
    )
    .send()
    .await
    .expect(204);
}

#[tokio::test]
#[ignore = "needs services"]
async fn customers_of_a_brand_never_read_the_name_of_the_platform() {
    let w = World::new().await;
    let b = branded(&w).await;
    let customer = w.sign_in(&b.tree.customer_admin).await;
    w.deliver().await;
    for new in ["free@acme.test", &b.tree.sibling_customer_admin.email] {
        w.post(
            "/api/v1/me/email",
            json!({"email": new, "current_password": PASSWORD}),
        )
        .token(&customer)
        .send()
        .await
        .expect(202);
        let mails = w.deliver().await;
        assert_eq!(mails.len(), 2, "{new}");
        for mail in mails {
            assert!(!mail.text.contains("ResellerMail"), "{}", mail.text);
            assert_eq!(mail.from_name.as_deref(), Some("Acme Hosting"));
        }
    }

    // What the app for the codes shows.
    let issuer = async |token: &str| {
        let code = w.setup_code(token).await;
        let body = json!({"password": PASSWORD, "email_code": code});
        let setup = w
            .post("/api/v1/me/mfa/setup", body)
            .token(token)
            .send()
            .await
            .expect(200);
        let url = setup.data()["otpauth_url"].as_str().unwrap().to_owned();
        url.split("issuer=").nth(1).unwrap().replace("%20", " ")
    };
    assert_eq!(issuer(&customer).await, "Acme Hosting");
    let direct = w.customer(None).await;
    let direct = w.user(Home::Customer(direct), "CUSTOMER_ADMIN").await;
    let direct = w.sign_in(&direct).await;
    assert_eq!(issuer(&direct).await, "ResellerMail");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_moved_customer_changes_everything_at_once() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    let sibling = w.sign_in(&t.sibling_admin).await;
    put(&w, &sibling, t.sibling, brand("Fabrikam", Some("fabrikam")))
        .await
        .expect(200);
    for (token, email) in [
        (&b.reseller, "help@acme.test"),
        (&sibling, "help@fabrikam.test"),
    ] {
        w.call("PUT", "/api/v1/me/support-contact")
            .token(token)
            .json(json!({"email": email}))
            .send()
            .await
            .expect(200);
    }
    let user = w.sign_in(&t.customer_admin).await;
    let look = async || {
        let brand = w.get("/api/v1/me/brand").token(&user).send().await;
        let support = w.get("/api/v1/me/support").token(&user).send().await;
        let (brand, support) = (brand.expect(200), support.expect(200));
        [
            &brand.data()["name"],
            &brand.data()["portal_url"],
            &support.data()["name"],
            &support.data()["contact"]["email"],
        ]
        .map(|value| value.as_str().unwrap().to_owned())
    };
    let (acme, fabrikam) = (origin("acme"), origin("fabrikam"));
    assert_eq!(
        look().await,
        ["Acme Hosting", &acme, "Acme Hosting", "help@acme.test"]
    );
    w.post(
        &format!("/api/v1/customers/{}/move", t.customer),
        json!({"reseller": t.sibling}),
    )
    .token(&b.master)
    .send()
    .await
    .expect(200);
    assert_eq!(
        look().await,
        ["Fabrikam", &fabrikam, "Fabrikam", "help@fabrikam.test"]
    );
    w.deliver().await;
    let mail = reset_mail(&w, &t.customer_admin).await;
    assert!(mail.text.contains(&fabrikam));
    assert_eq!(mail.from_name.as_deref(), Some("Fabrikam"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_platform_switches_a_brand_off() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    w.call("PUT", &format!("/api/v1/brands/{}/logo", t.reseller))
        .token(&b.reseller)
        .file("image/png", PNG)
        .send()
        .await
        .expect(200);
    w.call("PUT", "/api/v1/me/support-contact")
        .token(&b.reseller)
        .json(json!({"phone": "+91 98765 43210", "help_url": "https://help.acme.test/"}))
        .send()
        .await
        .expect(200);
    let look = public(&w, &format!("acme.{BRANDS}")).await;
    let logo = look.data()["logo_url"].as_str().unwrap().to_owned();
    w.get(&logo).send().await.expect(200);
    let cookie = w.sign_in_reply(&t.customer_admin).await.cookie().unwrap();

    let path = format!("/api/v1/brands/{}/block", t.reseller);
    let block = async |method: &str, token: &str, reason: &str| {
        w.call(method, &path)
            .token(token)
            .json(json!({"reason": reason}))
            .send()
            .await
    };
    for token in [&b.reseller, &b.master] {
        for method in ["POST", "DELETE"] {
            block(method, token, "x")
                .await
                .expect_error(403, "FORBIDDEN");
        }
    }
    for (method, reason, status, code) in [
        ("DELETE", "", 409, "CONFLICT"),
        ("POST", " ", 422, "VALIDATION_FAILED"),
    ] {
        block(method, &b.platform, reason)
            .await
            .expect_error(status, code);
    }
    block("POST", &b.platform, "Imitates a bank")
        .await
        .expect(204);
    block("POST", &b.platform, "Again")
        .await
        .expect_error(409, "CONFLICT");
    assert!(w.audited("brand.blocked", t.reseller).await);

    // Nothing of it is left anywhere, whatever the reseller does now.
    put(
        &w,
        &b.reseller,
        t.reseller,
        brand("Acme Two", Some("acme-two")),
    )
    .await
    .expect(200);
    let settings = w
        .get(&format!("/api/v1/brands/{}", t.reseller))
        .token(&b.reseller)
        .send()
        .await
        .expect(200);
    assert_eq!(settings.data()["blocked"]["reason"], "Imitates a bank");
    assert_eq!(settings.data()["own"]["name"], "Acme Two");
    assert_eq!(settings.data()["applies"]["name"], "Northwind");
    for name in ["acme", "acme-two"] {
        let look = public(&w, &format!("{name}.{BRANDS}")).await;
        assert_eq!(look.data()["name"], "ResellerMail");
        assert_eq!(look.data()["is_brand"], false);
        refresh_from(&w, &cookie, &origin(name))
            .await
            .expect_error(403, "FORBIDDEN");
    }
    w.get(&logo).send().await.expect_error(404, "NOT_FOUND");
    let live = resellermail_brands::live(w.auth.db()).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].name, "Northwind");
    w.deliver().await;
    let mail = reset_mail(&w, &t.customer_admin).await;
    assert!(mail.text.contains(&origin("northwind")));
    // The customers can still reach their reseller, by its registered name and
    // without the link.
    let user = w.sign_in(&t.customer_admin).await;
    let support = w.get("/api/v1/me/support").token(&user).send().await;
    let support = support.expect(200);
    assert_eq!(support.data()["name"], "R");
    assert_eq!(support.data()["contact"]["phone"], "+91 98765 43210");
    assert_eq!(support.data()["contact"]["help_url"], Value::Null);

    block("DELETE", &b.platform, "").await.expect(204);
    assert!(w.audited("brand.unblocked", t.reseller).await);
    assert_eq!(
        public(&w, &format!("acme.{BRANDS}")).await.data()["name"],
        "Acme Two"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_the_brands_for_a_worker() {
    let w = World::new().await;
    assert!(
        resellermail_brands::live(w.auth.db())
            .await
            .unwrap()
            .is_empty()
    );
    let b = branded(&w).await;
    w.call("PUT", "/api/v1/brands/platform")
        .token(&b.platform)
        .json(brand("Contoso Cloud", None))
        .send()
        .await
        .expect(200);
    let reseller = b.tree.reseller;
    w.call("PUT", &format!("/api/v1/brands/{reseller}/logo"))
        .token(&b.reseller)
        .file("image/png", PNG)
        .send()
        .await
        .expect(200);
    let body = brand("Acme Hosting", Some("acme-post"));
    put(&w, &b.reseller, reseller, body).await.expect(200);

    let live = resellermail_brands::live(w.auth.db()).await.unwrap();
    assert_eq!(live.len(), 3);
    assert_eq!(
        (live[0].reseller_id, live[0].subdomain.as_ref()),
        (None, None)
    );
    let acme = live
        .iter()
        .find(|brand| brand.reseller_id == Some(reseller));
    let acme = acme.unwrap();
    assert_eq!(acme.name, "Acme Hosting");
    assert_eq!(acme.colors.color, "#1d4ed8");
    assert_eq!(acme.subdomain.as_deref(), Some("acme-post"));
    assert_eq!(acme.old_subdomains, ["acme"]);
    let logo = acme.logo.as_ref().unwrap();
    assert_eq!((logo.kind.as_str(), logo.hash.len()), ("image/png", 64));
    let look = public(&w, &format!("acme.{BRANDS}")).await;
    let url = look.data()["logo_url"].as_str().unwrap();
    assert!(url.ends_with(&logo.hash));
    assert_eq!(w.get(url).send().await.bytes, logo.bytes);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_brand_of_a_suspended_reseller_goes_on() {
    let w = World::new().await;
    let b = branded(&w).await;
    let t = &b.tree;
    for status in ["suspended", "closed"] {
        sqlx::query("UPDATE reseller.resellers SET status = $2 WHERE id = $1")
            .bind(t.reseller)
            .bind(status)
            .execute(&w.root)
            .await
            .unwrap();
        let look = public(&w, &format!("acme.{BRANDS}")).await;
        assert_eq!(look.data()["name"], "Acme Hosting", "{status}");
        // The reseller itself cannot change it any more.
        put(&w, &b.reseller, t.reseller, brand("Bye", None))
            .await
            .expect_error(401, "UNAUTHENTICATED");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn logos_are_images_and_nothing_else() {
    let w = World::new().await;
    let b = branded(&w).await;
    let path = format!("/api/v1/brands/{}/logo", b.tree.reseller);
    let upload = async |kind: &str, bytes: &[u8]| {
        w.call("PUT", &path)
            .token(&b.reseller)
            .file(kind, bytes)
            .send()
            .await
    };
    let html = [PNG, b"<script>alert(1)</script>"].concat();
    for (kind, bytes) in [
        ("image/svg+xml", SVG),
        ("image/png", SVG),
        ("text/html", PNG),
        ("image/jpeg", PNG),
        ("image/png; charset=x", PNG),
        ("image/png", &PNG[..60]),
        ("image/png", b""),
        ("image/png", &[0; 210_000]),
    ] {
        upload(kind, bytes)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    let clean = upload("image/png", PNG).await.expect(200);
    let url = clean.data()["own"]["logo_url"].as_str().unwrap().to_owned();
    // What was hidden behind the end is not stored.
    let same = upload("image/png", &html).await.expect(200);
    assert_eq!(same.data()["own"]["logo_url"], url.as_str());

    let logo = w.get(&url).send().await.expect(200);
    assert!(logo.bytes.starts_with(b"\x89PNG"));
    assert!(!String::from_utf8_lossy(&logo.bytes).contains("script"));
    for (name, value) in [
        ("content-type", "image/png"),
        ("x-content-type-options", "nosniff"),
        ("content-disposition", "inline"),
        ("content-security-policy", "default-src 'none'; sandbox"),
        ("cache-control", "public, max-age=3600"),
    ] {
        assert_eq!(logo.headers[name], value);
    }
    let other = upload("image/jpeg", JPEG).await.expect(200);
    let other = other.data()["own"]["logo_url"].as_str().unwrap().to_owned();
    assert_ne!(other, url);
    for gone in [
        url.as_str(),
        "/api/v1/brand/logo/x",
        "/api/v1/brand/logo/%27",
        "/api/v1/brand/logo/%ff",
    ] {
        w.get(gone).send().await.expect_error(404, "NOT_FOUND");
    }
    for _ in 0..2 {
        w.call("DELETE", &path)
            .token(&b.reseller)
            .send()
            .await
            .expect(204);
    }
    w.get(&other).send().await.expect_error(404, "NOT_FOUND");
    let removed = w
        .count(
            "SELECT count(*) FROM audit.audit_logs
             WHERE action = 'brand.logo_removed' AND resource_id = $1",
            b.tree.reseller,
        )
        .await;
    assert_eq!(removed, 1);

    // First a name, then a logo.
    let sibling = w.sign_in(&b.tree.sibling_admin).await;
    w.call("PUT", &format!("/api/v1/brands/{}/logo", b.tree.sibling))
        .token(&sibling)
        .file("image/png", PNG)
        .send()
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn support_is_whoever_sells() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let platform = w.sign_in(&admin).await;
    let master = w.sign_in(&tree.master_admin).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    let enter = async |token: &str, body: Value| {
        w.call("PUT", "/api/v1/me/support-contact")
            .token(token)
            .json(body)
            .send()
            .await
    };
    let ask = async |token: &str| {
        let reply = w.get("/api/v1/me/support").token(token).send().await;
        reply.expect(200).data().clone()
    };
    enter(&platform, json!({"email": "help@platform.test"}))
        .await
        .expect(200);
    enter(
        &master,
        json!({"email": "help@master.test", "opening_hours": "Mon to Fri"}),
    )
    .await
    .expect(200);

    // The reseller has entered nothing: that is said, and nobody above named.
    let answer = ask(&customer).await;
    assert_eq!(answer, json!({"name": "R", "contact": null}));

    let reseller = w.sign_in(&tree.reseller_admin).await;
    assert_eq!(ask(&reseller).await["contact"]["email"], "help@master.test");
    assert_eq!(ask(&master).await["contact"]["email"], "help@platform.test");
    assert_eq!(ask(&master).await["name"], "ResellerMail");
    assert_eq!(ask(&platform).await, Value::Null);
    let direct = w.customer(None).await;
    let direct = w.user(Home::Customer(direct), "CUSTOMER_ADMIN").await;
    let direct = w.sign_in(&direct).await;
    assert_eq!(ask(&direct).await["contact"]["email"], "help@platform.test");

    for (field, body) in [
        ("help_url", json!({"help_url": "javascript:alert(1)"})),
        ("help_url", json!({"help_url": "http://acme.test"})),
        (
            "help_url",
            json!({"help_url": "https://bank.test@evil.test"}),
        ),
        ("email", json!({"email": "a@b.test\r\nBcc: c@d.test"})),
        ("phone", json!({"phone": "<b>1234567</b>"})),
    ] {
        let reply = enter(&reseller, body).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string());
    }
    enter(
        &reseller,
        json!({"help_url": "https://help.acme.test", "phone": ""}),
    )
    .await
    .expect(200);
    assert!(w.audited("support_contact.changed", tree.reseller).await);
    let answer = ask(&customer).await;
    assert_eq!(answer["contact"]["help_url"], "https://help.acme.test/");
    assert_eq!(answer["contact"]["phone"], Value::Null);
    for token in [&customer, &w.sign_in(&tree.reseller_staff).await] {
        enter(token, json!({})).await.expect_error(403, "FORBIDDEN");
    }
}
