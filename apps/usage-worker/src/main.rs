//! Usage worker: writes the hosts and brands of the webmail. It has neither a
//! key of the mail server nor one that reads emails to users.

mod webmail;

use anyhow::Context;
use resellermail_rbac::Db;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("usage-worker", |settings, pool| {
        let portals = settings.portals()?;
        let settings = settings
            .webmail
            .clone()
            .context("the webmail section is missing")?;
        let db = Db::new(pool);
        Ok(async move {
            webmail::keep_written(&settings, async || {
                let brands = resellermail_brands::live(&db).await?;
                Ok(webmail::sites(brands, &portals)?)
            })
            .await
        })
    })
    .await
}
