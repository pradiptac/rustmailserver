use std::time::{Duration, Instant};

use aws_lc_rs::signature::Ed25519KeyPair;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use crate::charging::futures_join;
use crate::world::{Home, PASSWORD, PORTAL, World, code, link_token, random_ip, unix_now};

const WRONG: &str = "wrong-password-x";

#[tokio::test]
#[ignore = "needs services"]
async fn a_copied_refresh_token_ends_the_session() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let first = w.sign_in_reply(user).await;
    let stolen = first.cookie().unwrap();
    let next = w.refresh(&stolen).await.expect(200);
    w.sql("UPDATE identity.refresh_tokens SET used_at = used_at - interval '11 seconds'")
        .await;
    w.refresh(&stolen)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    // The owner is signed out too, because nobody knows who is who.
    w.refresh(&next.cookie().unwrap()).await.expect(401);
    w.get("/api/v1/me")
        .token(&next.token())
        .send()
        .await
        .expect(401);
    assert!(w.audited("session.refresh_token_reused", user.id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_tabs_can_refresh_at_the_same_moment() {
    let w = World::new().await;
    let tree = w.tree().await;
    let cookie = w
        .sign_in_reply(&tree.customer_admin)
        .await
        .cookie()
        .unwrap();
    let (a, b) = tokio::join!(w.refresh(&cookie), w.refresh(&cookie));
    for reply in [a, b] {
        let reply = reply.expect(200);
        w.get("/api/v1/me")
            .token(&reply.token())
            .send()
            .await
            .expect(200);
        w.refresh(&reply.cookie().unwrap()).await.expect(200);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn refresh_only_from_the_portal() {
    let w = World::new().await;
    let tree = w.tree().await;
    let cookie = w
        .sign_in_reply(&tree.customer_admin)
        .await
        .cookie()
        .unwrap();
    let header = format!("__Host-rm_refresh={cookie}");
    let call = || {
        w.call("POST", "/api/v1/auth/refresh")
            .header("cookie", &header)
    };
    call().send().await.expect_error(403, "FORBIDDEN");
    for origin in [
        "https://evil.test",
        "null",
        "https://portal.test.evil.test",
        "http://portal.test",
    ] {
        call()
            .header("origin", origin)
            .send()
            .await
            .expect_error(403, "FORBIDDEN");
    }
    call().header("origin", PORTAL).send().await.expect(200);
    // The cookie is not accepted anywhere else.
    w.get("/api/v1/me")
        .header("cookie", &header)
        .send()
        .await
        .expect(401);
    // Forms of other sites cannot send JSON.
    let form = w
        .call("POST", "/api/v1/auth/login")
        .header("content-type", "text/plain");
    form.send().await.expect_error(422, "VALIDATION_FAILED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn expired_sessions_and_links_do_not_work() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let reply = w.sign_in_reply(user).await;
    w.sql("UPDATE identity.refresh_tokens SET expires_at = now()")
        .await;
    w.refresh(&reply.cookie().unwrap()).await.expect(401);
    w.get("/api/v1/me")
        .token(&reply.token())
        .send()
        .await
        .expect(200);
    w.sql("UPDATE identity.user_sessions SET expires_at = now()")
        .await;
    w.get("/api/v1/me")
        .token(&reply.token())
        .send()
        .await
        .expect(401);

    w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
        .send()
        .await
        .expect(202);
    let link = link_token(&w.deliver().await[0], "reset-password");
    w.sql("UPDATE identity.user_tokens SET expires_at = now()")
        .await;
    w.post(
        "/api/v1/auth/password/reset",
        json!({"token": link, "password": PASSWORD}),
    )
    .send()
    .await
    .expect_error(422, "INVALID_LINK");
}

/// Signs any claims with the given key, as an attacker or the server would.
fn token(pkcs8: &[u8], kid: &str, claims: &Value) -> String {
    let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let head = encode(json!({"alg": "EdDSA", "typ": "JWT", "kid": kid}));
    let text = format!("{head}.{}", encode(claims.clone()));
    let key = Ed25519KeyPair::from_pkcs8(pkcs8).unwrap();
    format!(
        "{text}.{}",
        URL_SAFE_NO_PAD.encode(key.sign(text.as_bytes()))
    )
}

#[tokio::test]
#[ignore = "needs services"]
async fn forged_access_tokens() {
    let w = World::new().await;
    let tree = w.tree().await;
    let real = w.sign_in(&tree.customer_admin).await;
    let part = |i: usize| -> Value {
        let text = real.split('.').nth(i).unwrap();
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text).unwrap()).unwrap()
    };
    let (kid, claims) = (part(0)["kid"].as_str().unwrap().to_owned(), part(1));
    let status = async |token: String| w.get("/api/v1/me").token(&token).send().await.status;
    // Control: the same claims with the server's key are accepted.
    assert_eq!(status(token(&w.signing_key, &kid, &claims)).await, 200);

    let foreign = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
    assert_eq!(status(token(foreign.as_ref(), &kid, &claims)).await, 401);
    let with = |name: &str, value: Value| {
        let mut claims = claims.clone();
        claims[name] = value;
        token(&w.signing_key, &kid, &claims)
    };
    assert_eq!(status(with("exp", json!(unix_now() - 60))).await, 401);
    assert_eq!(status(with("aud", json!("other"))).await, 401);
    assert_eq!(status(with("iss", json!("other"))).await, 401);
    // Another user with this session.
    assert_eq!(status(with("sub", json!(tree.master_admin.id))).await, 401);
    assert_eq!(status(token(&w.signing_key, "other", &claims)).await, 401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn guessing_passwords_gets_slower_but_does_not_lock_the_owner_out() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let home = random_ip();
    let login = async |ip, password: &str| {
        w.post(
            "/api/v1/auth/login",
            json!({"email": user.email, "password": password}),
        )
        .from(ip)
        .send()
        .await
    };
    login(home, PASSWORD).await.expect(200);
    for _ in 0..5 {
        login(w.ip, WRONG)
            .await
            .expect_error(401, "INVALID_CREDENTIALS");
    }
    // Even the right password has to wait now, also from other addresses.
    for ip in [w.ip, random_ip()] {
        let reply = login(ip, PASSWORD).await.expect_error(429, "RATE_LIMITED");
        let wait: u64 = reply.headers["retry-after"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=60).contains(&wait));
    }
    // The owner's usual address has its own counter.
    login(home, PASSWORD).await.expect(200);
    w.sql("UPDATE identity.attempt_delays SET blocked_until = now()")
        .await;
    login(w.ip, PASSWORD).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn parallel_guesses_are_all_counted() {
    let w = World::new().await;
    let tree = w.tree().await;
    let guesses = (0..12).map(|_| w.login(&tree.customer_admin.email, WRONG));
    let mut refused = 0;
    let mut tried = 0;
    for reply in join_all(guesses).await {
        match reply.status.as_u16() {
            401 => tried += 1,
            429 => refused += 1,
            other => panic!("{other}"),
        }
    }
    assert_eq!((tried, refused), (5, 7));
}

async fn join_all<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = futures.map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|cx| {
        let mut ready = true;
        for (future, output) in &mut pending {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(value) => *output = Some(value),
                    std::task::Poll::Pending => ready = false,
                }
            }
        }
        if ready {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    pending
        .into_iter()
        .filter_map(|(_, output)| output)
        .collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn guessing_codes_ends_the_sign_in() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.master_admin;
    w.sign_in(user).await;
    let half = w.login(&user.email, PASSWORD).await.expect(200).token();
    for _ in 0..5 {
        w.post("/api/v1/auth/mfa/verify", json!({"code": "000000"}))
            .token(&half)
            .send()
            .await
            .expect_error(422, "INVALID_CODE");
    }
    w.get("/api/v1/me").token(&half).send().await.expect(401);
    assert!(w.audited("session.mfa_guessing_stopped", user.id).await);
    // A new sign-in does not reset the counter.
    let half = w.login(&user.email, PASSWORD).await.expect(200).token();
    w.post("/api/v1/auth/mfa/verify", json!({"code": "000000"}))
        .token(&half)
        .send()
        .await
        .expect_error(429, "RATE_LIMITED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_same_code_twice_at_the_same_moment() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let secret = w.begin_mfa(&token, json!({"password": PASSWORD})).await;
    w.post("/api/v1/me/mfa/confirm", json!({"code": code(&secret, -1)}))
        .token(&token)
        .send()
        .await
        .expect(200);
    let (a, b) = (
        w.login(&user.email, PASSWORD).await.token(),
        w.login(&user.email, PASSWORD).await.token(),
    );
    let code = code(&secret, 0);
    let verify = async |token: &str| {
        w.post("/api/v1/auth/mfa/verify", json!({"code": code}))
            .token(token)
            .send()
            .await
    };
    let (x, y) = tokio::join!(verify(&a), verify(&b));
    let mut results = [x.status.as_u16(), y.status.as_u16()];
    results.sort_unstable();
    assert_eq!(results, [200, 422]);
}

/// Somebody signed in, and mistyped a password, while the clock was far ahead. Now it is right.
#[tokio::test]
#[ignore = "needs services"]
async fn a_clock_that_was_ahead_locks_nobody_out() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let secret = w.begin_mfa(&token, json!({"password": PASSWORD})).await;
    w.post("/api/v1/me/mfa/confirm", json!({"code": code(&secret, -1)}))
        .token(&token)
        .send()
        .await
        .expect(200);
    w.login(&user.email, WRONG).await;
    w.sql("UPDATE identity.mfa_settings SET last_used_step = last_used_step + 100000")
        .await;
    w.sql("UPDATE identity.attempt_delays SET blocked_until = blocked_until + interval '34 days'")
        .await;
    let challenge = w.login(&user.email, PASSWORD).await.token();
    let verify = async |code: String| {
        w.post("/api/v1/auth/mfa/verify", json!({"code": code}))
            .token(&challenge)
            .send()
            .await
    };
    verify(code(&secret, 0)).await.expect(200);
    // And it is used up, like every other.
    let again = w.login(&user.email, PASSWORD).await.token();
    w.post("/api/v1/auth/mfa/verify", json!({"code": code(&secret, 0)}))
        .token(&again)
        .send()
        .await
        .expect(422);
}

/// The delay starts with the fifth attempt, whichever of them began first.
#[tokio::test]
#[ignore = "needs services"]
async fn attempts_at_the_same_moment_do_not_delay_each_other() {
    let w = World::new().await;
    for round in 0..60 {
        let peer = random_ip();
        let body = json!({"email": format!("nobody{round}@example.com"), "password": WRONG});
        let calls = (0..4).map(|_| w.post("/api/v1/auth/login", body.clone()).from(peer).send());
        for reply in futures_join(calls).await {
            assert_eq!(reply.status, 401, "{round}: {}", reply.body);
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn many_attempts_from_one_address_are_limited() {
    let w = World::new().await;
    let attempt = async |i: usize, forwarded: Option<String>, peer| {
        let body = json!({"email": format!("nobody{i}@example.com"), "password": WRONG});
        let mut call = w.post("/api/v1/auth/login", body).from(peer);
        if let Some(value) = forwarded {
            call = call.header("x-forwarded-for", &value);
        }
        call.send().await.status.as_u16()
    };
    // A new invented address each time does not help.
    for i in 0..30 {
        assert_eq!(attempt(i, Some(random_ip().to_string()), w.ip).await, 401);
    }
    assert_eq!(attempt(30, Some(random_ip().to_string()), w.ip).await, 429);
    // Behind our proxy the clients are told apart.
    let proxy = "192.0.2.1".parse().unwrap();
    assert_eq!(attempt(31, Some(w.ip.to_string()), proxy).await, 429);
    assert_eq!(attempt(32, Some(random_ip().to_string()), proxy).await, 401);
    assert_eq!(
        attempt(33, Some(format!("{}, {}", random_ip(), w.ip)), proxy).await,
        429
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn unknown_addresses_look_like_known_ones() {
    let w = World::new().await;
    let customer = w.customer(None).await;
    let (mut known, mut unknown) = (Vec::new(), Vec::new());
    for i in 0..12 {
        let user = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await;
        let mut bodies = Vec::new();
        for (email, times) in [
            (user.email, &mut known),
            (format!("nobody{i}@example.com"), &mut unknown),
        ] {
            let start = Instant::now();
            let reply = w.login(&email, WRONG).await.expect(401);
            times.push(start.elapsed());
            bodies.push(reply.body);
            let forgot = w
                .post("/api/v1/auth/password/forgot", json!({"email": email}))
                .from(random_ip())
                .send()
                .await
                .expect(202);
            bodies.push(forgot.body);
        }
        assert_eq!(bodies[..2], bodies[2..]);
    }
    let median = |times: &mut Vec<Duration>| {
        times.sort();
        times[times.len() / 2].as_secs_f64()
    };
    let ratio = median(&mut known) / median(&mut unknown);
    assert!((0.6..1.7).contains(&ratio), "known/unknown = {ratio}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn secrets_are_not_stored_in_plain_text() {
    let w = World::new().await;
    let tree = w.tree().await;
    let reply = w.login(&tree.master_admin.email, PASSWORD).await;
    let secret = w.begin_mfa(&reply.token(), json!({})).await;
    let done = w
        .post("/api/v1/me/mfa/confirm", json!({"code": code(&secret, 0)}))
        .token(&reply.token())
        .send()
        .await
        .expect(200);
    w.post(
        "/api/v1/auth/password/forgot",
        json!({"email": tree.master_admin.email}),
    )
    .send()
    .await
    .expect(202);
    let recovery = done.data()["recovery_codes"][0]
        .as_str()
        .unwrap()
        .replace('-', "");
    let queued: i64 = w
        .count(
            "SELECT count(*) FROM identity.outgoing_emails
        WHERE user_id = $1 AND payload IS NOT NULL",
            tree.master_admin.id,
        )
        .await;
    assert_eq!(queued, 1);
    let mails = w.deliver().await;
    let link = mails
        .iter()
        .find(|m| m.text.contains("reset-password"))
        .unwrap();
    let needles = [
        PASSWORD.to_owned(),
        secret,
        recovery,
        done.cookie().unwrap(),
        link_token(link, "reset-password"),
        reply.token(),
    ];
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('%s.%s', schemaname, tablename) FROM pg_tables
         WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    for table in tables {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT t::text FROM {table} t"
        )))
        .fetch_all(&w.root)
        .await
        .unwrap();
        for needle in &needles {
            let hex: String = needle.bytes().map(|b| format!("{b:02x}")).collect();
            assert!(
                !rows
                    .iter()
                    .any(|row| row.contains(needle) || row.contains(&hex)),
                "{table} contains a secret"
            );
        }
    }
    // Content of handled emails is gone.
    let kept: i64 = w
        .count(
            "SELECT count(*) FROM identity.outgoing_emails
        WHERE user_id IS NOT DISTINCT FROM $1 AND payload IS NOT NULL",
            tree.master_admin.id,
        )
        .await;
    assert_eq!(kept, 0);
}

/// Waits until a statement of this test waits for a row lock.
async fn wait_for_lock(w: &World) {
    for _ in 0..200 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&w.root)
        .await
        .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("nothing waits for the lock");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_password_change_cannot_overwrite_a_reset() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    // The reset holds the user while the change has already checked the old password.
    let mut reset = w.root.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM identity.users WHERE id = $1 FOR UPDATE")
        .bind(user.id)
        .execute(&mut *reset)
        .await
        .unwrap();
    let change = w
        .post(
            "/api/v1/me/password",
            json!({"current_password": PASSWORD, "password": "quartz-meadow-ribbon-77"}),
        )
        .token(&token)
        .send();
    let finish = async {
        wait_for_lock(&w).await;
        sqlx::query("UPDATE identity.users SET password_hash = 'from-the-reset' WHERE id = $1")
            .bind(user.id)
            .execute(&mut *reset)
            .await
            .unwrap();
        reset.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(change, finish);
    reply.expect(401);
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM identity.users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(hash, "from-the-reset");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_copied_refresh_token_does_not_survive_a_password_change() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let cookie = w.sign_in_reply(user).await.cookie().unwrap();
    // Used by owner and thief within the grace period: two valid chains.
    let owner = w.refresh(&cookie).await.expect(200);
    let thief = w.refresh(&cookie).await.expect(200);
    let changed = w
        .post(
            "/api/v1/me/password",
            json!({"current_password": PASSWORD, "password": "quartz-meadow-ribbon-77"}),
        )
        .token(&owner.token())
        .send()
        .await
        .expect(200);
    w.refresh(&thief.cookie().unwrap()).await.expect(401);
    w.get("/api/v1/me")
        .token(&thief.token())
        .send()
        .await
        .expect(401);
    w.refresh(&changed.cookie().unwrap()).await.expect(200);
}

/// Blocking someone locks the user, then the sessions. Signing out in the other
/// order would let the two wait for each other.
#[tokio::test]
#[ignore = "needs services"]
async fn signing_out_and_blocking_do_not_deadlock() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let mut block = w.root.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM identity.users WHERE id = $1 FOR UPDATE")
        .bind(user.id)
        .execute(&mut *block)
        .await
        .unwrap();
    let logout = w.call("POST", "/api/v1/auth/logout").token(&token).send();
    let finish = async {
        wait_for_lock(&w).await;
        sqlx::query("SET LOCAL lock_timeout = '1s'")
            .execute(&mut *block)
            .await
            .unwrap();
        sqlx::query("UPDATE identity.user_sessions SET revoked_at = now() WHERE user_id = $1")
            .bind(user.id)
            .execute(&mut *block)
            .await
            .expect("the sign-out holds the session while it waits for the user");
        block.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(logout, finish);
    assert!(reply.status.as_u16() < 500, "{}", reply.body);
}
