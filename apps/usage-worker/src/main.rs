//! Usage worker: writes the hosts and brands of the webmail, what its gateway knows of domains
//! and addresses, and what every customer has on each day, makes the tables for the next days of the
//! mail log, and deletes old records. It has neither a key of the mail server nor one that
//! reads emails to users.

mod domains;
mod webmail;

use std::time::Duration;

use anyhow::Context;
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, repeat};

/// The figures of a day are those of its last run.
const USAGE_EVERY: Duration = Duration::from_secs(3600);
const ERASE_EVERY: Duration = Duration::from_secs(60);
const MAIL_LOG_EVERY: Duration = Duration::from_secs(3600);
const FORGET_EVERY: Duration = Duration::from_secs(3600);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("usage-worker", &[], |settings, pool| {
        let portals = settings.portals()?;
        let mail_log_days = settings.mail_log.days;
        let phones = settings.phones.offered();
        let settings = settings
            .webmail
            .clone()
            .context("the webmail section is missing")?;
        let phone_site = phones
            .then(|| webmail::PhoneSite::new(&portals.phones(), &settings.mail_url))
            .transpose()?;
        let db = Db::new(pool);
        Ok(Parts::jobs(async move {
            tokio::try_join!(
                webmail::keep_written(&settings, phone_site, async || {
                    let brands = resellermail_brands::live(&db).await?;
                    Ok(webmail::sites(brands, &portals)?)
                }),
                domains::keep_written(&settings.domains_dir, async || {
                    Ok(resellermail_nodes::routes(&db, phones).await?)
                }),
                repeat::<_, _, anyhow::Result<()>, _>("usage_history", USAGE_EVERY, async || {
                    resellermail_tenants::record_usage(&db)
                        .await
                        .map(|()| false)
                }),
                repeat::<_, _, anyhow::Result<()>, _>("erasure", ERASE_EVERY, async || {
                    resellermail_tenants::erase_customers(&db).await
                }),
                repeat::<_, _, anyhow::Result<()>, _>("mail_log", MAIL_LOG_EVERY, async || {
                    anyhow::Ok(resellermail_mail_log::turn_days(&db, mail_log_days).await?)
                }),
                repeat::<_, _, anyhow::Result<()>, _>("old_records", FORGET_EVERY, async || {
                    let deleted = resellermail_tenants::forget_old(&db).await?;
                    if deleted > 0 {
                        tracing::info!(deleted, "old records deleted");
                    }
                    anyhow::Ok(false)
                }),
            )?;
            Ok(())
        }))
    })
    .await
}
