use serde_json::{Value, json};

use crate::world::{Home, PASSWORD, World, code, link_token};

const NEW: &str = "quartz-meadow-tangent-9";

#[tokio::test]
#[ignore = "needs services"]
async fn signs_in_stays_signed_in_and_signs_out() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.reseller_admin;
    let email = format!("  {} ", user.email.to_uppercase());
    let reply = w.login(&email, PASSWORD).await.expect(200);
    let cookie = reply.headers["set-cookie"].to_str().unwrap().to_owned();
    for part in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/api/v1/auth"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert_eq!(reply.headers["cache-control"], "no-store");

    let me = w
        .get("/api/v1/me")
        .token(&reply.token())
        .send()
        .await
        .expect(200);
    assert_eq!(me.data()["email"], user.email.as_str());
    assert_eq!(
        me.data()["tenant"],
        json!({"kind": "reseller", "id": tree.reseller})
    );

    let next = w.refresh(&reply.cookie().unwrap()).await.expect(200);
    assert_ne!(next.cookie(), reply.cookie());
    w.post("/api/v1/auth/logout", json!({}))
        .token(&next.token())
        .send()
        .await
        .expect(204);
    // The access token has not expired, but the session is over.
    w.get("/api/v1/me")
        .token(&next.token())
        .send()
        .await
        .expect_error(401, "UNAUTHENTICATED");
    w.refresh(&next.cookie().unwrap())
        .await
        .expect_error(401, "UNAUTHENTICATED");
    assert!(w.audited("session.signed_in", user.id).await);
    assert!(w.audited("session.signed_out", user.id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn mandatory_second_factor() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.master_admin;
    let reply = w.login(&user.email, PASSWORD).await.expect(200);
    assert_eq!(reply.data()["stage"], "mfa_setup");
    assert_eq!(reply.cookie(), None);
    let secret = w.begin_mfa(&reply.token(), json!({})).await;
    w.post("/api/v1/me/mfa/confirm", json!({"code": "000000"}))
        .token(&reply.token())
        .send()
        .await
        .expect_error(422, "INVALID_CODE");
    let first = code(&secret, -1);
    let done = w
        .post("/api/v1/me/mfa/confirm", json!({"code": first}))
        .token(&reply.token())
        .send()
        .await
        .expect(200);
    let recovery: Vec<String> =
        serde_json::from_value(done.data()["recovery_codes"].clone()).unwrap();
    assert_eq!(recovery.len(), 10);
    assert!(done.cookie().is_some());
    w.get("/api/v1/users")
        .token(&reply.token())
        .send()
        .await
        .expect(200);

    // From now on the password alone is not enough.
    let half = w.login(&user.email, PASSWORD).await.expect(200);
    assert_eq!(half.data()["stage"], "mfa_pending");
    w.get("/api/v1/users")
        .token(&half.token())
        .send()
        .await
        .expect_error(403, "MFA_REQUIRED");
    w.post("/api/v1/me/mfa/setup", json!({}))
        .token(&half.token())
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
    let verify = async |token: &str, code: &str| {
        w.post("/api/v1/auth/mfa/verify", json!({"code": code}))
            .token(token)
            .send()
            .await
    };
    // The code from the setup counts as used.
    verify(&half.token(), &first)
        .await
        .expect_error(422, "INVALID_CODE");
    let current = code(&secret, 0);
    verify(&half.token(), &current).await.expect(200);
    let again = w.login(&user.email, PASSWORD).await.expect(200);
    verify(&again.token(), &current)
        .await
        .expect_error(422, "INVALID_CODE");

    // Recovery codes work once, however they are typed, and are reported.
    let typed = recovery[0].to_uppercase().replace('-', " ");
    verify(&again.token(), &typed).await.expect(200);
    let last = w.login(&user.email, PASSWORD).await.expect(200);
    verify(&last.token(), &recovery[0])
        .await
        .expect_error(422, "INVALID_CODE");
    let mails = w.deliver().await;
    assert!(mails.iter().any(
        |m| m.subject.contains("recovery code") && m.text.contains("9 left")
            || m.text.contains("have 9")
    ));
    assert!(w.audited("mfa.enabled", user.id).await);
    assert!(w.audited("mfa.recovery_code_used", user.id).await);

    // The role requires it, so it cannot be turned off.
    w.post(
        "/api/v1/me/mfa/disable",
        json!({"password": PASSWORD, "code": recovery[1]}),
    )
    .token(&reply.token())
    .send()
    .await
    .expect_error(403, "FORBIDDEN");
}

/// A stolen password alone does not register the phone of the thief.
#[tokio::test]
#[ignore = "needs services"]
async fn the_first_setup_needs_a_code_from_an_email() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.master_admin;
    let reply = w.login(&user.email, PASSWORD).await.expect(200);
    let token = reply.token();
    let setup = async |body: Value| {
        let request = w.post("/api/v1/me/mfa/setup", body).token(&token);
        request.send().await
    };
    let ask = async || {
        w.call("POST", "/api/v1/me/mfa/setup/email-code")
            .token(&token)
            .send()
            .await
            .expect(202);
        let sent = w.deliver().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to, user.email);
        let line = |line: &&str| line.len() == 8 && line.bytes().all(|b| b.is_ascii_digit());
        sent[0].text.lines().find(line).unwrap().to_owned()
    };
    let wrong = |code: &str| {
        if code == "11111111" {
            "22222222"
        } else {
            "11111111"
        }
    };
    setup(json!({})).await.expect_error(403, "FORBIDDEN");
    setup(json!({"email_code": "11111111"}))
        .await
        .expect_error(422, "INVALID_CODE");

    // Five tries, also with the right one after them.
    let code = ask().await;
    let stored = w.count("SELECT count(*) FROM identity.mfa_settings WHERE user_id = $1 AND length(email_code_hash) = 32", user.id).await;
    assert_eq!(stored, 1);
    for _ in 0..5 {
        setup(json!({"email_code": wrong(&code)}))
            .await
            .expect_error(422, "INVALID_CODE");
    }
    setup(json!({"email_code": code}))
        .await
        .expect_error(422, "INVALID_CODE");

    // Only the newest, for 15 minutes.
    let (first, second) = (ask().await, ask().await);
    setup(json!({"email_code": first}))
        .await
        .expect_error(422, "INVALID_CODE");
    w.sql("UPDATE identity.mfa_settings SET email_code_expires_at = email_code_expires_at - interval '15 minutes'").await;
    setup(json!({"email_code": second}))
        .await
        .expect_error(422, "INVALID_CODE");

    // Not that of somebody else.
    let other = w.login(&tree.reseller_admin.email, PASSWORD).await;
    let others = if other.data()["stage"] == "mfa_setup" {
        w.setup_code(&other.token()).await
    } else {
        "00000000".into()
    };
    ask().await;
    setup(json!({"email_code": others}))
        .await
        .expect_error(422, "INVALID_CODE");

    // Once, also twice at the same moment. Spaces do not matter.
    let code = ask().await;
    let typed = format!("{} {}", &code[..4], &code[4..]);
    let (a, b) = tokio::join!(
        setup(json!({"email_code": typed})),
        setup(json!({"email_code": code}))
    );
    let mut both = [a.status.as_u16(), b.status.as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 422]);
    let secret = [a, b]
        .iter()
        .find_map(|r| Some(r.body["data"]["secret"].as_str()?.to_owned()))
        .unwrap();
    let done = w.confirm_mfa(&token, &secret).await;
    assert_eq!(done.data()["stage"], "active");
    assert!(w.audited("mfa.setup_code_sent", user.id).await);

    // Whoever has the app uses that, and gets no email.
    w.call("POST", "/api/v1/me/mfa/setup/email-code")
        .token(&done.token())
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
    let link = resellermail_users::mfa_setup_code(&w.auth, &user.email).await;
    assert!(link.is_err());
}

#[tokio::test]
#[ignore = "needs services"]
async fn optional_second_factor_can_be_replaced_and_removed() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let other = w.sign_in(user).await;
    let setup = async |token: &str, body| {
        w.post("/api/v1/me/mfa/setup", body)
            .token(token)
            .send()
            .await
    };
    // Someone at an unlocked computer does not know the password.
    setup(&token, json!({}))
        .await
        .expect_error(403, "FORBIDDEN");
    setup(&token, json!({"password": "wrong-password-x"}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let secret = w.begin_mfa(&token, json!({"password": PASSWORD})).await;
    let done = w
        .post("/api/v1/me/mfa/confirm", json!({"code": code(&secret, -1)}))
        .token(&token)
        .send()
        .await
        .expect(200);
    // Only the session that replaces this one goes on.
    for old in [&token, &other] {
        w.get("/api/v1/me").token(old).send().await.expect(401);
    }
    let token = done.data()["sign_in"]["access_token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Replacing needs the old factor, and an unfinished setup changes nothing.
    setup(&token, json!({"password": PASSWORD}))
        .await
        .expect_error(403, "FORBIDDEN");
    let second = w
        .begin_mfa(
            &token,
            json!({"password": PASSWORD, "code": code(&secret, 0)}),
        )
        .await;
    assert_ne!(second, secret);
    let codes = w
        .post(
            "/api/v1/me/mfa/recovery-codes",
            json!({"password": PASSWORD, "code": code(&secret, 1)}),
        )
        .token(&token)
        .send()
        .await
        .expect(200);
    let recovery = codes.data()["recovery_codes"][0]
        .as_str()
        .unwrap()
        .to_owned();
    w.post(
        "/api/v1/me/mfa/disable",
        json!({"password": PASSWORD, "code": recovery}),
    )
    .token(&token)
    .send()
    .await
    .expect(204);
    assert_eq!(
        w.login(&user.email, PASSWORD).await.data()["stage"],
        "active"
    );
    for action in ["mfa.enabled", "mfa.disabled", "mfa.recovery_codes_replaced"] {
        assert!(w.audited(action, user.id).await, "{action}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn password_change_and_reset_end_other_sessions() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.reseller_staff;
    let (token, other) = (w.sign_in(user).await, w.sign_in_reply(user).await);
    let change = async |current: &str, new: &str| {
        w.post(
            "/api/v1/me/password",
            json!({"current_password": current, "password": new}),
        )
        .token(&token)
        .send()
        .await
    };
    change("wrong-password-x", NEW)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let weak = change(PASSWORD, "password1234")
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert!(weak.body["error"]["fields"]["password"].is_string());
    change(PASSWORD, PASSWORD)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let changed = change(PASSWORD, NEW).await.expect(200);
    for old in [&token, &other.token()] {
        w.get("/api/v1/me").token(old).send().await.expect(401);
    }
    let token = changed.token();
    w.get("/api/v1/me").token(&token).send().await.expect(200);
    w.refresh(&changed.cookie().unwrap()).await.expect(200);
    w.refresh(&other.cookie().unwrap()).await.expect(401);
    w.login(&user.email, PASSWORD)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    w.deliver().await;

    // Reset by email.
    let forgot = async || {
        w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
            .send()
            .await
            .expect(202)
    };
    forgot().await;
    let mails = w.deliver().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, user.email);
    let link = link_token(&mails[0], "reset-password");
    let reset = async |link: &str, password: &str| {
        w.post(
            "/api/v1/auth/password/reset",
            json!({"token": link, "password": password}),
        )
        .send()
        .await
    };
    // A refused password does not use the link up.
    reset(&link, "password1234")
        .await
        .expect_error(422, "VALIDATION_FAILED");
    reset(&link, PASSWORD).await.expect(204);
    reset(&link, NEW).await.expect_error(422, "INVALID_LINK");
    w.get("/api/v1/me").token(&token).send().await.expect(401);
    w.login(&user.email, PASSWORD).await.expect(200);
    assert!(w.audited("password.changed", user.id).await);
    assert!(w.audited("password.reset", user.id).await);
    w.deliver().await;

    // Three usable links at a time. Once they expire, the owner gets a new one,
    // so strangers cannot use up the allowance.
    for _ in 0..4 {
        forgot().await;
    }
    assert_eq!(w.deliver().await.len(), 3);
    w.sql("UPDATE identity.user_tokens SET expires_at = now()")
        .await;
    forgot().await;
    assert_eq!(w.deliver().await.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn sessions_can_be_listed_and_ended() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_staff;
    let (mine, second, third) = (
        w.sign_in(user).await,
        w.sign_in(user).await,
        w.sign_in(user).await,
    );
    let list = w
        .get("/api/v1/me/sessions")
        .token(&mine)
        .send()
        .await
        .expect(200);
    let list = list.data().as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list.iter().filter(|s| s["current"] == true).count(), 1);
    let ended = w
        .call("DELETE", "/api/v1/me/sessions?keep_current=true")
        .token(&mine)
        .send()
        .await
        .expect(200);
    assert_eq!(ended.data()["ended"], 2);
    for token in [&mine, &second, &third] {
        w.get("/api/v1/me").token(token).send().await.expect(401);
    }
    let mine = ended.data()["sign_in"]["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    w.get("/api/v1/me").token(&mine).send().await.expect(200);
    w.call("DELETE", "/api/v1/me/sessions")
        .token(&mine)
        .send()
        .await
        .expect(200);
    w.get("/api/v1/me").token(&mine).send().await.expect(401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn server_commands_create_an_admin_and_reset_their_second_factor() {
    use secrecy::ExposeSecret;
    let w = World::new().await;
    let create = async || {
        resellermail_users::create_admin(&w.auth, "Root@Example.com")
            .await
            .map(|link| {
                link.expose_secret()
                    .split_once("#token=")
                    .unwrap()
                    .1
                    .to_owned()
            })
    };
    let old = create().await.unwrap();
    let link = create().await.unwrap();
    let accept = async |link: &str| {
        w.post(
            "/api/v1/auth/invitation/accept",
            json!({"token": link, "password": NEW}),
        )
        .send()
        .await
    };
    accept(&old).await.expect_error(422, "INVALID_LINK");
    accept(&link).await.expect(204);
    accept(&link).await.expect_error(422, "INVALID_LINK");
    assert!(
        create().await.is_err(),
        "an existing administrator gets no new link"
    );

    let login = async || w.login("root@example.com", NEW).await.expect(200);
    let half = login().await;
    let secret = w.begin_mfa(&half.token(), json!({})).await;
    w.post("/api/v1/me/mfa/confirm", json!({"code": code(&secret, 0)}))
        .token(&half.token())
        .send()
        .await
        .expect(200);
    assert_eq!(login().await.data()["stage"], "mfa_pending");
    resellermail_users::reset_admin_mfa(&w.auth, "root@example.com")
        .await
        .unwrap();
    w.get("/api/v1/me")
        .token(&half.token())
        .send()
        .await
        .expect(401);
    assert_eq!(login().await.data()["stage"], "mfa_setup");

    let customer = w.customer(None).await;
    let other = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    assert!(
        resellermail_users::reset_admin_mfa(&w.auth, &other.email)
            .await
            .is_err()
    );
    assert!(
        resellermail_users::create_admin(&w.auth, &other.email)
            .await
            .is_err()
    );
}
