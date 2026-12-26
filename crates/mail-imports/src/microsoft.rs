use resellermail_audit::{Action, Event};
use resellermail_core::{Client, CustomerId, UserId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_mail_source::{
    microsoft::{commands, consent_url},
    presets::{self, Method},
};
use resellermail_notifications::Envelope;
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant as Owner};
use secrecy::ExposeSecret;
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{ImportError, Imports, manage::invalid, view};

/// A company whose administrator accepted the app of the platform at Microsoft.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MicrosoftTenant)]
pub struct Tenant {
    pub id: Uuid,
    pub customer: Uuid,
    /// Its number at Microsoft.
    pub tenant: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub consented_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MicrosoftConsentLink)]
pub struct ConsentLink {
    /// An administrator of the company signs in there. Works once.
    pub url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// What Microsoft sends the browser back with. Anybody can write it.
#[derive(Clone, Debug, Default)]
pub struct Came {
    pub state: String,
    pub tenant: Option<String>,
    pub admin_consent: Option<String>,
    pub error: Option<String>,
}

/// Where the browser goes, and with what news.
#[derive(Clone, Debug)]
pub struct Consent {
    pub portal: String,
    /// `connected`, `refused` or `expired`.
    pub result: &'static str,
}

const NO_APP: ImportError =
    ImportError::Off("Imports from Microsoft 365 are not set up on this platform.");

impl Imports {
    fn app(&self) -> Result<(&str, &str), ImportError> {
        let app = self.setup()?.microsoft.as_ref().ok_or(NO_APP)?;
        Ok((&app.0, &app.1))
    }

    /// Registered at Microsoft for the app of the platform.
    fn return_address(&self) -> String {
        format!(
            "{}/api/v1/microsoft/consented",
            self.auth.portals().customer().trim_end_matches('/')
        )
    }

    /// The company for a new import. `None` for other providers.
    pub(crate) async fn company(
        &self,
        tx: &mut ScopedTx,
        preset: &presets::Preset,
        customer: Uuid,
        chosen: Option<Uuid>,
    ) -> Result<Option<Uuid>, ImportError> {
        if preset.sign_in != Method::Microsoft {
            return match chosen {
                Some(_) => Err(invalid("microsoft_tenant", "Only for Microsoft 365.")),
                None => Ok(None),
            };
        }
        self.app()?;
        let known = sqlx::query_scalar!(
            "SELECT tenant FROM imports.microsoft_tenants
             WHERE customer_id = $1 AND ($2::uuid IS NULL OR id = $2) LIMIT 2",
            customer,
            chosen
        )
        .fetch_all(tx.conn())
        .await?;
        match known[..] {
            [company] => Ok(Some(company)),
            [] if chosen.is_none() => Err(ImportError::Conflict(
                "Accept the app at Microsoft first. An administrator of your company there has to \
                 do it.",
            )),
            _ => Err(invalid(
                "microsoft_tenant",
                "Choose which company at Microsoft the mailboxes belong to.",
            )),
        }
    }

    pub async fn tenants(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
    ) -> Result<Vec<Tenant>, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let scope = tx.scope().filter();
        let found = sqlx::query_as!(
            Tenant,
            "SELECT t.id, t.customer_id AS customer, t.tenant, t.consented_at
             FROM imports.microsoft_tenants t JOIN customer.customers c ON c.id = t.customer_id
             WHERE ($1 OR c.id = $3 OR c.reseller_id IN (
                     SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $2))
               AND ($4::uuid IS NULL OR c.id = $4)
             ORDER BY t.id DESC LIMIT 200",
            scope.all,
            scope.reseller,
            scope.customer,
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(found)
    }

    /// A link to Microsoft, where an administrator of the customer accepts the app.
    pub async fn ask_consent(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
    ) -> Result<ConsentLink, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (client_id, login_url) = self.app()?;
        let customer = match (actor.tenant, customer) {
            (_, Some(customer)) => customer,
            (Owner::Customer(own), None) => own.as_uuid(),
            (_, None) => return Err(invalid("customer", "Choose a customer.")),
        };
        let scope = tx.scope().filter();
        let active = sqlx::query_scalar!(
            r#"SELECT identity.tenant_active(NULL, id) AS "active!" FROM customer.customers
               WHERE id = $4 AND ($1 OR id = $3 OR reseller_id IN (
                   SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $2))"#,
            scope.all,
            scope.reseller,
            scope.customer,
            customer
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(invalid("customer", "Choose a customer."))?;
        if !active {
            return Err(ImportError::Conflict(
                "This customer is suspended or closed.",
            ));
        }
        let state = OpaqueToken::generate()?;
        let expires_at = sqlx::query_scalar!(
            "INSERT INTO imports.microsoft_consents (state_hash, customer_id, created_by)
             VALUES ($1, $2, $3) RETURNING expires_at",
            &state.hash[..],
            customer,
            actor.user_id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        let url = consent_url(
            login_url,
            client_id,
            &self.return_address(),
            state.token.expose_secret(),
        )
        .map_err(|_| ImportError::Data("address of Microsoft"))?;
        tx.commit().await?;
        Ok(ConsentLink { url, expires_at })
    }

    /// The browser comes back from Microsoft, without a sign-in here. Only `state` says who
    /// it is; it was never shown to anybody else, works once and not for long.
    ///
    /// The number of the company could be made up. That gives nothing away: an import reads
    /// only addresses in domains that the customer has proven here, see `own_domains`.
    pub async fn consented(&self, came: &Came, client: &Client) -> Result<Consent, ImportError> {
        let portals = self.auth.portals();
        let mut tx = self.auth.db().begin_system().await?;
        let asked = sqlx::query!(
            r#"DELETE FROM imports.microsoft_consents WHERE state_hash = $1
               RETURNING customer_id, created_by, expires_at > now() AS "in_time!""#,
            &sha256(came.state.as_bytes())[..]
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(asked) = asked else {
            return Ok(Consent {
                portal: portals.customer(),
                result: "expired",
            });
        };
        let user = UserId::from_uuid(asked.created_by);
        let portal = Envelope::of(tx.conn(), portals, user).await?.portal;
        let accepted = came.error.is_none()
            && came
                .admin_consent
                .as_deref()
                .is_some_and(|text| text.eq_ignore_ascii_case("true"));
        let tenant = came
            .tenant
            .as_deref()
            .and_then(|text| Uuid::parse_str(text).ok());
        let result = match tenant.filter(|_| accepted) {
            _ if !asked.in_time => "expired",
            None => "refused",
            Some(tenant) => {
                sqlx::query!(
                    "INSERT INTO imports.microsoft_tenants (customer_id, tenant, consented_by)
                     VALUES ($1, $2, $3) ON CONFLICT (customer_id, tenant)
                     DO UPDATE SET consented_at = now(), consented_by = excluded.consented_by",
                    asked.customer_id,
                    tenant,
                    asked.created_by
                )
                .execute(tx.conn())
                .await?;
                let event = Event {
                    action: Action::MicrosoftConsentGiven,
                    actor: Some(user),
                    resource: ("customer", asked.customer_id),
                    tenant: Owner::Customer(CustomerId::from_uuid(asked.customer_id)),
                    client: Some(client),
                    detail: json!({"tenant": tenant}),
                };
                resellermail_audit::record(tx.conn(), event).await?;
                "connected"
            }
        };
        tx.commit().await?;
        Ok(Consent { portal, result })
    }

    /// Forgets a company here. The app stays accepted at Microsoft until somebody removes it
    /// there.
    pub async fn forget_tenant(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<(), ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let found = tenant(&mut tx, id).await?;
        let used = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM imports.jobs WHERE customer_id = $1
                   AND microsoft_tenant = $2 AND ended_at IS NULL) AS "used!""#,
            found.customer,
            found.tenant
        )
        .fetch_one(tx.conn())
        .await?;
        if used {
            return Err(ImportError::Conflict(
                "An import still needs this. Stop it first.",
            ));
        }
        // Those that ended.
        sqlx::query!(
            "UPDATE imports.jobs SET microsoft_tenant = NULL
             WHERE customer_id = $1 AND microsoft_tenant = $2",
            found.customer,
            found.tenant
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!("DELETE FROM imports.microsoft_tenants WHERE id = $1", id)
            .execute(tx.conn())
            .await?;
        let event = Event {
            action: Action::MicrosoftConsentRemoved,
            actor: Some(actor.user_id),
            resource: ("customer", found.customer),
            tenant: Owner::Customer(CustomerId::from_uuid(found.customer)),
            client: Some(client),
            detail: json!({"tenant": found.tenant}),
        };
        resellermail_audit::record(tx.conn(), event).await?;
        tx.commit().await?;
        Ok(())
    }

    /// What the administrator has to run in Exchange Online PowerShell, for the mailboxes of
    /// this import, or with an example.
    pub async fn commands(
        &self,
        actor: &Identity,
        id: Uuid,
        import: Option<Uuid>,
    ) -> Result<String, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let (client_id, _) = self.app()?;
        let found = tenant(&mut tx, id).await?;
        let mut users = Vec::new();
        if let Some(import) = import {
            let import = view::find(&mut tx, import).await?;
            if import.microsoft_tenant != Some(id) {
                return Err(ImportError::NotFound);
            }
            let mailboxes = view::mailboxes(&mut tx, import.id, None).await?;
            users.extend(mailboxes.into_iter().map(|one| one.source_user));
        }
        if users.is_empty() {
            users.push("name@example.com".to_owned());
        }
        tx.commit().await?;
        Ok(commands(client_id, found.tenant, &users))
    }
}

async fn tenant(tx: &mut ScopedTx, id: Uuid) -> Result<Tenant, ImportError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Tenant,
        "SELECT t.id, t.customer_id AS customer, t.tenant, t.consented_at
         FROM imports.microsoft_tenants t JOIN customer.customers c ON c.id = t.customer_id
         WHERE t.id = $4 AND ($1 OR c.id = $3 OR c.reseller_id IN (
             SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $2))",
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ImportError::NotFound)
}
