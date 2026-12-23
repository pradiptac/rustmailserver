//! Usage worker: writes the hosts and brands of the webmail. It has
//! neither a key of the mail server nor one that reads emails to users.

mod webmail;

use anyhow::Context;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("usage-worker", |settings, _pool| {
        let settings = settings
            .webmail
            .clone()
            .context("the webmail section is missing")?;
        let main = webmail::Site::platform(&settings.origin)?;
        Ok(async move {
            webmail::keep_written(&settings, || {
                let main = main.clone();
                async move { Ok(vec![main]) }
            })
            .await
        })
    })
    .await
}
