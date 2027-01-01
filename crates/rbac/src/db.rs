use resellermail_core::{ApiKeyId, CustomerId, ResellerId, UserId};
use resellermail_database::PgPool;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::Tenant;

/// What a signed-in user may reach. Private inside: see [`crate::Identity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    reach: Reach,
    api_key: Option<ApiKeyId>,
    /// The database refuses every change.
    read_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Platform,
    /// A reseller, everything below it and all their customers.
    Reseller(ResellerId),
    Customer(CustomerId),
    /// The names of resellers and customers, and what this user opened.
    Names(UserId),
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
        Self {
            reach,
            api_key,
            read_only: false,
        }
    }

    pub(crate) const fn names(user: UserId) -> Self {
        Self {
            reach: Reach::Names(user),
            api_key: None,
            read_only: true,
        }
    }

    pub(crate) const fn opened(customer: CustomerId) -> Self {
        Self {
            reach: Reach::Customer(customer),
            api_key: None,
            read_only: true,
        }
    }

    /// Whether the names of all resellers and customers are visible. Only names:
    /// [`Self::filter`] stays empty for support staff.
    pub const fn sees_names(self) -> bool {
        matches!(self.reach, Reach::Platform | Reach::Names(_))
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
    pub(crate) fn setting(self) -> String {
        match self.reach {
            Reach::Platform => "platform".into(),
            Reach::Reseller(id) => format!("reseller:{id}"),
            Reach::Customer(id) => format!("customer:{id}"),
            Reach::Names(user) => format!("support:{user}"),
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
            tx: self
                .open(&scope.setting(), scope.api_key, scope.read_only)
                .await?,
            scope,
        })
    }

    /// Without tenant limits. Only for work that no user is signed in for:
    /// sign-in itself, links from emails, workers and server commands.
    pub async fn begin_system(&self) -> Result<SystemTx, sqlx::Error> {
        Ok(SystemTx(self.open("system", None, false).await?))
    }

    /// See [`resellermail_database::recovery_needed`]. Without a scope: it names servers
    /// only.
    pub async fn recovery_needed(&self) -> Result<Vec<String>, sqlx::Error> {
        resellermail_database::recovery_needed(&self.0).await
    }

    /// Puts right what was written while the clock was ahead, or it would stay in the way until
    /// that time comes: work would wait, and the last check of a server would stay the last one.
    /// To be called each minute, after a look at the clock. `true` if there is more to do.
    pub async fn put_times_right(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.begin_system().await?;
        let more = sqlx::query_scalar!(r#"SELECT infrastructure.put_times_right() AS "more!""#)
            .fetch_one(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(more)
    }

    /// The audit trail reads `app.api_key`, so no action with a key can forget
    /// to mention it.
    async fn open(
        &self,
        scope: &str,
        api_key: Option<ApiKeyId>,
        read_only: bool,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.0.begin().await?;
        // `true`: ends with the transaction, so a pooled connection never
        // carries one user's scope into the next request.
        sqlx::query!(
            "SELECT set_config('app.scope', $1, true), set_config('app.api_key', $2, true) AS key,
                    CASE WHEN $3 THEN set_config('transaction_read_only', 'on', true) END AS mode",
            scope,
            api_key.map(|id| id.to_string()).unwrap_or_default(),
            read_only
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
    /// above a customer. Check permission, scope and input before. One that cannot
    /// write stays so.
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
