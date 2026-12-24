//! Usage worker: writes the hosts and brands of the webmail, and the mail server of
//! each domain. It has neither a
//! key of the mail server nor one that reads emails to users.

mod domains;
mod webmail;

use anyhow::Context;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("usage-worker", |settings, pool| {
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
            )?;
            Ok(())
        }))
    })
    .await
}
