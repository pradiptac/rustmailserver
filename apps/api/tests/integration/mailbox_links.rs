//! Invitations, forgotten passwords and private addresses, mostly as somebody who wants to get
//! into the mailbox of somebody else would try them.

use std::{
    net::IpAddr,
    time::{Duration, Instant},
};

use resellermail_mailboxes::tell_recovered_passwords;
use resellermail_notifications::Message;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of, platform},
    mailboxes::{call, create, forward, publish, ready},
    world::{Home, PASSWORD, Reply, World, link_token, random_ip},
};

const ANNA: &str = "anna@example.com";
const OUTSIDE: &str = "ravi.k@gmail.test";
const HINT: &str = "r•••@gmail.test";
const NEW: &str = "harbor-copper-meadow-19";
const PAGE: &str = "mailbox/password";

/// Anna has a mailbox at example.com, and a private address that works.
struct Office {
    w: World,
    customer: Uuid,
    token: String,
    domain: String,
    anna: Uuid,
}

impl Office {
    async fn new() -> Self {
        let (w, customer, token, domain) = ready().await;
        let anna = create(&w, &token, ANNA).await.expect(202);
        w.provision().await;
        let anna = id_of(anna.data()).parse().unwrap();
        let office = Self {
            w,
            customer,
            token,
            domain,
            anna,
        };
        office.give(OUTSIDE).await;
        office
    }

    /// A private address that has worked for long.
    async fn give(&self, email: &str) {
        self.sql(&format!(
            "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, confirmed_at, usable_from)
             VALUES ('{}', '{}', '{email}', now() - interval '90 days', now() - interval '83 days')
             ON CONFLICT (mailbox_id) DO UPDATE SET email = excluded.email,
                 confirmed_at = excluded.confirmed_at, usable_from = excluded.usable_from",
            self.anna, self.customer
        ))
        .await;
    }

    async fn sql(&self, sql: &str) {
        self.w.sql_with(sql.to_owned()).await;
    }

    /// All in one text, or an empty one.
    async fn one(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!(
            "SELECT ({sql})::text"
        )))
        .fetch_one(&self.w.root)
        .await
        .unwrap()
        .unwrap_or_default()
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.w, &self.token, method, path, body).await
    }

    async fn anna(&self) -> Value {
        let path = format!("/mailboxes/{}", self.anna);
        let reply = self.call("GET", &path, Value::Null).await;
        reply.expect(200).data().clone()
    }

    async fn invite(&self, body: Value) -> Reply {
        let path = format!("/mailboxes/{}/invitation", self.anna);
        self.call("POST", &path, body).await
    }

    /// The token of a new invitation that is shown.
    async fn shown_link(&self) -> String {
        let reply = self.invite(json!({"link": true})).await.expect(202);
        token_in(reply.data()["invitation_link"].as_str().unwrap())
    }

    /// From another place each time, so that the limits for one place do not count.
    async fn guest(&self, path: &str, body: Value) -> Reply {
        self.w
            .post(&format!("/api/v1/{path}"), body)
            .from(random_ip())
            .send()
            .await
    }

    async fn open(&self, token: &str) -> Reply {
        let body = json!({"token": token});
        self.guest("mailbox-password/open", body).await
    }

    async fn set(&self, token: &str, password: &str) -> Reply {
        let body = json!({"token": token, "password": password});
        self.guest("mailbox-password/set", body).await
    }

    /// What the mail server has.
    fn password(&self) -> String {
        self.w.engine.account(ANNA).unwrap().password
    }

    async fn browser(&self) -> Browser {
        Browser {
            ip: self.w.ip,
            cookie: String::new(),
        }
    }

    /// Asks for a code, and returns the browser and what was sent.
    async fn code(&self) -> (Browser, String) {
        self.w.deliver().await;
        let mut browser = self.browser().await;
        browser.forgot(&self.w, ANNA).await.expect(202);
        let sent = self.w.deliver().await;
        (browser, code_in(&to(&sent, OUTSIDE)))
    }

    async fn link_into_mailbox(&self) -> String {
        self.w.deliver().await;
        let body = json!({"address": ANNA});
        self.guest("mailbox-recovery/request", body)
            .await
            .expect(202);
        let sent = self.w.deliver().await;
        link_token(&to(&sent, ANNA), "mailbox/recovery")
    }

    /// Names an address with a link from the mailbox, and confirms it there.
    async fn name(&self, email: &str) -> Vec<Message> {
        let token = self.link_into_mailbox().await;
        let body = json!({"token": token, "email": email});
        self.guest("mailbox-recovery/change", body)
            .await
            .expect(202);
        let token = link_token(
            &to(&self.w.deliver().await, email),
            "mailbox/recovery/confirm",
        );
        self.guest("mailbox-recovery/confirm", json!({"token": token}))
            .await
            .expect(200);
        self.w.deliver().await
    }
}

struct Browser {
    ip: IpAddr,
    cookie: String,
}

impl Browser {
    async fn forgot(&mut self, w: &World, address: &str) -> Reply {
        let body = json!({"address": address});
        let reply = w
            .post("/api/v1/mailbox-password/forgot", body)
            .from(self.ip)
            .header("cookie", &self.cookie)
            .send()
            .await;
        if let Some(cookie) = reply.headers.get("set-cookie") {
            let cookie = cookie.to_str().unwrap();
            assert!(cookie.ends_with("HttpOnly; Secure; SameSite=Strict"));
            self.cookie = cookie.split(';').next().unwrap().to_owned();
        }
        reply
    }

    async fn enter(&self, w: &World, address: &str, code: &str) -> Reply {
        w.post(
            "/api/v1/mailbox-password/code",
            json!({"address": address, "code": code}),
        )
        .from(self.ip)
        .header("cookie", &self.cookie)
        .send()
        .await
    }
}

#[track_caller]
fn to(sent: &[Message], address: &str) -> Message {
    let found: Vec<&Message> = sent.iter().filter(|email| email.to == address).collect();
    let all: Vec<_> = sent.iter().map(|m| (&m.to, &m.subject)).collect();
    assert_eq!(found.len(), 1, "to {address}: {all:?}");
    found[0].clone()
}

/// The one email to `address` that says `text`.
fn about(sent: &[Message], address: &str, text: &str) -> Message {
    let of_it = |email: &&Message| email.text.contains(text);
    let found: Vec<Message> = sent.iter().filter(of_it).cloned().collect();
    to(&found, address)
}

fn token_in(link: &str) -> String {
    link.split_once("#token=").unwrap().1.to_owned()
}

/// "1234 5678" on a line of its own.
#[track_caller]
fn code_in(message: &Message) -> String {
    let digits = |line: &&str| {
        line.len() == 9
            && line
                .chars()
                .all(|letter| letter.is_ascii_digit() || letter == ' ')
    };
    message
        .text
        .lines()
        .find(digits)
        .expect("no code")
        .to_owned()
}

/// Another code, which is wrong.
fn wrong(code: &str) -> String {
    let other = if code.starts_with('9') { '1' } else { '9' };
    format!("{other}{}", &code[1..])
}

// Invitations ------------------------------------------------------------------------------

/// The administrator that [`Office`] has is "Test User" of the company "C".
#[tokio::test]
#[ignore = "needs services"]
async fn an_invitation_says_who_sends_it_and_what_for() {
    let o = Office::new().await;
    o.sql("UPDATE customer.customers SET name = 'Roy.example M/s https://evil.test'")
        .await;
    o.w.deliver().await;
    let body = json!({"address": "bina@example.com", "display_name": "Bina Roy",
                      "invite": {"email": OUTSIDE}});
    let bina = o.call("POST", "/mailboxes", body).await.expect(202);
    let bina = id_of(bina.data());
    let first = to(&o.w.deliver().await, OUTSIDE);
    assert_eq!(first.subject, "Choose the password for bina@example.com");
    // Names never become links: this goes to anybody.
    let company = "Roy. example M/s https: evil. test";
    for part in [
        "Hello Bina Roy,\n\n",
        &format!("{company} has a mailbox for you: bina@example.com\n"),
        "Test User invites you",
        &format!("{company} gets its mailboxes from ResellerMail."),
    ] {
        assert!(first.text.contains(part), "{part}: {}", first.text);
    }

    // Again, also with a lock: nobody has had a password yet.
    let path = format!("/mailboxes/{bina}/invitation");
    let body = json!({"email": OUTSIDE, "lock": true});
    let boss = platform(&o.w).await;
    o.w.deliver().await;
    call(&o.w, &boss, "POST", &path, body).await.expect(202);
    let again = to(&o.w.deliver().await, OUTSIDE);
    assert_eq!(again.subject, first.subject);
    assert!(!again.text.contains("Test User"), "{}", again.text);
    let token = link_token(&again, PAGE);
    let body = json!({"token": token, "password": NEW});
    o.guest("mailbox-password/set", body).await.expect(204);
    let sent = o.w.deliver().await;
    let set = to(&sent, "bina@example.com");
    assert_eq!(set.subject, "Your password for bina@example.com is set");
    assert!(!set.text.contains("old password"), "{}", set.text);
    assert!(!set.text.contains("has a new password"), "{}", set.text);
    assert!(set.text.contains("If this was not you"));

    // From now on she has one.
    let ask = async |token: &str, lock: bool| {
        let body = json!({"email": OUTSIDE, "lock": lock});
        call(&o.w, token, "POST", &path, body).await.expect(202);
        about(&o.w.deliver().await, OUTSIDE, "#token=")
    };
    let link = ask(&o.token, false).await;
    assert_eq!(link.subject, "New password for bina@example.com");
    assert!(link.text.starts_with("Hello Bina Roy,\n\n"));
    let says = format!(
        "Your administrator at {company} sent you this link, so that you can choose a new \
         password for bina@example.com. Until you do, your present password works."
    );
    assert!(link.text.contains(&says), "{}", link.text);
    let link = ask(&boss, true).await;
    assert!(link.text.contains("The email provider of"), "{}", link.text);
    assert!(
        link.text
            .contains("Your old password does not work any more.")
    );
    // It is stopped now, whatever this link does.
    let link = ask(&o.token, false).await;
    assert!(
        link.text
            .contains("Your old password does not work any more.")
    );
    o.set(&link_token(&link, PAGE), NEW).await.expect(204);
    let sent = o.w.deliver().await;
    let set = to(&sent, "bina@example.com");
    assert_eq!(set.subject, "New password for bina@example.com");
    assert!(set.text.contains("The old password and all app passwords"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_owner_chooses_the_first_password() {
    let o = Office::new().await;
    let body = json!({"address": "Ravi@example.com", "invite": {"email": " Ravi.K@Gmail.TEST "}});
    let made = o.call("POST", "/mailboxes", body).await.expect(202);
    let made = made.data();
    assert_eq!(made["awaiting_password"], true);
    assert_eq!(made["invitation"]["sent_to"], OUTSIDE);
    assert_eq!(made["invitation"]["expired"], false);
    // Whoever creates the mailbox does not learn the link.
    assert!(made.get("invitation_link").is_none());
    let id = id_of(made);
    o.w.provision().await;
    let password = || o.w.engine.account("ravi@example.com").unwrap().password;
    let random = password();

    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 1);
    let email = to(&sent, OUTSIDE);
    assert!(email.text.contains("ravi@example.com") && !email.text.contains("token=\n"));
    let token = link_token(&email, PAGE);
    assert_eq!(token.len(), 43);
    let opened = o.open(&token).await.expect(200);
    assert_eq!(opened.data()["address"], "ravi@example.com");
    assert_eq!(opened.data()["purpose"], "invite");
    assert_eq!(opened.data()["sent_to_hint"], HINT);
    // Looking does not use it, and neither does a password that is too weak.
    let weak = o.set(&token, "ravi@example.com").await.expect(422);
    assert!(weak.body["error"]["fields"]["password"].is_string());
    let list = "/mailboxes?awaiting_password=true";
    let waiting = o.call("GET", list, Value::Null).await.expect(200);
    assert_eq!(waiting.data().as_array().unwrap().len(), 1);
    assert_eq!(waiting.data()[0]["invitation"]["sent_to"], OUTSIDE);

    let body = json!({"token": token, "password": NEW, "keep_recovery": true});
    let set = "mailbox-password/set";
    o.guest(set, body.clone()).await.expect(204);
    o.guest(set, body).await.expect_error(422, "INVALID_LINK");
    o.open(&token).await.expect_error(422, "INVALID_LINK");
    o.w.provision().await;
    assert!(password().starts_with("$argon2id$") && password() != random);
    let path = format!("/mailboxes/{id}");
    let shown = o.call("GET", &path, Value::Null).await.expect(200);
    let shown = shown.data();
    assert_eq!(shown["awaiting_password"], false);
    assert_eq!(shown["invitation"], Value::Null);
    assert_eq!(shown["recovery"]["email_hint"], HINT);
    let waiting = o.call("GET", list, Value::Null).await.expect(200);
    assert_eq!(waiting.data(), &json!([]));

    // Nobody was in the mailbox before, so the address works at once.
    let mut browser = o.browser().await;
    o.w.deliver().await;
    browser.forgot(&o.w, "ravi@example.com").await.expect(202);
    code_in(&to(&o.w.deliver().await, OUTSIDE));
    for action in [
        "mailbox.invited",
        "mailbox.password_chosen",
        "mailbox.recovery_set",
    ] {
        assert!(o.w.audited(action, id.parse().unwrap()).await, "{action}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_secret_is_written_down() {
    let o = Office::new().await;
    let link = o.shown_link().await;
    let (_, code) = o.code().await;
    o.name("new@other.test").await;
    let invited = json!({"email": "third@other.test"});
    o.invite(invited).await.expect(202);
    let compact = code.replace(' ', "");
    let audit = o
        .one("SELECT string_agg(t::text, ' ') FROM audit.audit_logs t")
        .await;
    for secret in [
        &link,
        &code,
        &compact,
        "ravi.k@",
        "new@other",
        "third@other",
        "argon2",
    ] {
        assert!(!audit.contains(secret), "{secret} in the audit log");
    }
    assert!(audit.contains("n•••@other.test"));
    let links = o
        .one("SELECT string_agg(t::text, ' ') FROM mail.mailbox_links t")
        .await;
    assert!(!links.contains(&link) && !links.contains(&compact));
    // Neither do people see it, except the address of an open invitation.
    let shown = o.anna().await.to_string();
    assert!(!shown.contains("new@") && shown.contains("third@other.test"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_link_works_once_and_only_the_last_one() {
    let o = Office::new().await;
    let before = o.password();
    let first = o.shown_link().await;
    let second = o.shown_link().await;
    o.set(&first, NEW).await.expect_error(422, "INVALID_LINK");
    // Not even many at once.
    let tries = (0..6).map(|_| o.set(&second, NEW));
    let mut worked = 0;
    for reply in join_all(tries).await {
        worked += usize::from(reply.status == 204);
        assert!(
            reply.status == 204 || reply.code() == "INVALID_LINK",
            "{}",
            reply.body
        );
    }
    assert_eq!(worked, 1);
    o.w.provision().await;
    assert_ne!(o.password(), before);

    // Cancelled, expired, and ended by a new password from an administrator.
    let cancelled = o.shown_link().await;
    let path = format!("/mailboxes/{}/invitation", o.anna);
    let shown = o.call("DELETE", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["invitation"], Value::Null);
    o.call("DELETE", &path, Value::Null).await.expect(200);
    let expired = o.shown_link().await;
    o.sql(
        "UPDATE mail.mailbox_links SET expires_at = now() - interval '1 second';
         UPDATE mail.mailboxes SET invitation_expires_at = now() - interval '1 second'",
    )
    .await;
    assert_eq!(o.anna().await["invitation"]["expired"], true);
    o.set(&expired, NEW).await.expect_error(422, "INVALID_LINK");
    let replaced = o.shown_link().await;
    let path = format!("/mailboxes/{}/password", o.anna);
    o.call("POST", &path, json!({"password": PASSWORD}))
        .await
        .expect(202);
    assert_eq!(o.anna().await["invitation"], Value::Null);
    for token in [
        cancelled.as_str(),
        &replaced,
        "",
        "x",
        &"A".repeat(43),
        &"x".repeat(5000),
    ] {
        o.open(token).await.expect_error(422, "INVALID_LINK");
        o.set(token, NEW).await.expect_error(422, "INVALID_LINK");
    }
}

/// One after the other would hide what happens when all come at once.
async fn join_all<F: Future>(tries: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut waiting: Vec<_> = tries.map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = waiting.iter().map(|_| None).collect();
    std::future::poll_fn(|context| {
        for (one, result) in waiting.iter_mut().zip(&mut done) {
            if result.is_none()
                && let std::task::Poll::Ready(output) = one.as_mut().poll(context)
            {
                *result = Some(output);
            }
        }
        if done.iter().all(Option::is_some) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    done.into_iter().flatten().collect()
}

/// A link of one kind is of no use where another belongs.
#[tokio::test]
#[ignore = "needs services"]
async fn a_link_does_only_what_it_is_for() {
    let o = Office::new().await;
    let invite = o.shown_link().await;
    let (browser, code) = o.code().await;
    let into_mailbox = o.link_into_mailbox().await;
    let body = json!({"token": into_mailbox, "email": "new@other.test"});
    o.guest("mailbox-recovery/change", body).await.expect(202);
    let sent = o.w.deliver().await;
    let confirm = link_token(&to(&sent, "new@other.test"), "mailbox/recovery/confirm");
    for (token, works) in [
        (&invite, "mailbox-password/open"),
        (&into_mailbox, "mailbox-recovery/open"),
        (&confirm, "mailbox-recovery/open"),
    ] {
        for path in [
            "mailbox-password/open",
            "mailbox-password/set",
            "mailbox-recovery/open",
            "mailbox-recovery/change",
            "mailbox-recovery/confirm",
            "mailbox-recovery/undo",
        ] {
            let same = path == works
                || (token == &into_mailbox && path == "mailbox-recovery/change")
                || (token == &confirm && path == "mailbox-recovery/confirm")
                || (token == &invite && path == "mailbox-password/set");
            if !same {
                let body = json!({"token": token, "password": NEW, "email": "x@other.test"});
                o.guest(path, body).await.expect_error(422, "INVALID_LINK");
            }
        }
    }
    // The number of the row of a code is no link, and links of the portals neither.
    let token = browser.enter(&o.w, ANNA, &code).await.expect(200);
    let token = token.data()["token"].as_str().unwrap();
    let body = json!({"token": token, "password": NEW});
    o.guest("auth/password/reset", body.clone())
        .await
        .expect_error(422, "INVALID_LINK");
    o.guest("auth/invitation/accept", body)
        .await
        .expect_error(422, "INVALID_LINK");
    o.open(token).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_link_asks_again_whether_the_mailbox_is_open() {
    let o = Office::new().await;
    let link = o.shown_link().await;
    let (browser, code) = o.code().await;
    let reset = browser.enter(&o.w, ANNA, &code).await.expect(200);
    let reset = reset.data()["token"].as_str().unwrap().to_owned();
    let before = o.password();
    let mailbox = format!("WHERE id = '{}'", o.anna);
    let customer = format!("WHERE id = '{}'", o.customer);
    let domain = format!("WHERE id = '{}'", o.domain);
    let closed = [
        (
            format!(
                "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 1 {mailbox}"
            ),
            format!(
                "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL {mailbox}"
            ),
        ),
        (
            format!(
                "UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1 {mailbox}"
            ),
            format!(
                "UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL {mailbox}"
            ),
        ),
        (
            format!("UPDATE mail.mailboxes SET purge_at = now() + interval '30 days' {mailbox}"),
            format!("UPDATE mail.mailboxes SET purge_at = NULL {mailbox}"),
        ),
        // Its address goes to somebody else.
        (
            format!("UPDATE mail.mailboxes SET release_requested_at = now() {mailbox}"),
            format!("UPDATE mail.mailboxes SET release_requested_at = NULL {mailbox}"),
        ),
        (
            format!("UPDATE customer.customers SET sending_blocked_at = now() {customer}"),
            format!("UPDATE customer.customers SET sending_blocked_at = NULL {customer}"),
        ),
        (
            format!(
                "UPDATE customer.customers SET status = 'suspended', suspension_reason = 'admin' {customer}"
            ),
            format!(
                "UPDATE customer.customers SET status = 'active', suspension_reason = NULL {customer}"
            ),
        ),
        (
            format!("UPDATE customer.customers SET status = 'closed' {customer}"),
            format!("UPDATE customer.customers SET status = 'active' {customer}"),
        ),
        (
            format!("UPDATE customer.customers SET billing_blocked_at = now() {customer}"),
            format!("UPDATE customer.customers SET billing_blocked_at = NULL {customer}"),
        ),
        (
            format!(
                "UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 1 {domain}"
            ),
            format!(
                "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL {domain}"
            ),
        ),
        (
            format!("UPDATE mail.domains SET moving_since = now() {domain}"),
            format!("UPDATE mail.domains SET moving_since = NULL {domain}"),
        ),
    ];
    for (close, open) in &closed {
        o.sql(close).await;
        for token in [&link, &reset] {
            o.open(token).await.expect_error(409, "CONFLICT");
            o.set(token, NEW).await.expect_error(409, "CONFLICT");
        }
        o.sql(open).await;
        // It stays good.
        o.open(&link).await.expect(200);
        o.open(&reset).await.expect(200);
    }
    // For the owner alone also when the customer does not want it.
    let help = format!("/customers/{}/password-help", o.customer);
    let set_help = |enabled: bool| o.call("PUT", &help, json!({"enabled": enabled}));
    assert_eq!(
        set_help(false).await.expect(200).data(),
        &json!({"enabled": false})
    );
    o.set(&reset, NEW).await.expect_error(409, "CONFLICT");
    o.open(&link).await.expect(200);
    set_help(true).await.expect(200);
    o.w.provision().await;
    assert_eq!(o.password(), before);

    // Destroyed: the links have ended, and nothing of the owner stays.
    o.sql(&format!(
        "UPDATE mail.mailboxes SET purge_at = now(), destroy_at_once = true {mailbox}"
    ))
    .await;
    o.w.provision_later().await;
    o.w.provision_and_rest().await;
    let left = "SELECT count(*) FROM mail.mailbox_links WHERE used_at IS NULL";
    assert_eq!(o.one(left).await, "0");
    let left = "SELECT count(*) FROM mail.mailbox_recovery";
    assert_eq!(o.one(left).await, "0");
    let status = format!("SELECT status FROM mail.mailboxes {mailbox}");
    assert_eq!(o.one(&status).await, "deleted");
    o.set(&link, NEW).await.expect_error(422, "INVALID_LINK");
}

/// An invitation from after the block is what an administrator decided.
#[tokio::test]
#[ignore = "needs services"]
async fn a_stolen_mailbox_opens_only_with_an_invitation_from_after_the_block() {
    let o = Office::new().await;
    let early = o.shown_link().await;
    o.sql("UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1")
        .await;
    o.set(&early, NEW).await.expect_error(409, "CONFLICT");
    let mut browser = o.browser().await;
    o.w.deliver().await;
    browser.forgot(&o.w, ANNA).await.expect(202);
    assert!(o.w.deliver().await.is_empty());
    let late = o.shown_link().await;
    o.set(&late, NEW).await.expect(204);
    let shown = o.anna().await;
    assert_eq!(shown["sending_block"]["password_changed"], true);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_shown_link_is_told_to_the_owner_and_the_customer() {
    let o = Office::new().await;
    let link = o.shown_link().await;
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 2);
    for address in [ANNA, OUTSIDE] {
        let email = to(&sent, address);
        assert!(email.text.contains("had it shown"), "{}", email.text);
        assert!(!email.text.contains(&link) && !email.text.contains("#token"));
    }
    let detail = "SELECT detail FROM audit.audit_logs WHERE action = 'mailbox.invited'";
    assert!(o.one(detail).await.contains(r#""link_shown": true"#));
    // Its use says that an administrator knew it.
    o.set(&link, NEW).await.expect(204);
    let sent = o.w.deliver().await;
    // Also at the private address, which has gone with that.
    for address in [ANNA, OUTSIDE] {
        about(&sent, address, "had shown, and so knew");
        about(&sent, address, "no longer helps");
    }
    assert_eq!(sent.len(), 4);
    o.give(OUTSIDE).await;

    // Somebody above does it: the administrators of the customer hear of it as well.
    let boss = platform(&o.w).await;
    o.w.deliver().await;
    let path = format!("/mailboxes/{}/invitation", o.anna);
    call(&o.w, &boss, "POST", &path, json!({"link": true}))
        .await
        .expect(202);
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 3);
    let admin = sent
        .iter()
        .find(|email| ![ANNA, OUTSIDE].contains(&email.to.as_str()));
    assert!(
        admin
            .unwrap()
            .text
            .contains("Somebody at the operator of the platform")
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_invitation_closes_the_mailbox_only_if_asked() {
    let o = Office::new().await;
    let before = o.password();
    let invited = o.invite(json!({"email": "ravi@other.test"})).await;
    let invited = invited.expect(202).data().clone();
    assert_eq!(invited["awaiting_password"], false);
    assert_eq!(invited["invitation"]["sent_to"], "ravi@other.test");
    o.w.provision().await;
    assert_eq!(o.password(), before);
    let first = link_token(&to(&o.w.deliver().await, "ravi@other.test"), PAGE);

    let invited = o
        .invite(json!({"email": "ravi@other.test", "lock": true}))
        .await;
    let invited = invited.expect(202).data().clone();
    assert_eq!(invited["awaiting_password"], true);
    o.w.provision().await;
    let locked = o.password();
    assert!(locked.starts_with("$argon2id$") && locked != before);
    o.set(&first, NEW).await.expect_error(422, "INVALID_LINK");
    let sent = o.w.deliver().await;
    let second = link_token(&to(&sent, "ravi@other.test"), PAGE);
    // The old private address hears both, and cannot undo it: its owner may have left.
    about(&sent, OUTSIDE, "have stopped working");
    about(&sent, OUTSIDE, "no longer helps");
    // The mailbox was in use, so a new private address waits.
    let body = json!({"token": second, "password": NEW, "keep_recovery": true});
    o.guest("mailbox-password/set", body).await.expect(204);
    let sent = o.w.deliver().await;
    assert!(sent.iter().all(|email| email.to != OUTSIDE));
    assert!(sent.iter().all(|email| !email.text.contains("/undo#")));
    assert_eq!(o.anna().await["recovery"]["email_hint"], "r•••@other.test");
    let mut browser = o.browser().await;
    browser.forgot(&o.w, ANNA).await.expect(202);
    assert!(o.w.deliver().await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_invitations_are_refused() {
    let o = Office::new().await;
    let new = |invite: Value| {
        let body = json!({"address": "ravi@example.com", "aliases": ["sales"], "invite": invite});
        o.call("POST", "/mailboxes", body)
    };
    for (invite, field) in [
        (json!({}), "invite"),
        (json!({"email": OUTSIDE, "link": true}), "invite"),
        (json!({"email": "nonsense"}), "invite.email"),
        (json!({"email": "a@b.test,c@d.test"}), "invite.email"),
        (json!({"email": "ravi@example.com"}), "invite.email"),
        (json!({"email": "RAVI+x@example.com"}), "invite.email"),
        (json!({"email": "sales@example.com"}), "invite.email"),
    ] {
        let reply = new(invite.clone()).await.expect(422);
        assert!(
            reply.body["error"]["fields"][field].is_string(),
            "{invite}: {}",
            reply.body
        );
    }
    let both =
        json!({"address": "ravi@example.com", "password": PASSWORD, "invite": {"link": true}});
    let reply = o.call("POST", "/mailboxes", both).await.expect(422);
    assert!(reply.body["error"]["fields"]["password"].is_string());
    let shared = json!({"address": "team@example.com", "kind": "shared"});
    let mut invited = shared.clone();
    invited["invite"] = json!({"link": true});
    o.call("POST", "/mailboxes", invited).await.expect(422);
    // None of them left a mailbox behind, or an email.
    assert_eq!(o.one("SELECT count(*) FROM mail.mailboxes").await, "1");
    assert!(o.w.deliver().await.is_empty());

    let team = o.call("POST", "/mailboxes", shared).await.expect(202);
    let team = id_of(team.data());
    o.w.provision().await;
    for (method, path, body) in [
        ("POST", "invitation", json!({"link": true})),
        ("DELETE", "invitation", Value::Null),
        ("DELETE", "recovery", Value::Null),
    ] {
        let path = format!("/mailboxes/{team}/{path}");
        o.call(method, &path, body).await.expect(409);
    }
    // Suspended and deleted ones have to be open first.
    for action in ["suspend", "restore"] {
        let path = format!("/mailboxes/{}/{action}", o.anna);
        let body = json!({"reason": "admin"});
        o.call("POST", &path, body).await.expect(200);
        let expected = if action == "suspend" { 409 } else { 202 };
        for lock in [false, true] {
            o.invite(json!({"link": true, "lock": lock}))
                .await
                .expect(expected);
        }
    }
    let path = format!("/mailboxes/{}", o.anna);
    o.call("DELETE", &path, Value::Null).await.expect(202);
    o.invite(json!({"link": true})).await.expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_repeated_request_does_not_show_the_link_again() {
    let o = Office::new().await;
    let body = json!({"address": "ravi@example.com", "invite": {"link": true}});
    let send = || {
        o.w.post("/api/v1/mailboxes", body.clone())
            .token(&o.token)
            .header("idempotency-key", "one")
            .send()
    };
    let first = send().await.expect(202);
    let token = token_in(first.data()["invitation_link"].as_str().unwrap());
    let again = send().await.expect(202);
    assert_eq!(again.data()["id"], first.data()["id"]);
    assert!(again.data().get("invitation_link").is_none());
    o.open(&token).await.expect(200);
    // Nobody is in it yet, so nobody is told. Then the mailbox hears who knew the link.
    assert!(o.w.deliver().await.is_empty());
    o.set(&token, NEW).await.expect(204);
    let told = to(&o.w.deliver().await, "ravi@example.com");
    assert!(told.text.contains("so knew"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn invitations_do_not_become_spam() {
    let o = Office::new().await;
    let target = json!({"email": "victim@other.test"});
    for _ in 0..20 {
        o.invite(target.clone()).await.expect(202);
    }
    let reply = o.invite(target.clone()).await.expect(409);
    assert!(reply.body.to_string().contains("Too many invitations"));
    // Nor from another customer, and the last link still works.
    let other = o.w.customer(None).await;
    let other = admin_of(&o.w, other).await;
    active(&o.w, &other, "other.example").await;
    let body = json!({"address": "x@other.example", "invite": target});
    call(&o.w, &other, "POST", "/mailboxes", body.clone())
        .await
        .expect(409);
    assert_eq!(o.anna().await["invitation"]["sent_to"], "victim@other.test");
    // A shown one goes to nobody.
    o.invite(json!({"link": true})).await.expect(202);
    // The next day.
    o.sql("UPDATE mail.mailbox_links SET created_at = created_at - interval '1 day'")
        .await;
    call(&o.w, &other, "POST", "/mailboxes", body)
        .await
        .expect(202);
    // All of a customer together: as many as the plan has, and 200.
    o.sql(&format!(
        "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at, used_at)
         SELECT sha256(n::text::bytea), '{}', '{}', 'invite', n || '@other.test', now(), now()
         FROM generate_series(1, 399) n",
        o.anna, o.customer
    ))
    .await;
    o.invite(json!({"email": "a@other.test"})).await.expect(202);
    o.invite(json!({"email": "b@other.test"})).await.expect(409);
    let csv = "address,invite\nc@example.com,c@other.test\n";
    o.call("POST", "/mailboxes/import", json!({"csv": csv}))
        .await
        .expect(409);
    assert_eq!(
        o.one("SELECT count(*) FROM mail.mailboxes WHERE local_part = 'c'")
            .await,
        "0"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_import_invites_owners() {
    let o = Office::new().await;
    let import = |csv: &str| o.call("POST", "/mailboxes/import", json!({"csv": csv}));
    let csv = "address,password,invite,aliases\n\
               a@example.com,,a@other.test,\n\
               b@example.com,orbit lantern 42,b@other.test,\n\
               c@example.com,,nonsense,\n\
               d@example.com,,D+x@example.com,\n\
               e@example.com,,mail@example.com,mail\n";
    let reply = import(csv).await.expect(422);
    let fields: Vec<&String> = reply.body["error"]["fields"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(fields, ["3.invite", "4.invite", "5.invite", "6.invite"]);
    let csv = "address,password,invite\n\
               a@example.com,,a@other.test\n\
               b@example.com,orbit lantern 42,\n\
               c@example.com,,\n";
    let reply = import(csv).await.expect(202);
    let mailboxes = reply.data()["mailboxes"].as_array().unwrap().clone();
    let shown: Vec<_> = mailboxes
        .iter()
        .map(|one| {
            (
                one["password"].is_string(),
                one["invited"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(shown, [(false, true), (false, false), (true, false)]);
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 1);
    let token = link_token(&to(&sent, "a@other.test"), PAGE);
    o.set(&token, NEW).await.expect(204);
    let file = "/mailboxes/export?awaiting_password=true";
    let file = o.call("GET", file, Value::Null).await.expect(200);
    assert_eq!(String::from_utf8(file.bytes).unwrap().lines().count(), 1);
}

// Forgotten passwords ------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_owner_replaces_a_forgotten_password() {
    let o = Office::new().await;
    let team = json!({"address": "team@example.com", "kind": "shared", "members": [o.anna]});
    o.call("POST", "/mailboxes", team).await.expect(202);
    o.w.provision().await;
    let before = o.password();
    let (browser, code) = o.code().await;
    // As somebody types it from another screen.
    let typed = code.replace(' ', "-");
    let reply = browser.enter(&o.w, "Anna@Example.com", &typed).await;
    let token = reply.expect(200).data()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    browser
        .enter(&o.w, ANNA, &code)
        .await
        .expect_error(422, "INVALID_CODE");
    let opened = o.open(&token).await.expect(200);
    assert_eq!(opened.data()["purpose"], "reset");
    assert_eq!(opened.data()["sent_to_hint"], Value::Null);
    o.set(&token, NEW).await.expect(204);
    o.set(&token, NEW).await.expect_error(422, "INVALID_LINK");
    o.w.provision().await;
    assert_ne!(o.password(), before);
    assert!(o.w.audited("mailbox.password_recovered", o.anna).await);
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 2);
    for address in [ANNA, OUTSIDE] {
        let text = to(&sent, address).text;
        assert!(text.contains(HINT) && text.contains("team@example.com"));
        assert!(!text.contains(OUTSIDE));
    }
    // The address stays: it proved itself.
    assert_eq!(o.anna().await["recovery"]["email_hint"], HINT);

    // The administrators hear of the first one at once, and then once a day.
    let emails = o.w.auth.emails();
    assert!(tell_recovered_passwords(emails).await.unwrap());
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].text.contains("anna@example.com. It also opens"));
    assert!(sent[0].text.contains("team@example.com"));
    assert!(!tell_recovered_passwords(emails).await.unwrap());
    let (browser, code) = o.code().await;
    let token = browser.enter(&o.w, ANNA, &code).await.expect(200);
    let token = token.data()["token"].as_str().unwrap().to_owned();
    o.set(&token, PASSWORD).await.expect(204);
    o.w.deliver().await;
    assert!(!tell_recovered_passwords(emails).await.unwrap());
    // A day later, or after the clock was ahead.
    for told in ["- interval '25 hours'", "+ interval '1 year'"] {
        o.sql(&format!(
            "UPDATE customer.customers SET recovered_told_at = now() {told};
             UPDATE mail.mailboxes SET password_recovered_at = now() WHERE kind = 'person'"
        ))
        .await;
        assert!(tell_recovered_passwords(emails).await.unwrap());
        assert_eq!(o.w.deliver().await.len(), 1);
    }
}

/// Neither the answer, nor its time, nor the cookie says whether there is such a mailbox.
#[tokio::test]
#[ignore = "needs services"]
async fn a_stranger_learns_nothing() {
    let o = Office::new().await;
    create(&o.w, &o.token, "ben@example.com").await.expect(202);
    let team = json!({"address": "team@example.com", "kind": "shared", "members": [o.anna]});
    o.call("POST", "/mailboxes", team).await.expect(202);
    let mut answers = Vec::new();
    for address in [
        ANNA,
        "ben@example.com",
        "team@example.com",
        "nobody@example.com",
        "x@gmail.test",
        "nonsense",
        "",
    ] {
        let mut browser = o.browser().await;
        browser.ip = random_ip();
        let mut seen = Vec::new();
        for step in 0..3 {
            let start = Instant::now();
            let reply = match step {
                0 => browser.forgot(&o.w, address).await,
                1 => browser.enter(&o.w, address, "12345678").await,
                _ => {
                    let body = json!({"address": address});
                    o.w.post("/api/v1/mailbox-recovery/request", body)
                        .from(browser.ip)
                        .send()
                        .await
                }
            };
            let took = start.elapsed();
            assert!(took >= Duration::from_millis(400), "{address}: {took:?}");
            let names: Vec<String> = reply.headers.keys().map(ToString::to_string).collect();
            let mut body = reply.body.clone();
            if let Some(error) = body["error"].as_object_mut() {
                error.remove("request_id");
            }
            seen.push((reply.status.as_u16(), names, body));
        }
        assert_eq!(browser.cookie.len(), "__Host-rm_browser=".len() + 43);
        answers.push(seen);
    }
    assert_eq!(answers[0][0].0, 202);
    assert_eq!(answers[0][1].0, 422);
    assert_eq!(answers[0][2].0, 202);
    for (index, other) in answers.iter().enumerate() {
        assert_eq!(other, &answers[0], "{index}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_code_works_in_the_browser_that_asked_and_nowhere_else() {
    let o = Office::new().await;
    let (owner, code) = o.code().await;
    // A thief who saw the code, with his own browser, with none, and with one that asked too.
    let nobody = o.browser().await;
    nobody
        .enter(&o.w, ANNA, &code)
        .await
        .expect_error(422, "INVALID_CODE");
    let mut thief = o.browser().await;
    thief.ip = random_ip();
    thief.forgot(&o.w, "nobody@example.com").await.expect(202);
    thief
        .enter(&o.w, ANNA, &code)
        .await
        .expect_error(422, "INVALID_CODE");
    thief.forgot(&o.w, ANNA).await.expect(202);
    let other = code_in(&to(&o.w.deliver().await, OUTSIDE));
    assert_ne!(code, other);
    for code in [&code, &wrong(&other)] {
        thief
            .enter(&o.w, ANNA, code)
            .await
            .expect_error(422, "INVALID_CODE");
    }
    // A cookie that somebody made up is not taken over.
    let mut made_up = o.browser().await;
    made_up.cookie = "__Host-rm_browser=short".into();
    made_up.forgot(&o.w, "nobody@example.com").await.expect(202);
    assert_ne!(made_up.cookie, "__Host-rm_browser=short");
    // For another mailbox it is nothing either.
    create(&o.w, &o.token, "ben@example.com").await.expect(202);
    owner
        .enter(&o.w, "ben@example.com", &code)
        .await
        .expect_error(422, "INVALID_CODE");
    // What the thief did changed nothing for the owner.
    owner.enter(&o.w, ANNA, &code).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn guessing_ends_after_five_tries_also_all_at_once() {
    let o = Office::new().await;
    let (browser, code) = o.code().await;
    for _ in 0..4 {
        browser
            .enter(&o.w, ANNA, &wrong(&code))
            .await
            .expect_error(422, "INVALID_CODE");
    }
    // What is no code at all does not count.
    browser.enter(&o.w, ANNA, "1234").await.expect(422);
    browser.enter(&o.w, ANNA, &code).await.expect(200);

    let (browser, code) = o.code().await;
    let guess = wrong(&code);
    let tries = (0..8).map(|_| browser.enter(&o.w, ANNA, &guess));
    for reply in join_all(tries).await {
        reply.expect_error(422, "INVALID_CODE");
    }
    let tries =
        "SELECT max(tries) FROM mail.mailbox_links WHERE used_at IS NULL AND purpose = 'code'";
    assert_eq!(o.one(tries).await, "5");
    browser
        .enter(&o.w, ANNA, &code)
        .await
        .expect_error(422, "INVALID_CODE");
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_old_code_does_not_work() {
    let o = Office::new().await;
    let (mut browser, first) = o.code().await;
    // The same browser asks again: only the last one counts, and has tries of its own.
    browser.forgot(&o.w, ANNA).await.expect(202);
    let second = code_in(&to(&o.w.deliver().await, OUTSIDE));
    if first != second {
        browser.enter(&o.w, ANNA, &first).await.expect(422);
    }
    o.sql("UPDATE mail.mailbox_links SET expires_at = now() - interval '1 second'")
        .await;
    browser
        .enter(&o.w, ANNA, &second)
        .await
        .expect_error(422, "INVALID_CODE");
    // What a right one gave ends as well.
    o.sql("DELETE FROM mail.mailbox_links").await;
    let (browser, code) = o.code().await;
    let token = browser.enter(&o.w, ANNA, &code).await.expect(200);
    o.sql("UPDATE mail.mailbox_links SET expires_at = now() - interval '1 second'")
        .await;
    let token = token.data()["token"].as_str().unwrap();
    o.set(token, NEW).await.expect_error(422, "INVALID_LINK");
}

/// Between the code and the new password, everything can change.
#[tokio::test]
#[ignore = "needs services"]
async fn a_right_code_is_worth_nothing_when_the_address_is_gone() {
    let o = Office::new().await;
    for change in 0..4 {
        o.give(OUTSIDE).await;
        o.sql("DELETE FROM mail.mailbox_links").await;
        let (browser, code) = o.code().await;
        let token = browser.enter(&o.w, ANNA, &code).await.expect(200);
        let token = token.data()["token"].as_str().unwrap().to_owned();
        let (browser, code) = o.code().await;
        match change {
            0 => {
                let path = format!("/mailboxes/{}/recovery", o.anna);
                let shown = o.call("DELETE", &path, Value::Null).await.expect(200);
                assert_eq!(shown.data()["recovery"], Value::Null);
                o.call("DELETE", &path, Value::Null).await.expect(200);
                let sent = o.w.deliver().await;
                to(&sent, ANNA);
                to(&sent, OUTSIDE);
            }
            1 => {
                let path = format!("/mailboxes/{}/password", o.anna);
                let body = json!({"password": PASSWORD});
                o.call("POST", &path, body).await.expect(202);
            }
            2 => o.give("new@other.test").await,
            _ => {
                o.name("new@other.test").await;
            }
        }
        browser
            .enter(&o.w, ANNA, &code)
            .await
            .expect_error(422, "INVALID_CODE");
        let reply = o.set(&token, NEW).await;
        assert_eq!(reply.code(), "INVALID_LINK", "{change}");
        o.w.deliver().await;
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn strangers_do_not_use_up_the_emails_of_the_owner() {
    let o = Office::new().await;
    // Ten networks, and three emails for each of them at most.
    let ask = async |network: String| {
        let mut browser = o.browser().await;
        browser.ip = network.parse().unwrap();
        browser.forgot(&o.w, ANNA).await.expect(202);
        o.w.deliver().await.len()
    };
    let [a, b] = [Uuid::new_v4().as_bytes()[0], Uuid::new_v4().as_bytes()[1]];
    let mut sent = Vec::new();
    for host in 1..=5 {
        sent.push(ask(format!("11.{a}.{b}.{host}")).await);
    }
    assert_eq!(sent, [1, 1, 1, 0, 0]);
    let mut more = 0;
    for net in 0..10 {
        more += ask(format!("2001:db8:{a:x}{net}::1")).await;
    }
    assert_eq!(more, 7);
    // From where the owner reads mail, there is a budget of its own, which also ends.
    o.sql(&format!(
        "INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, last_at)
         VALUES ('{}', '{}', current_date, '12.{a}.{b}.0/24', now())",
        o.anna, o.customer
    ))
    .await;
    let mut own = Vec::new();
    for host in 1..=6 {
        own.push(ask(format!("12.{a}.{b}.{host}")).await);
    }
    assert_eq!(own, [1, 1, 1, 1, 1, 0]);
    // The next day.
    o.sql("UPDATE mail.mailbox_links SET created_at = created_at - interval '1 day'")
        .await;
    assert_eq!(ask(format!("11.{a}.{b}.9")).await, 1);

    // Links into the mailbox have the same limits.
    let mut links = 0;
    for host in 1..=5 {
        let body = json!({"address": ANNA});
        let ip = format!("13.{a}.{b}.{host}").parse().unwrap();
        let request = o.w.post("/api/v1/mailbox-recovery/request", body).from(ip);
        request.send().await.expect(202);
        links += o.w.deliver().await.len();
    }
    assert_eq!(links, 3);
}

#[tokio::test]
#[ignore = "needs services"]
async fn one_browser_and_one_address_ask_only_so_often() {
    let o = Office::new().await;
    let mut browser = o.browser().await;
    for _ in 0..5 {
        browser.forgot(&o.w, "nobody@example.com").await.expect(202);
    }
    let reply = browser.forgot(&o.w, "nobody@example.com").await;
    reply.expect_error(429, "RATE_LIMITED");
    // Without the cookie, the address counts.
    let mut last = 0;
    for _ in 0..15 {
        let mut new = o.browser().await;
        last = new.forgot(&o.w, "x@example.com").await.status.as_u16();
    }
    assert_eq!(last, 429);
    let mut limited = false;
    for _ in 0..31 {
        limited = browser.enter(&o.w, ANNA, "12345678").await.status == 429;
    }
    assert!(limited);
    // Links cannot be guessed. A whole company opens its invitations in the same office.
    let mut refused_after = 0;
    for n in 0..=300 {
        let body = json!({"token": "x", "password": NEW});
        let request = o.w.post("/api/v1/mailbox-password/set", body);
        if request.send().await.status == 429 {
            refused_after = n;
            break;
        }
    }
    assert_eq!(refused_after, 300);
}

/// With the mailbox, somebody could also reset the password of the portal. So a weak address
/// outside must not open it, and a stranger does not learn why.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_opens_a_portal_gets_no_code() {
    let o = Office::new().await;
    let second = active(&o.w, &o.token, "example.net").await;
    let path = format!("/domains/{second}/main");
    let main = json!({"main": o.domain});
    o.call("PUT", &path, main).await.expect(200);
    let path = format!("/mailboxes/{}/aliases", o.anna);
    o.call("PUT", &path, json!({"aliases": ["boss"]}))
        .await
        .expect(200);
    let team = json!({"address": "team@example.com", "kind": "shared", "members": [o.anna]});
    o.call("POST", "/mailboxes", team).await.expect(202);
    let list = json!({"address": "all@example.com", "members": [o.anna]});
    o.call("POST", "/lists", list).await.expect(202);
    let list = json!({"address": "everybody@example.com", "everyone": true});
    o.call("POST", "/lists", list).await.expect(202);
    o.w.provision().await;
    // Two steps, one of them at another customer.
    let far = o.w.customer(None).await;
    let far = admin_of(&o.w, far).await;
    let domain = active(&o.w, &far, "far.example").await;
    publish(&o.w, &far, &domain).await;
    forward(&o.w, &far, "ceo@far.example", &["anna+ceo@example.com"])
        .await
        .expect(202);
    let third = o.w.customer(None).await;
    let third = admin_of(&o.w, third).await;
    let domain = active(&o.w, &third, "third.example").await;
    publish(&o.w, &third, &domain).await;
    forward(&o.w, &third, "owner@third.example", &["ceo@far.example"])
        .await
        .expect(202);
    o.w.provision().await;
    let user = o.w.user(Home::Customer(o.customer), "CUSTOMER_STAFF").await;
    let quiet = async || {
        o.sql("DELETE FROM mail.mailbox_links").await;
        let mut browser = o.browser().await;
        browser.ip = random_ip();
        browser.forgot(&o.w, ANNA).await.expect(202);
        o.w.deliver().await.is_empty()
    };
    let sign_in_as = async |email: &str| {
        o.sql(&format!(
            "UPDATE identity.users SET email = '{email}' WHERE id = '{}'",
            user.id
        ))
        .await;
    };
    assert!(!quiet().await);
    for email in [
        ANNA,
        "anna+portal@example.com",
        "anna@example.net",
        "boss@example.com",
        "boss@example.net",
        "team@example.com",
        "all@example.com",
        "everybody@example.com",
        "ceo@far.example",
        "owner@third.example",
    ] {
        sign_in_as(email).await;
        assert!(quiet().await, "{email}");
    }
    for email in ["ben@example.com", "nobody@example.com", "x@far.example"] {
        sign_in_as(email).await;
        assert!(!quiet().await, "{email}");
    }
    // Mail to unknown names comes to Anna.
    let path = format!("/domains/{}/catch-all", o.domain);
    let body = json!({"mailbox": o.anna});
    o.call("PUT", &path, body).await.expect(200);
    for email in ["nobody@example.com", "nobody@example.net"] {
        sign_in_as(email).await;
        assert!(quiet().await, "{email}");
    }
    sign_in_as("postmaster@example.com").await;

    // Whoever is in the mailbox reads why, without a link.
    sign_in_as(ANNA).await;
    o.guest("mailbox-recovery/request", json!({"address": ANNA}))
        .await
        .expect(202);
    let told = to(&o.w.deliver().await, ANNA).text;
    assert!(told.contains("not possible for this mailbox") && !told.contains("token="));
    // And an invitation offers no such help.
    let invited = o.invite(json!({"email": "new@other.test"})).await;
    invited.expect(202);
    let sent = o.w.deliver().await;
    let token = link_token(&to(&sent, "new@other.test"), PAGE);
    let opened = o.open(&token).await.expect(200);
    assert_eq!(opened.data()["sent_to_hint"], Value::Null);
    let body = json!({"token": token, "password": NEW, "keep_recovery": true});
    o.guest("mailbox-password/set", body).await.expect(204);
    assert_eq!(o.anna().await["recovery"], Value::Null);
}

/// Mail also arrives by an address that nobody has, and domains have two ways of writing.
#[tokio::test]
#[ignore = "needs services"]
async fn a_portal_behind_a_catch_all_or_another_alphabet_gets_no_code() {
    let o = Office::new().await;
    let ben = create(&o.w, &o.token, "ben@example.com").await;
    ben.expect(202);
    let books = active(&o.w, &o.token, "b\u{fc}cher.example").await;
    let path = format!("/domains/{books}/main");
    let main = json!({"main": o.domain});
    o.call("PUT", &path, main).await.expect(200);
    let mut others = Vec::new();
    for name in ["far.example", "third.example"] {
        let customer = o.w.customer(None).await;
        let token = admin_of(&o.w, customer).await;
        let domain = active(&o.w, &token, name).await;
        publish(&o.w, &token, &domain).await;
        others.push(token);
    }
    let forwards = [
        (0, "ceo@far.example", "typo+x@example.com"),
        (1, "owner@third.example", "ceo@far.example"),
        (0, "other@far.example", "ben@example.com"),
        (0, "books@far.example", "typo@xn--bcher-kva.example"),
    ];
    for (who, address, to) in forwards {
        let made = forward(&o.w, &others[who], address, &[to]).await;
        made.expect(202);
    }
    o.w.provision().await;
    let user = o.w.user(Home::Customer(o.customer), "CUSTOMER_STAFF").await;
    let gets_a_code = async |email: &str| {
        o.sql(&format!(
            "DELETE FROM mail.mailbox_links;
             UPDATE identity.users SET email = '{email}' WHERE id = '{}'",
            user.id
        ))
        .await;
        let mut browser = o.browser().await;
        browser.ip = random_ip();
        browser.forgot(&o.w, ANNA).await.expect(202);
        !o.w.deliver().await.is_empty()
    };
    for email in ["ceo@far.example", "owner@third.example"] {
        assert!(gets_a_code(email).await, "{email}");
    }
    let mut wrong = Vec::new();
    for email in ["anna@b\u{fc}cher.example", "anna+x@b\u{fc}cher.example"] {
        if gets_a_code(email).await {
            wrong.push(email);
        }
    }
    let path = format!("/domains/{}/catch-all", o.domain);
    let body = json!({"mailbox": o.anna});
    o.call("PUT", &path, body).await.expect(200);
    for email in [
        "ceo@far.example",
        "owner@third.example",
        "books@far.example",
        "nobody@b\u{fc}cher.example",
    ] {
        if gets_a_code(email).await {
            wrong.push(email);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    for email in ["other@far.example", "ben@example.com", "x@gmail.test"] {
        assert!(gets_a_code(email).await, "{email}");
    }
}

/// A right code, and then somebody gets a portal account at that address.
#[tokio::test]
#[ignore = "needs services"]
async fn an_account_that_comes_in_between_is_seen() {
    let o = Office::new().await;
    let (browser, code) = o.code().await;
    let token = browser.enter(&o.w, ANNA, &code).await.expect(200);
    let token = token.data()["token"].as_str().unwrap().to_owned();
    let user = o.w.user(Home::Platform, "SUPPORT_AGENT").await;
    o.sql(&format!(
        "UPDATE identity.users SET email = '{ANNA}' WHERE id = '{}'",
        user.id
    ))
    .await;
    let reply = o.set(&token, NEW).await.expect_error(409, "CONFLICT");
    assert!(!reply.body.to_string().contains("portal"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_can_turn_the_help_off() {
    let o = Office::new().await;
    let path = format!("/customers/{}/password-help", o.customer);
    let read = async || {
        let reply = o.call("GET", &path, Value::Null).await.expect(200);
        reply.data()["enabled"].as_bool().unwrap()
    };
    assert!(read().await);
    let (browser, code) = o.code().await;
    for _ in 0..2 {
        o.call("PUT", &path, json!({"enabled": false}))
            .await
            .expect(200);
    }
    assert!(!read().await);
    let entries =
        "SELECT count(*) FROM audit.audit_logs WHERE action = 'customer.password_help_changed'";
    assert_eq!(o.one(entries).await, "1");
    browser
        .enter(&o.w, ANNA, &code)
        .await
        .expect_error(422, "INVALID_CODE");
    let mut other = o.browser().await;
    other.forgot(&o.w, ANNA).await.expect(202);
    o.guest("mailbox-recovery/request", json!({"address": ANNA}))
        .await
        .expect(202);
    assert!(o.w.deliver().await.is_empty());
    o.call("PUT", &path, json!({"enabled": true}))
        .await
        .expect(200);
    o.code().await;
}

// Private addresses -----------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_address_outside_is_confirmed_on_both_sides_and_waits() {
    let o = Office::new().await;
    o.sql("DELETE FROM mail.mailbox_recovery").await;
    let token = o.link_into_mailbox().await;
    let opened = o
        .guest("mailbox-recovery/open", json!({"token": token}))
        .await
        .expect(200);
    assert_eq!(opened.data()["purpose"], "address");
    assert_eq!(opened.data()["email_hint"], Value::Null);
    let change = |email: &str| {
        o.guest(
            "mailbox-recovery/change",
            json!({"token": token, "email": email}),
        )
    };
    // A mistake in typing does not need another link.
    change("rawi@gmail.test").await.expect(202);
    change("Ravi.K@Gmail.test").await.expect(202);
    let sent = o.w.deliver().await;
    // The first one was replaced before it was sent.
    assert_eq!(sent.len(), 1);
    let confirm = link_token(&to(&sent, OUTSIDE), "mailbox/recovery/confirm");
    assert_eq!(o.anna().await["recovery"], Value::Null);
    let body = json!({"token": confirm});
    let opened = o
        .guest("mailbox-recovery/open", body.clone())
        .await
        .expect(200);
    assert_eq!(opened.data()["email_hint"], HINT);
    let confirmed = o
        .guest("mailbox-recovery/confirm", body.clone())
        .await
        .expect(200);
    o.guest("mailbox-recovery/confirm", body)
        .await
        .expect_error(422, "INVALID_LINK");
    change("x@gmail.test")
        .await
        .expect_error(422, "INVALID_LINK");
    let sent = o.w.deliver().await;
    assert!(to(&sent, ANNA).text.contains("If this was not you"));
    // The mailbox and the administrator, with a hint only.
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|email| !email.text.contains(OUTSIDE)));
    assert!(o.w.audited("mailbox.recovery_set", o.anna).await);
    let shown = o.anna().await;
    assert_eq!(shown["recovery"]["email_hint"], HINT);
    // Whoever confirmed it learns the same as the administrator.
    assert_eq!(confirmed.data(), &shown["recovery"]);
    for email in &sent {
        assert_eq!(email.subject, format!("New private address for {ANNA}"));
        assert!(
            email.text.contains("It can be used from "),
            "{}",
            email.text
        );
        assert!(email.text.contains(" Indian time, and until then"));
    }

    let ask = async || {
        o.sql("DELETE FROM mail.mailbox_links").await;
        let mut browser = o.browser().await;
        browser.ip = random_ip();
        browser.forgot(&o.w, ANNA).await.expect(202);
        o.w.deliver().await.len()
    };
    assert_eq!(ask().await, 0);
    o.sql("UPDATE mail.mailbox_recovery SET usable_from = usable_from - interval '167 hours'")
        .await;
    assert_eq!(ask().await, 0);
    o.sql("UPDATE mail.mailbox_recovery SET usable_from = usable_from - interval '61 minutes'")
        .await;
    assert_eq!(ask().await, 1);
    // A clock that jumped ahead does not make the wait shorter.
    o.w.clock_jumps().await;
    o.w.look_at_clock().await;
    assert_eq!(ask().await, 0);
}

/// Somebody has left, and added a private address long ago. A new password from an
/// administrator is meant to end that, whichever way it is set.
#[tokio::test]
#[ignore = "needs services"]
async fn who_has_left_does_not_come_back_with_an_old_address() {
    let o = Office::new().await;
    let gone = async |o: &Office| {
        assert_eq!(o.anna().await["recovery"], Value::Null);
        o.w.deliver().await;
        let mut browser = o.browser().await;
        browser.forgot(&o.w, ANNA).await.expect(202);
        assert!(o.w.deliver().await.is_empty(), "no code goes outside");
        o.sql("DELETE FROM mail.mailbox_links").await;
        o.give(OUTSIDE).await;
    };
    let path = format!("/mailboxes/{}/password", o.anna);
    o.give(OUTSIDE).await;
    let shown = o.call("POST", &path, json!({"password": NEW})).await;
    assert_eq!(shown.expect(202).data()["recovery"], Value::Null);
    // The person hears of it.
    let sent = o.w.deliver().await;
    assert!(to(&sent, OUTSIDE).text.contains("no longer helps"));
    gone(&o).await;

    let body = json!({"email": "next@other.test", "lock": true});
    let shown = o.invite(body).await.expect(202);
    assert_eq!(shown.data()["recovery"], Value::Null);
    gone(&o).await;

    // Without a lock, when the next person has chosen.
    let link = o.shown_link().await;
    assert_eq!(o.anna().await["recovery"]["email_hint"], HINT);
    o.set(&link, PASSWORD).await.expect(204);
    gone(&o).await;

    // The same person, invited at this address, keeps it.
    for lock in [false, true] {
        let body = json!({"email": OUTSIDE, "lock": lock});
        o.invite(body).await.expect(202);
        let sent = o.w.deliver().await;
        let link = link_token(&about(&sent, OUTSIDE, "/mailbox/password#"), PAGE);
        o.set(&link, NEW).await.expect(204);
        assert_eq!(o.anna().await["recovery"]["email_hint"], HINT);
        o.w.deliver().await;
    }
}

/// With a clock that is ahead, an address from yesterday looks as if it had been there for years.
#[tokio::test]
#[ignore = "needs services"]
async fn while_the_clock_may_be_wrong_no_address_counts_as_old() {
    let o = Office::new().await;
    let path = format!("/mailboxes/{}/password", o.anna);
    let anew = async || {
        let reply = o
            .call(
                "POST",
                &path,
                json!({"password": NEW, "keep_recovery": true}),
            )
            .await;
        reply.expect(202).data()["recovery"].is_null()
    };
    o.sql(
        "UPDATE mail.mailbox_recovery SET confirmed_at = now() - interval '60 days',
             usable_from = now() - interval '53 days'",
    )
    .await;
    assert!(!anew().await, "an old address stays");
    o.w.clock_jumps().await;
    o.w.look_at_clock().await;
    assert!(anew().await, "nobody knows how old it is");
}

/// Somebody has the password of the mailbox, and wants to come back after it is changed.
#[tokio::test]
#[ignore = "needs services"]
async fn a_thief_cannot_stay_with_an_address_of_his_own() {
    let o = Office::new().await;
    let sent = o.name("thief@evil.test").await;
    // The owner, the address from before and the administrator.
    assert_eq!(sent.len(), 3);
    let undo = link_token(&to(&sent, OUTSIDE), "mailbox/recovery/undo");
    assert!(!to(&sent, OUTSIDE).text.contains("thief@evil"));
    let mut browser = o.browser().await;
    browser.forgot(&o.w, ANNA).await.expect(202);
    assert!(o.w.deliver().await.is_empty());

    // He changes it once more: the last one that worked is still told, and comes back.
    let sent = o.name("thief@bad.test").await;
    let second = link_token(&to(&sent, OUTSIDE), "mailbox/recovery/undo");
    let back = |token: &str| o.guest("mailbox-recovery/undo", json!({"token": token}));
    back(&undo).await.expect_error(422, "INVALID_LINK");
    let opened = o
        .guest("mailbox-recovery/open", json!({"token": second}))
        .await
        .expect(200);
    assert_eq!(opened.data()["email_hint"], HINT);
    back(&second).await.expect(204);
    back(&second).await.expect_error(422, "INVALID_LINK");
    let sent = o.w.deliver().await;
    to(&sent, ANNA);
    assert_eq!(sent.len(), 2);
    // It works again at once.
    let (owner, code) = o.code().await;
    owner.enter(&o.w, ANNA, &code).await.expect(200);

    // Without the owner: a new password from the administrator removes his address, also if
    // that is to keep the address of the owner, and one that is older stays then.
    o.sql("DELETE FROM mail.mailbox_links").await;
    let path = format!("/mailboxes/{}/password", o.anna);
    let body = json!({"password": PASSWORD, "keep_recovery": true});
    let reset = || o.call("POST", &path, body.clone());
    reset().await.expect(202);
    assert_eq!(o.anna().await["recovery"]["email_hint"], HINT);
    o.name("thief@evil.test").await;
    let shown = reset().await.expect(202);
    assert_eq!(shown.data()["recovery"], Value::Null);
    o.w.deliver().await;
    // Also after his seven days, and with an invitation.
    for days in [8, 29] {
        o.give(OUTSIDE).await;
        o.sql("DELETE FROM mail.mailbox_links").await;
        o.name("thief@evil.test").await;
        o.sql(&format!(
            "UPDATE mail.mailbox_recovery SET confirmed_at = confirmed_at - interval '{days} days',
                 usable_from = usable_from - interval '{days} days'"
        ))
        .await;
        let link = o.shown_link().await;
        o.set(&link, NEW).await.expect(204);
        assert_eq!(o.anna().await["recovery"], Value::Null);
        o.w.deliver().await;
    }
    let detail = "SELECT string_agg(detail::text, ' ') FROM audit.audit_logs WHERE action = 'mailbox.recovery_removed'";
    let detail = o.one(detail).await;
    assert!(detail.contains(r#""undone": true"#) && detail.contains(r#""by_password": true"#));
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_address_here_is_not_outside() {
    let o = Office::new().await;
    let far = o.w.customer(None).await;
    let far = admin_of(&o.w, far).await;
    let main = active(&o.w, &far, "far.example").await;
    let second = active(&o.w, &far, "far.test").await;
    let path = format!("/domains/{second}/main");
    call(&o.w, &far, "PUT", &path, json!({"main": main}))
        .await
        .expect(200);
    active(&o.w, &far, "xn--exmple-cua.com").await;
    // Somebody entered a domain that is not his. That must not end the help of others.
    let body = json!({"name": "gmail.test"});
    call(&o.w, &far, "POST", "/domains", body).await.expect(201);
    let token = o.link_into_mailbox().await;
    let change = |email: &str| {
        o.guest(
            "mailbox-recovery/change",
            json!({"token": token, "email": email}),
        )
    };
    for email in [
        ANNA,
        "x@example.com",
        "x@far.example",
        "x@FAR.test",
        "x@exämple.com",
        "nonsense",
        "a@b.test, c@d.test",
    ] {
        let reply = change(email).await.expect(422);
        assert!(
            reply.body["error"]["fields"]["email"].is_string(),
            "{email}"
        );
    }
    change("x@later.test").await.expect(202);
    let sent = o.w.deliver().await;
    let confirm = link_token(&to(&sent, "x@later.test"), "mailbox/recovery/confirm");
    // Its domain comes here before the link is used.
    active(&o.w, &far, "later.test").await;
    let confirm = json!({"token": confirm});
    o.guest("mailbox-recovery/confirm", confirm)
        .await
        .expect(409);
    // Or later, when the address already helps.
    o.give("x@later.test").await;
    let mut browser = o.browser().await;
    browser.forgot(&o.w, ANNA).await.expect(202);
    assert!(o.w.deliver().await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_does_not_send_confirmations_without_end() {
    let o = Office::new().await;
    let token = o.link_into_mailbox().await;
    let change = |email: String| {
        o.guest(
            "mailbox-recovery/change",
            json!({"token": token, "email": email}),
        )
    };
    for number in 0..5 {
        change(format!("v{number}@other.test")).await.expect(202);
    }
    change("v5@other.test".into()).await.expect(409);
}

// Who may do it, and what is left ---------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn neither_another_customer_nor_a_key_makes_a_link() {
    let o = Office::new().await;
    let other = o.w.customer(None).await;
    let other = admin_of(&o.w, other).await;
    let tree = o.w.tree().await;
    let reseller = o.w.sign_in(&tree.reseller_admin).await;
    for token in [&other, &reseller] {
        for (method, path, body) in [
            ("POST", "invitation", json!({"link": true})),
            ("DELETE", "invitation", Value::Null),
            ("DELETE", "recovery", Value::Null),
        ] {
            let path = format!("/mailboxes/{}/{path}", o.anna);
            let reply = call(&o.w, token, method, &path, body).await;
            reply.expect_error(404, "NOT_FOUND");
        }
        let path = format!("/customers/{}/password-help", o.customer);
        call(&o.w, token, "GET", &path, Value::Null)
            .await
            .expect(404);
        call(&o.w, token, "PUT", &path, json!({"enabled": false}))
            .await
            .expect(404);
    }
    let admin = o.w.user(Home::Customer(o.customer), "CUSTOMER_ADMIN").await;
    let key = o.w.api_key(admin.id, &["mailboxes:manage"]).await;
    let path = format!("/mailboxes/{}/invitation", o.anna);
    let reply = call(&o.w, &key, "POST", &path, json!({"link": true})).await;
    reply.expect_error(401, "UNAUTHENTICATED");
    assert!(o.w.deliver().await.is_empty());

    // The role of the program, for another tenant: no row of either table.
    o.shown_link().await;
    for (table, own) in [("mailbox_links", 0), ("mailbox_recovery", 1)] {
        for (customer, expected) in [(o.customer, own), (tree.customer, 0)] {
            let mut tx = o.w.app.begin().await.unwrap();
            let seen: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM mail.{table},
                     (SELECT set_config('app.scope', 'customer:{customer}', true)) s"
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            // The scope is set only now for the first of the two, so once more.
            drop(tx);
            let mut tx = o.w.app.begin().await.unwrap();
            sqlx::query("SELECT set_config('app.scope', $1, true)")
                .bind(format!("customer:{customer}"))
                .execute(&mut *tx)
                .await
                .unwrap();
            let again: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM mail.{table}"
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert!(seen <= again);
            assert_eq!(again, expected, "{table}");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_version_before_hears_who_waits_for_a_password() {
    let o = Office::new().await;
    let unknown =
        "SELECT string_agg(what || ':' || how_many, ',') FROM infrastructure.unknown_before()";
    let waiting = async || o.one(unknown).await.contains("wait for the password");
    assert!(!waiting().await);
    let link = o.shown_link().await;
    assert!(waiting().await);
    o.set(&link, NEW).await.expect(204);
    assert!(!waiting().await);
}

// Handed over to colleagues ------------------------------------------------------------------

impl Office {
    /// Returns what was sent about it.
    async fn hand_over(&self, member: &str, old_mail: bool) -> Vec<Message> {
        self.w.deliver().await;
        let path = format!("/mailboxes/{}/handover", self.anna);
        let body = json!({"members": [member], "old_mail": old_mail, "reason": "Open orders"});
        self.call("POST", &path, body).await.expect(202);
        self.w.deliver().await
    }

    /// The mail server does not know of it yet.
    async fn take_back(&self, address: &str) -> Vec<Message> {
        self.w.deliver().await;
        let path = format!("/mailboxes/{}/handover", self.anna);
        let body = json!({"address_for_shared": address});
        self.call("DELETE", &path, body).await.expect(202);
        self.w.deliver().await
    }

    async fn settle(&self) {
        for _ in 0..3 {
            self.sql("UPDATE mail.mailboxes SET next_run_at = now()")
                .await;
            self.w.provision().await;
        }
    }

    /// Asks for a code and for a link into the mailbox. Returns who got something.
    async fn ask_for_help(&self) -> Vec<String> {
        self.w.deliver().await;
        let mut browser = self.browser().await;
        browser.forgot(&self.w, ANNA).await.expect(202);
        self.guest("mailbox-recovery/request", json!({"address": ANNA}))
            .await
            .expect(202);
        let sent = self.w.deliver().await;
        sent.into_iter().map(|email| email.to).collect()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_hand_over_ends_every_link_and_nobody_gets_in_from_outside() {
    let o = Office::new().await;
    let ben = create(&o.w, &o.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    o.w.provision().await;
    let into = o.link_into_mailbox().await;
    let (browser, code) = o.code().await;
    let invited = o.shown_link().await;

    let sent = o.hand_over(&ben, false).await;
    assert_eq!(
        sent.len(),
        1,
        "only the person, and nothing to her old address"
    );
    let told = to(&sent, OUTSIDE).text;
    assert!(told.contains("goes to colleagues") && !told.contains("token="));
    let nothing_opens = async || {
        o.open(&invited).await.expect_error(422, "INVALID_LINK");
        o.set(&invited, NEW).await.expect_error(422, "INVALID_LINK");
        o.guest("mailbox-recovery/open", json!({"token": into}))
            .await
            .expect_error(422, "INVALID_LINK");
        browser
            .enter(&o.w, ANNA, &code)
            .await
            .expect_error(422, "INVALID_CODE");
    };
    // At once, and also when the mail server has done it.
    nothing_opens().await;
    assert!(o.ask_for_help().await.is_empty());
    o.settle().await;
    nothing_opens().await;
    assert!(o.ask_for_help().await.is_empty(), "nothing for colleagues");
    let handed = o.anna().await;
    assert_eq!(handed["invitation"], Value::Null);
    assert_eq!(handed["recovery"]["email_hint"], HINT);
    let shared: Uuid = handed["handed_over"]["to"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let shared =
        format!("SELECT count(*) FROM mail.mailbox_recovery WHERE mailbox_id = '{shared}'");
    assert_eq!(o.one(&shared).await, "0");
    // An administrator cannot open it that way either.
    o.invite(json!({"link": true})).await.expect(409);
    let path = format!("/mailboxes/{}/password", o.anna);
    o.call("POST", &path, json!({"password": NEW}))
        .await
        .expect(409);

    // Until the mail server has it, mail for her still arrives at the colleagues. They must not
    // name an address of their own.
    let sent = o.take_back("team@example.com").await;
    assert!(to(&sent, OUTSIDE).text.contains("password from before"));
    assert_eq!(sent.len(), 1);
    assert!(o.ask_for_help().await.is_empty());
    o.settle().await;
    nothing_opens().await;
    let mut helped = o.ask_for_help().await;
    helped.sort();
    assert_eq!(helped, [ANNA, OUTSIDE]);
    let (browser, code) = o.code().await;
    let reply = browser.enter(&o.w, ANNA, &code).await.expect(200);
    let token = reply.data()["token"].as_str().unwrap().to_owned();
    o.set(&token, NEW).await.expect(204);

    // What is removed meanwhile is told outside only.
    o.hand_over(&ben, false).await;
    let path = format!("/mailboxes/{}/recovery", o.anna);
    o.call("DELETE", &path, Value::Null).await.expect(200);
    let sent = o.w.deliver().await;
    to(&sent, OUTSIDE);
    assert_eq!(sent.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_a_hand_over_only_an_address_that_was_safe_before_helps_again() {
    let o = Office::new().await;
    let ben = create(&o.w, &o.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    o.w.provision().await;

    // The copy has replaced the password, so an administrator has to let the person in.
    let told = to(&o.hand_over(&ben, true).await, OUTSIDE).text;
    assert!(told.contains("copy of the mail"));
    o.settle().await;
    let told = to(&o.take_back("team@example.com").await, OUTSIDE).text;
    assert!(told.contains("from your administrator") && told.contains("no longer helps"));
    o.settle().await;
    let anna = o.anna().await;
    assert_eq!(anna["recovery"], Value::Null);
    assert_eq!(anna["awaiting_password"], true);
    assert_eq!(o.ask_for_help().await, [ANNA]);
    o.invite(json!({"email": OUTSIDE})).await.expect(202);
    let token = link_token(&to(&o.w.deliver().await, OUTSIDE), PAGE);
    let body = json!({"token": token, "password": NEW, "keep_recovery": true});
    o.guest("mailbox-password/set", body).await.expect(204);
    let nobody_knows = o.password();
    o.w.provision().await;
    assert_ne!(o.password(), nobody_knows, "hers is on the server");
    // It is not a new mailbox: the address waits, as after any change.
    let waits = "SELECT usable_from > now() + interval '6 days' FROM mail.mailbox_recovery";
    assert_eq!(o.one(waits).await, "true");

    // Named 25 days before the hand-over, which lasts 20 days: perhaps by a thief.
    for (days, stays) in [(45, false), (55, true)] {
        o.give(OUTSIDE).await;
        o.sql(&format!(
            "UPDATE mail.mailbox_recovery SET confirmed_at = now() - interval '{days} days'"
        ))
        .await;
        o.hand_over(&ben, false).await;
        o.settle().await;
        o.sql("UPDATE mail.handovers SET requested_at = now() - interval '20 days'")
            .await;
        o.take_back(&format!("team{days}@example.com")).await;
        o.settle().await;
        let anna = o.anna().await;
        assert_eq!(!anna["recovery"].is_null(), stays, "{days}");
        assert_eq!(anna["awaiting_password"], false);
        let removed =
            "SELECT count(*) FROM audit.audit_logs WHERE action = 'mailbox.recovery_removed'
                         AND detail->>'by_handover' = 'true'";
        assert_eq!(o.one(removed).await, "2", "the copy and the young one");
    }

    // While the clock may be wrong, nobody knows how old it is.
    o.hand_over(&ben, false).await;
    o.settle().await;
    o.w.clock_jumps().await;
    o.w.look_at_clock().await;
    o.take_back("later@example.com").await;
    assert_eq!(o.anna().await["recovery"], Value::Null);
}
