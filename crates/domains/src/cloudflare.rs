use std::time::Duration;

use resellermail_audit::Action;
use resellermail_core::{Client, DomainId};
use resellermail_dns::{CloudflareError, ExpectedRecord, Known, Plan, RecordPurpose, RecordState};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::refuse_while_moving;
use secrecy::SecretString;
use serde_json::json;

use crate::{
    DomainDetail, DomainError, DomainStatus, Domains, Entry,
    manage::{find, wake},
    parse_purpose,
};

/// Below the time limit of a request, so that a failure is still recorded.
const TIMEOUT: Duration = Duration::from_secs(20);

/// What has to be published now: the proof first, later the records for mail.
fn wanted(domain: &DomainDetail) -> Result<Vec<ExpectedRecord>, DomainError> {
    let proof = match domain.domain.status {
        DomainStatus::Pending => true,
        DomainStatus::Active | DomainStatus::Suspended => false,
        DomainStatus::Verified => {
            return Err(DomainError::Conflict(
                "The mail server is being set up. Try again in a minute.",
            ));
        }
        DomainStatus::Deleting => {
            return Err(DomainError::Conflict("This domain is being deleted."));
        }
    };
    let records: Vec<_> = domain
        .records
        .iter()
        .filter(|record| (record.purpose == RecordPurpose::Ownership) == proof)
        .map(|record| ExpectedRecord {
            purpose: record.purpose,
            name: record.name.clone(),
            value: record.value.clone(),
        })
        .collect();
    // Suspended before it was set up.
    if records.is_empty() {
        return Err(DomainError::Conflict(
            "This domain has no records to publish yet.",
        ));
    }
    Ok(records)
}

/// Names whose record was right at the last check.
fn confirmed_names(domain: &DomainDetail) -> Vec<String> {
    let records = domain.records.iter();
    records
        .filter(|record| record.state == Some(RecordState::Verified))
        .map(|record| record.name.clone())
        .collect()
}

/// What we asked for before, as far as it may still be published. `find` has
/// checked that the caller sees the domain.
async fn former_values(
    tx: &mut ScopedTx,
    id: DomainId,
) -> Result<Vec<ExpectedRecord>, DomainError> {
    sqlx::query!(
        r#"SELECT purpose, name, former_value AS "value!" FROM mail.domain_dns_records
           WHERE domain_id = $1 AND former_value IS NOT NULL"#,
        id.as_uuid()
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(|row| {
        Ok(ExpectedRecord {
            purpose: parse_purpose(&row.purpose)?,
            name: row.name,
            value: row.value,
        })
    })
    .collect()
}

async fn within<T>(
    call: impl Future<Output = Result<T, CloudflareError>>,
) -> Result<T, CloudflareError> {
    tokio::time::timeout(TIMEOUT, call)
        .await
        .unwrap_or_else(|_| Err(CloudflareError::Unavailable("no answer in time")))
}

/// For the audit trail. Never the message, which may quote the server.
pub(crate) const fn kind(error: &CloudflareError) -> &'static str {
    match error {
        CloudflareError::Unauthorized => "unauthorized",
        CloudflareError::Forbidden => "forbidden",
        CloudflareError::ZoneNotFound => "zone_not_found",
        CloudflareError::Changed => "changed",
        CloudflareError::RateLimited { .. } => "rate_limited",
        CloudflareError::Unavailable(_) => "unavailable",
        CloudflareError::Protocol(_) => "protocol",
        CloudflareError::Refused(_) => "refused",
        CloudflareError::Invalid(_) => "invalid",
    }
}

impl Domains {
    /// What publishing the records at Cloudflare would change. `token` is the
    /// customer's; it is used for this call and forgotten.
    pub async fn cloudflare_preview(
        &self,
        actor: &Identity,
        id: DomainId,
        token: &SecretString,
    ) -> Result<Plan, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let domain = find(&mut tx, id).await?;
        let former = former_values(&mut tx, id).await?;
        tx.commit().await?;
        let records = wanted(&domain)?;
        let known = Known {
            confirmed: &confirmed_names(&domain),
            former: &former,
        };
        let call = self
            .cloudflare
            .preview(token, &domain.domain.name, &records, known);
        Ok(within(call).await?)
    }

    /// Publishes the records. `fingerprint` is that of the preview: if DNS has
    /// changed since, nothing happens. Existing records in the way are replaced
    /// only for the purposes in `replace`.
    pub async fn cloudflare_apply(
        &self,
        actor: &Identity,
        id: DomainId,
        token: &SecretString,
        fingerprint: &str,
        replace: &[RecordPurpose],
        client: &Client,
    ) -> Result<Plan, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let domain = find(&mut tx, id).await?;
        refuse_while_moving(tx.conn(), id.as_uuid()).await?;
        let former = former_values(&mut tx, id).await?;
        let records = wanted(&domain)?;
        let known = Known {
            confirmed: &confirmed_names(&domain),
            former: &former,
        };
        let entry = Entry {
            actor,
            domain: id,
            customer: domain.domain.customer,
            client,
        };
        let name = &domain.domain.name;
        let detail = json!({"name": name, "replace": replace});
        entry
            .record(&mut tx, Action::DomainCloudflareRequested, detail)
            .await?;
        tx.commit().await?;

        let call = self
            .cloudflare
            .apply(token, name, &records, known, fingerprint, replace);
        let result = within(call).await;
        // Whatever happened, the caller gets the answer of Cloudflare.
        if let Err(error) = self.after_apply(&entry, name, &result).await {
            tracing::error!(%error, "cannot record the result of a Cloudflare request");
        }
        Ok(result?)
    }

    async fn after_apply(
        &self,
        entry: &Entry<'_>,
        name: &str,
        result: &Result<Plan, CloudflareError>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin(entry.actor.scope()).await?;
        match result {
            Ok(_) => wake(&mut tx, entry.domain).await?,
            Err(error) => {
                let detail = json!({"name": name, "error": kind(error)});
                entry
                    .record(&mut tx, Action::DomainCloudflareFailed, detail)
                    .await?;
            }
        }
        tx.commit().await
    }
}
