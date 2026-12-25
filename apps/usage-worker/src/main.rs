//! Usage worker: writes the hosts and brands of the webmail, the mail server of each
//! domain, and what every customer has on each day. It has neither a key of the mail
//! server nor one that reads emails to users.

mod domains;
mod webmail;

use std::time::Duration;

use anyhow::Context;
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, repeat};

/// The figures of a day are those of its last run.
const USAGE_EVERY: Duration = Duration::from_secs(3600);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("usage-worker", &[], |settings, pool| {
        let portals = settings.portals()?;
        let settings = settings
            .webmail
            .clone()
            .context("the webmail section is missing")?;
        let db = Db::new(pool);
        Ok(Parts::jobs(async move {
            tokio::try_join!(
                webmail::keep_written(&settings, async || {
                    let brands = resellermail_brands::live(&db).await?;
                    Ok(webmail::sites(brands, &portals)?)
                }),
                domains::keep_written(&settings.domains_dir, async || {
                    Ok(resellermail_nodes::servers_of_domains(&db).await?)
                }),
                repeat::<_, _, anyhow::Result<()>, _>("usage_history", USAGE_EVERY, async || {
                    resellermail_tenants::record_usage(&db)
                        .await
                        .map(|()| false)
                }),
            )?;
            Ok(())
        }))
    })
    .await
}
