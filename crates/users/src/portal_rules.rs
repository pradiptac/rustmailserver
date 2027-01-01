//! What a company asks of its people when they sign in to a portal: two-step sign-in from a
//! day on, and certain networks. [`Identity`] applies it at every request, and only to the
//! company's own people: nobody above it can be shut out by it.

use resellermail_audit::{Action, Event};
use resellermail_auth::{AccountEmails, AuthError, valid_networks};
use resellermail_core::{Client, CustomerId, ResellerId, UserId};
use resellermail_notifications::{Envelope, Job, enqueue};
use resellermail_rbac::{Identity, Permission, Role, ScopedTx, Tenant, TenantKind, whom_to_ask};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, types::ipnetwork::IpNetwork};
use time::{Duration, OffsetDateTime, Time, UtcOffset};
use uuid::Uuid;

use crate::{UserError, Users};

/// So far ahead the day can be at most. Longer, and nobody remembers the reminder.
const MOST_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TwoStep {
    /// Each person decides. Some roles need it anyway.
    Optional,
    /// Everybody needs it from this time on, at most 30 days ahead. A time in the past means now.
    RequiredFrom(#[serde(with = "time::serde::rfc3339")] OffsetDateTime),
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct PortalRules {
    pub two_step: TwoStep,
    /// People and API keys of the company work only from these. Empty: from everywhere.
    pub networks: Vec<String>,
    /// How many people of the company can sign in.
    pub people: i64,
    /// So many of them have not set up two-step sign-in.
    pub without_two_step: i64,
    /// Where you are now.
    pub your_address: String,
    /// Whether your address is in one of the networks, or there are none.
    pub covers_you: bool,
}

pub struct NewPortalRules {
    pub two_step: TwoStep,
    pub networks: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub enum RulesOf {
    Customer(Uuid),
    Reseller(Uuid),
}

impl RulesOf {
    async fn find(self, tx: &mut ScopedTx) -> Result<Tenant, UserError> {
        Ok(match self {
            Self::Customer(id) => Tenant::Customer(resolve_customer(tx, id).await?),
            Self::Reseller(id) => resolve_reseller(tx, id).await?,
        })
    }
}

fn covers(networks: &[IpNetwork], client: &Client) -> bool {
    networks.is_empty() || networks.iter().any(|network| network.contains(client.ip))
}

/// `4 January 2027`, with the time if the day does not begin then.
fn moment(time: OffsetDateTime) -> String {
    let time = time.to_offset(UtcOffset::from_hms(5, 30, 0).unwrap_or(UtcOffset::UTC));
    let day = format!("{} {} {}", time.day(), time.month(), time.year());
    if time.time() == Time::MIDNIGHT {
        return day;
    }
    format!("{day}, {:02}:{:02} Indian time", time.hour(), time.minute())
}

/// Two-step sign-in from when, and the networks.
type Stored = (Option<OffsetDateTime>, Vec<IpNetwork>);

async fn stored(conn: &mut PgConnection, tenant: Tenant) -> Result<Stored, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT two_step_from, networks AS "networks!: Vec<IpNetwork>"
           FROM identity.portal_rules($1, $2)"#,
        tenant.reseller_id(),
        tenant.customer_id()
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map_or((None, Vec::new()), |row| (row.two_step_from, row.networks)))
}

async fn shown(
    conn: &mut PgConnection,
    tenant: Tenant,
    client: &Client,
) -> Result<PortalRules, UserError> {
    let (from, networks) = stored(conn, tenant).await?;
    let count = sqlx::query!(
        r#"SELECT count(*) AS "people!",
                  count(*) FILTER (WHERE NOT EXISTS (
                      SELECT 1 FROM identity.mfa_settings m
                      WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL)) AS "without!"
           FROM identity.users u
           WHERE u.status = 'active' AND (u.reseller_id = $1 OR u.customer_id = $2)"#,
        tenant.reseller_id(),
        tenant.customer_id()
    )
    .fetch_one(conn)
    .await?;
    Ok(PortalRules {
        two_step: from.map_or(TwoStep::Optional, TwoStep::RequiredFrom),
        covers_you: covers(&networks, client),
        networks: networks.iter().map(ToString::to_string).collect(),
        people: count.people,
        without_two_step: count.without,
        your_address: client.ip.to_string(),
    })
}

/// Replaces the rules. The row exists and is locked.
async fn store(
    conn: &mut PgConnection,
    tenant: Tenant,
    from: Option<OffsetDateTime>,
    networks: &[IpNetwork],
) -> Result<(), sqlx::Error> {
    // A time that has passed stays the one from which it counts, and a new time gets
    // reminders of its own.
    if let Some(customer) = tenant.customer_id() {
        sqlx::query!(
            "UPDATE customer.sign_in_rules r SET portal_two_step_from = new.starts,
                 portal_networks = $3, updated_at = now(),
                 portal_reminded = CASE WHEN r.portal_two_step_from = new.starts
                                        THEN r.portal_reminded END
             FROM (SELECT CASE WHEN $2 > now() THEN $2
                               WHEN $2 IS NOT NULL THEN least(portal_two_step_from, now()) END AS starts
                   FROM customer.sign_in_rules WHERE customer_id = $1) new
             WHERE r.customer_id = $1",
            customer,
            from,
            networks as _
        )
        .execute(conn)
        .await?;
    } else {
        sqlx::query!(
            "UPDATE reseller.sign_in_rules r SET portal_two_step_from = new.starts,
                 portal_networks = $3, updated_at = now(),
                 portal_reminded = CASE WHEN r.portal_two_step_from = new.starts
                                        THEN r.portal_reminded END
             FROM (SELECT CASE WHEN $2 > now() THEN $2
                               WHEN $2 IS NOT NULL THEN least(portal_two_step_from, now()) END AS starts
                   FROM reseller.sign_in_rules WHERE reseller_id = $1) new
             WHERE r.reseller_id = $1",
            tenant.reseller_id(),
            from,
            networks as _
        )
        .execute(conn)
        .await?;
    }
    Ok(())
}

/// Makes the row if there is none, and locks it: two changes wait for each other.
async fn lock(conn: &mut PgConnection, tenant: Tenant) -> Result<(), sqlx::Error> {
    if let Some(customer) = tenant.customer_id() {
        sqlx::query!(
            "INSERT INTO customer.sign_in_rules (customer_id) VALUES ($1) ON CONFLICT DO NOTHING",
            customer
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "SELECT 1 AS one FROM customer.sign_in_rules WHERE customer_id = $1 FOR UPDATE",
            customer
        )
        .fetch_one(conn)
        .await?;
    } else {
        sqlx::query!(
            "INSERT INTO reseller.sign_in_rules (reseller_id) VALUES ($1) ON CONFLICT DO NOTHING",
            tenant.reseller_id()
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "SELECT 1 AS one FROM reseller.sign_in_rules WHERE reseller_id = $1 FOR UPDATE",
            tenant.reseller_id()
        )
        .fetch_one(conn)
        .await?;
    }
    Ok(())
}

fn valid(new: &NewPortalRules) -> Result<Stored, UserError> {
    let networks = valid_networks(&new.networks)?;
    if networks.iter().any(|network| network.prefix() == 0) {
        return Err(UserError::Invalid {
            field: "networks",
            message: "This network is the whole internet. Leave the list empty instead.",
        });
    }
    let from = match new.two_step {
        TwoStep::Optional => None,
        TwoStep::RequiredFrom(from) => Some(from),
    };
    if from > Some(OffsetDateTime::now_utc() + Duration::days(MOST_DAYS)) {
        return Err(UserError::Invalid {
            field: "two_step",
            message: "Choose a day in the next 30 days.",
        });
    }
    Ok((from, networks))
}

struct Person {
    id: Uuid,
    email: String,
    company: String,
}

/// Who can sign in for a tenant: the administrators, or all without two-step sign-in.
async fn people(
    conn: &mut PgConnection,
    tenant: Tenant,
    administrators: bool,
) -> Result<Vec<Person>, sqlx::Error> {
    sqlx::query_as!(
        Person,
        r#"SELECT u.id, u.email,
                  coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = u.reseller_id),
                           (SELECT c.name FROM customer.customers c WHERE c.id = u.customer_id))
                      AS "company!"
           FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
           WHERE u.status = 'active' AND (u.reseller_id = $1 OR u.customer_id = $2)
             AND identity.tenant_active(u.reseller_id, u.customer_id)
             AND CASE WHEN $3 THEN ur.role IN ('CUSTOMER_ADMIN', 'RESELLER_ADMIN', 'MASTER_RESELLER')
                      ELSE NOT EXISTS (SELECT 1 FROM identity.mfa_settings m
                                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) END
           ORDER BY u.id"#,
        tenant.reseller_id(),
        tenant.customer_id(),
        administrators
    )
    .fetch_all(conn)
    .await
}

/// One email for each of them, with a link to `page` at the end.
async fn write_to(
    conn: &mut PgConnection,
    emails: &AccountEmails,
    people: Vec<Person>,
    subject: &str,
    text: impl Fn(&str) -> String,
    page: &str,
) -> Result<(), UserError> {
    for person in people {
        let user = UserId::from_uuid(person.id);
        let envelope = Envelope::of(conn, emails.portals(), user).await?;
        let text = format!("{}\n{}{page}\n", text(&person.company), envelope.portal);
        let job = Job::Message(envelope.message(&person.email, subject, text));
        let queued = enqueue(conn, emails.sealer(), Some(user), &job).await;
        queued.map_err(AuthError::from)?;
    }
    Ok(())
}

fn changed_text(who: &str, company: &str, (from, networks): &Stored, ask: &str) -> String {
    let two_step = from.map_or_else(
        || "not required".to_owned(),
        |from| {
            if from <= OffsetDateTime::now_utc() {
                return "required for everybody".to_owned();
            }
            format!("required for everybody from {}", moment(from))
        },
    );
    let networks: Vec<_> = networks.iter().map(ToString::to_string).collect();
    let (networks, change) = if networks.is_empty() {
        (
            "from everywhere".to_owned(),
            "You can change it yourself in your portal:".to_owned(),
        )
    } else {
        (
            format!("only from {}", networks.join(", ")),
            format!(
                "If the portal does not open where you are now, only somebody else can change it: \
                 ask {ask}. In one of these networks you can change it yourself in your portal:"
            ),
        )
    };
    format!(
        "{who} changed how the people of {company} sign in to this portal.\n\n\
         Two-step sign-in: {two_step}\nSigning in: {networks}\n\n\
         If you did not expect this, ask them. {change}"
    )
}

impl Users {
    pub async fn portal_rules(
        &self,
        actor: &Identity,
        of: RulesOf,
        client: &Client,
    ) -> Result<PortalRules, UserError> {
        let mut tx = self.begin(actor, Permission::UsersRead).await?;
        let tenant = of.find(&mut tx).await?;
        let rules = shown(tx.conn(), tenant, client).await?;
        tx.commit().await?;
        Ok(rules)
    }

    /// Only for administrators of that company and people above it.
    pub async fn set_portal_rules(
        &self,
        actor: &Identity,
        of: RulesOf,
        new: &NewPortalRules,
        client: &Client,
    ) -> Result<PortalRules, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let tenant = of.find(&mut tx).await?;
        let administrator = match tenant.kind() {
            TenantKind::Customer => Role::CustomerAdmin,
            TenantKind::Reseller => Role::ResellerAdmin,
            TenantKind::Master => Role::MasterReseller,
            TenantKind::Platform => return Err(UserError::NotFound),
        };
        if !actor.outranks(administrator) {
            return Err(UserError::Forbidden(
                "Only an administrator can change this.",
            ));
        }
        let (from, networks) = valid(new)?;
        let own = actor.tenant == tenant;
        // Those above are not under the rule, and come from somewhere else.
        if own && !covers(&networks, client) {
            return Err(UserError::Invalid {
                field: "networks",
                message: "Add the network where you are now. Otherwise you shut yourself out.",
            });
        }
        lock(tx.conn(), tenant).await?;
        let before = stored(tx.conn(), tenant).await?;
        store(tx.conn(), tenant, from, &networks).await?;
        let after = stored(tx.conn(), tenant).await?;
        if after != before {
            let (kind, id) = match (tenant.customer_id(), tenant.reseller_id()) {
                (Some(id), _) => ("customer", id),
                (None, Some(id)) => ("reseller", id),
                (None, None) => return Err(UserError::NotFound),
            };
            let detail = |(from, networks): &Stored| {
                let two_step = from.map_or(TwoStep::Optional, TwoStep::RequiredFrom);
                let networks: Vec<_> = networks.iter().map(ToString::to_string).collect();
                json!({"two_step": two_step, "networks": networks})
            };
            let event = Event {
                action: Action::PortalRulesChanged,
                actor: Some(actor.user_id),
                resource: (kind, id),
                tenant,
                client: Some(client),
                detail: json!({"from": detail(&before), "to": detail(&after)}),
            };
            resellermail_audit::record(tx.conn(), event).await?;
            if !own {
                let who = match actor.tenant {
                    Tenant::Platform => "The operator of the platform",
                    _ => "Your provider",
                };
                let to = people(tx.conn(), tenant, true).await?;
                let subject = "The rules for signing in to your portal were changed";
                let ask = whom_to_ask(tx.conn(), tenant).await?;
                let text = |company: &str| changed_text(who, company, &after, &ask);
                write_to(tx.conn(), self.auth.emails(), to, subject, text, "").await?;
            }
        }
        let rules = shown(tx.conn(), tenant, client).await?;
        tx.commit().await?;
        Ok(rules)
    }
}

/// Reminds the people of one company who have no two-step sign-in yet, seven days and one day
/// before they need it. In one transaction with the mark, so that a worker that dies sends
/// nothing twice. `false`: nobody is due.
pub async fn remind_of_two_step(emails: &AccountEmails) -> Result<bool, UserError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query!(
        r#"UPDATE customer.sign_in_rules r SET portal_reminded =
               CASE WHEN portal_two_step_from <= now() + interval '1 day' THEN 1 ELSE 7 END
           WHERE customer_id = (
               SELECT customer_id FROM customer.sign_in_rules
               WHERE portal_two_step_from > now()
                 AND portal_two_step_from <= now() + CASE WHEN portal_reminded IS NULL
                     THEN interval '7 days' WHEN portal_reminded > 1 THEN interval '1 day' END
                 AND infrastructure.time_is_sure()
               LIMIT 1 FOR UPDATE SKIP LOCKED)
           RETURNING customer_id, portal_two_step_from AS "starts!""#
    )
    .fetch_optional(tx.conn())
    .await?
    .map(|row| {
        (
            Tenant::Customer(CustomerId::from_uuid(row.customer_id)),
            row.starts,
        )
    });
    let due = match customer {
        Some(due) => Some(due),
        None => sqlx::query!(
            r#"UPDATE reseller.sign_in_rules r SET portal_reminded =
                   CASE WHEN portal_two_step_from <= now() + interval '1 day' THEN 1 ELSE 7 END
               WHERE reseller_id = (
                   SELECT reseller_id FROM reseller.sign_in_rules
                   WHERE portal_two_step_from > now()
                     AND portal_two_step_from <= now() + CASE WHEN portal_reminded IS NULL
                         THEN interval '7 days' WHEN portal_reminded > 1 THEN interval '1 day' END
                     AND infrastructure.time_is_sure()
                   LIMIT 1 FOR UPDATE SKIP LOCKED)
               RETURNING reseller_id, portal_two_step_from AS "starts!""#
        )
        .fetch_optional(tx.conn())
        .await?
        // Master or not makes no difference for finding its people.
        .map(|row| {
            (
                Tenant::Reseller(ResellerId::from_uuid(row.reseller_id)),
                row.starts,
            )
        }),
    };
    let Some((tenant, starts)) = due else {
        return Ok(false);
    };
    let to = people(tx.conn(), tenant, false).await?;
    let starts = moment(starts);
    let subject = format!("Set up two-step sign-in before {starts}");
    let text = |company: &str| {
        format!(
            "{company} asks everybody to use two-step sign-in from {starts}. You have not set it \
             up yet.\n\nIt takes a few minutes, and you need an app for sign-in codes on your \
             phone. From that time on you can do nothing else in the portal until it is set \
             up.\n\nSet it up here:"
        )
    };
    write_to(tx.conn(), emails, to, &subject, text, "/account/security").await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::format_description::well_known::Rfc3339;

    #[test]
    fn a_day_that_begins_in_india_is_said_without_a_time() {
        let said = |time| moment(OffsetDateTime::parse(time, &Rfc3339).unwrap());
        assert_eq!(said("2027-01-03T18:30:00Z"), "4 January 2027");
        assert_eq!(
            said("2027-01-03T20:05:00Z"),
            "4 January 2027, 01:35 Indian time"
        );
    }
}
