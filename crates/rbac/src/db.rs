use resellermail_core::{ApiKeyId, CustomerId, ResellerId};
use resellermail_database::PgPool;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::Tenant;

/// What a signed-in user may reach. Private inside: see [`crate::Identity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    reach: Reach,
    api_key: Option<ApiKeyId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Platform,
    /// A reseller, everything below it and all their customers.
    Reseller(ResellerId),
    Customer(CustomerId),
}

/// The scope as query parameters. Bind all three in
/// `($all OR ... reseller ... OR ... customer ...)`.
#[derive(Clone, Copy, Debug)]
pub struct ScopeFilter {
    pub all: bool,
    pub reseller: Option<uuid::Uuid>,
    pub customer: Option<uuid::Uuid>,
}

impl Scope {
    pub(crate) const fn of(tenant: Tenant, api_key: Option<ApiKeyId>) -> Self {
        let reach = match tenant {
            Tenant::Platform => Reach::Platform,
            Tenant::Master(id) | Tenant::Reseller(id) => Reach::Reseller(id),
            Tenant::Customer(id) => Reach::Customer(id),
        };
        Self { reach, api_key }
    }

    pub fn filter(self) -> ScopeFilter {
        ScopeFilter {
            all: self.reach == Reach::Platform,
            reseller: match self.reach {
                Reach::Reseller(id) => Some(id.as_uuid()),
                _ => None,
            },
            customer: match self.reach {
                Reach::Customer(id) => Some(id.as_uuid()),
                _ => None,
            },
        }
    }

    /// Value of `app.scope`, which the row-level security policies read.
    fn setting(self) -> String {
        match self.reach {
            Reach::Platform => "platform".into(),
            Reach::Reseller(id) => format!("reseller:{id}"),
            Reach::Customer(id) => format!("customer:{id}"),
        }
    }
}

/// The platform database. The pool is private, so every query runs in a
/// transaction that has a scope.
#[derive(Clone)]
pub struct Db(PgPool);

impl Db {
    pub const fn new(pool: PgPool) -> Self {
        Self(pool)
    }

    pub async fn begin(&self, scope: Scope) -> Result<ScopedTx, sqlx::Error> {
        Ok(ScopedTx {
            tx: self.open(&scope.setting(), scope.api_key).await?,
            scope,
        })
    }

    /// Without tenant limits. Only for work that no user is signed in for:
    /// sign-in itself, links from emails, workers and server commands.
    pub async fn begin_system(&self) -> Result<SystemTx, sqlx::Error> {
        Ok(SystemTx(self.open("system", None).await?))
    }

    /// See [`resellermail_database::recovery_needed`]. Without a scope: it names servers
    /// only.
    pub async fn recovery_needed(&self) -> Result<Vec<String>, sqlx::Error> {
        resellermail_database::recovery_needed(&self.0).await
    }

    /// The audit trail reads `app.api_key`, so no action with a key can forget
    /// to mention it.
    async fn open(
        &self,
        scope: &str,
        api_key: Option<ApiKeyId>,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.0.begin().await?;
        // `true`: ends with the transaction, so a pooled connection never
        // carries one user's scope into the next request.
        sqlx::query!(
            "SELECT set_config('app.scope', $1, true), set_config('app.api_key', $2, true) AS key",
            scope,
            api_key.map(|id| id.to_string()).unwrap_or_default()
        )
        .fetch_one(&mut *tx)
        .await?;
        Ok(tx)
    }
}

pub struct ScopedTx {
    tx: Transaction<'static, Postgres>,
    scope: Scope,
}

impl ScopedTx {
    pub const fn scope(&self) -> Scope {
        self.scope
    }
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.tx.commit().await
    }
    /// The same transaction without tenant limits, for the part of an action
    /// that reaches above the user: buying charges the wallets of all resellers
    /// above a customer. Check permission, scope and input before.
    pub async fn into_system(mut self) -> Result<SystemTx, sqlx::Error> {
        sqlx::query!("SELECT set_config('app.scope', 'system', true)")
            .fetch_one(&mut *self.tx)
            .await?;
        Ok(SystemTx(self.tx))
    }
}

pub struct SystemTx(Transaction<'static, Postgres>);

impl SystemTx {
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.0
    }
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.0.commit().await
    }
}
