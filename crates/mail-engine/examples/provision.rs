//! Provisions one domain and one mailbox by hand:
//!
//! ```text
//! cargo run -p resellermail-mail-engine --example provision -- example.test alice
//! ```
//!
//! Reads RM__MAIL_NODES__NODE01__BASE_URL, RM__MAIL_NODES__NODE01__API_KEY and MAILBOX_PASSWORD.
#![allow(clippy::print_stdout)]

use anyhow::Context;
use resellermail_mail_engine::*;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: provision <domain> <local-part>";
    let name = args.next().context(usage)?;
    let local_part = args.next().context(usage)?;
    let engine = StalwartEngine::new(
        &std::env::var("RM__MAIL_NODES__NODE01__BASE_URL")?,
        std::env::var("RM__MAIL_NODES__NODE01__API_KEY")?.into(),
        None,
    )?;

    // A fixed marker, so that a failed run can be repeated.
    let owner_ref = uuid::Uuid::nil();
    let domain = engine
        .create_domain(CreateDomainRequest { name, owner_ref })
        .await?;
    println!("domain  {} created={}", domain.value.name, domain.created);
    let account = engine
        .create_account(CreateAccountRequest {
            domain: DomainRef {
                id: domain.value.id.clone(),
                owner_ref,
            },
            local_part,
            password: std::env::var("MAILBOX_PASSWORD")
                .context("MAILBOX_PASSWORD is not set")?
                .into(),
            owner_ref,
            quota_bytes: 1024 * 1024 * 1024,
        })
        .await?;
    let settings = AccountSettings {
        display_name: None,
        quota_bytes: 1024 * 1024 * 1024,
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
    engine.configure_account(&account.value, &settings).await?;
    println!(
        "mailbox {} created={}",
        account.value.address, account.created
    );
    // The two DKIM keys appear shortly after the domain.
    let mut records = engine.get_domain_dns_records(&domain.value.id).await?;
    for _ in 0..60 {
        let is_key = |r: &&DnsRecord| r.name.contains("._domainkey.");
        if records.iter().filter(is_key).count() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        records = engine.get_domain_dns_records(&domain.value.id).await?;
    }
    println!("\nDNS records to publish:");
    for record in records {
        println!("{} {} {}", record.name, record.record_type, record.value);
    }
    Ok(())
}
