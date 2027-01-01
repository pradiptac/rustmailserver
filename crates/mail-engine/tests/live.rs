//! Full lifecycle against a running Stalwart: `scripts/test-live.sh`.
//! Mail is sent over SMTP and read back over IMAP, so a pass means the
//! mailboxes really work, not only that the API said so.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

use lettre::{
    Message, SmtpTransport, Transport,
    message::{Mailboxes, header},
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use resellermail_mail_engine::*;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "live-test-Horse-Battery-41";
const NEW_PASSWORD: &str = "live-test-Staple-Correct-97";
const MIB: u64 = 1024 * 1024;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn port(name: &str) -> u16 {
    env(name).parse().unwrap()
}

fn argon2id(password: &str) -> String {
    use argon2::password_hash::PasswordHasher;
    argon2::Argon2::default()
        .hash_password(password.as_bytes())
        .unwrap()
        .to_string()
}

/// As the page for owners and the worker do it together.
async fn app_password(
    engine: &StalwartEngine,
    account: &AccountRef,
    settings: &AccountSettings,
    code: Option<String>,
) -> MadeAppPassword {
    let place = AccountSettings {
        app_password_place: true,
        ..settings.clone()
    };
    engine.configure_account(account, &place).await.unwrap();
    let new = NewAppPassword {
        description: "phone".into(),
        active_sync: false,
        networks: settings.networks.clone(),
        expires_at: None,
    };
    let made = owners()
        .make_app_password(&owner(&account.address, PASSWORD, code), &account.id, &new)
        .await
        .unwrap();
    engine.configure_account(account, settings).await.unwrap();
    made
}

fn owners() -> StalwartOwners {
    StalwartOwners::new(&env("LIVE_MAIL_URL"), None).unwrap()
}

fn owner(address: &str, password: &str, code: Option<String>) -> OwnerSignIn {
    // Each has an address of his own, so that no test shuts out another.
    let last = Uuid::new_v4().as_bytes()[0];
    OwnerSignIn {
        address: address.into(),
        password: password.into(),
        code: code.map(Into::into),
        from: format!("198.51.100.{last}").parse().unwrap(),
    }
}

/// The app with the codes.
struct Phone(totp_rs::Totp);

impl Phone {
    fn new() -> (Self, SecretString) {
        let bytes = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        let secret = totp_rs::Secret::from(&bytes[..20]);
        let text = secret.to_base32();
        let phone = totp_rs::Builder::new()
            .with_algorithm(totp_rs::Algorithm::SHA1)
            .with_digits(6)
            .with_skew(1)
            .with_step_duration(30)
            .with_secret(secret)
            .with_account_name("mailbox")
            .build()
            .unwrap();
        (Self(phone), text.into())
    }
    fn code(&self) -> String {
        let now = std::time::SystemTime::now();
        let now = now.duration_since(std::time::UNIX_EPOCH).unwrap();
        self.0.generate(now.as_secs()).to_string()
    }
}

/// As a program that signs in with OAuth gets it.
struct OauthToken {
    client: String,
    access: String,
    refresh: String,
}

impl OauthToken {
    async fn post(path: &str, body: Value) -> Value {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = http.post(format!("{}{path}", env("LIVE_MAIL_URL")));
        let request = if path == "/auth/token" {
            let fields: Vec<String> = body
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, value)| format!("{name}={}", escape(value.as_str().unwrap())))
                .collect();
            request
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(fields.join("&"))
        } else {
            request.json(&body)
        };
        request.send().await.unwrap().json().await.unwrap()
    }

    async fn of(user: &str, password: &str) -> Self {
        let redirect = "http://127.0.0.1:1234/cb";
        let client = Self::post(
            "/auth/register",
            json!({"redirect_uris": [redirect], "client_name": "test",
                "token_endpoint_auth_method": "none", "response_types": ["code"],
                "grant_types": ["authorization_code", "refresh_token"]}),
        )
        .await;
        let client = client["client_id"].as_str().unwrap().to_owned();
        // The example of RFC 7636.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        let query = format!(
            "client_id={client}&redirect_uri={}&response_type=code&state=s\
             &code_challenge={challenge}&code_challenge_method=S256",
            escape(redirect)
        );
        let mut reply = Self::post(
            "/api/auth",
            json!({"type": "authCode", "accountName": user, "accountSecret": password,
                "query": query, "consent": true}),
        )
        .await;
        if reply["type"] == "consentRequired" {
            let consent = json!({"type": "authConsent", "token": reply["token"],
                "query": query, "consent": true});
            reply = Self::post("/api/auth", consent).await;
        }
        let location = reply["location"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"));
        let (_, code) = location.split_once("code=").unwrap();
        let code = code.split('&').next().unwrap();
        let reply = Self::post(
            "/auth/token",
            json!({"grant_type": "authorization_code", "client_id": client, "code": code,
                "redirect_uri": redirect, "code_verifier": verifier}),
        )
        .await;
        let token = |name: &str| reply[name].as_str().unwrap().to_owned();
        Self {
            access: token("access_token"),
            refresh: token("refresh_token"),
            client,
        }
    }

    /// Status of a request with it.
    async fn session(&self) -> u16 {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = http.get(format!("{}/jmap/session", env("LIVE_MAIL_URL")));
        let reply = request.bearer_auth(&self.access).send().await.unwrap();
        reply.status().as_u16()
    }

    async fn refreshes(&self) -> bool {
        let body = json!({"grant_type": "refresh_token", "client_id": self.client,
            "refresh_token": self.refresh});
        Self::post("/auth/token", body).await["access_token"].is_string()
    }
}

/// Everything except letters and digits as %XX.
fn escape(text: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte);
    text.bytes()
        .map(|byte| match byte {
            byte if plain(byte) => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// Messages in INBOX, or the server's refusal.
fn inbox(user: &str, password: &str) -> Result<usize, String> {
    let tls = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port("LIVE_IMAP_PORT"))).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    let mut stream = BufReader::new(tls.connect("localhost", tcp).unwrap());
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();

    let mut exists = 0;
    for (tag, command) in [
        ("a1", format!("LOGIN \"{user}\" \"{password}\"")),
        ("a2", "SELECT INBOX".to_owned()),
    ] {
        write!(stream.get_mut(), "{tag} {command}\r\n").unwrap();
        loop {
            line.clear();
            // Some refusals close the connection instead of answering.
            if stream.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                return Err("connection closed".into());
            }
            if let Some(count) = line
                .strip_prefix("* ")
                .and_then(|l| l.trim_end().strip_suffix(" EXISTS"))
            {
                exists = count.parse().unwrap();
            }
            if let Some(status) = line.strip_prefix(tag) {
                if !status.trim_start().starts_with("OK") {
                    return Err(status.trim().to_owned());
                }
                break;
            }
        }
    }
    Ok(exists)
}

/// The server accepts five connections per second from one IP address and closes
/// further ones. The tests run in parallel, so they take turns.
fn pace() {
    static LAST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = LAST.lock().unwrap_or_else(|e| e.into_inner());
    std::thread::sleep(Duration::from_millis(250));
}

/// `to` may be several addresses, separated by commas.
fn send(from: &str, password: &str, to: &str, body: String) -> Result<(), String> {
    send_mail((from, password), from, to, body)
}

/// With another address than that of the sign-in.
fn send_from(user: &str, from: &str, to: &str) -> Result<(), String> {
    send_mail((user, PASSWORD), from, to, "as another".into())
}

fn send_mail(
    (user, password): (&str, &str),
    from: &str,
    to: &str,
    body: String,
) -> Result<(), String> {
    pace();
    let tls = TlsParameters::builder("localhost".into())
        .dangerous_accept_invalid_certs(true)
        .dangerous_accept_invalid_hostnames(true)
        .build()
        .unwrap();
    let message = Message::builder()
        .from(from.parse().unwrap())
        .mailbox(header::To::from(to.parse::<Mailboxes>().unwrap()))
        .subject("live test")
        .message_id(Some(format!("<{}@example.test>", Uuid::new_v4())))
        .body(body)
        .unwrap();
    SmtpTransport::builder_dangerous("127.0.0.1")
        .port(port("LIVE_SMTPS_PORT"))
        .tls(Tls::Wrapper(tls))
        .credentials(Credentials::new(user.into(), password.into()))
        .timeout(Some(Duration::from_secs(15)))
        .build()
        .send(&message)
        .map(drop)
        .map_err(|e| e.to_string())
}

fn wait_for_inbox(user: &str, password: &str, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let actual = inbox(user, password);
        if actual == Ok(expected) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{user}: expected {expected} messages, got {actual:?}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn domain_ref(domain: &EngineDomain) -> DomainRef {
    DomainRef {
        id: domain.id.clone(),
        owner_ref: domain.owner_ref.unwrap(),
    }
}

/// Two domains whose numbers were mixed up, as after a move: every call that
/// names a domain compares the owner first.
async fn nothing_happens_with_a_wrong_number(
    engine: &StalwartEngine,
    domain: &EngineDomain,
    account: &AccountRef,
) {
    let owner_ref = Uuid::new_v4();
    let name = format!("t{}.example.test", Uuid::new_v4().simple());
    let request = CreateDomainRequest { name, owner_ref };
    let other = engine.create_domain(request).await.unwrap().value;
    let wrong = DomainRef {
        id: domain.id.clone(),
        owner_ref,
    };
    let before = engine.list_accounts(&domain_ref(domain)).await.unwrap();
    let create = CreateAccountRequest {
        domain: wrong.clone(),
        local_part: "mallory".into(),
        owner_ref,
        password: SecretString::from(PASSWORD),
        quota_bytes: MIB,
    };
    let forward = ForwarderRequest {
        domain: wrong.clone(),
        local_part: "mallory".into(),
        owner_ref,
        list: None,
        destinations: vec![account.address.clone()],
        mirrored: Vec::new(),
    };
    let moved = AccountRef {
        id: account.id.clone(),
        address: format!("bob@{}", other.name),
        ..Default::default()
    };
    let results = [
        engine.set_domain_enabled(&wrong, false).await,
        engine.list_accounts(&wrong).await.map(drop),
        engine.create_account(create).await.map(drop),
        engine.provide_forwarder(forward).await.map(drop),
        engine
            .find_new_account(&wrong, "bob", owner_ref)
            .await
            .map(drop),
        engine.delete_account(&wrong, &moved).await,
    ];
    for (call, result) in results.into_iter().enumerate() {
        assert!(
            matches!(result, Err(MailError::Conflict(_))),
            "{call}: {result:?}"
        );
    }
    let state = engine.find_domain(&domain.name).await.unwrap().unwrap();
    assert!(state.enabled);
    let after = engine.list_accounts(&domain_ref(domain)).await.unwrap();
    assert_eq!(after, before);
    // A number that this server does not have.
    engine.delete_domain(&other.id).await.unwrap();
    let gone = domain_ref(&other);
    assert_eq!(
        engine.set_domain_enabled(&gone, true).await,
        Err(MailError::NotFound)
    );
    let unknown = AccountRef {
        id: "zzzzz".into(),
        address: moved.address,
        ..Default::default()
    };
    assert_eq!(
        engine.delete_account(&gone, &unknown).await,
        Err(MailError::NotFound)
    );
}

/// Long enough for local delivery, which normally takes well under a second.
fn settle() {
    std::thread::sleep(Duration::from_secs(3));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn domain_and_mailbox_lifecycle() {
    let engine =
        StalwartEngine::new(&env("LIVE_MAIL_URL"), env("LIVE_MAIL_API_KEY").into(), None).unwrap();
    let domain_name = format!("t{}.example.test", Uuid::new_v4().simple());
    let owner_ref = Uuid::new_v4();
    let alice = format!("alice@{domain_name}");
    let bob = format!("bob@{domain_name}");
    let request = CreateDomainRequest {
        name: domain_name.clone(),
        owner_ref,
    };

    engine.health().await.unwrap();

    // Domain: created once, recognised on retry, refused to another owner.
    let domain = engine.create_domain(request.clone()).await.unwrap();
    assert!(domain.created);
    let again = engine.create_domain(request.clone()).await.unwrap();
    assert!(!again.created);
    assert_eq!(again.value.id, domain.value.id);
    let stolen = engine
        .create_domain(CreateDomainRequest {
            owner_ref: Uuid::new_v4(),
            ..request
        })
        .await;
    assert!(matches!(stolen, Err(MailError::Conflict(_))), "{stolen:?}");
    let domain = domain.value;
    let own = domain_ref(&domain);

    // DNS records, DKIM keys included once the background task has run.
    let deadline = Instant::now() + Duration::from_secs(30);
    let records = loop {
        let records = engine.get_domain_dns_records(&domain.id).await.unwrap();
        // One Ed25519 and one RSA key; the RSA key takes longer.
        if records
            .iter()
            .filter(|r| r.name.contains("._domainkey."))
            .count()
            == 2
        {
            break records;
        }
        assert!(Instant::now() < deadline, "no DKIM keys: {records:?}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert!(records.iter().any(|r| r.record_type == "MX"));
    assert!(records.iter().any(|r| r.value.starts_with("v=spf1")));
    assert!(records.iter().any(|r| r.value.starts_with("v=DMARC1")));

    // Mailboxes. Created closed, and opened by the first settings.
    let account = |local_part: &str| CreateAccountRequest {
        domain: own.clone(),
        local_part: local_part.into(),
        owner_ref: Uuid::new_v4(),
        password: SecretString::from(PASSWORD),
        quota_bytes: 10 * MIB,
    };
    let settings = AccountSettings {
        display_name: Some("Test".into()),
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let alice_account = engine.create_account(account("alice")).await.unwrap().value;
    engine
        .configure_account(&alice_account, &settings)
        .await
        .unwrap();
    let request = account("bob");
    let created = engine.create_account(request.clone()).await.unwrap();
    assert!(created.created);
    assert_eq!(created.value.address, bob);
    let bob_account = created.value;
    assert!(inbox(&bob, PASSWORD).is_err());
    let again = engine.create_account(request.clone()).await.unwrap();
    assert!(!again.created);
    assert_eq!(again.value, bob_account);
    let find = |owner_ref| engine.find_new_account(&own, "bob", owner_ref);
    assert_eq!(find(request.owner_ref).await, Ok(Some(bob_account.clone())));
    assert_eq!(find(Uuid::new_v4()).await, Ok(None));
    let stolen = engine.create_account(account("bob")).await;
    assert!(matches!(stolen, Err(MailError::Conflict(_))), "{stolen:?}");
    let state = engine.configure_account(&bob_account, &settings).await;
    assert!(state.unwrap().changed);
    let before = engine
        .configure_account(&bob_account, &settings)
        .await
        .unwrap();
    assert!(!before.changed);
    let mut listed = engine.list_accounts(&own).await.unwrap();
    listed.sort();
    assert_eq!(listed, [alice.clone(), bob.clone()]);
    // What a comparison after a restore sees.
    let all = engine.list_domains().await.unwrap();
    assert!(all.contains(&domain), "{all:?}");
    let new = engine.create_account(account("dora")).await.unwrap().value;
    let various = AccountSettings {
        display_name: None,
        quota_bytes: 7 * MIB,
        aliases: vec!["info".into(), "office".into()],
        mirrored: Vec::new(),
        access: AccountAccess::Blocked,
        allowed: AccountUses {
            pop3: false,
            sending: false,
            ..AccountUses::ALL
        },
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    for access in [
        AccountAccess::Blocked,
        AccountAccess::Refused,
        AccountAccess::Full,
    ] {
        let wanted = AccountSettings {
            access,
            ..various.clone()
        };
        engine
            .configure_account(&bob_account, &wanted)
            .await
            .unwrap();
        let mut described = engine.describe_accounts(&own).await.unwrap();
        described.sort_by(|a, b| a.account.address.cmp(&b.account.address));
        let [first, second, third] = described.as_slice() else {
            panic!("{described:?}");
        };
        let expected = EngineAccount {
            account: alice_account.clone(),
            owner_ref: None,
            settings: settings.clone(),
            two_step: false,
            kind: AccountKind::Person,
            member_of: Vec::new(),
            copying: false,
        };
        assert_eq!(*first, expected);
        let mut found = second.clone();
        found.settings.aliases.sort();
        assert_eq!((&found.account, found.owner_ref), (&bob_account, None));
        assert_eq!(found.settings, wanted);
        // One that never got its settings still says whom it was made for.
        assert_eq!(third.account, new);
        assert!(third.owner_ref.is_some());
        assert_eq!(third.settings.access, AccountAccess::Refused);
    }
    engine.delete_account(&own, &new).await.unwrap();
    engine
        .configure_account(&bob_account, &settings)
        .await
        .unwrap();
    // An ID that now belongs to another mailbox changes nothing.
    let reused = AccountRef {
        address: format!("carol@{domain_name}"),
        mailbox: Some(Uuid::new_v4()),
        ..bob_account.clone()
    };
    let password = SecretString::from(NEW_PASSWORD);
    assert_eq!(
        engine.configure_account(&reused, &settings).await,
        Err(MailError::NotFound)
    );
    assert_eq!(
        engine.set_password(&reused, &password, TwoStep::Keep).await,
        Err(MailError::NotFound)
    );
    // Nor does an ID that belongs to somebody else delete anything.
    let anothers = AccountRef {
        address: alice.clone(),
        mailbox: alice_account.mailbox,
        ..bob_account.clone()
    };
    let refused = engine.delete_account(&own, &anothers).await;
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    // There is no Carol here: nothing is left to delete.
    engine.delete_account(&own, &reused).await.unwrap();
    assert_eq!(engine.list_accounts(&own).await.unwrap().len(), 2);
    nothing_happens_with_a_wrong_number(&engine, &domain, &bob_account).await;

    // Real mail flow, and usage that follows it.
    send(&alice, PASSWORD, &bob, "one".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 1);
    let after = engine.configure_account(&bob_account, &settings).await;
    assert!(after.unwrap().used_bytes > before.used_bytes);

    // Alias.
    let settings = AccountSettings {
        aliases: vec!["sales".into(), "Info".into()],
        mirrored: Vec::new(),
        ..settings.clone()
    };
    for changed in [true, false] {
        let state = engine.configure_account(&bob_account, &settings).await;
        assert_eq!(state.unwrap().changed, changed);
    }
    let sales = format!("sales@{domain_name}");
    send(&alice, PASSWORD, &sales, "two".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 2);
    let with_access = |access| AccountSettings {
        access,
        ..settings.clone()
    };

    // No sending, but reading.
    let set_access = async |access| {
        let settings = with_access(access);
        engine.configure_account(&bob_account, &settings).await
    };
    set_access(AccountAccess::NoSending).await.unwrap();
    assert!(send(&bob, PASSWORD, &alice, "blocked".into()).is_err());
    assert_eq!(inbox(&bob, PASSWORD), Ok(2));

    // Blocked: no sign-in, no sending, mail is still stored.
    set_access(AccountAccess::Blocked).await.unwrap();
    assert!(!set_access(AccountAccess::Blocked).await.unwrap().changed);
    assert!(inbox(&bob, PASSWORD).is_err());
    assert!(send(&bob, PASSWORD, &alice, "blocked".into()).is_err());
    send(&alice, PASSWORD, &bob, "three".into()).unwrap();
    settle();

    // Refused: the sender is told at once. An alias that cannot be set does
    // not stop the change of access.
    let bad = AccountSettings {
        aliases: vec!["alice".into()],
        mirrored: Vec::new(),
        ..with_access(AccountAccess::Refused)
    };
    assert!(engine.configure_account(&bob_account, &bad).await.is_err());
    assert!(inbox(&bob, PASSWORD).is_err());
    let refused = send(&alice, PASSWORD, &bob, "lost".into()).unwrap_err();
    assert!(refused.contains("5.2.1"), "{refused}");
    settle();
    assert_eq!(inbox(&alice, PASSWORD), Ok(0), "told at once, not by mail");

    // Restore: mail from the blocked time is there, refused mail is not.
    set_access(AccountAccess::Full).await.unwrap();
    wait_for_inbox(&bob, PASSWORD, 3);
    send(&alice, PASSWORD, &bob, "four".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 4);

    // A disabled domain: no sign-in, no sending, nothing arrives; stored mail
    // is back afterwards.
    // A webmail that was just used is remembered by the server for up to an hour.
    assert!(reads_mail(&bob).await);
    engine.set_domain_enabled(&own, false).await.unwrap();
    assert!(
        !reads_mail(&bob).await,
        "the webmail still opens the mailbox"
    );
    engine.set_domain_enabled(&own, false).await.unwrap();
    let state = engine.find_domain(&domain_name).await.unwrap().unwrap();
    assert!(!state.enabled);
    assert_eq!(state.owner_ref, Some(owner_ref));
    assert!(inbox(&bob, PASSWORD).is_err());
    assert!(send(&alice, PASSWORD, &bob, "blocked".into()).is_err());
    engine.set_domain_enabled(&own, true).await.unwrap();
    wait_for_inbox(&bob, PASSWORD, 4);

    // Quota is enforced on delivery.
    let used = set_access(AccountAccess::Full).await.unwrap().used_bytes;
    let tight = AccountSettings {
        quota_bytes: used + 1000,
        ..settings.clone()
    };
    engine
        .configure_account(&bob_account, &tight)
        .await
        .unwrap();
    let _ = send(&alice, PASSWORD, &bob, "x".repeat(60).repeat(500));
    settle();
    assert_eq!(inbox(&bob, PASSWORD), Ok(4), "over-quota mail was stored");

    // It waits in the queue instead, and would do so after the mailbox is gone.
    let queue = StalwartQueue::new(
        &env("LIVE_MAIL_URL"),
        env("LIVE_MAIL_QUEUE_KEY").into(),
        None,
    )
    .unwrap();
    let waiting = queue.queued_messages(Some(&alice), 10).await.unwrap();
    assert_eq!(waiting.total, 1, "{waiting:?}");
    let recipient = &waiting.messages[0].recipients[0];
    assert_eq!(recipient.status, DeliveryStatus::Delayed);
    queue.cancel_message(&waiting.messages[0].id).await.unwrap();

    // Two mailboxes swap their aliases: the first attempts free the old ones.
    let with = |name: &str| AccountSettings {
        aliases: vec![name.into()],
        mirrored: Vec::new(),
        ..settings.clone()
    };
    let (x, y) = (with("x"), with("y"));
    engine.configure_account(&alice_account, &x).await.unwrap();
    engine.configure_account(&bob_account, &y).await.unwrap();
    let conflict = engine.configure_account(&alice_account, &y).await;
    assert!(
        matches!(conflict, Err(MailError::Conflict(_))),
        "{conflict:?}"
    );
    engine.configure_account(&bob_account, &x).await.unwrap();
    engine.configure_account(&alice_account, &y).await.unwrap();

    // Password reset, with a hash as the platform does it. It also ends
    // passwords that somebody who knew the old one gave to apps.
    let app = app_password(&engine, &bob_account, &x, None).await;
    let app = app.password.expose_secret().to_owned();
    assert!(inbox(&bob, &app).is_ok());
    let token = OauthToken::of(&bob, PASSWORD).await;
    assert_eq!(token.session().await, 200);
    let hash = SecretString::from(argon2id(NEW_PASSWORD));
    engine
        .set_password(&bob_account, &hash, TwoStep::Keep)
        .await
        .unwrap();
    assert!(inbox(&bob, PASSWORD).is_err());
    assert_eq!(inbox(&bob, NEW_PASSWORD), Ok(4));
    assert!(inbox(&bob, &app).is_err());
    assert_eq!(token.session().await, 401);
    assert!(!token.refreshes().await);

    // Deletion, blocked while mailboxes remain.
    assert_eq!(
        engine.delete_domain(&domain.id).await,
        Err(MailError::InUse)
    );
    engine.delete_account(&own, &bob_account).await.unwrap();
    engine.delete_account(&own, &bob_account).await.unwrap();
    assert!(inbox(&bob, NEW_PASSWORD).is_err());
    assert_eq!(
        engine.configure_account(&bob_account, &settings).await,
        Err(MailError::NotFound)
    );
    engine.delete_account(&own, &alice_account).await.unwrap();
    engine.delete_domain(&domain.id).await.unwrap();
    engine.delete_domain(&domain.id).await.unwrap();
    assert_eq!(engine.find_domain(&domain_name).await, Ok(None));
}

/// Outside mail ends in Mailpit, which can also refuse it for a while. Tests
/// that need either take turns.
static OUTSIDE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Messages that `user` finds in an account that is not the own one, or none if it is
/// closed to them.
async fn shared_mail(user: &str, account: &str) -> Option<usize> {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = http.post(format!("{}/jmap/", env("LIVE_MAIL_URL")));
    let query = json!(["Email/query", {"accountId": account}, "0"]);
    let request = request.basic_auth(user, Some(PASSWORD)).json(&json!({
        "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [query],
    }));
    let reply: Value = request.send().await.unwrap().json().await.unwrap();
    let ids = &reply["methodResponses"][0][1]["ids"];
    ids.as_array().map(Vec::len)
}

/// Whether the folders of a shared mailbox are there in a mail program. The connection
/// stays open between the calls.
struct Folders(BufReader<native_tls::TlsStream<TcpStream>>);

impl Folders {
    fn of(user: &str) -> Self {
        pace();
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", port("LIVE_IMAP_PORT"))).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut found = Self(BufReader::new(tls.connect("localhost", tcp).unwrap()));
        found
            .ask(&format!("LOGIN \"{user}\" \"{PASSWORD}\""))
            .unwrap();
        found
    }

    fn ask(&mut self, command: &str) -> Option<String> {
        write!(self.0.get_mut(), "a1 {command}\r\n").ok()?;
        let mut answer = String::new();
        loop {
            let start = answer.len();
            if self.0.read_line(&mut answer).ok()? == 0 {
                return None;
            }
            if answer[start..].starts_with("a1 ") {
                return answer[start..].starts_with("a1 OK").then_some(answer);
            }
        }
    }

    fn reads(&mut self, address: &str) -> bool {
        self.ask(&format!("SELECT \"Shared Folders/{address}/INBOX\""))
            .is_some()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart"]
async fn shared_mailbox_lifecycle() {
    let engine =
        StalwartEngine::new(&env("LIVE_MAIL_URL"), env("LIVE_MAIL_API_KEY").into(), None).unwrap();
    let name = format!("t{}.example.test", Uuid::new_v4().simple());
    let owner_ref = Uuid::new_v4();
    let request = CreateDomainRequest {
        name: name.clone(),
        owner_ref,
    };
    let domain = domain_ref(&engine.create_domain(request).await.unwrap().value);
    let open = AccountSettings {
        display_name: Some("Support".into()),
        quota_bytes: 50 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let mut people = Vec::new();
    for person in ["anna", "ben", "eve"] {
        let request = CreateAccountRequest {
            domain: domain.clone(),
            local_part: person.into(),
            owner_ref: Uuid::new_v4(),
            password: argon2id(PASSWORD).into(),
            quota_bytes: 50 * MIB,
        };
        let account = engine.create_account(request).await.unwrap().value;
        engine.configure_account(&account, &open).await.unwrap();
        people.push(account);
    }
    let [anna, ben, eve] = people.as_slice() else {
        panic!("{people:?}");
    };

    let request = CreateGroupRequest {
        domain: domain.clone(),
        local_part: "Support".into(),
        owner_ref: Uuid::new_v4(),
        quota_bytes: 50 * MIB,
    };
    let made = engine.create_group(request.clone()).await.unwrap();
    assert!(made.created);
    let support = made.value;
    assert_eq!(support.address, format!("support@{name}"));
    let again = engine.create_group(request.clone()).await.unwrap();
    assert!(!again.created && again.value == support);
    let foreign = CreateGroupRequest {
        owner_ref: Uuid::new_v4(),
        ..request
    };
    let refused = engine.create_group(foreign).await;
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );

    // Closed until it has settings.
    assert!(send(&eve.address, PASSWORD, &support.address, "early".into()).is_err());
    let with_alias = AccountSettings {
        aliases: vec!["help".into()],
        ..open.clone()
    };
    assert!(
        engine
            .configure_account(&support, &with_alias)
            .await
            .unwrap()
            .changed
    );
    assert!(
        !engine
            .configure_account(&support, &with_alias)
            .await
            .unwrap()
            .changed
    );
    let both = [anna.clone(), ben.clone()];
    assert_eq!(engine.set_members(&support, &both).await, Ok(true));
    assert_eq!(engine.set_members(&support, &both).await, Ok(false));
    let known = engine.list_accounts(&domain).await.unwrap();
    assert!(known.contains(&support.address));
    for found in engine.describe_accounts(&domain).await.unwrap() {
        let member = both.contains(&found.account);
        let kind = if found.account == support {
            assert_eq!(found.settings, with_alias);
            AccountKind::Shared
        } else {
            AccountKind::Person
        };
        assert_eq!(found.kind, kind);
        let groups: &[String] = if member {
            std::slice::from_ref(&support.id)
        } else {
            &[]
        };
        assert_eq!(found.member_of, groups);
    }

    let outsider = eve.address.as_str();
    send(outsider, PASSWORD, &support.address, "one".into()).unwrap();
    send(outsider, PASSWORD, &format!("help@{name}"), "two".into()).unwrap();
    let mut mail = None;
    for _ in 0..40 {
        mail = shared_mail(&anna.address, &support.id).await;
        if mail == Some(2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(mail, Some(2));
    assert_eq!(shared_mail(outsider, &support.id).await, None);
    let mut in_program = Folders::of(&ben.address);
    assert!(in_program.reads(&support.address));
    assert!(!Folders::of(outsider).reads(&support.address));

    // Members write as it, others do not.
    let send_as = |user: &str| send_from(user, &support.address, outsider);
    send_as(&anna.address).unwrap();
    assert!(send_as(outsider).is_err());
    let silent = AccountSettings {
        allowed: AccountUses {
            sending: false,
            ..AccountUses::ALL
        },
        ..with_alias.clone()
    };
    engine.configure_account(&support, &silent).await.unwrap();
    assert!(send_as(&anna.address).is_err(), "sending is off");
    assert_eq!(shared_mail(&anna.address, &support.id).await, Some(2));
    engine
        .configure_account(&support, &with_alias)
        .await
        .unwrap();

    // Ben leaves. The next look finds nothing, also in the program that stays open.
    assert_eq!(shared_mail(&ben.address, &support.id).await, Some(2));
    assert_eq!(engine.set_members(&support, &both[..1]).await, Ok(true));
    assert_eq!(shared_mail(&ben.address, &support.id).await, None);
    assert!(!in_program.reads(&support.address));
    assert!(send_as(&ben.address).is_err());
    assert_eq!(shared_mail(&anna.address, &support.id).await, Some(2));

    // One who is not there does not keep the others out.
    let nobody = AccountRef {
        address: format!("carol@{name}"),
        mailbox: Some(Uuid::new_v4()),
        ..eve.clone()
    };
    let result = engine.set_members(&support, &[nobody, ben.clone()]).await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    assert_eq!(shared_mail(&ben.address, &support.id).await, Some(2));
    assert_eq!(shared_mail(&anna.address, &support.id).await, None);
    assert_eq!(shared_mail(outsider, &support.id).await, None);

    // Refused.
    let closed = AccountSettings {
        access: AccountAccess::Refused,
        ..with_alias
    };
    engine.configure_account(&support, &closed).await.unwrap();
    let refused = send(outsider, PASSWORD, &support.address, "no".into()).unwrap_err();
    assert!(refused.contains("5.2.1"), "{refused}");
    // That alone does not keep a member out, so the worker takes them away as well.
    assert_eq!(shared_mail(&ben.address, &support.id).await, Some(2));

    // With a member, and once more. Ben keeps his own mailbox.
    for _ in 0..2 {
        engine.delete_account(&domain, &support).await.unwrap();
    }
    assert!(inbox(&ben.address, PASSWORD).is_ok());
    for person in people {
        engine.delete_account(&domain, &person).await.unwrap();
    }
    engine.delete_domain(&domain.id).await.unwrap();
}

/// A list with as many members as one may have, and one for everybody in a large domain.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart"]
async fn a_list_reaches_many() {
    let world = Fixture::new(&["alice", "anna", "zoe"]).await;
    let list = |count: usize| ForwarderRequest {
        domain: domain_ref(&world.domain),
        local_part: "all".into(),
        owner_ref: world.domain.owner_ref.unwrap(),
        list: Some(HiddenName::new(Uuid::new_v4())),
        destinations: ["anna", "zoe"]
            .into_iter()
            .map(|name| world.address(name))
            .chain((2..count).map(|n| world.address(&format!("nobody{n}"))))
            .collect(),
        mirrored: Vec::new(),
    };
    let all = world.address("all");
    // First the rules: without them the server would not know what to do with the list.
    let writers = Some(&ListWriters::Everybody);
    world.engine.set_list(&all, writers).await.unwrap();
    let mut expected = 0;
    for count in [500, 5000, 2] {
        let began = Instant::now();
        let id = world.engine.provide_forwarder(list(count)).await.unwrap();
        let changed = began.elapsed();
        let found = world.engine.list_forwarders().await.unwrap();
        let found = found.into_iter().find(|one| one.id == id).unwrap();
        assert_eq!(found.destinations.len(), count);
        send(
            &world.address("alice"),
            PASSWORD,
            &all,
            format!("for {count}"),
        )
        .unwrap();
        expected += 1;
        for name in ["anna", "zoe"] {
            wait_for_inbox(&world.address(name), PASSWORD, expected);
        }
        println!(
            "{count}: changed in {changed:?}, all in {:?}",
            began.elapsed()
        );
    }
    let owner_ref = world.domain.owner_ref.unwrap();
    let id = world.engine.provide_forwarder(list(2)).await.unwrap();
    world.engine.delete_forwarder(&id, owner_ref).await.unwrap();
    world.engine.set_list(&all, None).await.unwrap();
    world.remove().await;
}

async fn mailpit(method: &str, path: &str, body: Option<Value>) -> Value {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/api/v1/{path}", env("LIVE_MAILPIT_URL"));
    let mut request = client.request(method.parse().unwrap(), url);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap().error_for_status().unwrap();
    response.json().await.unwrap()
}

/// Lets the outside server answer "451 try again later", or accept again.
async fn refuse_outside_mail(refuse: bool) {
    let probability = if refuse { 100 } else { 0 };
    let body = json!({"Recipient": {"ErrorCode": 451, "Probability": probability}});
    mailpit("PUT", "chaos", Some(body)).await;
}

async fn arrived_outside(address: &str) -> Vec<Value> {
    let found = mailpit("GET", &format!("search?query=to:{address}"), None).await;
    found["messages"].as_array().unwrap().clone()
}

async fn eventually<T: std::fmt::Debug, F: Future<Output = T>>(
    what: &str,
    mut read: impl FnMut() -> F,
    accept: impl Fn(&T) -> bool,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let value = read().await;
        if accept(&value) {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}: {value:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A domain with mailboxes, all using [`PASSWORD`].
struct Fixture {
    engine: StalwartEngine,
    domain: EngineDomain,
    accounts: Vec<AccountRef>,
}

impl Fixture {
    async fn new(mailboxes: &[&str]) -> Self {
        let engine =
            StalwartEngine::new(&env("LIVE_MAIL_URL"), env("LIVE_MAIL_API_KEY").into(), None)
                .unwrap();
        let domain = engine
            .create_domain(CreateDomainRequest {
                name: format!("t{}.example.test", Uuid::new_v4().simple()),
                owner_ref: Uuid::new_v4(),
            })
            .await
            .unwrap()
            .value;
        let mut accounts = Vec::new();
        for local_part in mailboxes {
            let request = CreateAccountRequest {
                domain: domain_ref(&domain),
                local_part: (*local_part).into(),
                password: SecretString::from(PASSWORD),
                owner_ref: Uuid::new_v4(),
                quota_bytes: 10 * MIB,
            };
            let account = engine.create_account(request).await.unwrap().value;
            let open = AccountSettings {
                display_name: None,
                quota_bytes: 10 * MIB,
                aliases: Vec::new(),
                mirrored: Vec::new(),
                access: AccountAccess::Full,
                allowed: AccountUses::ALL,
                locked: false,
                networks: Vec::new(),
                programs_only: false,
                active_sync: false,
                app_password_place: false,
            };
            engine.configure_account(&account, &open).await.unwrap();
            accounts.push(account);
        }
        Self {
            engine,
            domain,
            accounts,
        }
    }

    fn address(&self, local_part: &str) -> String {
        format!("{local_part}@{}", self.domain.name)
    }

    async fn dkim_keys(&self) -> usize {
        let records = self.engine.get_domain_dns_records(&self.domain.id).await;
        let is_key = |r: &&DnsRecord| r.name.contains("._domainkey.");
        records.unwrap().iter().filter(is_key).count()
    }

    async fn remove(self) {
        let domain = domain_ref(&self.domain);
        for account in &self.accounts {
            self.engine.delete_account(&domain, account).await.unwrap();
        }
        // The server removes the polls of a mailbox a moment after the mailbox.
        let gone = async || self.engine.delete_domain(&self.domain.id).await;
        let gone = eventually("deletion", gone, |r| *r != Err(MailError::InUse)).await;
        gone.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn forwarding_address_lifecycle() {
    let _turn = OUTSIDE.lock().await;
    refuse_outside_mail(false).await;
    let world = Fixture::new(&["alice", "anna", "ben"]).await;
    let engine = &world.engine;
    let (alice, anna, ben) = (
        world.address("alice"),
        world.address("anna"),
        world.address("ben"),
    );
    let outside = format!("{}@outside.example", Uuid::new_v4().simple());
    eventually("DKIM keys", || world.dkim_keys(), |n| *n == 2).await;

    let request = ForwarderRequest {
        domain: domain_ref(&world.domain),
        local_part: "Sales".into(),
        owner_ref: Uuid::new_v4(),
        list: None,
        destinations: vec![anna.clone(), ben.clone(), outside.clone()],
        mirrored: Vec::new(),
    };
    let sales = world.address("sales");
    let id = engine.provide_forwarder(request.clone()).await.unwrap();
    let again = engine.provide_forwarder(request.clone()).await.unwrap();
    assert_eq!(again, id);
    // Neither another owner nor a mailbox loses its address.
    for (local_part, owner_ref) in [("sales", Uuid::new_v4()), ("anna", request.owner_ref)] {
        let taken = engine
            .provide_forwarder(ForwarderRequest {
                local_part: local_part.into(),
                owner_ref,
                list: None,
                ..request.clone()
            })
            .await;
        assert!(matches!(taken, Err(MailError::Conflict(_))), "{taken:?}");
    }
    engine.delete_forwarder(&id, Uuid::new_v4()).await.unwrap();
    let all = engine.list_forwarders().await.unwrap();
    let mut found = all.into_iter().find(|f| f.address == sales).unwrap();
    found.destinations.sort();
    let mut destinations = request.destinations.clone();
    destinations.sort();
    let expected = EngineForwarder {
        id: id.clone(),
        address: sales.clone(),
        owner_ref: Some(request.owner_ref),
        destinations,
        mirrored: Vec::new(),
        hidden_name: None,
    };
    assert_eq!(found, expected);

    // One message reaches both mailboxes and the outside address.
    send(&alice, PASSWORD, &sales, "forwarded".into()).unwrap();
    wait_for_inbox(&anna, PASSWORD, 1);
    wait_for_inbox(&ben, PASSWORD, 1);
    // Searched by content: the header still names the forwarding address.
    let received = eventually(
        "outside copy",
        || arrived_outside(&sales),
        |found| !found.is_empty(),
    )
    .await;
    assert_eq!(received.len(), 1);
    let message = received[0]["ID"].as_str().unwrap();
    let headers = mailpit("GET", &format!("message/{message}/headers"), None).await;
    // Why SPF fails at outside destinations: the sender stays the original one.
    let return_path = headers["Return-Path"][0].as_str().unwrap();
    assert!(return_path.contains(&alice), "{headers}");
    assert!(headers.get("Dkim-Signature").is_some(), "{headers}");

    // New destinations replace the old ones.
    for _ in 0..2 {
        let only_ben = ForwarderRequest {
            destinations: vec![ben.clone()],
            mirrored: Vec::new(),
            ..request.clone()
        };
        assert_eq!(engine.provide_forwarder(only_ben).await.unwrap(), id);
    }
    send(&alice, PASSWORD, &sales, "second".into()).unwrap();
    wait_for_inbox(&ben, PASSWORD, 2);
    settle();
    assert_eq!(inbox(&anna, PASSWORD), Ok(1));
    assert_eq!(arrived_outside(&sales).await.len(), 1);

    // A remaining forwarding address protects the domain and its keys.
    for id in &world.accounts[1..] {
        engine
            .delete_account(&domain_ref(&world.domain), id)
            .await
            .unwrap();
    }
    engine
        .delete_account(&domain_ref(&world.domain), &world.accounts[0])
        .await
        .unwrap();
    assert_eq!(
        engine.delete_domain(&world.domain.id).await,
        Err(MailError::InUse)
    );
    assert_eq!(world.dkim_keys().await, 2);

    let owner = request.owner_ref;
    engine.delete_forwarder(&id, owner).await.unwrap();
    engine.delete_forwarder(&id, owner).await.unwrap();
    world.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn deleted_forwarding_address_refuses_mail() {
    let world = Fixture::new(&["alice", "anna"]).await;
    let sales = world.address("sales");
    let request = ForwarderRequest {
        domain: domain_ref(&world.domain),
        local_part: "sales".into(),
        owner_ref: Uuid::new_v4(),
        list: None,
        destinations: vec![world.address("anna")],
        mirrored: Vec::new(),
    };
    let owner = request.owner_ref;
    let id = world.engine.provide_forwarder(request).await.unwrap();
    let alice = world.address("alice");
    send(&alice, PASSWORD, &sales, "one".into()).unwrap();
    wait_for_inbox(&world.address("anna"), PASSWORD, 1);
    world.engine.delete_forwarder(&id, owner).await.unwrap();
    let refused = send(&alice, PASSWORD, &sales, "two".into());
    assert!(refused.unwrap_err().contains("550"));
    world.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn queue_is_watched_retried_and_cancelled() {
    let _turn = OUTSIDE.lock().await;
    let world = Fixture::new(&["alice", "bob"]).await;
    let (alice, bob) = (world.address("alice"), world.address("bob"));
    let queue = StalwartQueue::new(
        &env("LIVE_MAIL_URL"),
        env("LIVE_MAIL_QUEUE_KEY").into(),
        None,
    )
    .unwrap();
    let monitor = StalwartQueue::new(
        &env("LIVE_MAIL_URL"),
        env("LIVE_MAIL_MONITOR_KEY").into(),
        None,
    )
    .unwrap();
    let outside = |name: &str| format!("{name}-{}@outside.example", Uuid::new_v4().simple());
    // Capital letters stay in the queue, but must not matter for a search.
    let (kept, cancelled) = (outside("Kept"), outside("cancelled"));
    refuse_outside_mail(true).await;
    // One recipient here, one outside: only the second has to wait.
    send(&alice, PASSWORD, &format!("{bob}, {kept}"), "kept".into()).unwrap();
    // Due times have whole seconds.
    tokio::time::sleep(Duration::from_secs(2)).await;
    send(&alice, PASSWORD, &cancelled, "cancelled".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 1);

    let delayed = |page: &QueuePage| {
        let waiting = |m: &QueuedMessage| {
            let mut all = m.recipients.iter();
            all.any(|r| r.status == DeliveryStatus::Delayed)
        };
        page.messages.len() == 2 && page.messages.iter().all(waiting)
    };
    // Found by sender, whatever the case.
    let sender = alice.to_uppercase();
    let page = eventually(
        "both messages wait",
        || async { queue.queued_messages(Some(&sender), 50).await.unwrap() },
        delayed,
    )
    .await;
    assert_eq!(page.total, 2);
    assert!(page.messages.iter().all(|m| m.sender == alice));
    // The next attempt first, also when not everything fits.
    let due = |page: &QueuePage| page.messages[0].next_attempt_at.unwrap();
    assert!(due(&page) <= page.messages[1].next_attempt_at.unwrap());
    let shorter = queue.queued_messages(Some(&sender), 1).await.unwrap();
    assert_eq!((shorter.messages.len(), shorter.total), (1, 2));
    assert_eq!(due(&shorter), due(&page));
    // Other tests use the queue too, so there may be more.
    assert!(monitor.queue_length().await.unwrap() >= 2);
    assert_eq!(monitor.shows_secrets().await, Ok(false));
    assert!(
        matches!(
            monitor.queued_messages(None, 1).await,
            Err(MailError::Forbidden(_))
        ),
        "the monitoring key can read messages"
    );

    let find = |address: String| {
        let queue = &queue;
        async move { queue.queued_messages(Some(&address), 50).await.unwrap() }
    };
    for spelling in [kept.to_lowercase(), kept.to_uppercase()] {
        assert_eq!(find(spelling).await.total, 1);
    }
    let waiting = find(kept.clone()).await;
    let kept_id = waiting.messages[0].id.clone();
    let recipient = waiting.messages[0].recipients.iter();
    let recipient = recipient.clone().find(|r| r.address == kept).unwrap();
    assert!(recipient.attempts >= 1);
    let error = recipient.last_error.as_deref().unwrap();
    assert!(error.starts_with("451 "), "{error}");
    assert!(waiting.messages[0].next_attempt_at.is_some());

    let cancelled_id = find(cancelled.clone()).await.messages[0].id.clone();
    queue.cancel_message(&cancelled_id).await.unwrap();
    for again in [
        queue.cancel_message(&cancelled_id).await,
        queue.retry_message(&cancelled_id).await,
    ] {
        assert_eq!(again, Err(MailError::NotFound));
    }

    // The next attempt would be minutes away, so an early arrival is the retry.
    refuse_outside_mail(false).await;
    queue.retry_message(&kept_id).await.unwrap();
    eventually(
        "delivery after retry",
        || arrived_outside(&kept),
        |found| found.len() == 1,
    )
    .await;
    eventually(
        "empty queue",
        || find(alice.clone()),
        |page| page.total == 0,
    )
    .await;
    settle();
    assert!(arrived_outside(&cancelled).await.is_empty());
    assert_eq!(inbox(&bob, PASSWORD), Ok(1), "delivered twice");
    // The sender of a cancelled message is not told.
    assert_eq!(inbox(&alice, PASSWORD), Ok(0));
    world.remove().await;
}

/// Offers recipients without sending a message, and counts the accepted ones.
fn offer(user: &str, sender: &str, recipients: usize) -> usize {
    use lettre::transport::smtp::{
        authentication::Mechanism,
        client::SmtpConnection,
        commands::{Mail, Rcpt},
        extension::ClientId,
    };
    pace();
    let tls = TlsParameters::builder("localhost".into())
        .dangerous_accept_invalid_certs(true)
        .dangerous_accept_invalid_hostnames(true)
        .build()
        .unwrap();
    let mut smtp = SmtpConnection::connect(
        ("127.0.0.1", port("LIVE_SMTPS_PORT")),
        Some(Duration::from_secs(15)),
        &ClientId::default(),
        Some(&tls),
        None,
    )
    .unwrap();
    let login = Credentials::new(user.into(), PASSWORD.into());
    smtp.auth(&[Mechanism::Plain], &login).unwrap();
    let mail = Mail::new(Some(sender.parse().unwrap()), vec![]);
    smtp.command(mail).unwrap();
    let mut accepted = 0;
    for _ in 0..recipients {
        let to = format!("{}@outside.example", Uuid::new_v4().simple());
        match smtp.command(Rcpt::new(to.parse().unwrap(), vec![])) {
            Ok(_) => accepted += 1,
            Err(error) => {
                assert!(error.to_string().contains("Rate limit"), "{error}");
                break;
            }
        }
    }
    accepted
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn a_mailbox_reaches_100_recipients_an_hour() {
    let world = Fixture::new(&["alice", "bob"]).await;
    let (alice, bob) = (world.address("alice"), world.address("bob"));
    let with_alias = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: vec!["sales".into()],
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let engine = &world.engine;
    engine
        .configure_account(&world.accounts[0], &with_alias)
        .await
        .unwrap();
    assert_eq!(offer(&alice, &alice, 60), 60);
    // Another name of the same mailbox does not start anew.
    assert_eq!(offer(&alice, &world.address("sales"), 60), 40);
    assert_eq!(offer(&bob, &bob, 1), 1);
    world.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn uses_and_app_passwords_of_a_mailbox() {
    let world = Fixture::new(&["alice", "bob"]).await;
    let (alice, bob) = (world.address("alice"), world.address("bob"));
    let account = &world.accounts[0];
    let engine = &world.engine;
    let configure = async |access, allowed| {
        let settings = AccountSettings {
            display_name: None,
            quota_bytes: 10 * MIB,
            aliases: Vec::new(),
            mirrored: Vec::new(),
            access,
            allowed,
            locked: false,
            networks: Vec::new(),
            programs_only: false,
            active_sync: false,
            app_password_place: false,
        };
        engine.configure_account(account, &settings).await.unwrap()
    };
    let no_imap = AccountUses {
        imap: false,
        ..AccountUses::ALL
    };
    let no_sending = AccountUses {
        sending: false,
        ..AccountUses::ALL
    };
    // Each switch does its own thing and nothing else.
    assert!(configure(AccountAccess::Full, no_imap).await.changed);
    assert!(!configure(AccountAccess::Full, no_imap).await.changed);
    assert!(inbox(&alice, PASSWORD).is_err());
    send(&alice, PASSWORD, &bob, "one".into()).unwrap();
    configure(AccountAccess::Full, no_sending).await;
    assert_eq!(inbox(&alice, PASSWORD), Ok(0));
    assert!(send(&alice, PASSWORD, &bob, "blocked".into()).is_err());
    // A block on top, and what was chosen is back after it.
    configure(AccountAccess::Blocked, no_sending).await;
    assert!(inbox(&alice, PASSWORD).is_err());
    configure(AccountAccess::Full, no_sending).await;
    assert_eq!(inbox(&alice, PASSWORD), Ok(0));
    assert!(send(&alice, PASSWORD, &bob, "blocked".into()).is_err());
    configure(AccountAccess::Full, AccountUses::ALL).await;
    send(&alice, PASSWORD, &bob, "two".into()).unwrap();

    // App passwords are seen without their secret, and end on their own.
    let usual = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let app = app_password(engine, account, &usual, None).await;
    let app = app.password.expose_secret().to_owned();
    assert_eq!(inbox(&alice, &app), Ok(0));
    let state = configure(AccountAccess::Full, AccountUses::ALL).await;
    assert!(!state.changed && !state.two_step);
    let [seen] = &state.credentials[..] else {
        panic!("{state:?}")
    };
    assert_eq!(
        (seen.kind, seen.description.as_str()),
        (CredentialKind::AppPassword, "phone")
    );
    assert!(seen.created_at.is_some() && seen.expires_at.is_none());
    assert!(!format!("{state:?}").contains(&app));
    // No phone has signed in, or ActiveSync is off. scripts/test-phones.py has some.
    let phones = engine.phones(account).await.unwrap();
    assert!(phones.is_none_or(|all| all.is_empty()));
    for _ in 0..2 {
        engine.revoke_app_passwords(account).await.unwrap();
    }
    assert!(inbox(&alice, &app).is_err());
    assert_eq!(inbox(&alice, PASSWORD), Ok(0));
    // Without two-step sign-in there is nothing to remove, and no error.
    let password = SecretString::from(argon2id(NEW_PASSWORD));
    engine
        .set_password(account, &password, TwoStep::Remove)
        .await
        .unwrap();
    assert_eq!(inbox(&alice, NEW_PASSWORD), Ok(0));
    world.remove().await;
}

/// The time of its owner to set up two-step sign-in is over.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn a_locked_mailbox_waits_for_its_owner() {
    let world = Fixture::new(&["alice", "bob"]).await;
    let (alice, bob) = (world.address("alice"), world.address("bob"));
    let (engine, account) = (&world.engine, &world.accounts[0]);
    let usual = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: true,
        active_sync: false,
        app_password_place: false,
    };
    let page = owners();
    let check = async |password: &str, code| page.check(&owner(&alice, password, code)).await;
    assert_eq!(check(PASSWORD, None).await, Ok(OwnerCheck::Right));

    // Nobody makes a way in of his own, whoever knows the password.
    for (method, new) in [
        (
            "x:AppPassword/set",
            json!({"create": {"a": {"description": "x"}}}),
        ),
        (
            "x:ApiKey/set",
            json!({"create": {"a": {"description": "x"}}}),
        ),
        (
            "x:AccountPassword/set",
            json!({"update": {"singleton": {"currentSecret": PASSWORD, "secret": NEW_PASSWORD}}}),
        ),
        (
            "x:AccountPassword/set",
            json!({"update": {"singleton": {"currentSecret": PASSWORD,
                "otpUrl": "otpauth://totp/a?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"}}}),
        ),
    ] {
        let answer = manage(&alice, method, new).await;
        assert!(
            answer["created"]
                .as_object()
                .is_none_or(|all| all.is_empty()),
            "{answer}"
        );
        assert!(
            answer["updated"]
                .as_object()
                .is_none_or(|all| all.is_empty()),
            "{answer}"
        );
    }
    let nowhere = NewAppPassword {
        description: "phone".into(),
        active_sync: false,
        networks: Vec::new(),
        expires_at: None,
    };
    let alone = owner(&alice, PASSWORD, None);
    let refused = page.make_app_password(&alone, &account.id, &nowhere);
    assert_eq!(refused.await.unwrap_err(), MailError::Busy);

    let app = app_password(engine, account, &usual, None).await;
    let app = app.password.expose_secret().to_owned();
    assert_eq!(inbox(&alice, &app), Ok(0));
    assert!(!opens_the_webmail(&alice, &app).await, "round the code");
    let token = OauthToken::of(&alice, PASSWORD).await;
    assert_eq!(token.session().await, 200);

    let locked = AccountSettings {
        locked: true,
        ..usual.clone()
    };
    for _ in 0..2 {
        let state = engine.configure_account(account, &locked).await.unwrap();
        assert!(state.locked && !state.two_step && !state.changed);
    }
    let closed = async |password: &str| {
        assert!(inbox(&alice, password).is_err());
        assert!(send(&alice, password, &bob, "no".into()).is_err());
        assert!(!opens_the_webmail(&alice, password).await);
        assert_eq!(check(password, None).await, Ok(OwnerCheck::CodeNeeded));
        let guess = Some("123456".to_owned());
        assert_eq!(check(password, guess).await, Ok(OwnerCheck::Wrong));
    };
    closed(PASSWORD).await;
    assert_eq!(check("something else", None).await, Ok(OwnerCheck::Wrong));
    assert_eq!(token.session().await, 401);
    assert!(!token.refreshes().await);
    // Mail arrives, and devices go on.
    send(&bob, PASSWORD, &alice, "arrives".into()).unwrap();
    wait_for_inbox(&alice, &app, 1);
    send(&alice, &app, &bob, "from the phone".into()).unwrap();
    // Nothing but the settings opens it, whatever happens to the password.
    let (phone, secret) = Phone::new();
    for two_step in [TwoStep::Keep, TwoStep::Remove, TwoStep::Lock] {
        let password = argon2id(NEW_PASSWORD).into();
        engine
            .set_password(account, &password, two_step)
            .await
            .unwrap();
        closed(NEW_PASSWORD).await;
    }
    let password = SecretString::from(argon2id(PASSWORD));
    engine.set_two_step(account, &password, None).await.unwrap();
    closed(PASSWORD).await;
    let state = engine.configure_account(account, &usual).await.unwrap();
    assert!(!state.locked);
    assert_eq!(inbox(&alice, PASSWORD), Ok(1));

    // The owner sets it up while it is locked. His devices go on.
    let app = app_password(engine, account, &usual, None).await;
    let app = app.password.expose_secret().to_owned();
    engine.configure_account(account, &locked).await.unwrap();
    closed(PASSWORD).await;
    engine
        .set_two_step(account, &password, Some(&secret))
        .await
        .unwrap();
    assert_eq!(
        check(PASSWORD, Some(phone.code())).await,
        Ok(OwnerCheck::Right)
    );
    assert_eq!(check(PASSWORD, None).await, Ok(OwnerCheck::CodeNeeded));
    let state = engine.configure_account(account, &locked).await.unwrap();
    assert!(state.two_step && !state.locked);
    assert_eq!(
        check(PASSWORD, Some(phone.code())).await,
        Ok(OwnerCheck::Right)
    );
    assert_eq!(inbox(&alice, &app), Ok(1));
    assert!(inbox(&alice, PASSWORD).is_err());
    // One more device, with the code.
    let second = app_password(engine, account, &locked, Some(phone.code())).await;
    let state = engine.configure_account(account, &locked).await.unwrap();
    let ids: Vec<&str> = state.credentials.iter().map(|one| &*one.id).collect();
    assert!(ids.len() == 2 && ids.contains(&&*second.id), "{ids:?}");
    engine
        .remove_app_passwords(account, &[second.id])
        .await
        .unwrap();
    assert!(inbox(&alice, second.password.expose_secret()).is_err());
    assert_eq!(inbox(&alice, &app), Ok(1));

    // Only from the office, and from everywhere again.
    let office = AccountSettings {
        networks: vec!["192.0.2.0/24".into(), "2001:db8::/32".into()],
        ..usual.clone()
    };
    for _ in 0..2 {
        assert!(
            !engine
                .configure_account(account, &office)
                .await
                .unwrap()
                .changed
        );
    }
    assert!(inbox(&alice, &app).is_err());
    assert_eq!(
        check(PASSWORD, Some(phone.code())).await,
        Ok(OwnerCheck::Wrong)
    );
    let mut at_work = owner(&alice, PASSWORD, Some(phone.code()));
    at_work.from = "192.0.2.9".parse().unwrap();
    assert_eq!(page.check(&at_work).await, Ok(OwnerCheck::Right));
    engine.configure_account(account, &usual).await.unwrap();
    assert_eq!(inbox(&alice, &app), Ok(1));
    // And without the code again.
    engine.set_two_step(account, &password, None).await.unwrap();
    assert_eq!(inbox(&alice, PASSWORD), Ok(1));
    assert_eq!(inbox(&alice, &app), Ok(1));
    world.remove().await;
}

/// One request about his own account, with the password.
async fn manage(user: &str, method: &str, arguments: Value) -> Value {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = client.post(format!("{}/jmap/", env("LIVE_MAIL_URL")));
    let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
        "methodCalls": [[method, arguments, "0"]]});
    let answer = request.basic_auth(user, Some(PASSWORD)).json(&body).send();
    let answer: Value = answer.await.unwrap().json().await.unwrap();
    answer["methodResponses"][0][1].clone()
}

async fn opens_the_webmail(user: &str, password: &str) -> bool {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = client.post(format!("{}/jmap/", env("LIVE_MAIL_URL")));
    let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [["Mailbox/get", {"ids": null}, "0"]]});
    let answer = request.basic_auth(user, Some(password)).json(&body).send();
    let answer = answer.await.unwrap();
    if !answer.status().is_success() {
        return false;
    }
    let answer: Value = answer.json().await.unwrap();
    answer["methodResponses"][0][0] == "Mailbox/get"
}

/// A company whose scanner or alerts write to one mailbox all day.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn one_mailbox_gets_many_messages_and_an_outside_address_25_an_hour() {
    let world = Fixture::new(&["alice", "bob"]).await;
    let (alice, bob) = (world.address("alice"), world.address("bob"));
    for number in 0..30 {
        send(&alice, PASSWORD, &bob, number.to_string()).unwrap();
    }
    wait_for_inbox(&bob, PASSWORD, 30);
    let outside = format!("{}@outside.example", Uuid::new_v4().simple());
    let sent = (0..30)
        .map(|number| send(&alice, PASSWORD, &outside, number.to_string()))
        .take_while(Result::is_ok)
        .count();
    assert_eq!(sent, 25);
    world.remove().await;
}

/// One request of a mail program to the server, as the owner of the mailbox.
async fn jmap(user: &str, method: &str, arguments: Value) -> Value {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/jmap/", env("LIVE_MAIL_URL"));
    let session = client.get(format!("{url}session"));
    let session = session.basic_auth(user, Some(PASSWORD)).send();
    let session: Value = session.await.unwrap().json().await.unwrap();
    let mut arguments = arguments;
    arguments["accountId"] = session["primaryAccounts"]["urn:ietf:params:jmap:calendars"].clone();
    let request = client.post(url).basic_auth(user, Some(PASSWORD));
    let using = [
        "urn:ietf:params:jmap:core",
        "urn:ietf:params:jmap:calendars",
        "urn:ietf:params:jmap:principals:availability",
        "urn:stalwart:jmap",
    ];
    let request = request.json(&json!({"using": using, "methodCalls": [[method, arguments, "0"]]}));
    let mut reply: Value = request.send().await.unwrap().json().await.unwrap();
    reply["methodResponses"][0][1].take()
}

/// Whether the webmail shows the folders of a mailbox.
async fn reads_mail(user: &str) -> bool {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/jmap/", env("LIVE_MAIL_URL"));
    let session = http.get(format!("{url}session"));
    let session = session.basic_auth(user, Some(PASSWORD)).send();
    let session: Value = session.await.unwrap().json().await.unwrap_or_default();
    let account = &session["primaryAccounts"]["urn:ietf:params:jmap:mail"];
    let body = json!({
        "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [["Mailbox/get", {"accountId": account, "ids": null}, "0"]],
    });
    let request = http.post(url).basic_auth(user, Some(PASSWORD)).json(&body);
    let reply: Value = request
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap_or_default();
    reply["methodResponses"][0][0] == "Mailbox/get"
}

/// Invites somebody to an event and to a poll. Both send mail with a text that the
/// sender chooses. True for each that the server took.
async fn invite(user: &str, guest: &str) -> (bool, bool) {
    let calendars = jmap(user, "Calendar/get", json!({"ids": null})).await;
    let calendar = calendars["list"][0]["id"].as_str().unwrap();
    let event = json!({
        "@type": "Event", "calendarIds": {calendar: true}, "title": "Buy now",
        "start": "2037-03-01T09:00:00", "timeZone": "Etc/UTC", "duration": "PT1H",
        "organizerCalendarAddress": format!("mailto:{user}"),
        "participants": {
            "o": {"@type": "Participant", "calendarAddress": format!("mailto:{user}"),
                "roles": {"owner": true, "attendee": true}, "participationStatus": "accepted"},
            "g": {"@type": "Participant", "calendarAddress": format!("mailto:{guest}"),
                "roles": {"attendee": true}, "expectReply": true},
        },
    });
    let event = json!({"sendSchedulingMessages": true, "create": {"new": event}});
    let event = jmap(user, "CalendarEvent/set", event).await;
    let time = json!({"@type": "Slot", "start": "2037-03-01T09:00:00Z", "duration": 3_600_000});
    let poll = json!({"create": {"new": {
        "title": "Buy now", "participation": "invitedOnly",
        "kind": {"@type": "Times", "options": {"a": {"when": time}}},
    }}});
    let poll = jmap(user, "x:Poll/set", poll).await;
    let poll = &poll["created"]["new"]["id"];
    assert!(poll.is_string());
    let asked = json!({"create": {"new": {"pollId": poll, "email": guest}}});
    let asked = jmap(user, "x:PollResponse/set", asked).await;
    (
        event["created"]["new"].is_object(),
        asked["created"]["new"].is_object(),
    )
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn a_mailbox_that_may_not_send_invites_nobody() {
    let world = Fixture::new(&["alice"]).await;
    let alice = world.address("alice");
    let guest = |name: &str| format!("{name}@{}.outside.example", world.domain.name);
    let _turn = OUTSIDE.lock().await;
    // Both ways work, or the rest of the test says nothing.
    assert_eq!(invite(&alice, &guest("before")).await, (true, true));
    let arrived = async || arrived_outside(&guest("before")).await.len();
    eventually("invitations", arrived, |n| *n == 2).await;

    for (access, sending) in [
        (AccountAccess::NoSending, true),
        (AccountAccess::Full, false),
    ] {
        let settings = AccountSettings {
            display_name: None,
            quota_bytes: 10 * MIB,
            aliases: Vec::new(),
            mirrored: Vec::new(),
            access,
            allowed: AccountUses {
                sending,
                ..AccountUses::ALL
            },
            locked: false,
            networks: Vec::new(),
            programs_only: false,
            active_sync: false,
            app_password_place: false,
        };
        let account = &world.accounts[0];
        let configure = world.engine.configure_account(account, &settings);
        configure.await.unwrap();
        let taken = invite(&alice, &guest("after")).await;
        assert_eq!(taken, (false, false), "{access:?}");
    }
    settle();
    assert!(arrived_outside(&guest("after")).await.is_empty());
    world.remove().await;
}

/// The mail server cannot tell the customers of the Community version apart. Whoever knows
/// the short number of a mailbox could ask when a person of another company is busy.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn nobody_sees_when_another_customer_is_busy() {
    let ours = Fixture::new(&["anna"]).await;
    let theirs = Fixture::new(&["ben"]).await;
    let (anna, ben) = (ours.address("anna"), theirs.address("ben"));
    let calendars = jmap(&ben, "Calendar/get", json!({"ids": null})).await;
    let calendar = calendars["list"][0]["id"].as_str().unwrap();
    let event = json!({
        "@type": "Event", "calendarIds": {calendar: true}, "title": "Merger",
        "start": "2037-03-01T09:00:00", "timeZone": "Etc/UTC", "duration": "PT1H",
    });
    let event = jmap(&ben, "CalendarEvent/set", json!({"create": {"new": event}})).await;
    assert!(event["created"]["new"].is_object(), "{event}");
    let busy = json!({
        "id": theirs.accounts[0].id.as_str(), "showDetails": true,
        "utcStart": "2037-03-01T00:00:00Z", "utcEnd": "2037-03-02T00:00:00Z",
    });
    // The question is right: Ben sees his own hour.
    let own = jmap(&ben, "Principal/getAvailability", busy.clone()).await;
    let seen = jmap(&anna, "Principal/getAvailability", busy).await;
    ours.remove().await;
    theirs.remove().await;
    assert_eq!(own["list"].as_array().map(Vec::len), Some(1), "{own}");
    assert_eq!(seen["type"], "forbidden", "{seen}");
}

/// Names in a second domain, mail to unknown names and what the rules read. The mail itself
/// is in `scripts/test-delivery.py`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn second_domain_catch_all_and_lists_of_the_rules() {
    let main = Fixture::new(&["anna", "ben"]).await;
    let second = Fixture::new(&[]).await;
    let engine = &main.engine;
    assert_eq!(engine.rules().await, Ok(RULES));
    // A key from before these rules may not even ask. That is an answer as well.
    let old = env("LIVE_MAIL_MONITOR_KEY").into();
    let old = StalwartEngine::new(&env("LIVE_MAIL_URL"), old, None).unwrap();
    assert_eq!(old.rules().await, Ok(0));
    let (home, other) = (domain_ref(&main.domain), domain_ref(&second.domain));
    let there = |name: &str| MirroredName {
        local_part: name.into(),
        domain: other.clone(),
    };
    let sorted = |mut names: Vec<MirroredName>| {
        names.sort_by(|a, b| a.local_part.cmp(&b.local_part));
        names
    };
    let anna = &main.accounts[0];
    let settings = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: vec!["info".into()],
        mirrored: vec![there("anna"), there("info")],
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let wrong = DomainRef {
        id: other.id.clone(),
        owner_ref: Uuid::new_v4(),
    };
    let stolen = AccountSettings {
        mirrored: vec![MirroredName {
            local_part: "anna".into(),
            domain: wrong.clone(),
        }],
        ..settings.clone()
    };
    let refused = engine.configure_account(anna, &stolen).await;
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    for changed in [true, false] {
        let state = engine.configure_account(anna, &settings).await.unwrap();
        assert_eq!(state.changed, changed);
    }
    let of_anna = async || {
        let found = engine.describe_accounts(&home).await.unwrap();
        let found = found.into_iter().find(|a| a.account == *anna).unwrap();
        (found.settings.aliases, sorted(found.settings.mirrored))
    };
    let expected = (settings.aliases.clone(), settings.mirrored.clone());
    assert_eq!(of_anna().await, expected);
    // They belong to nobody in the second domain itself.
    assert_eq!(
        engine.list_accounts(&other).await.unwrap(),
        Vec::<String>::new()
    );

    let list = ForwarderRequest {
        domain: home.clone(),
        local_part: "all".into(),
        owner_ref: Uuid::new_v4(),
        list: Some(HiddenName::new(Uuid::new_v4())),
        destinations: vec![main.address("anna"), main.address("ben")],
        mirrored: vec![there("all")],
    };
    let id = engine.provide_forwarder(list.clone()).await.unwrap();
    assert_eq!(engine.provide_forwarder(list.clone()).await.unwrap(), id);
    let of_list = async || {
        let all = engine.list_forwarders().await.unwrap();
        let found = all.into_iter().find(|f| f.id == id).unwrap();
        assert_eq!(found.address, main.address("all"));
        found.mirrored
    };
    assert_eq!(of_list().await, [there("all")]);
    let without = ForwarderRequest {
        mirrored: Vec::new(),
        ..list.clone()
    };
    assert_eq!(engine.provide_forwarder(without).await.unwrap(), id);
    assert_eq!(of_list().await, []);

    // A name in the second domain keeps that domain.
    assert_eq!(engine.delete_domain(&other.id).await, Err(MailError::InUse));

    let address = main.address("anna");
    let found = async |name: &str| engine.find_domain(name).await.unwrap().unwrap().catch_all;
    for target in [Some(address.as_str()), Some(address.as_str()), None] {
        engine.set_catch_all(&home, target).await.unwrap();
        assert_eq!(found(&main.domain.name).await.as_deref(), target);
    }
    let mirrored = format!("anna@{}", second.domain.name);
    engine.set_catch_all(&other, Some(&mirrored)).await.unwrap();
    let foreign = engine.set_catch_all(&other, Some(&address)).await;
    assert!(
        matches!(foreign, Err(MailError::InvalidInput { .. })),
        "{foreign:?}"
    );
    let foreign = engine.set_catch_all(&wrong, None).await;
    assert!(
        matches!(foreign, Err(MailError::Conflict(_))),
        "{foreign:?}"
    );

    let name = second.domain.name.clone();
    let only = ListWriters::Only([name.clone(), main.domain.name.clone()].into());
    for on in [true, true, false, false] {
        engine.set_elsewhere(&other, on).await.unwrap();
        engine.set_quiet(&other, on).await.unwrap();
        for writers in [&ListWriters::Everybody, &only] {
            let writers = on.then_some(writers);
            engine
                .set_list(&main.address("all"), writers)
                .await
                .unwrap();
        }
        let lookups = engine.lookups().await.unwrap();
        assert_eq!(lookups.elsewhere.contains(&name), on);
        assert_eq!(lookups.quiet.contains(&name), on);
        let writers = lookups.lists.get(&main.address("all"));
        assert_eq!(writers, on.then_some(&only));
        assert!(!lookups.elsewhere.contains("-"));
    }
    engine.delete_forwarder(&id, list.owner_ref).await.unwrap();
    let nothing = AccountSettings {
        mirrored: Vec::new(),
        ..settings
    };
    engine.configure_account(anna, &nothing).await.unwrap();
    assert_eq!(of_anna().await.1, []);
    second.remove().await;
    main.remove().await;
}

/// Another address, and one that somebody else gets. Nobody gets the mail of the other, also not
/// what waited in the queue.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart"]
async fn an_address_changes_and_goes_to_somebody_else() {
    let mut world = Fixture::new(&["alice", "ben"]).await;
    let own = domain_ref(&world.domain);
    let (alice, ben) = (world.address("alice"), world.address("ben"));
    let mut account = world.accounts[1].clone();
    let id = account.mailbox.expect("a mark");
    let mut settings = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: vec!["b".into()],
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let engine = &world.engine;
    engine.configure_account(&account, &settings).await.unwrap();
    send(&alice, PASSWORD, &ben, "before".into()).unwrap();
    wait_for_inbox(&ben, PASSWORD, 1);

    // The alias and the address change places, and a new one comes.
    for (new, aliases) in [
        ("b", vec!["ben".to_owned()]),
        ("benjamin", vec!["b".to_owned(), "ben".to_owned()]),
    ] {
        account.former.push(account.address.clone());
        account.address = world.address(new);
        settings.aliases = aliases;
        engine.configure_account(&account, &settings).await.unwrap();
        // The same once more, as after a lost answer.
        engine.configure_account(&account, &settings).await.unwrap();
        let found = engine.describe_accounts(&own).await.unwrap();
        let found = found.iter().find(|one| one.account.id == account.id);
        let found = found.expect("the mailbox");
        assert_eq!(found.account.address, account.address);
        assert_eq!(found.account.mailbox, Some(id));
        assert_eq!(found.settings.aliases, settings.aliases, "without the mark");
    }
    let benjamin = world.address("benjamin");
    // Both names sign in, and get mail, also the one before.
    send(&alice, PASSWORD, &ben, "to the old name".into()).unwrap();
    send(&alice, PASSWORD, &benjamin, "to the new name".into()).unwrap();
    wait_for_inbox(&benjamin, PASSWORD, 3);
    wait_for_inbox(&ben, PASSWORD, 3);
    // Nobody gets mail under the mark.
    let mark = world.address(&format!("resellermail-id-{id}"));
    assert!(send(&alice, PASSWORD, &mark, "to the mark".into()).is_err());

    // Mail waits for the address, because the mailbox is full.
    settings.quota_bytes = 1;
    engine.configure_account(&account, &settings).await.unwrap();
    settle();
    send(&alice, PASSWORD, &ben, "waits".into()).unwrap();
    let waits = eventually(
        "a message waits",
        || async { engine.waiting_to(&ben).await.unwrap() },
        |found| found.len() == 1,
    )
    .await;

    // Given away.
    account.former.push(account.address.clone());
    account.address = world.address(&closed_name(id));
    settings.aliases.clear();
    settings.access = AccountAccess::Refused;
    engine.configure_account(&account, &settings).await.unwrap();
    engine.refresh().await.unwrap();
    for name in [&ben, &benjamin, &account.address] {
        assert!(inbox(name, PASSWORD).is_err(), "{name} signs in");
        assert!(
            send(&alice, PASSWORD, name, "too late".into()).is_err(),
            "{name} gets mail"
        );
    }
    assert_eq!(engine.waiting_to(&ben).await.unwrap(), waits);
    let queue = StalwartQueue::new(
        &env("LIVE_MAIL_URL"),
        env("LIVE_MAIL_QUEUE_KEY").into(),
        None,
    )
    .unwrap();
    queue.retry_message(&waits[0]).await.unwrap();
    eventually(
        "the message is given up",
        || async { engine.waiting_to(&ben).await.unwrap() },
        Vec::is_empty,
    )
    .await;

    // Somebody else has it now, and none of the mail.
    let request = CreateAccountRequest {
        domain: own.clone(),
        local_part: "ben".into(),
        password: SecretString::from(NEW_PASSWORD),
        owner_ref: Uuid::new_v4(),
        quota_bytes: 10 * MIB,
    };
    let new = engine.create_account(request).await.unwrap().value;
    let open = AccountSettings {
        quota_bytes: 10 * MIB,
        access: AccountAccess::Full,
        ..settings.clone()
    };
    engine.configure_account(&new, &open).await.unwrap();
    assert_ne!(new.id, account.id);
    send(&alice, PASSWORD, &ben, "to the new one".into()).unwrap();
    wait_for_inbox(&ben, NEW_PASSWORD, 1);
    assert!(inbox(&ben, PASSWORD).is_err());

    // Taking it back fails as a whole while somebody has the address, and works under another.
    let closed = account.clone();
    account.former.push(account.address.clone());
    account.address.clone_from(&ben);
    let taken = engine.configure_account(&account, &open).await;
    assert!(matches!(taken, Err(MailError::Conflict(_))), "{taken:?}");
    assert!(inbox(&closed.address, PASSWORD).is_err());
    account.address = world.address("ben2");
    engine.configure_account(&account, &open).await.unwrap();
    wait_for_inbox(&account.address, PASSWORD, 3);
    assert_eq!(inbox(&ben, NEW_PASSWORD), Ok(1));

    // Destroyed by its mark, though the caller knows only an old name.
    let old = AccountRef {
        address: ben.clone(),
        ..account.clone()
    };
    world.engine.delete_account(&own, &old).await.unwrap();
    assert!(inbox(&account.address, PASSWORD).is_err());
    assert_eq!(inbox(&ben, NEW_PASSWORD), Ok(1), "the other one stays");
    world.accounts[1] = new;
    world.remove().await;
}

/// A transfer that somebody begins and ends later.
struct Transfer {
    smtp: BufReader<native_tls::TlsStream<TcpStream>>,
    began: Instant,
}

impl Transfer {
    /// The server has accepted the recipient and waits for the message.
    fn begin(from: &str, to: &str) -> Self {
        use base64::prelude::{BASE64_STANDARD, Engine as _};
        pace();
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", port("LIVE_SMTPS_PORT"))).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let smtp = BufReader::new(tls.connect("localhost", tcp).unwrap());
        let mut this = Self {
            smtp,
            began: Instant::now(),
        };
        this.answer();
        let login = BASE64_STANDARD.encode(format!("\0{from}\0{PASSWORD}"));
        for command in [
            "EHLO sender.test".to_owned(),
            format!("AUTH PLAIN {login}"),
            format!("MAIL FROM:<{from}>"),
            format!("RCPT TO:<{to}>"),
            "DATA".to_owned(),
        ] {
            assert!(this.write(&command));
            let answer = this.answer();
            assert!(answer.starts_with(['2', '3']), "{answer}");
        }
        let head = format!("From: {from}\r\nTo: {to}\r\nSubject: began before");
        assert!(this.write(&head));
        this
    }

    fn write(&mut self, line: &str) -> bool {
        write!(self.smtp.get_mut(), "{line}\r\n").is_ok()
    }

    /// Empty if the server has closed the connection.
    fn answer(&mut self) -> String {
        loop {
            let mut line = String::new();
            if self.smtp.read_line(&mut line).is_err() || line.is_empty() {
                return String::new();
            }
            if line.get(3..4) != Some("-") {
                return line;
            }
        }
    }

    fn end(mut self) -> String {
        self.write("\r\nHello\r\n.");
        self.answer()
    }

    /// Goes on writing the message until the server has had enough. Its last words, and how
    /// long it took.
    fn drag_on(mut self) -> (String, Duration) {
        let mut line = 0;
        while self.began.elapsed() < Duration::from_secs(900) {
            line += 1;
            if !self.write(&format!("X-Slow: {line}")) {
                break;
            }
            // Something to read before the message has ended can only be a refusal.
            let mut said = String::new();
            let wait = Some(Duration::from_secs(5));
            self.smtp
                .get_ref()
                .get_ref()
                .set_read_timeout(wait)
                .unwrap();
            match self.smtp.read_line(&mut said) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                _ => return (said, self.began.elapsed()),
            }
        }
        (String::new(), self.began.elapsed())
    }
}

/// Who gets a mail is decided when its transfer ends. So an address that is given away rests
/// until the server has ended every connection from before (`mail.name_rest`). Takes as long as
/// that: ten minutes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn a_transfer_that_began_before_reaches_no_new_holder() {
    let mut world = Fixture::new(&["alice", "ben", "carl"]).await;
    let own = domain_ref(&world.domain);
    let alice = world.address("alice");
    let (ben, carl) = (world.address("ben"), world.address("carl"));
    let early = Transfer::begin(&alice, &ben);
    let slow = Transfer::begin(&alice, &ben);
    let careless = Transfer::begin(&alice, &carl);

    // Both are given away.
    let key = env("LIVE_MAIL_API_KEY").into();
    let engine = StalwartEngine::new(&env("LIVE_MAIL_URL"), key, None).unwrap();
    let settings = |access| AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let domain = world.domain.name.clone();
    for account in &mut world.accounts[1..] {
        let mark = Uuid::new_v4();
        account.mailbox = account.mailbox.or(Some(mark));
        account.former.push(account.address.clone());
        let closed = closed_name(account.mailbox.unwrap());
        account.address = format!("{closed}@{domain}");
        engine
            .configure_account(account, &settings(AccountAccess::Refused))
            .await
            .unwrap();
    }
    engine.refresh().await.unwrap();
    let new_holder = async |local_part: &str| {
        let request = CreateAccountRequest {
            domain: own.clone(),
            local_part: local_part.into(),
            password: SecretString::from(NEW_PASSWORD),
            owner_ref: Uuid::new_v4(),
            quota_bytes: 10 * MIB,
        };
        let new = engine.create_account(request).await.unwrap().value;
        engine
            .configure_account(&new, &settings(AccountAccess::Full))
            .await
            .unwrap();
        new
    };

    // What the rest is for: without it the new holder gets mail for the one before. If this
    // fails one day, the server has become better, and the rest is not needed any more.
    let new_carl = new_holder("carl").await;
    assert!(careless.end().starts_with("250"));
    wait_for_inbox(&carl, NEW_PASSWORD, 1);

    // One that ends while the address rests goes back to its sender.
    assert!(early.end().starts_with("250"));
    wait_for_inbox(&alice, PASSWORD, 1);
    // And no transfer outlives the rest.
    let (said, after) = tokio::task::spawn_blocking(|| slow.drag_on())
        .await
        .unwrap();
    assert!(said.starts_with("421 4.3.2"), "{said:?} after {after:?}");
    let limit = Duration::from_secs(590)..Duration::from_secs(660);
    assert!(limit.contains(&after), "{after:?}");
    let waits = engine.waiting_to(&ben).await.unwrap();
    assert!(waits.is_empty(), "{waits:?}");

    let new_ben = new_holder("ben").await;
    send(&alice, PASSWORD, &ben, "to the new one".into()).unwrap();
    wait_for_inbox(&ben, NEW_PASSWORD, 1);
    settle();
    assert_eq!(inbox(&ben, NEW_PASSWORD), Ok(1));
    assert_eq!(inbox(&alice, PASSWORD), Ok(1), "nothing else came back");
    world.accounts.extend([new_ben, new_carl]);
    world.remove().await;
}

/// The mail of one account through JMAP, for the owner of a mailbox.
struct Mail {
    user: String,
    password: &'static str,
    /// The own account, or that of somebody who shares something.
    account: String,
}

impl Mail {
    async fn of(user: &str, account: &str) -> Self {
        let (user, account) = (user.to_owned(), account.to_owned());
        let password = PASSWORD;
        Self {
            user,
            password,
            account,
        }
    }

    async fn call(&self, method: &str, mut arguments: Value) -> Value {
        arguments["accountId"] = self.account.clone().into();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client
            .post(format!("{}/jmap/", env("LIVE_MAIL_URL")))
            .basic_auth(&self.user, Some(self.password));
        let using = [
            "urn:ietf:params:jmap:core",
            "urn:ietf:params:jmap:mail",
            "urn:stalwart:jmap",
        ];
        let body = json!({"using": using, "methodCalls": [[method, arguments, "0"]]});
        let reply = request.json(&body).send().await.unwrap();
        let mut reply: Value = reply.json().await.unwrap_or_default();
        reply["methodResponses"][0][1].take()
    }

    async fn folder(&self, name: &str, parent: Option<&str>, role: Option<&str>) -> String {
        let new = json!({"create": {"f": {"name": name, "parentId": parent, "role": role}}});
        let done = self.call("Mailbox/set", new).await;
        let id = done["created"]["f"]["id"].as_str();
        id.unwrap_or_else(|| panic!("{name}: {done}")).to_owned()
    }

    async fn role(&self, role: &str) -> String {
        let all = self.call("Mailbox/get", json!({"ids": null})).await;
        let mut all = all["list"].as_array().unwrap().iter();
        let found = all.find(|folder| folder["role"] == role).unwrap();
        found["id"].as_str().unwrap().to_owned()
    }

    /// Puts a message there that arrived at this second of an hour.
    async fn put(&self, folder: &str, text: &str, second: usize, keywords: Value) {
        let url = format!("{}/jmap/upload/{}/", env("LIVE_MAIL_URL"), self.account);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let body = format!("From: x@example.org\r\nSubject: {text}\r\n\r\n{text}\r\n");
        let request = client.post(url).basic_auth(&self.user, Some(self.password));
        let blob: Value = request
            .body(body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let at = format!("2025-03-01T10:{:02}:{:02}Z", second / 60, second % 60);
        let email = json!({"blobId": blob["blobId"], "mailboxIds": {folder: true},
            "keywords": keywords, "receivedAt": at});
        let done = self
            .call("Email/import", json!({"emails": {"m": email}}))
            .await;
        assert!(done["created"]["m"]["id"].is_string(), "{text}: {done}");
    }

    /// Folder with those above it, subject, time and keywords of each message.
    async fn everything(&self) -> Vec<String> {
        let folders = self.call("Mailbox/get", json!({"ids": null})).await;
        let folders = folders["list"].as_array().unwrap().clone();
        let path = |id: &str| {
            let mut names = Vec::new();
            let mut next = Some(id.to_owned());
            while let Some(id) = next {
                let folder = folders.iter().find(|one| one["id"] == *id).unwrap();
                names.insert(0, folder["name"].as_str().unwrap().to_owned());
                next = folder["parentId"].as_str().map(Into::into);
            }
            names.join("/")
        };
        let found = self.call("Email/query", json!({"limit": 5000})).await;
        let properties = ["mailboxIds", "subject", "receivedAt", "keywords"];
        let wanted = json!({"ids": found["ids"], "properties": properties});
        let found = self.call("Email/get", wanted).await;
        let mut all = Vec::new();
        for message in found["list"].as_array().unwrap() {
            let mut places: Vec<String> = message["mailboxIds"]
                .as_object()
                .unwrap()
                .keys()
                .map(|id| path(id))
                .collect();
            places.sort();
            let mut keywords: Vec<_> = message["keywords"].as_object().unwrap().keys().collect();
            keywords.sort();
            let (subject, at) = (&message["subject"], &message["receivedAt"]);
            all.push(format!("{places:?} {subject} {at} {keywords:?}"));
        }
        all.sort();
        all
    }
}

async fn copy_all(session: &dyn OldMail) -> u64 {
    let (mut after, mut seen) = (None, 0);
    while let Some(batch) = session.next(after).await.unwrap() {
        for part in &batch.parts {
            assert_eq!(session.copy(part).await.unwrap(), Copied::default());
        }
        seen += batch.messages;
        after = Some(batch.until);
    }
    seen
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart"]
async fn old_mail_of_somebody_who_left_goes_to_the_colleagues() {
    let mut world = Fixture::new(&["ann", "ben"]).await;
    let own = domain_ref(&world.domain);
    let engine = &world.engine;
    let (ann, ben) = (world.accounts[0].clone(), world.accounts[1].clone());
    let mut groups = Vec::new();
    for local_part in ["team", "before"] {
        let request = CreateGroupRequest {
            domain: own.clone(),
            local_part: local_part.into(),
            owner_ref: Uuid::new_v4(),
            quota_bytes: 10 * MIB,
        };
        let group = engine.create_group(request).await.unwrap().value;
        let open = AccountSettings {
            display_name: None,
            quota_bytes: 10 * MIB,
            aliases: Vec::new(),
            mirrored: Vec::new(),
            access: AccountAccess::Full,
            allowed: AccountUses::ALL,
            locked: false,
            networks: Vec::new(),
            programs_only: false,
            active_sync: false,
            app_password_place: false,
        };
        engine.configure_account(&group, &open).await.unwrap();
        groups.push(group);
    }
    let [team, before] = [groups[0].clone(), groups[1].clone()];
    let both = [ann.clone(), ben.clone()];
    engine.set_members(&before, &both).await.unwrap();
    engine
        .set_members(&team, std::slice::from_ref(&ben))
        .await
        .unwrap();
    engine.refresh().await.unwrap();

    // Mail of the person: 450 messages, 260 of them in one second, two the same, in folders that
    // are deeper than the server allows below another one.
    let mail = Mail::of(&ann.address, &ann.id).await;
    let inbox = mail.role("inbox").await;
    let mut deep = None;
    for level in 1..=9 {
        let name = format!("L{level}");
        deep = Some(mail.folder(&name, deep.as_deref(), None).await);
    }
    let deep = deep.unwrap();
    let work = mail.folder("Work", Some(&inbox), None).await;
    let mut all = tokio::task::JoinSet::new();
    let mail = std::sync::Arc::new(mail);
    for number in 0..450_usize {
        while all.len() >= 3 {
            all.join_next().await.unwrap().unwrap();
        }
        let (mail, folder) = (mail.clone(), [&inbox, &work, &deep][number % 3].clone());
        all.spawn(async move {
            let second = if number < 260 { 100 } else { number };
            let keywords = json!({"$seen": true, "important": number == 7});
            let keywords = if number == 7 { keywords } else { json!({}) };
            mail.put(&folder, &format!("n{number}"), second, keywords)
                .await;
        });
    }
    while let Some(done) = all.join_next().await {
        done.unwrap();
    }
    for _ in 0..2 {
        mail.put(&inbox, "twice", 700, json!({})).await;
    }
    let trash = mail.role("trash").await;
    let below = mail.folder("Thrown", Some(&trash), None).await;
    for (folder, text) in [
        (mail.role("junk").await, "junk"),
        (trash, "trash"),
        (below, "below trash"),
    ] {
        mail.put(&folder, text, 701, json!({})).await;
    }
    // What others have shared with the person is not the person's.
    let theirs = Mail::of(&ben.address, &ben.id).await;
    let shared = theirs.folder("Shared", None, None).await;
    theirs.put(&shared, "of ben", 702, json!({})).await;
    let rights = json!({"mayReadItems": true, "mayAddItems": true});
    let share = json!({"update": {shared: {"shareWith": {ann.id.as_str(): rights}}}});
    let done = theirs.call("Mailbox/set", share).await;
    assert!(done["notUpdated"].is_null(), "{done}");
    let group = Mail::of(&ben.address, &before.id).await;
    let place = group.role("inbox").await;
    group.put(&place, "of the others", 703, json!({})).await;
    let mut usual = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let app = app_password(engine, &ann, &usual, None).await;
    let app = app.password.expose_secret().to_owned();
    assert!(self::inbox(&ann.address, &app).is_ok());

    // How it has to look there.
    let mut expected: Vec<String> = mail.everything().await;
    expected.retain(|one| !one.contains("junk\"") && !one.contains("trash\""));
    for one in &mut expected {
        *one = one.replacen("[\"", "[\"Ann/", 1);
    }
    expected.sort();

    // The person never set up two-step sign-in, and the company allows only its office. Neither
    // stops the copy, which comes from here and with a password of its own.
    usual.locked = true;
    usual.networks = vec!["192.0.2.0/24".into()];
    engine.configure_account(&ann, &usual).await.unwrap();

    // Closed, as the platform leaves it.
    let closed = AccountSettings {
        display_name: None,
        quota_bytes: 10 * MIB,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Refused,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    engine.configure_account(&ann, &closed).await.unwrap();
    engine.refresh().await.unwrap();
    assert_eq!(engine.old_mail_is_encrypted(&ann).await, Ok(false));
    // The number of another mailbox opens nothing, and neither does a wrong direction.
    let foreign = AccountRef {
        mailbox: Some(Uuid::new_v4()),
        ..ann.clone()
    };
    assert!(engine.open_old_mail(&foreign, &team, "Ann").await.is_err());
    assert!(engine.open_old_mail(&ann, &ben, "Ann").await.is_err());
    assert!(engine.open_old_mail(&team, &ann, "Ann").await.is_err());

    // Killed in the middle: only the first request went out, and nobody closed the mailbox.
    let session = engine.open_old_mail(&ann, &team, "Ann").await.unwrap();
    let count = session.count().await.unwrap();
    assert_eq!((count.messages, count.unreadable), (452, 0));
    let batch = session.next(None).await.unwrap().unwrap();
    assert_eq!(batch.messages, 260, "a second is never split");
    let sizes: Vec<usize> = batch.parts.iter().map(|part| part.0.len()).collect();
    assert_eq!(sizes, [200, 60]);
    session.copy(&batch.parts[0]).await.unwrap();
    drop(session);
    let find = async || {
        let all = engine.describe_accounts(&own).await.unwrap();
        all.into_iter()
            .find(|one| one.account.id == ann.id)
            .unwrap()
    };
    let open = find().await;
    assert!(open.copying, "anybody can see that it is open");
    assert_eq!(open.settings.access, AccountAccess::Refused);
    assert_eq!(
        open.member_of,
        std::slice::from_ref(&team.id),
        "no other shared mailbox"
    );
    // Open for the worker alone.
    assert!(self::inbox(&ann.address, PASSWORD).is_err());
    assert!(self::inbox(&ann.address, &app).is_err());

    // Again, from the beginning: what is there does not come twice.
    let session = engine.open_old_mail(&ann, &team, "Ann").await.unwrap();
    let batch = session.next(None).await.unwrap().unwrap();
    assert_eq!((batch.messages, batch.parts.len()), (260, 1));
    assert_eq!(batch.parts[0].0.len(), 60);
    assert_eq!(copy_all(&*session).await, 452);
    assert_eq!(copy_all(&*session).await, 452);
    assert!(session.used().await.unwrap() > 10_000);

    let copy = Mail::of(&ben.address, &team.id).await;
    let found = copy.everything().await;
    assert_eq!(found.len(), 452);
    assert_eq!(found, expected);
    // The deepest folder has become one with the one above it.
    let last = "Ann/L1/L2/L3/L4/L5/L6/L7/L8/L9";
    assert!(found.iter().any(|one| one.contains(last)), "{:?}", found[0]);
    assert!(found.iter().any(|one| one.contains(r#""important""#)));

    // Closed for good, also for the worker, and once more after a lost answer.
    engine.close_old_mail(&ann).await.unwrap();
    engine.close_old_mail(&ann).await.unwrap();
    assert!(session.next(None).await.is_err());
    assert!(session.used().await.is_ok(), "that is with the other key");
    let after = find().await;
    assert!(!after.copying);
    assert_eq!(after.settings.access, AccountAccess::Refused);
    assert!(after.member_of.is_empty());
    // Open again with an invitation: the old password and app password are gone, the mail is not.
    let open = AccountSettings {
        access: AccountAccess::Full,
        ..closed.clone()
    };
    engine.configure_account(&ann, &open).await.unwrap();
    assert!(self::inbox(&ann.address, PASSWORD).is_err());
    assert!(self::inbox(&ann.address, &app).is_err());
    let password = SecretString::from(PASSWORD);
    engine
        .set_password(&ann, &password, TwoStep::Remove)
        .await
        .unwrap();
    assert_eq!(mail.everything().await.len(), 455, "nothing is gone");

    // Mail that the server keeps encrypted.
    assert_eq!(engine.old_mail_is_encrypted(&ann).await, Ok(false));
    engine.configure_account(&ann, &closed).await.unwrap();
    // Normal work turns a mailbox that was left open into a closed one, and back into a usual one.
    drop(engine.open_old_mail(&ann, &team, "Ann").await.unwrap());
    engine.configure_account(&ann, &closed).await.unwrap();
    assert!(!find().await.copying);
    engine.configure_account(&ann, &open).await.unwrap();
    assert_eq!(find().await.settings.access, AccountAccess::Full);
    let engine_password = engine.set_password(&ann, &password, TwoStep::Remove).await;
    engine_password.unwrap();
    assert!(self::inbox(&ann.address, PASSWORD).is_ok(), "IMAP again");

    world.accounts.extend([team, before]);
    world.remove().await;
}
