//! Provisions one domain and one mailbox by hand:
//!
//! ```text
//! cargo run -p resellermail-mail-engine --example provision -- example.test alice
//! ```
//!
//! Reads RM__MAIL__BASE_URL, RM__MAIL__API_KEY and MAILBOX_PASSWORD.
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
        &std::env::var("RM__MAIL__BASE_URL")?,
        std::env::var("RM__MAIL__API_KEY")?.into(),
        None,
    )?;

    // A fixed marker, so that running the example twice is harmless.
    let owner_ref = uuid::Uuid::nil();
    let domain = engine
        .create_domain(CreateDomainRequest { name, owner_ref })
        .await?;
    println!("domain  {} created={}", domain.value.name, domain.created);
    let account = engine
        .create_account(CreateAccountRequest {
            domain_id: domain.value.id.clone(),
            local_part,
            password: std::env::var("MAILBOX_PASSWORD")
                .context("MAILBOX_PASSWORD is not set")?
                .into(),
            display_name: None,
            quota_bytes: 1024 * 1024 * 1024,
        })
        .await?;
    println!(
        "mailbox {} created={}",
        account.value.address, account.created
    );
    println!("\nDNS records to publish:");
    for record in engine.get_domain_dns_records(&domain.value.id).await? {
        println!("{} {} {}", record.name, record.record_type, record.value);
    }
    Ok(())
}
