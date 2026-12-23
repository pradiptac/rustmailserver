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
use secrecy::SecretString;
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

/// The server accepts five messages per second from one IP address and closes
/// the connection beyond that. The tests run in parallel, so they take turns.
fn pace() {
    static LAST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = LAST.lock().unwrap_or_else(|e| e.into_inner());
    std::thread::sleep(Duration::from_millis(250));
}

/// `to` may be several addresses, separated by commas.
fn send(from: &str, password: &str, to: &str, body: String) -> Result<(), String> {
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
        .credentials(Credentials::new(from.into(), password.into()))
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

    // Mailboxes.
    let account = |local_part: &str| CreateAccountRequest {
        domain_id: domain.id.clone(),
        local_part: local_part.into(),
        password: SecretString::from(PASSWORD),
        display_name: Some(format!("Test {local_part}")),
        quota_bytes: 10 * MIB,
    };
    let alice_account = engine.create_account(account("alice")).await.unwrap().value;
    let created = engine.create_account(account("bob")).await.unwrap();
    assert!(created.created);
    assert_eq!(created.value.address, bob);
    let bob_id = created.value.id.clone();
    let again = engine.create_account(account("bob")).await.unwrap();
    assert!(!again.created);
    assert_eq!(again.value.id, bob_id);
    let mismatch = engine
        .create_account(CreateAccountRequest {
            quota_bytes: MIB,
            ..account("bob")
        })
        .await;
    assert!(matches!(mismatch, Err(MailError::Conflict(_))));

    // Real mail flow, and usage that follows it.
    let before = engine.get_account_usage(&bob_id).await.unwrap();
    assert_eq!(before.quota_bytes, Some(10 * MIB));
    send(&alice, PASSWORD, &bob, "one".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 1);
    let after = engine.get_account_usage(&bob_id).await.unwrap();
    assert!(after.used_bytes > before.used_bytes);

    // Alias.
    engine
        .set_aliases(
            &bob_id,
            &[AccountAlias {
                local_part: "sales".into(),
                domain_id: domain.id.clone(),
            }],
        )
        .await
        .unwrap();
    send(
        &alice,
        PASSWORD,
        &format!("sales@{domain_name}"),
        "two".into(),
    )
    .unwrap();
    wait_for_inbox(&bob, PASSWORD, 2);

    // Stage 1: no sign-in, no sending, mail is still stored.
    let access = SuspensionLevel::AccessBlocked;
    engine.suspend_account(&bob_id, access).await.unwrap();
    engine.suspend_account(&bob_id, access).await.unwrap();
    assert_eq!(
        engine.get_account(&bob_id).await.unwrap().access,
        AccountAccess::Suspended(access)
    );
    assert!(inbox(&bob, PASSWORD).is_err());
    assert!(send(&bob, PASSWORD, &alice, "blocked".into()).is_err());
    send(&alice, PASSWORD, &bob, "three".into()).unwrap();
    settle();

    // Stage 2: mail is refused and bounces to the sender.
    engine
        .suspend_account(&bob_id, SuspensionLevel::FullyBlocked)
        .await
        .unwrap();
    assert!(inbox(&bob, PASSWORD).is_err());
    let _ = send(&alice, PASSWORD, &bob, "lost".into());
    wait_for_inbox(&alice, PASSWORD, 1);

    // Restore: stage 1 mail is there, stage 2 mail is not.
    engine.restore_account(&bob_id).await.unwrap();
    engine.restore_account(&bob_id).await.unwrap();
    wait_for_inbox(&bob, PASSWORD, 3);
    send(&alice, PASSWORD, &bob, "four".into()).unwrap();
    wait_for_inbox(&bob, PASSWORD, 4);

    // A disabled domain: no sign-in, no sending, nothing arrives; stored mail
    // is back afterwards.
    engine.set_domain_enabled(&domain.id, false).await.unwrap();
    engine.set_domain_enabled(&domain.id, false).await.unwrap();
    let state = engine.find_domain(&domain_name).await.unwrap().unwrap();
    assert!(!state.enabled);
    assert_eq!(state.owner_ref, Some(owner_ref));
    assert!(inbox(&bob, PASSWORD).is_err());
    assert!(send(&alice, PASSWORD, &bob, "blocked".into()).is_err());
    engine.set_domain_enabled(&domain.id, true).await.unwrap();
    wait_for_inbox(&bob, PASSWORD, 4);

    // Quota is enforced on delivery.
    let used = engine.get_account_usage(&bob_id).await.unwrap().used_bytes;
    engine
        .update_account(
            &bob_id,
            UpdateAccountRequest {
                quota_bytes: Some(used + 1000),
                ..Default::default()
            },
        )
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

    // Password reset.
    engine
        .reset_password(&bob_id, &SecretString::from(NEW_PASSWORD))
        .await
        .unwrap();
    assert!(inbox(&bob, PASSWORD).is_err());
    assert_eq!(inbox(&bob, NEW_PASSWORD), Ok(4));

    // Deletion, blocked while mailboxes remain.
    assert_eq!(
        engine.delete_domain(&domain.id).await,
        Err(MailError::InUse)
    );
    engine.delete_account(&bob_id).await.unwrap();
    engine.delete_account(&bob_id).await.unwrap();
    assert!(inbox(&bob, NEW_PASSWORD).is_err());
    assert_eq!(engine.get_account(&bob_id).await, Err(MailError::NotFound));
    engine.delete_account(&alice_account.id).await.unwrap();
    engine.delete_domain(&domain.id).await.unwrap();
    engine.delete_domain(&domain.id).await.unwrap();
    assert_eq!(engine.find_domain(&domain_name).await, Ok(None));
}

/// Outside mail ends in Mailpit, which can also refuse it for a while. Tests
/// that need either take turns.
static OUTSIDE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    accounts: Vec<EngineAccountId>,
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
                domain_id: domain.id.clone(),
                local_part: (*local_part).into(),
                password: SecretString::from(PASSWORD),
                display_name: None,
                quota_bytes: 10 * MIB,
            };
            accounts.push(engine.create_account(request).await.unwrap().value.id);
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
        for id in &self.accounts {
            self.engine.delete_account(id).await.unwrap();
        }
        self.engine.delete_domain(&self.domain.id).await.unwrap();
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

    let request = CreateForwarderRequest {
        domain_id: world.domain.id.clone(),
        local_part: "Sales".into(),
        owner_ref: Uuid::new_v4(),
        destinations: vec![anna.clone(), ben.clone(), outside.clone()],
    };
    let created = engine.create_forwarder(request.clone()).await.unwrap();
    assert!(created.created);
    let sales = created.value;
    assert_eq!(sales.address, world.address("sales"));
    let again = engine.create_forwarder(request.clone()).await.unwrap();
    assert!(!again.created);
    assert_eq!(again.value, sales);
    // Neither another owner nor a mailbox loses its address.
    for (local_part, owner_ref) in [("sales", Uuid::new_v4()), ("anna", request.owner_ref)] {
        let taken = engine
            .create_forwarder(CreateForwarderRequest {
                local_part: local_part.into(),
                owner_ref,
                ..request.clone()
            })
            .await;
        assert!(matches!(taken, Err(MailError::Conflict(_))), "{taken:?}");
    }

    // One message reaches both mailboxes and the outside address.
    send(&alice, PASSWORD, &sales.address, "forwarded".into()).unwrap();
    wait_for_inbox(&anna, PASSWORD, 1);
    wait_for_inbox(&ben, PASSWORD, 1);
    // Searched by content: the header still names the forwarding address.
    let received = eventually(
        "outside copy",
        || arrived_outside(&sales.address),
        |found| !found.is_empty(),
    )
    .await;
    assert_eq!(received.len(), 1);
    let id = received[0]["ID"].as_str().unwrap();
    let headers = mailpit("GET", &format!("message/{id}/headers"), None).await;
    // Why SPF fails at outside destinations: the sender stays the original one.
    let return_path = headers["Return-Path"][0].as_str().unwrap();
    assert!(return_path.contains(&alice), "{headers}");
    assert!(headers.get("Dkim-Signature").is_some(), "{headers}");

    // New destinations replace the old ones.
    let only_ben = [ben.clone()];
    for _ in 0..2 {
        engine
            .set_forwarder_destinations(&sales.id, &only_ben)
            .await
            .unwrap();
    }
    assert_eq!(
        engine.get_forwarder(&sales.id).await.unwrap().destinations,
        only_ben
    );
    send(&alice, PASSWORD, &sales.address, "second".into()).unwrap();
    wait_for_inbox(&ben, PASSWORD, 2);
    settle();
    assert_eq!(inbox(&anna, PASSWORD), Ok(1));
    assert_eq!(arrived_outside(&sales.address).await.len(), 1);

    // A remaining forwarding address protects the domain and its keys.
    for id in &world.accounts[1..] {
        engine.delete_account(id).await.unwrap();
    }
    engine.delete_account(&world.accounts[0]).await.unwrap();
    assert_eq!(
        engine.delete_domain(&world.domain.id).await,
        Err(MailError::InUse)
    );
    assert_eq!(world.dkim_keys().await, 2);

    engine.delete_forwarder(&sales.id).await.unwrap();
    engine.delete_forwarder(&sales.id).await.unwrap();
    assert_eq!(
        engine.get_forwarder(&sales.id).await,
        Err(MailError::NotFound)
    );
    world.remove().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running Stalwart; use scripts/test-live.sh"]
async fn deleted_forwarding_address_refuses_mail() {
    let world = Fixture::new(&["alice", "anna"]).await;
    let sales = world
        .engine
        .create_forwarder(CreateForwarderRequest {
            domain_id: world.domain.id.clone(),
            local_part: "sales".into(),
            owner_ref: Uuid::new_v4(),
            destinations: vec![world.address("anna")],
        })
        .await
        .unwrap()
        .value;
    let alice = world.address("alice");
    send(&alice, PASSWORD, &sales.address, "one".into()).unwrap();
    wait_for_inbox(&world.address("anna"), PASSWORD, 1);
    world.engine.delete_forwarder(&sales.id).await.unwrap();
    let refused = send(&alice, PASSWORD, &sales.address, "two".into());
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
