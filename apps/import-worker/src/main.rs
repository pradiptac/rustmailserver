//! Import worker: brings old mail along from other providers. The only process that connects
//! to servers which customers named, and it reaches nothing else of ours than the database and
//! the mail servers. Its keys there can add mail and search it, but not open, change or
//! delete it.

use std::sync::Arc;

use anyhow::Context;
use resellermail_crypto::Sealer;
use resellermail_import_worker::{Waits, know_own_addresses, own_addresses, work};
use resellermail_mail_engine::{ImportNode, StalwartImporters};
use resellermail_mail_imports::{Pace, Worker};
use resellermail_mail_source::{Internet, microsoft::Tokens};
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, Settings};
use rustls::pki_types::{CertificateDer, pem::PemObject};

const SECRETS: [&str; 4] = [
    "import_nodes",
    "imports.encryption_keys",
    "imports.microsoft_client_secret",
    "emails.encryption_keys",
];

fn nodes(settings: &Settings) -> anyhow::Result<Vec<ImportNode>> {
    let mut nodes = Vec::new();
    for (name, node) in settings.import_nodes()? {
        nodes.push(ImportNode {
            name: name.clone(),
            base_url: node.base_url.clone(),
            api_key: node.api_key.clone(),
            ca_certificate: resellermail_runtime::ca(node.ca_certificate_path.as_deref())?,
        });
    }
    Ok(nodes)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut running = None;
    let ended = resellermail_runtime::run_worker("import-worker", &SECRETS, |settings, pool| {
        let imports = settings.imports.as_ref();
        let imports = imports.context("RM__IMPORTS__ENCRYPTION_KEYS is missing")?;
        let authorities = match resellermail_runtime::ca(imports.extra_ca_path.as_deref())? {
            Some(pem) => CertificateDer::pem_slice_iter(&pem)
                .collect::<Result<_, _>>()
                .context("imports.extra_ca_path is not in PEM format")?,
            None => Vec::new(),
        };
        let internet = Arc::new(Internet::new(resellermail_mail_source::Settings {
            allowed_networks: imports.allowed_networks()?,
            authorities,
            ..Default::default()
        })?);
        let tokens = match imports.microsoft() {
            Some((id, secret)) => Some(Arc::new(Tokens::new(
                &imports.microsoft_login_url,
                id.to_owned(),
                secret.clone(),
            )?)),
            None => None,
        };
        let nodes = nodes(settings)?;
        let db = Db::new(pool);
        let portals = settings.portals()?;
        let parts = resellermail_mail_imports::Parts {
            nodes: nodes.iter().map(|node| node.name.clone()).collect(),
            importers: Arc::new(StalwartImporters::new(nodes)?),
            sources: internet.clone(),
            tokens,
            passwords: Sealer::new(&imports.encryption_keys)?,
            emails: Sealer::new(&settings.emails()?.encryption_keys)?,
            portals: portals.clone(),
        };
        let worker = Worker::new(db.clone(), parts, Pace::default());
        running = Some(worker.clone());
        Ok(Parts::jobs(async move {
            // Before the first connection.
            internet.set_own_addresses(own_addresses(&db, &portals).await?);
            tokio::select! {
                result = work(worker, Waits::default()) => result,
                () = know_own_addresses(db, portals, internet) => Ok(()),
            }
        }))
    })
    .await;
    // The next one can begin at once. Mailboxes that were under way keep their leases.
    if let Some(worker) = running
        && let Err(error) = worker.leave().await
    {
        tracing::warn!(%error, "the next import worker has to wait for a few minutes");
    }
    ended
}
