//! What a super administrator does: the address, its secret, and what was sent.

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, Page, PageRequest};
use resellermail_crypto::{CryptoError, OpaqueToken, Sealer};
use resellermail_mail_source::host_name;
use resellermail_rbac::{Db, Identity, Permission, RbacError, ScopedTx};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use url::Url;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{KINDS, TEST, context};

const LONGEST_URL: usize = 500;
/// So that a secret is known as one wherever it turns up.
const SECRET_PREFIX: &str = "whsec_";

#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LastProblem {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub problem: String,
    /// Of the HTTP answer, if there was one.
    pub status: Option<i32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Receiver {
    pub url: String,
    pub events: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Until then messages are signed with the former secret as well.
    #[serde(with = "time::serde::rfc3339::option")]
    pub former_secret_until: Option<OffsetDateTime>,
    pub waiting: i64,
    /// Nobody took them for three days. Of the last 30 days.
    pub given_up: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_delivered_at: Option<OffsetDateTime>,
    /// Absent if something was delivered since.
    pub last_problem: Option<LastProblem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SellingWebhook {
    pub receiver: Option<Receiver>,
    /// All kinds of messages that exist.
    pub events: Vec<String>,
}

#[derive(Debug)]
pub struct Changed {
    pub receiver: Receiver,
    /// Only for a new receiver.
    pub secret: Option<SecretString>,
}

#[derive(Debug)]
pub struct NewSecret {
    pub secret: SecretString,
    pub former_until: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DeliveryState)]
pub enum State {
    Waiting,
    Delivered,
    GivenUp,
}

impl State {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Delivered => "delivered",
            Self::GivenUp => "given_up",
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Resource {
    pub kind: String,
    pub id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Delivery {
    /// The receiver gets this ID as well. It stays when the message is sent again.
    pub id: Uuid,
    pub kind: String,
    /// When it happened.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub customer: Option<Uuid>,
    pub reseller: Option<Uuid>,
    pub resource: Resource,
    /// `waiting`, `delivered` or `given_up`.
    pub state: String,
    pub attempts: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_attempt_at: Option<OffsetDateTime>,
    /// Only while it waits.
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_attempt_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    /// Of the last HTTP answer. Its text is not kept.
    pub status: Option<i32>,
    /// `status`, `redirect`, `timeout`, `unreachable`, `certificate`, `unknown_name`,
    /// `private_address`, `own_address`, `secret`, `receiver_removed` or `restored`.
    pub problem: Option<String>,
}

struct Row {
    id: Uuid,
    kind: String,
    at: OffsetDateTime,
    customer_id: Option<Uuid>,
    reseller_id: Option<Uuid>,
    resource_kind: String,
    resource_id: Uuid,
    state: String,
    attempts: i32,
    last_attempt_at: Option<OffsetDateTime>,
    next_attempt_at: OffsetDateTime,
    finished_at: Option<OffsetDateTime>,
    status: Option<i32>,
    problem: Option<String>,
}

impl From<Row> for Delivery {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            kind: row.kind,
            at: row.at,
            customer: row.customer_id,
            reseller: row.reseller_id,
            resource: Resource {
                kind: row.resource_kind,
                id: row.resource_id,
            },
            next_attempt_at: (row.state == "waiting").then_some(row.next_attempt_at),
            state: row.state,
            attempts: row.attempts,
            last_attempt_at: row.last_attempt_at,
            finished_at: row.finished_at,
            status: row.status,
            problem: row.problem,
        }
    }
}

/// In one form. A number instead of a name is refused here, and where the name leads at each
/// delivery: that can change.
fn valid_url(text: &str) -> Result<Url, WebhookError> {
    let wrong = WebhookError::Invalid {
        field: "url",
        message: "Enter an address such as https://shop.example/hooks/mail. It needs https and a \
                  name, and no user name or #.",
    };
    let Ok(url) = Url::parse(text.trim()) else {
        return Err(wrong);
    };
    let named = url.host_str().is_some_and(|host| host_name(host).is_some());
    let plain = url.username().is_empty() && url.password().is_none() && url.fragment().is_none();
    if url.scheme() != "https" || !named || !plain || url.as_str().len() > LONGEST_URL {
        return Err(wrong);
    }
    Ok(url)
}

/// Each once, in the order of [`KINDS`].
fn valid_events(wanted: Option<&[String]>) -> Result<Vec<&'static str>, WebhookError> {
    let Some(wanted) = wanted else {
        return Ok(KINDS.to_vec());
    };
    let known = wanted.iter().all(|kind| KINDS.contains(&kind.as_str()));
    if wanted.is_empty() || !known {
        return Err(WebhookError::Invalid {
            field: "events",
            message: "Choose at least one kind of message, and only from the list.",
        });
    }
    let wanted = |kind: &&&str| wanted.iter().any(|one| one == **kind);
    Ok(KINDS.iter().filter(wanted).copied().collect())
}

fn new_secret() -> Result<SecretString, CryptoError> {
    let token = OpaqueToken::generate()?.token;
    Ok(format!("{SECRET_PREFIX}{}", token.expose_secret()).into())
}

/// For whoever is signed in. API keys never get here: a stolen one must not lead the messages
/// elsewhere, and the routes refuse them.
pub struct Webhooks<'a> {
    db: &'a Db,
    /// That of emails.
    sealer: &'a Sealer,
}

impl<'a> Webhooks<'a> {
    pub const fn new(db: &'a Db, sealer: &'a Sealer) -> Self {
        Self { db, sealer }
    }

    async fn begin(&self, actor: &Identity) -> Result<ScopedTx, WebhookError> {
        actor.require(Permission::PlansAssign)?;
        Ok(self.db.begin(actor.scope()).await?)
    }

    pub async fn get(&self, actor: &Identity) -> Result<SellingWebhook, WebhookError> {
        let mut tx = self.begin(actor).await?;
        let receiver = read(&mut tx).await?;
        tx.commit().await?;
        Ok(SellingWebhook {
            receiver,
            events: KINDS.map(str::to_owned).to_vec(),
        })
    }

    /// The first time this makes a secret, and later it leaves it alone. Messages that wait go
    /// to the new address.
    pub async fn set(
        &self,
        actor: &Identity,
        url: &str,
        events: Option<&[String]>,
        client: &Client,
    ) -> Result<Changed, WebhookError> {
        actor.require(Permission::PlansAssign)?;
        let url = valid_url(url)?;
        let events = valid_events(events)?;
        let mut tx = self.begin(actor).await?;
        let before = sqlx::query!(
            "SELECT url, events FROM infrastructure.webhook_receiver FOR NO KEY UPDATE"
        )
        .fetch_optional(tx.conn())
        .await?;
        let mut secret = None;
        if let Some(before) = before {
            if before.url != url.as_str() || before.events != events {
                sqlx::query!(
                    "UPDATE infrastructure.webhook_receiver SET url = $1, events = $2",
                    url.as_str(),
                    &events as &[&str]
                )
                .execute(tx.conn())
                .await?;
                let detail = json!({"host": url.host_str(), "events": events});
                record(&mut tx, actor, client, Action::SellingWebhookSet, detail).await?;
            }
        } else {
            let id = Uuid::now_v7();
            let new = new_secret()?;
            let sealed = self
                .sealer
                .seal(&context(id), new.expose_secret().as_bytes())?;
            let created = sqlx::query!(
                "INSERT INTO infrastructure.webhook_receiver (id, url, events, secret)
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                id,
                url.as_str(),
                &events as &[&str],
                sealed
            )
            .execute(tx.conn())
            .await?;
            if created.rows_affected() == 0 {
                return Err(WebhookError::Conflict(
                    "Somebody else has just entered an address. Look at it first.",
                ));
            }
            let detail = json!({"host": url.host_str(), "events": events});
            record(&mut tx, actor, client, Action::SellingWebhookSet, detail).await?;
            secret = Some(new);
        }
        let receiver = read(&mut tx).await?.ok_or(WebhookError::NotFound)?;
        tx.commit().await?;
        Ok(Changed { receiver, secret })
    }

    pub async fn remove(&self, actor: &Identity, client: &Client) -> Result<(), WebhookError> {
        let mut tx = self.begin(actor).await?;
        // Waits for transactions that are writing a message, see `webhook_note`.
        let url = sqlx::query_scalar!("DELETE FROM infrastructure.webhook_receiver RETURNING url")
            .fetch_optional(tx.conn())
            .await?;
        if let Some(url) = url {
            sqlx::query!(
                "UPDATE infrastructure.webhook_messages
                 SET state = 'given_up', finished_at = now(), problem = 'receiver_removed'
                 WHERE state = 'waiting'"
            )
            .execute(tx.conn())
            .await?;
            let host = Url::parse(&url).ok();
            let detail = json!({"host": host.as_ref().and_then(Url::host_str)});
            record(
                &mut tx,
                actor,
                client,
                Action::SellingWebhookRemoved,
                detail,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// For a day both count. Once more in that time: the oldest ends at once, so that a secret
    /// that leaked can be replaced without waiting.
    pub async fn change_secret(
        &self,
        actor: &Identity,
        client: &Client,
    ) -> Result<NewSecret, WebhookError> {
        let mut tx = self.begin(actor).await?;
        let row = sqlx::query!("SELECT id FROM infrastructure.webhook_receiver FOR NO KEY UPDATE")
            .fetch_optional(tx.conn())
            .await?
            .ok_or(WebhookError::NotFound)?;
        let secret = new_secret()?;
        let sealed = self
            .sealer
            .seal(&context(row.id), secret.expose_secret().as_bytes())?;
        let former_until = sqlx::query_scalar!(
            r#"UPDATE infrastructure.webhook_receiver
               SET former_secret = secret, former_until = now() + interval '24 hours', secret = $1
               RETURNING former_until AS "until!""#,
            sealed
        )
        .fetch_one(tx.conn())
        .await?;
        let action = Action::SellingWebhookSecretChanged;
        record(&mut tx, actor, client, action, json!({})).await?;
        tx.commit().await?;
        Ok(NewSecret {
            secret,
            former_until,
        })
    }

    /// Queues a message that means nothing. The worker sends it, because it goes the same way
    /// as all others.
    pub async fn test(&self, actor: &Identity) -> Result<Delivery, WebhookError> {
        let mut tx = self.begin(actor).await?;
        let row = sqlx::query_as!(
            Row,
            "INSERT INTO infrastructure.webhook_messages
                 (receiver_id, kind, at, resource_kind, resource_id)
             SELECT id, $1, now(), 'platform', $2 FROM infrastructure.webhook_receiver
             FOR KEY SHARE
             RETURNING id, kind, at, customer_id, reseller_id, resource_kind, resource_id, state,
                 attempts, last_attempt_at, next_attempt_at, finished_at, status, problem",
            TEST,
            Uuid::nil()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(WebhookError::NotFound)?;
        tx.commit().await?;
        Ok(row.into())
    }

    /// Newest first.
    pub async fn deliveries(
        &self,
        actor: &Identity,
        state: Option<State>,
        page: PageRequest,
    ) -> Result<Page<Delivery>, WebhookError> {
        let mut tx = self.begin(actor).await?;
        let rows = sqlx::query_as!(
            Row,
            "SELECT id, kind, at, customer_id, reseller_id, resource_kind, resource_id, state,
                 attempts, last_attempt_at, next_attempt_at, finished_at, status, problem
             FROM infrastructure.webhook_messages
             WHERE ($1::text IS NULL OR state = $1) AND ($2::uuid IS NULL OR id < $2)
             ORDER BY id DESC LIMIT $3",
            state.map(State::as_str),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let Page { items, next } = Page::from_rows(rows, page.limit, |row| row.id);
        let items = items.into_iter().map(Delivery::from).collect();
        Ok(Page { items, next })
    }

    /// Whatever became of it before. It goes to the receiver of today.
    pub async fn again(&self, actor: &Identity, id: Uuid) -> Result<Delivery, WebhookError> {
        let mut tx = self.begin(actor).await?;
        let receiver =
            sqlx::query_scalar!("SELECT id FROM infrastructure.webhook_receiver FOR KEY SHARE")
                .fetch_optional(tx.conn())
                .await?
                .ok_or(WebhookError::NotFound)?;
        let row = sqlx::query_as!(
            Row,
            "UPDATE infrastructure.webhook_messages
             SET receiver_id = $2, state = 'waiting', attempts = 0, waiting_since = now(),
                 next_attempt_at = now(), finished_at = NULL
             WHERE id = $1
             RETURNING id, kind, at, customer_id, reseller_id, resource_kind, resource_id, state,
                 attempts, last_attempt_at, next_attempt_at, finished_at, status, problem",
            id,
            receiver
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(WebhookError::NotFound)?;
        tx.commit().await?;
        Ok(row.into())
    }
}

async fn read(tx: &mut ScopedTx) -> Result<Option<Receiver>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT r.url, r.events, r.created_at,
               CASE WHEN r.former_until > now() THEN r.former_until END AS former_until,
               (SELECT count(*) FROM infrastructure.webhook_messages
                WHERE state = 'waiting') AS "waiting!",
               (SELECT count(*) FROM infrastructure.webhook_messages
                WHERE state = 'given_up' AND kind <> 'test') AS "given_up!",
               delivered.at AS "delivered_at?", problem.at AS "problem_at?",
               problem.problem AS "problem?", problem.status AS "status?"
           FROM infrastructure.webhook_receiver r
           LEFT JOIN LATERAL (
               SELECT max(finished_at) AS at FROM infrastructure.webhook_messages
               WHERE state = 'delivered') delivered ON true
           LEFT JOIN LATERAL (
               SELECT last_attempt_at AS at, problem, status FROM infrastructure.webhook_messages
               WHERE state <> 'delivered' AND problem IS NOT NULL
                 AND problem NOT IN ('receiver_removed', 'restored')
                 AND last_attempt_at > coalesce(delivered.at, '-infinity')
               ORDER BY last_attempt_at DESC LIMIT 1) problem ON true"#
    )
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.map(|row| Receiver {
        url: row.url,
        events: row.events,
        created_at: row.created_at,
        former_secret_until: row.former_until,
        waiting: row.waiting,
        given_up: row.given_up,
        last_delivered_at: row.delivered_at,
        last_problem: row
            .problem_at
            .zip(row.problem)
            .map(|(at, problem)| LastProblem {
                at,
                problem,
                status: row.status,
            }),
    }))
}

/// The host and not the whole address, which can hold a key of the other portal.
async fn record(
    tx: &mut ScopedTx,
    actor: &Identity,
    client: &Client,
    action: Action,
    detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: Some(actor.user_id),
        resource: ("platform", Uuid::nil()),
        tenant: actor.tenant,
        client: Some(client),
        detail,
    };
    resellermail_audit::record(tx.conn(), event).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_with_https_and_a_name() {
        for (text, url) in [
            ("https://shop.example/hooks", "https://shop.example/hooks"),
            (" https://Shop.Example ", "https://shop.example/"),
            (
                "https://shop.example:8443/?key=1",
                "https://shop.example:8443/?key=1",
            ),
        ] {
            assert_eq!(valid_url(text).unwrap().as_str(), url);
        }
        for text in [
            "",
            "shop.example",
            "http://shop.example/",
            "ftp://shop.example/",
            "https://localhost/",
            "https://postgres:5432/",
            "https://127.0.0.1/",
            "https://2130706433/",
            "https://0x7f.1/",
            "https://[::1]/",
            "https://[2606:4700::1111]/",
            "https://8.8.8.8/",
            "https://a:b@shop.example/",
            "https://a@shop.example/",
            "https://shop.example/#x",
            "javascript:alert(1)",
            &format!("https://shop.example/{}", "a".repeat(500)),
        ] {
            assert!(valid_url(text).is_err(), "{text}");
        }
    }

    #[test]
    fn events_come_from_the_list_and_each_once() {
        let events = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
            valid_events(Some(&names))
        };
        assert_eq!(valid_events(None).unwrap(), KINDS);
        assert_eq!(
            events(&["domain.verified", "customer.closed", "domain.verified"]).unwrap(),
            ["customer.closed", "domain.verified"]
        );
        for wrong in [&[][..], &["test"], &["customer.closed", "x"]] {
            assert!(events(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_secret_says_what_it_is() {
        let (one, other) = (new_secret().unwrap(), new_secret().unwrap());
        assert!(one.expose_secret().starts_with("whsec_") && one.expose_secret().len() == 49);
        assert_ne!(one.expose_secret(), other.expose_secret());
    }
}
