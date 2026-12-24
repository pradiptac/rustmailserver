//! What support staff reach: names, and one customer at a time after giving a reason.

use resellermail_core::CustomerId;
use uuid::Uuid;

use crate::{Access, Db, ForSupport, Identity, Permission, RbacError, Role, Tenant};

impl Identity {
    /// Whether every request has to be meant for support staff.
    pub fn is_support(&self) -> bool {
        self.role == Role::SupportAgent
    }

    /// For their own account and for what concerns no tenant. The permissions stay
    /// those without a customer.
    #[must_use]
    pub fn on_platform(mut self) -> Self {
        self.access = Access::Full;
        self
    }

    /// The same person inside the customer that they opened. `None` unless this very
    /// session opened it and it has not ended. Asks the database, so that an end
    /// counts for the next request.
    pub async fn opened(mut self, db: &Db, grant: Uuid) -> Result<Option<Self>, RbacError> {
        let Some(session) = self.session() else {
            return Ok(None);
        };
        if !self.has(Permission::SupportAccess) {
            return Ok(None);
        }
        let mut tx = db.begin_system().await?;
        let found = sqlx::query!(
            r#"SELECT c.id, c.name, c.reseller_id IS NULL AS "direct!",
                      ARRAY(SELECT p.permission FROM identity.role_permissions p
                            WHERE p.role = $4) AS "permissions!"
               FROM identity.support_grants g
               JOIN customer.customers c ON c.id = g.customer_id AND c.status <> 'closed'
               JOIN identity.user_sessions s ON s.id = g.session_id AND s.revoked_at IS NULL
               WHERE g.id = $1 AND g.user_id = $2 AND g.session_id = $3
                 AND g.ended_at IS NULL AND g.expires_at > now()"#,
            grant,
            self.user_id.as_uuid(),
            session.as_uuid(),
            self.role.as_str()
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(found) = found else { return Ok(None) };
        self.access = Access::Opened;
        self.tenant = Tenant::Customer(CustomerId::from_uuid(found.id));
        self.tenant_name = Some(found.name);
        self.direct = Some(found.direct);
        self.permissions = found
            .permissions
            .iter()
            .filter_map(|text| Permission::parse(text))
            .filter(|permission| permission.for_support() == ForSupport::Opened)
            .collect();
        Ok(Some(self))
    }
}
