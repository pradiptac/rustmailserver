//! What only matters if the platform itself went back: money, documents, sessions and
//! emails.

use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{NoteKind, Run, Step},
};

/// Half of what a series can hold.
const MOST_LEFT_OUT: i32 = 500_000;

impl Run<'_> {
    pub async fn platform(&mut self, since: OffsetDateTime) -> Result<(), RecoveryError> {
        // After an earlier restore, numbers were given that this moment does not know: more
        // than one jump away.
        let times = self.situation.times_back();
        let jump = self.options.series_jump.saturating_mul(times);
        let jump = jump.clamp(1, MOST_LEFT_OUT);
        self.step("documents", async |step| numbers(step, jump, since).await)
            .await?;
        self.step("money", async |step| money(step, since).await)
            .await?;
        self.step("people", async |step| people(step, since).await)
            .await?;
        self.step("emails", async |step| emails(step, since).await)
            .await
    }
}

/// A number must never be given twice, and nobody knows which were given after the last
/// backup. All kinds, because the first one of a year may have been among them.
async fn numbers(step: &mut Step, jump: i32, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let series = sqlx::query!(
        r#"WITH years AS (
               SELECT DISTINCT extract(year FROM day - interval '3 months')::smallint AS year
               FROM unnest(ARRAY[billing.today(), ($2::timestamptz AT TIME ZONE 'Asia/Kolkata')::date]) day
           )
           INSERT INTO billing.number_series AS s (kind, fiscal_year, last_number)
           SELECT k.kind, y.year, $1
           FROM unnest(ARRAY['invoice', 'credit_note', 'receipt_voucher', 'refund_voucher']) k(kind),
                years y
           ORDER BY 1, 2
           ON CONFLICT (kind, fiscal_year) DO UPDATE SET last_number = s.last_number + $1
           RETURNING kind, fiscal_year, last_number"#,
        jump,
        since
    )
    .fetch_all(step.conn())
    .await?;
    for one in series {
        let name = format!("{} {}", one.kind, one.fiscal_year);
        step.changed(
            "numbers_left_out",
            ("platform", Uuid::nil()),
            &name,
            format!(
                "{} of the financial year {}: the numbers {} to {} are left out. Documents with \
                 them may have been sent after the last backup. Tell the accountant.",
                one.kind,
                one.fiscal_year,
                one.last_number - jump + 1,
                one.last_number
            ),
        )
        .await?;
    }
    Ok(())
}

/// What nobody but a person knows.
async fn money(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    for question in [
        "Which payments by bank transfer were entered by hand, and which credits, debits and \
         credit limits of wallets were changed? Enter them once more.",
        "Which refunds were asked for? Those that Razorpay has made are found by the comparison of \
         the payments. The others have to be asked for once more.",
        "Were there disputes at Razorpay? Look there; their notifications were lost.",
        "Which orders, plans, prices and tax settings were changed? They are as before.",
    ] {
        step.check(format!("After {since}: {question}"));
    }
    let last = sqlx::query!(
        r#"SELECT l.created_at, l.kind, l.credit_minor - l.debit_minor AS "amount!", r.name
           FROM reseller.wallet_ledger l JOIN reseller.resellers r ON r.id = l.reseller_id
           WHERE l.kind IN ('manual_payment', 'manual_credit', 'manual_debit')
           ORDER BY l.created_at DESC LIMIT 1"#
    )
    .fetch_optional(step.conn())
    .await?;
    if let Some(last) = last {
        step.check(format!(
            "The last entry by hand that is still there: {} of {}.{:02} INR for {} at {}.",
            last.kind,
            last.amount / 100,
            (last.amount % 100).abs(),
            last.name,
            last.created_at
        ));
    }
    let wrong = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM reseller.reseller_wallets w
           WHERE balance_minor <> (SELECT coalesce(sum(credit_minor - debit_minor), 0)
                                   FROM reseller.wallet_ledger l WHERE l.reseller_id = w.reseller_id)"#
    )
    .fetch_one(step.conn())
    .await?;
    if wrong > 0 {
        step.note(
            NoteKind::Decide,
            format!("THE BOOKS DO NOT BALANCE: {wrong} wallets differ from their entries."),
        );
    }
    Ok(())
}

async fn people(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    // Whoever signed out or was thrown out after the backup would be in again.
    let sessions = sqlx::query!(
        "UPDATE identity.user_sessions SET revoked_at = now(), revoke_reason = 'restored'
         WHERE revoked_at IS NULL"
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    let links = sqlx::query!(
        "UPDATE identity.user_tokens SET used_at = now()
         WHERE used_at IS NULL AND purpose = 'password_reset'"
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    step.changed(
        "sessions_ended",
        ("platform", Uuid::nil()),
        "all",
        format!("{sessions} sessions and {links} links for a new password have ended."),
    )
    .await?;
    // Support access has ended with them, see 0026_support_and_usage.sql.
    step.check(format!(
        "Support staff: which customers they opened after {since} is not known any more. If it \
         matters, ask them. The rest of the audit log of that time is lost as well."
    ));
    step.check(format!(
        "Messages that were sent after {since} are not all counted, so the usage of \
         that day is too low, and days between are missing. No invoice depends on it."
    ));
    step.check(format!(
        "After {since}: passwords of the portals, two-step sign-in and rights that were changed are \
         as before, and users who were blocked can sign in again. Who was that?"
    ));
    step.check(format!(
        "After {since}: resellers who were closed or suspended, brands, and names, contact and \
         billing data that were changed are as before. Which ones? A name or address that somebody \
         had removed is there again."
    ));
    let invitations = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM identity.user_tokens
           WHERE used_at IS NULL AND purpose = 'invitation' AND expires_at > now()"#
    )
    .fetch_one(step.conn())
    .await?;
    if invitations > 0 {
        step.check(format!(
            "{invitations} invitations can be accepted, also those that were cancelled or accepted \
             after the last backup."
        ));
    }
    mailbox_owners(step, since).await?;
    let keys = sqlx::query!(
        "SELECT k.name, u.email FROM identity.api_keys k JOIN identity.users u ON u.id = k.user_id
         WHERE k.revoked_at IS NULL AND (k.expires_at IS NULL OR k.expires_at > now())
         ORDER BY u.email, k.name"
    )
    .fetch_all(step.conn())
    .await?;
    for key in keys {
        step.check(format!(
            "API key {} of {} works. If it was revoked after the last backup, revoke it once more. \
             Keys made after it no longer work.",
            key.name, key.email
        ));
    }
    Ok(())
}

/// A link that was used, cancelled or replaced after the backup would open a mailbox again.
async fn mailbox_owners(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let links = sqlx::query!("UPDATE mail.mailbox_links SET used_at = now() WHERE used_at IS NULL")
        .execute(step.conn())
        .await?
        .rows_affected();
    // Nor may one that was over end what the owner has set up since.
    sqlx::query!("DELETE FROM mail.mailbox_sessions")
        .execute(step.conn())
        .await?;
    sqlx::query!(
        "UPDATE mail.mailbox_security SET step = NULL, step_id = NULL, sealed_secret = NULL,
             password_hash = NULL, new_password = false, step_until = NULL
         WHERE step IS NOT NULL"
    )
    .execute(step.conn())
    .await?;
    // Then the portals say that they have expired, and offer to send them again.
    let invited = sqlx::query!(
        "UPDATE mail.mailboxes SET invitation_expires_at = now() WHERE invitation_expires_at > now()"
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    // Its owner may have undone the change since.
    let waiting = sqlx::query!(
        "DELETE FROM mail.mailbox_recovery WHERE usable_from > $1",
        since
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if links + invited + waiting > 0 {
        let text = format!(
            "{links} links and codes for owners of mailboxes have ended. {invited} of their \
             invitations have to be sent again, unless the owner has chosen a password since. \
             {waiting} private addresses that did not work yet were removed."
        );
        step.changed(
            "mailbox_links_ended",
            ("platform", Uuid::nil()),
            "all",
            text,
        )
        .await?;
    }
    step.check(format!(
        "After {since}: what companies changed about two-step sign-in, allowed networks and phones \
         of their mailboxes, and which mailboxes are exempt, is as before. Ask those who may have \
         changed it: a mailbox may be open from more networks or to more phones than its company \
         wants, or wait for two-step sign-in without need."
    ));
    let codes = sqlx::query_scalar!(
        r#"SELECT count(DISTINCT mailbox_id) AS "count!" FROM mail.mailbox_recovery_codes
           WHERE used_at IS NULL"#
    )
    .fetch_one(step.conn())
    .await?;
    if codes > 0 {
        step.check(format!(
            "{codes} owners of mailboxes have recovery codes for two-step sign-in. Codes that were \
             used or replaced after {since} work again, together with the password. Ask owners who \
             did that to make new ones."
        ));
    }
    let addresses =
        sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM mail.mailbox_recovery"#)
            .fetch_one(step.conn())
            .await?;
    if addresses > 0 {
        step.check(format!(
            "{addresses} mailboxes have a private address for a forgotten password. One that was \
             changed or removed after {since} is as before. If somebody removed one because the \
             mailbox was stolen, remove it again."
        ));
    }
    Ok(())
}

/// Most were sent within seconds, so they went out after the last backup. A missing email
/// does less harm than one that comes twice and refers to something that has changed.
async fn emails(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let dropped = sqlx::query!(
        "WITH dropped AS (
             UPDATE identity.outgoing_emails SET status = 'failed', payload = NULL,
                 finished_at = now(), last_error = 'not_sent_after_restore'
             WHERE status = 'queued' AND created_at <= $1 RETURNING user_id, created_at
         )
         SELECT u.id AS \"user?\", d.created_at AS \"created_at!\", u.email AS \"email?\" FROM dropped d
         LEFT JOIN identity.users u ON u.id = d.user_id ORDER BY d.created_at",
        since
    )
    .fetch_all(step.conn())
    .await?;
    for email in dropped {
        let to = email.email.unwrap_or_else(|| "somebody".into());
        let resource = match email.user {
            Some(user) => ("user", user),
            None => ("platform", Uuid::nil()),
        };
        step.changed(
            "email_not_sent",
            resource,
            &to,
            format!(
                "An email to {to} from {} waited to be sent. It probably was, so it is not sent \
                 again.",
                email.created_at
            ),
        )
        .await?;
    }
    selling_portal(step, since).await
}

/// The other portal has most of what waited in the backup: sent again it would tell of something
/// that may be over. The entry that the restore is finished makes a message of its own, and that
/// one asks it to compare everything.
async fn selling_portal(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let dropped = sqlx::query!(
        "UPDATE infrastructure.webhook_messages
         SET state = 'given_up', finished_at = now(), problem = 'restored'
         WHERE state = 'waiting' AND at <= $1",
        since
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if dropped > 0 {
        step.changed(
            "selling_portal_not_told",
            ("platform", Uuid::nil()),
            "all",
            format!(
                "{dropped} messages to the selling portal waited to be sent. Most probably were, \
                 so they are not sent again."
            ),
        )
        .await?;
    }
    let receiver = sqlx::query_scalar!("SELECT id FROM infrastructure.webhook_receiver")
        .fetch_optional(step.conn())
        .await?;
    step.check(if receiver.is_some() {
        format!(
            "The address of the selling portal for messages, and their secret, are as they were at \
             {since}. If one was changed since, change it again. Then let the selling portal \
             compare its customers, plans and totals with ours (docs/19-selling-portal.md)."
        )
    } else {
        format!(
            "If another portal sells: let it compare its customers, plans and totals with ours \
             (docs/19-selling-portal.md). If its address for messages was entered after {since}, \
             enter it again."
        )
    });
    Ok(())
}
