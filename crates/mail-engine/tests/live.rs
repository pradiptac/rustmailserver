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
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use resellermail_mail_engine::*;
use secrecy::SecretString;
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

fn send(from: &str, password: &str, to: &str, body: String) -> Result<(), String> {
    let tls = TlsParameters::builder("localhost".into())
        .dangerous_accept_invalid_certs(true)
        .dangerous_accept_invalid_hostnames(true)
        .build()
        .unwrap();
    let message = Message::builder()
        .from(from.parse().unwrap())
        .to(to.parse().unwrap())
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
