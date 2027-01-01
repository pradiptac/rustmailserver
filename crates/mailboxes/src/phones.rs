//! Phones: whether they may synchronize mail, calendar and contacts by ActiveSync, what they
//! need for that, and which ones do.
//!
//! Three switches have to be on. The operator turns on that of the platform in its settings
//! file, the administrators those of the company and of each mailbox. The gateway in front of
//! the mail server asks the database for all three and lets nobody else through; the mail server
//! has no right for it that could be taken away.
//!
//! Nothing here can erase a phone. The mail server could, and the gateway stops it.

use std::sync::Arc;

use resellermail_audit::Action;
use resellermail_core::{Client, CustomerId, MailboxId};
use resellermail_crypto::sha256;
use resellermail_mail_engine::{AccountRef, EnginePhone, MailError};
use resellermail_rbac::{Db, Identity, Permission, ScopedTx, SystemTx, Tenant};
use resellermail_tenants::{refuse_while_moving, resolve_customer};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, types::Json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, Mailbox, MailboxError, Mailboxes, MayUse, PhoneSettings,
    links::{Owner, record_own},
    manage::{find, not_deleted, of_a_person, target},
    told::{Post, outsider},
    work::{Claimed, StepError, Worker},
};

/// A list older than this is worth another look at the mail server.
const FRESH_SECONDS: f64 = 60.0;
/// If nobody has looked at all.
const NONE_SECONDS: f64 = 10.0;
/// After a failure.
const AGAIN_SECONDS: f64 = 60.0;
const LONGEST_NAME: usize = 60;
const LONGEST_ID: usize = 64;

/// The host for ActiveSync, if the operator offers it.
#[derive(Clone, Debug, Default)]
pub struct PhoneServer(Option<Arc<str>>);

impl PhoneServer {
    pub fn at(host: &str) -> Self {
        Self(Some(host.into()))
    }

    pub const fn offered(&self) -> bool {
        self.0.is_some()
    }

    pub fn host(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

/// Whether the phones of a company may use ActiveSync.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct PhoneRules {
    /// The switch of the company.
    pub active_sync: bool,
    /// That of the platform, which only its operator turns on. Without it nothing below works.
    pub offered: bool,
    /// What people enter on the phone. Absent while it is not offered.
    pub server: Option<String>,
    /// Mailboxes of people.
    pub people: i64,
    /// Those whose own switch is on.
    pub allowed: i64,
}

/// One that has signed in to a mailbox by ActiveSync.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Phone {
    /// To remove this one.
    pub id: String,
    /// What it says about itself, for example `iPhone`. May be empty.
    pub name: String,
    /// The beginning and the end of the number that it shows in its settings.
    pub device_id: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub first_seen_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_seen_at: Option<OffsetDateTime>,
    /// About to go.
    pub removing: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Phones {
    /// Whether phones can sign in to this mailbox now: all three switches are on.
    pub active_sync: bool,
    pub items: Vec<Phone>,
    /// When the mail server had these. Absent before the first check.
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// A newer check is on its way. Ask again in a few seconds.
    pub checking: bool,
}

/// As it is stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Seen {
    device_id: String,
    kind: String,
    #[serde(with = "time::serde::rfc3339::option")]
    first_seen_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    last_seen_at: Option<OffsetDateTime>,
}

/// The phone chose these texts, and PostgreSQL refuses NUL.
fn tame(text: &str, longest: usize) -> String {
    let harmless = text.chars().filter(|c| !c.is_control());
    harmless.take(longest).collect()
}

impl From<&EnginePhone> for Seen {
    fn from(phone: &EnginePhone) -> Self {
        Self {
            device_id: tame(&phone.device_id, LONGEST_ID),
            kind: tame(&phone.kind, LONGEST_NAME),
            first_seen_at: phone.first_seen_at,
            last_seen_at: phone.last_seen_at,
        }
    }
}

impl Seen {
    /// The number of a phone is not in addresses, where it would be written down.
    fn id(&self, mailbox: Uuid) -> String {
        let hash = sha256(format!("phone:{mailbox}:{}", self.device_id).as_bytes());
        hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    fn short(&self) -> String {
        let all: Vec<char> = self.device_id.chars().collect();
        if all.len() <= 10 {
            return self.device_id.clone();
        }
        let part = |of: &[char]| of.iter().collect::<String>();
        format!("{}…{}", part(&all[..4]), part(&all[all.len() - 4..]))
    }
}

struct Stored {
    active_sync: bool,
    seen: Vec<Seen>,
    removing: Vec<String>,
    checked_at: Option<OffsetDateTime>,
    checking: bool,
}

impl Stored {
    fn shown(self, mailbox: Uuid) -> Phones {
        let items = self.seen.iter().map(|one| Phone {
            id: one.id(mailbox),
            name: one.kind.clone(),
            device_id: one.short(),
            first_seen_at: one.first_seen_at,
            last_seen_at: one.last_seen_at,
            removing: self.removing.contains(&one.device_id),
        });
        Phones {
            active_sync: self.active_sync,
            items: items.collect(),
            checked_at: self.checked_at,
            checking: self.checking,
        }
    }
}

async fn stored(
    conn: &mut PgConnection,
    mailbox: Uuid,
    server: &PhoneServer,
) -> Result<Stored, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT v.allow_active_sync AND v.customer_active_sync AND v.kind = 'person' AND $2
                      AS "active_sync!",
                  p.phones AS "phones?: Json<Vec<Seen>>", p.removing AS "removing?", p.checked_at,
                  m.status IN ('provisioning', 'active')
                      AND (m.server_work OR m.next_run_at <= now()) AS "checking!"
           FROM mail.mailboxes m JOIN mail.mailbox_details v ON v.id = m.id
           LEFT JOIN mail.mailbox_phones p ON p.mailbox_id = m.id
           WHERE m.id = $1"#,
        mailbox,
        server.offered()
    )
    .fetch_one(conn)
    .await?;
    let on = row.active_sync;
    Ok(Stored {
        active_sync: on,
        // What it was before somebody turned it off says nothing any more.
        seen: row.phones.filter(|_| on).map_or_else(Vec::new, |all| all.0),
        removing: row.removing.unwrap_or_default(),
        checked_at: row.checked_at.filter(|_| on),
        checking: on && row.checking,
    })
}

/// Has the worker look again, if that is long ago. Failing work keeps its pause.
async fn look_again(conn: &mut PgConnection, mailbox: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes m SET next_run_at = now()
         WHERE m.id = $1 AND m.status = 'active' AND m.failures = 0 AND m.next_run_at > now()
           AND m.checked_at < now() - make_interval(secs => CASE
               WHEN EXISTS (SELECT 1 FROM mail.mailbox_phones p WHERE p.mailbox_id = m.id)
               THEN $2::float8 ELSE $3 END)",
        mailbox,
        FRESH_SECONDS,
        NONE_SECONDS
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether all three switches are on.
pub(crate) async fn allowed(
    tx: &mut SystemTx,
    mailbox: Uuid,
    server: &PhoneServer,
) -> Result<bool, sqlx::Error> {
    Ok(stored(tx.conn(), mailbox, server).await?.active_sync)
}

/// For the start of the worker: the switch of the platform may have changed while none ran.
pub async fn look_at_phones_again(db: &Db) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    look_at_app_passwords(tx.conn(), None).await?;
    tx.commit().await
}

/// App passwords for phones have more rights while ActiveSync is on. The worker gives and takes
/// them, for one company or for all.
pub(crate) async fn look_at_app_passwords(
    conn: &mut PgConnection,
    customer: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE mail.mailboxes SET next_run_at = now(), urgent = true
           WHERE ($1::uuid IS NULL OR customer_id = $1) AND status = 'active'
             AND credentials @> '[{"active_sync": true}]'"#,
        customer
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The name of the phone that goes, or nothing if there is no such one.
async fn ask_to_remove(
    conn: &mut PgConnection,
    mailbox: Uuid,
    phone: &str,
    server: &PhoneServer,
) -> Result<Seen, MailboxError> {
    let mut now = stored(&mut *conn, mailbox, server).await?.seen;
    now.retain(|one| one.id(mailbox) == phone);
    let gone = now.pop().ok_or(MailboxError::NotFound)?;
    sqlx::query!(
        "UPDATE mail.mailbox_phones SET removing =
             ARRAY(SELECT unnest(removing) UNION SELECT $2) WHERE mailbox_id = $1",
        mailbox,
        gone.device_id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE mail.mailboxes SET urgent = true, next_run_at = now() WHERE id = $1",
        mailbox
    )
    .execute(conn)
    .await?;
    Ok(gone)
}

impl Mailboxes {
    #[must_use]
    pub fn with_phones(mut self, server: PhoneServer) -> Self {
        self.phones = server;
        self
    }

    pub async fn phone_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
    ) -> Result<PhoneRules, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let rules = rules_of(&mut tx, customer.as_uuid(), &self.phones).await?;
        tx.commit().await?;
        Ok(rules)
    }

    /// The gateway follows within seconds. A phone that is signed in is refused with its next
    /// request.
    pub async fn set_phone_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
        active_sync: bool,
        client: &Client,
    ) -> Result<PhoneRules, MailboxError> {
        let id = customer.as_uuid();
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, id).await?;
        // Two changes at the same time do not both compare with the old state.
        sqlx::query!(
            "INSERT INTO customer.sign_in_rules (customer_id) VALUES ($1) ON CONFLICT DO NOTHING",
            id
        )
        .execute(tx.conn())
        .await?;
        let before = sqlx::query_scalar!(
            "SELECT active_sync FROM customer.sign_in_rules WHERE customer_id = $1 FOR UPDATE",
            id
        )
        .fetch_one(tx.conn())
        .await?;
        if before == active_sync {
            let rules = rules_of(&mut tx, id, &self.phones).await?;
            tx.commit().await?;
            return Ok(rules);
        }
        if active_sync && !self.phones.offered() {
            return Err(MailboxError::Conflict(
                "This platform does not offer ActiveSync. Phones can use IMAP, CalDAV and CardDAV.",
            ));
        }
        sqlx::query!(
            "UPDATE customer.sign_in_rules SET active_sync = $2, updated_at = now()
             WHERE customer_id = $1",
            id,
            active_sync
        )
        .execute(tx.conn())
        .await?;
        look_at_app_passwords(tx.conn(), Some(id)).await?;
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: id,
            client,
        };
        let detail = json!({"from": {"active_sync": before}, "to": {"active_sync": active_sync}});
        let action = Action::PhoneRulesChanged;
        entry.record(&mut tx, action, detail).await?;
        let rules = rules_of(&mut tx, id, &self.phones).await?;
        let mut tx = tx.into_system().await?;
        if let Some(who) = outsider(actor) {
            let what = if active_sync {
                "Phones can synchronize mail, calendar and contacts by ActiveSync now."
            } else {
                "Phones can no longer synchronize by ActiveSync. Mail programs go on working."
            };
            let text = format!(
                "Somebody at {who} changed what phones can do with your mailboxes.\n\n{what}\n\n\
                 If you did not ask for it, change it back, and ask {who} for the reason:"
            );
            let post = Post::of(tx.conn(), self.auth.emails(), id).await?;
            let subject = "Rules for phones were changed";
            post.tell_managers(tx.conn(), subject, &text, "/mailboxes")
                .await?;
        }
        tx.commit().await?;
        Ok(rules)
    }

    /// For the instructions that an administrator passes on.
    pub async fn phone_settings(
        &self,
        actor: &Identity,
        mailbox: &Mailbox,
        mail_server: Option<&str>,
        webmail_url: &str,
    ) -> Result<PhoneSettings, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let on = stored(tx.conn(), mailbox.id, &self.phones)
            .await?
            .active_sync;
        tx.commit().await?;
        let may = MayUse {
            imap: mailbox.allowed.imap,
            pop3: mailbox.allowed.pop3,
            sending: mailbox.allowed.sending,
            dav: mailbox.allowed.dav,
            active_sync: on,
        };
        let phones = &self.phones;
        Ok(PhoneSettings::new(
            &mailbox.address,
            mail_server,
            webmail_url,
            may,
            phones,
        ))
    }

    pub async fn phones(&self, actor: &Identity, id: MailboxId) -> Result<Phones, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        of_a_person(&find(&mut tx, id.as_uuid()).await?)?;
        let id = id.as_uuid();
        if stored(tx.conn(), id, &self.phones).await?.active_sync {
            look_again(tx.conn(), id).await?;
        }
        let phones = stored(tx.conn(), id, &self.phones).await?;
        tx.commit().await?;
        Ok(phones.shown(id))
    }

    /// What it has from the mailbox stays on it. It comes back by itself while its app password
    /// is right.
    pub async fn remove_phone(
        &self,
        actor: &Identity,
        id: MailboxId,
        phone: &str,
        client: &Client,
    ) -> Result<Phones, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        not_deleted(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        let id = id.as_uuid();
        let gone = ask_to_remove(tx.conn(), id, phone, &self.phones).await?;
        let detail = json!({"address": before.address, "phone": gone.kind});
        let action = Action::MailboxPhoneRemoved;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let phones = stored(tx.conn(), id, &self.phones).await?;
        tx.commit().await?;
        Ok(phones.shown(id))
    }
}

async fn rules_of(
    tx: &mut ScopedTx,
    customer: Uuid,
    server: &PhoneServer,
) -> Result<PhoneRules, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT coalesce((SELECT active_sync FROM customer.sign_in_rules
                            WHERE customer_id = $1), false) AS "active_sync!",
                  count(*) AS "people!", count(*) FILTER (WHERE allow_active_sync) AS "allowed!"
           FROM mail.mailboxes
           WHERE customer_id = $1 AND kind = 'person' AND status IN ('provisioning', 'active')"#,
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(PhoneRules {
        active_sync: row.active_sync,
        offered: server.offered(),
        server: server.host().map(ToOwned::to_owned),
        people: row.people,
        allowed: row.allowed,
    })
}

/// For the page of owners.
pub(crate) async fn of_owner(
    tx: &mut SystemTx,
    mailbox: Uuid,
    server: &PhoneServer,
) -> Result<Phones, MailboxError> {
    if stored(tx.conn(), mailbox, server).await?.active_sync {
        look_again(tx.conn(), mailbox).await?;
    }
    Ok(stored(tx.conn(), mailbox, server).await?.shown(mailbox))
}

pub(crate) async fn remove_as_owner(
    tx: &mut SystemTx,
    owner: &Owner,
    phone: &str,
    server: &PhoneServer,
    client: &Client,
) -> Result<Phones, MailboxError> {
    let gone = ask_to_remove(tx.conn(), owner.id, phone, server).await?;
    let detail = json!({"phone": gone.kind});
    let action = Action::MailboxPhoneRemoved;
    record_own(tx.conn(), action, owner, client, detail).await?;
    Ok(stored(tx.conn(), owner.id, server).await?.shown(owner.id))
}

impl Worker {
    /// Asks the mail server for the phones of a mailbox, and removes those that somebody wants
    /// gone. Returns after how many seconds it has to be tried again: nothing else waits for it.
    pub(crate) async fn see_phones(
        &self,
        mailbox: &Claimed,
        account: &AccountRef,
        all_go: bool,
    ) -> Result<Option<f64>, StepError> {
        if !self.phones {
            return Ok(None);
        }
        let mut tx = self.db.begin_system().await?;
        let row = sqlx::query!(
            r#"SELECT v.allow_active_sync AND v.customer_active_sync
                          AND v.access IN ('full', 'no_sending') AS "on!",
                      p.removing AS "removing?"
               FROM mail.mailbox_details v
               LEFT JOIN mail.mailbox_phones p ON p.mailbox_id = v.id WHERE v.id = $1"#,
            mailbox.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        let removing = row.removing.unwrap_or_default();
        if !row.on && removing.is_empty() {
            return Ok(None);
        }
        let left = match self.phones_left(account, &removing, all_go).await {
            Ok(left) => left,
            Err(error) => {
                tracing::warn!(mailbox_id = %mailbox.id, error = %error, "phones not read");
                return Ok(Some(AGAIN_SECONDS));
            }
        };
        let mut tx = self.result_of(mailbox).await?;
        sqlx::query!(
            "INSERT INTO mail.mailbox_phones AS p (mailbox_id, customer_id, phones, checked_at)
             SELECT id, customer_id, $3, now() FROM mail.mailboxes
             WHERE id = $1 AND leased_until = $2
             ON CONFLICT (mailbox_id) DO UPDATE SET phones = excluded.phones, checked_at = now(),
                 -- What came after we looked stays for the next visit.
                 removing = ARRAY(SELECT unnest(p.removing) EXCEPT SELECT unnest($4::text[]))",
            mailbox.id,
            mailbox.leased_until,
            Json(left) as _,
            &removing
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(None)
    }

    async fn phones_left(
        &self,
        account: &AccountRef,
        removing: &[String],
        all_go: bool,
    ) -> Result<Vec<Seen>, MailError> {
        let mut left = Vec::new();
        for phone in self.engine.phones(account).await?.unwrap_or_default() {
            let seen = Seen::from(&phone);
            if all_go || removing.contains(&seen.device_id) {
                self.engine.remove_phone(account, phone.slot).await?;
            } else {
                left.push(seen);
            }
        }
        Ok(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(device_id: &str) -> Seen {
        Seen {
            device_id: device_id.into(),
            kind: "iPhone".into(),
            first_seen_at: None,
            last_seen_at: None,
        }
    }

    #[test]
    fn the_number_of_a_phone_is_neither_shown_nor_in_its_id() {
        let phone = seen("APPLDNQWERTZ42");
        assert_eq!(phone.short(), "APPL…TZ42");
        let (one, other) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(phone.id(one).len(), 16);
        assert_eq!(phone.id(one), phone.id(one));
        assert_ne!(phone.id(one), phone.id(other));
        assert_ne!(phone.id(one), seen("APPLDNQWERTZ43").id(one));
        assert_eq!(seen("ÄÖÜ").short(), "ÄÖÜ");
    }

    #[test]
    fn what_a_phone_says_about_itself_can_be_stored() {
        let phone = EnginePhone {
            slot: 0,
            device_id: "x".repeat(500),
            kind: "a\0b\nc".into(),
            first_seen_at: None,
            last_seen_at: None,
        };
        let seen = Seen::from(&phone);
        assert_eq!(seen.kind, "abc");
        assert_eq!(seen.device_id.len(), LONGEST_ID);
    }
}
