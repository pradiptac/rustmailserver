//! Automatic replies while somebody is away. The mail server sends them; the platform puts one
//! there at the first day and takes it off after the last, because the server alone would stop
//! answering but not give the owner's filters back ([`Absences`](resellermail_mail_engine::Absences)).
//!
//! The owner sees the reply in the webmail and has the last word there: whoever turns it off
//! does not find it on again, and what is written differently there is taken over here.

mod work;

use std::collections::HashMap;

use resellermail_audit::{Action, iso};
use resellermail_core::{Client, MailboxId};
use resellermail_mail_engine::{MOST_SUBJECT, MOST_TEXT};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::refuse_while_moving;
use serde::Serialize;
use serde_json::json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub use work::AbsenceWorker;

use crate::{
    Mailbox, MailboxAccess, MailboxError, MailboxKind, MailboxStatus, Mailboxes, invalid,
    manage::{find, not_deleted, target},
    told::{outsider, tell_administrators},
    words::{is_midnight, last_day, moment},
};

/// How far ahead one can begin, and how long it can last. Whoever is away for longer gets
/// another mailbox to forward to.
const AT_MOST_DAYS: i64 = 366;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AbsenceState {
    /// Before the first day, or the mail server is about to get it.
    Waiting,
    On,
    Ended,
    /// Nothing is on: the owner has filters, and nobody allowed to replace them.
    OwnFilters,
    /// The mail server does not take it. It is tried again.
    Failed,
}

impl AbsenceState {
    const ALL: [Self; 5] = [
        Self::Waiting,
        Self::On,
        Self::Ended,
        Self::OwnFilters,
        Self::Failed,
    ];
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::On => "on",
            Self::Ended => "ended",
            Self::OwnFilters => "own_filters",
            Self::Failed => "failed",
        }
    }
    fn parse(text: &str) -> Result<Self, MailboxError> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or(MailboxError::Data("state of an automatic reply"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AbsenceEnd {
    /// The last day has passed.
    Date,
    /// In the webmail.
    Owner,
    /// Whoever manages the mailbox.
    Person,
}

impl AbsenceEnd {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Owner => "owner",
            Self::Person => "person",
        }
    }
    fn parse(text: &str) -> Result<Self, MailboxError> {
        [Self::Date, Self::Owner, Self::Person]
            .into_iter()
            .find(|end| end.as_str() == text)
            .ok_or(MailboxError::Data("end of an automatic reply"))
    }
}

/// In the list and the details of a mailbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct AbsenceSummary {
    /// Until its last day has passed or somebody has turned it off.
    pub enabled: bool,
    pub state: AbsenceState,
    /// The mail server answers nobody now, because the mailbox is suspended or deleted or must
    /// not send. It goes on by itself when that ends.
    pub paused: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub starts_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ends_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Absence {
    #[serde(flatten)]
    pub summary: AbsenceSummary,
    /// The mail server does not have the latest change yet.
    pub pending: bool,
    pub subject: String,
    pub text: String,
    /// Whether the owner's filters may rest while the reply is on.
    pub replace_filters: bool,
    /// They do so now, and come back at the end.
    pub filters_resting: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub set_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
    pub ended_by: Option<AbsenceEnd>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct AbsenceOf {
    /// `null` if there was none in the last 30 days. One that the owner has set in the webmail
    /// is not here.
    pub absence: Option<Absence>,
}

pub struct NewAbsence {
    pub subject: String,
    pub text: String,
    pub starts_at: Option<OffsetDateTime>,
    pub ends_at: Option<OffsetDateTime>,
    pub replace_filters: bool,
}

impl NewAbsence {
    fn checked(self, now: OffsetDateTime) -> Result<Self, MailboxError> {
        let subject = self.subject.trim().to_owned();
        if subject.is_empty()
            || subject.chars().count() > 200
            || subject.len() > MOST_SUBJECT
            || subject.chars().any(char::is_control)
        {
            return Err(invalid(
                "subject",
                "Enter a subject of up to 200 characters. In Hindi and other Indian languages \
                 about 170 fit.",
            ));
        }
        let text = self.text.replace("\r\n", "\n").trim().to_owned();
        let odd = |c: char| c.is_control() && c != '\n' && c != '\t';
        if text.is_empty() || text.len() > MOST_TEXT || text.chars().any(odd) {
            return Err(invalid(
                "text",
                "Enter a text of up to about 2,000 characters. In Hindi and other Indian \
                 languages about 680 fit.",
            ));
        }
        // The server knows no smaller parts of a second.
        let whole = |time: Option<OffsetDateTime>| {
            time.map(|time| time.replace_nanosecond(0).unwrap_or(time))
        };
        let (starts_at, ends_at) = (whole(self.starts_at), whole(self.ends_at));
        let most = Duration::days(AT_MOST_DAYS);
        if starts_at.is_some_and(|start| start - now > most) {
            return Err(invalid(
                "starts_at",
                "Choose a first day within a year from now.",
            ));
        }
        let start = starts_at.map_or(now, |start| start.max(now));
        if let Some(end) = ends_at {
            if end <= start {
                return Err(invalid(
                    "ends_at",
                    "Choose an end that is later than now and later than the start.",
                ));
            }
            if end - start > most {
                return Err(invalid(
                    "ends_at",
                    "An automatic reply can last for a year.",
                ));
            }
        }
        Ok(Self {
            subject,
            text,
            starts_at,
            ends_at,
            replace_filters: self.replace_filters,
        })
    }
}

struct Row {
    enabled: bool,
    subject: String,
    body: String,
    starts_at: Option<OffsetDateTime>,
    ends_at: Option<OffsetDateTime>,
    replace_filters: bool,
    state: String,
    set_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
    ended_by: Option<String>,
    pending: bool,
    filters_resting: bool,
}

/// Whether the mail server sends anything for it.
fn answers(mailbox: &Mailbox) -> bool {
    mailbox.access == MailboxAccess::Full
        && mailbox.allowed.sending
        && !mailbox.domain_suspended
        && !matches!(
            mailbox.status,
            MailboxStatus::Suspended | MailboxStatus::Deleting | MailboxStatus::Purging
        )
}

/// `mailbox` has been read within the scope of the transaction.
async fn read(tx: &mut ScopedTx, mailbox: &Mailbox) -> Result<Option<Absence>, MailboxError> {
    let row = sqlx::query_as!(
        Row,
        r#"SELECT enabled, subject, body, starts_at, ends_at, replace_filters, state, set_at,
                  ended_at, ended_by,
                  CASE WHEN enabled THEN applied_revision <> revision ELSE on_server END
                      AS "pending!",
                  enabled AND on_server AND rested_filter IS NOT NULL AS "filters_resting!"
           FROM mail.mailbox_absences WHERE mailbox_id = $1 AND customer_id = $2"#,
        mailbox.id,
        mailbox.customer
    )
    .fetch_optional(tx.conn())
    .await?;
    row.map(|row| {
        Ok(Absence {
            summary: AbsenceSummary {
                enabled: row.enabled,
                state: AbsenceState::parse(&row.state)?,
                paused: row.enabled && !answers(mailbox),
                starts_at: row.starts_at,
                ends_at: row.ends_at,
            },
            pending: row.pending,
            subject: row.subject,
            text: row.body,
            replace_filters: row.replace_filters,
            filters_resting: row.filters_resting,
            set_at: row.set_at,
            ended_at: row.ended_at,
            ended_by: row.ended_by.as_deref().map(AbsenceEnd::parse).transpose()?,
        })
    })
    .transpose()
}

/// Fills [`Mailbox::absence`]. The mailboxes come from the scope of the transaction.
pub(crate) async fn add_absences(
    tx: &mut ScopedTx,
    mailboxes: &mut [Mailbox],
) -> Result<(), MailboxError> {
    let ids: Vec<Uuid> = mailboxes.iter().map(|mailbox| mailbox.id).collect();
    let rows = sqlx::query!(
        "SELECT mailbox_id, customer_id, enabled, state, starts_at, ends_at
         FROM mail.mailbox_absences WHERE mailbox_id = ANY($1)",
        &ids
    )
    .fetch_all(tx.conn())
    .await?;
    let mut found: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.mailbox_id, row)).collect();
    for mailbox in mailboxes {
        let row = found.remove(&mailbox.id);
        let Some(row) = row.filter(|row| row.customer_id == mailbox.customer) else {
            continue;
        };
        mailbox.absence = Some(AbsenceSummary {
            enabled: row.enabled,
            state: AbsenceState::parse(&row.state)?,
            paused: row.enabled && !answers(mailbox),
            starts_at: row.starts_at,
            ends_at: row.ends_at,
        });
    }
    Ok(())
}

/// For a CSV file: the states of those that have not ended.
pub(crate) async fn states(
    tx: &mut ScopedTx,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT mailbox_id, state FROM mail.mailbox_absences
         WHERE mailbox_id = ANY($1) AND enabled",
        ids
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.mailbox_id, row.state))
        .collect())
}

fn of_one_person(mailbox: &Mailbox) -> Result<(), MailboxError> {
    if mailbox.kind == MailboxKind::Shared {
        return Err(MailboxError::Conflict(
            "A shared mailbox has no automatic reply: its members answer the mail.",
        ));
    }
    Ok(())
}

fn times(starts_at: Option<OffsetDateTime>, ends_at: Option<OffsetDateTime>) -> String {
    let start = match starts_at {
        None => "Start: at once".to_owned(),
        Some(time) if is_midnight(time) => format!("First day: {}", moment(time)),
        Some(time) => format!("Start: {}", moment(time)),
    };
    let end = match ends_at {
        None => "End: when somebody turns it off".to_owned(),
        Some(time) => last_day(time).map_or_else(
            || format!("End: {}", moment(time)),
            |day| format!("Last day: {day}"),
        ),
    };
    format!("{start}\n{end}")
}

impl Mailboxes {
    pub async fn absence(
        &self,
        actor: &Identity,
        id: MailboxId,
    ) -> Result<AbsenceOf, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        let absence = read(&mut tx, &mailbox).await?;
        tx.commit().await?;
        Ok(AbsenceOf { absence })
    }

    /// Replaces the one that there is, also one that the owner has set in the webmail.
    pub async fn set_absence(
        &self,
        actor: &Identity,
        id: MailboxId,
        new: NewAbsence,
        client: &Client,
    ) -> Result<AbsenceOf, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (mailbox, _) = target(&mut tx, id).await?;
        of_one_person(&mailbox)?;
        not_deleted(&mailbox)?;
        // It would begin by itself when the hand-over is taken back.
        if mailbox.handed_over.is_some() {
            return Err(MailboxError::Conflict(
                "This mailbox was handed over to colleagues. They answer the mail.",
            ));
        }
        refuse_while_moving(tx.conn(), mailbox.domain).await?;
        let new = new.checked(OffsetDateTime::now_utc())?;
        // Filters of the owner may be resting for the one before.
        sqlx::query!(
            "INSERT INTO mail.mailbox_absences AS a
                 (mailbox_id, customer_id, subject, body, starts_at, ends_at, replace_filters)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (mailbox_id) DO UPDATE SET
                 subject = excluded.subject, body = excluded.body,
                 starts_at = excluded.starts_at, ends_at = excluded.ends_at,
                 replace_filters = excluded.replace_filters,
                 enabled = true, state = 'waiting', set_at = now(), ended_at = NULL,
                 ended_by = NULL, revision = a.revision + 1, careful = false,
                 rested_filter = CASE WHEN a.on_server THEN a.rested_filter END,
                 next_run_at = now(), failures = 0, last_error = NULL",
            mailbox.id,
            mailbox.customer,
            new.subject,
            new.text,
            new.starts_at,
            new.ends_at,
            new.replace_filters
        )
        .execute(tx.conn())
        .await?;
        // Never the subject or the text: they say where somebody is.
        let day = |time: Option<OffsetDateTime>| time.map(iso);
        let detail = json!({"address": mailbox.address, "starts_at": day(new.starts_at),
            "ends_at": day(new.ends_at), "replace_filters": new.replace_filters});
        self.note(
            &mut tx,
            actor,
            &mailbox,
            client,
            Action::MailboxAbsenceSet,
            detail,
        )
        .await?;
        let absence = read(&mut tx, &mailbox).await?;
        if let Some(who) = outsider(actor) {
            let filters = if new.replace_filters {
                "\n\nIf the owner has filters, they rest while it is on and come back at the end."
            } else {
                ""
            };
            let address = &mailbox.address;
            let text = format!(
                "Somebody at {who} set an automatic reply for the mailbox {address}. Whoever \
                 writes to it gets an answer.\n\n{}{filters}\n\nThe owner sees it in the webmail \
                 and can turn it off there. You can read, change and end it here:",
                times(new.starts_at, new.ends_at)
            );
            let subject = format!("Automatic reply for {address}");
            self.tell(&mut tx, &mailbox, &subject, &text).await?;
        }
        tx.commit().await?;
        Ok(AbsenceOf { absence })
    }

    /// `false` if none was on. The worker takes it off the server and gives the filters back.
    pub(crate) async fn absence_ends(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        mailbox: &Mailbox,
        client: &Client,
    ) -> Result<bool, MailboxError> {
        let ended = sqlx::query!(
            "UPDATE mail.mailbox_absences
             SET enabled = false, state = 'ended', ended_at = now(), ended_by = 'person',
                 revision = revision + 1, careful = false, next_run_at = now(), failures = 0,
                 last_error = NULL
             WHERE mailbox_id = $1 AND customer_id = $2 AND enabled",
            mailbox.id,
            mailbox.customer
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if ended == 0 {
            return Ok(false);
        }
        let detail = json!({"address": mailbox.address, "by": AbsenceEnd::Person.as_str()});
        let action = Action::MailboxAbsenceEnded;
        self.note(tx, actor, mailbox, client, action, detail)
            .await?;
        Ok(true)
    }

    /// Ends it and gives the owner's filters back. Nothing happens if it has ended.
    pub async fn end_absence(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<AbsenceOf, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (mailbox, _) = target(&mut tx, id).await?;
        of_one_person(&mailbox)?;
        not_deleted(&mailbox)?;
        refuse_while_moving(tx.conn(), mailbox.domain).await?;
        let ended = self.absence_ends(&mut tx, actor, &mailbox, client).await?;
        if let (true, Some(who)) = (ended, outsider(actor)) {
            let address = &mailbox.address;
            let text = format!(
                "Somebody at {who} ended the automatic reply of the mailbox {address}. If \
                 filters of the owner were resting for it, they run again.\n\nThe mailbox:"
            );
            let subject = format!("Automatic reply of {address} ended");
            self.tell(&mut tx, &mailbox, &subject, &text).await?;
        }
        let absence = read(&mut tx, &mailbox).await?;
        tx.commit().await?;
        Ok(AbsenceOf { absence })
    }

    pub(crate) async fn tell(
        &self,
        tx: &mut ScopedTx,
        mailbox: &Mailbox,
        subject: &str,
        text: &str,
    ) -> Result<(), MailboxError> {
        let path = format!("/mailboxes/{}", mailbox.id);
        let customer = mailbox.customer;
        tell_administrators(tx.conn(), &self.auth, customer, subject, text, &path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;

    fn new(subject: &str, text: &str) -> NewAbsence {
        NewAbsence {
            subject: subject.into(),
            text: text.into(),
            starts_at: None,
            ends_at: None,
            replace_filters: false,
        }
    }

    fn field(new: NewAbsence) -> Option<&'static str> {
        match new.checked(NOW) {
            Ok(_) => None,
            Err(MailboxError::Invalid { field, .. }) => Some(field),
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn texts_fit_the_mail_server() {
        assert_eq!(field(new("Away", "Back soon")), None);
        for subject in ["", "  ", "a\nBcc: b", &"a".repeat(201), &"अ".repeat(171)] {
            assert_eq!(field(new(subject, "x")), Some("subject"), "{subject}");
        }
        assert_eq!(field(new(&"अ".repeat(170), &"अ".repeat(682))), None);
        for text in ["", "\n \n", "a\0", &"a".repeat(2048), &"अ".repeat(683)] {
            assert_eq!(field(new("x", text)), Some("text"), "{text}");
        }
        let kept = new(" Away ", "\none\r\ntwo\n").checked(NOW).unwrap();
        assert_eq!((&*kept.subject, &*kept.text), ("Away", "one\ntwo"));
    }

    #[test]
    fn whole_days_have_no_times() {
        let days = |start, end| times(Some(NOW + start), Some(NOW + end));
        let midnight = Duration::minutes(18 * 60 + 30);
        assert_eq!(
            days(midnight, midnight + Duration::days(3)),
            "First day: 2 Jan 1970\nLast day: 4 Jan 1970"
        );
        assert_eq!(
            days(Duration::ZERO, Duration::HOUR),
            "Start: 1 Jan 1970, 05:30 Indian time\nEnd: 1 Jan 1970, 06:30 Indian time"
        );
        assert_eq!(
            times(None, None),
            "Start: at once\nEnd: when somebody turns it off"
        );
    }

    #[test]
    fn the_end_comes_after_the_start_and_after_now() {
        let between = |start: Option<OffsetDateTime>, end: Option<OffsetDateTime>| {
            field(NewAbsence {
                starts_at: start,
                ends_at: end,
                ..new("x", "x")
            })
        };
        let day = Duration::DAY;
        assert_eq!(between(None, Some(NOW + day)), None);
        assert_eq!(between(Some(NOW - day), Some(NOW + day)), None);
        assert_eq!(between(Some(NOW + day), None), None);
        assert_eq!(between(None, Some(NOW)), Some("ends_at"));
        assert_eq!(
            between(Some(NOW - day), Some(NOW - Duration::HOUR)),
            Some("ends_at")
        );
        assert_eq!(between(Some(NOW + day), Some(NOW + day)), Some("ends_at"));
        assert_eq!(between(None, Some(NOW + day * 367)), Some("ends_at"));
        assert_eq!(between(Some(NOW + day * 367), None), Some("starts_at"));
        let exact = NewAbsence {
            ends_at: Some(NOW + Duration::milliseconds(5500)),
            ..new("x", "x")
        };
        assert_eq!(
            exact.checked(NOW).unwrap().ends_at,
            Some(NOW + Duration::seconds(5))
        );
    }
}
