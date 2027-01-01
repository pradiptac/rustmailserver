//! Emails about sign-ins to mailboxes: from a country that is new for one, and of a program that
//! keeps trying from a network that the company does not allow. And before the mail server shuts
//! a whole office out.
//!
//! The intake of the mail log counts; here is decided what is worth an email. Nothing is ever
//! blocked because of a country: it is a guess, and people travel. Each email and the time of
//! it are stored together, so neither a second worker nor one that is killed sends it again.

use resellermail_audit::Action;
use resellermail_auth::{AccountEmails, moment};
use resellermail_core::{Client, CustomerId};
use resellermail_countries::name;
use resellermail_mail_log::Way;
use resellermail_notifications::Validity;
use resellermail_rbac::{Identity, Permission, Tenant};
use resellermail_tenants::resolve_customer;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, MailboxError, Mailboxes,
    told::{Post, outsider, tell_administrators, tell_administrators_by},
};

/// Mailboxes, and companies, that one run writes to. See `full.rs`.
const AT_ONCE: usize = 20;
/// New countries that one run looks at.
const JUDGED_AT_ONCE: i64 = 1000;
/// So many are named in the email to the administrators.
const NAMED: usize = 50;
/// So many refusals within one hour are a program, and not a person who tries.
const STUBBORN: i32 = 20;
/// So many refusals of one address within one hour of the clock, over all mailboxes. At 100 the
/// mail server shuts it out (`BANS` of `scripts/stalwart_bootstrap.py`).
const NEAR_A_BAN: i64 = 50;
/// A warning that could not be delivered for two days says nothing any more.
const USEFUL: Validity = Validity {
    minutes: 2 * 24 * 60,
    link: None,
};

fn by(way: &str) -> &'static str {
    match Way::parse(way) {
        Some(Way::Webmail) => "in the webmail",
        Some(Way::Imap) => "with a mail program (IMAP)",
        Some(Way::Pop3) => "with a mail program (POP3)",
        Some(Way::Sending) => "with a mail program (sending)",
        Some(Way::Other) | None => "with a program",
    }
}

struct New {
    address: String,
    country: String,
    way: String,
    at: OffsetDateTime,
}

fn owner_text(address: &str, new: &[New]) -> String {
    let lines: Vec<String> = new
        .iter()
        .map(|one| {
            format!(
                "{}, {}, {}",
                name(&one.country),
                moment(one.at),
                by(&one.way)
            )
        })
        .collect();
    format!(
        "Somebody signed in to your mailbox {address} from a country that is new for it:\n\n{}\n\n\
         If this was you, for example on a journey, there is nothing to do. We guess the country \
         by the network address, which can be wrong, for example with a VPN.\n\n\
         If this was not you, somebody knows your password. Ask the person who looks after the \
         mailboxes in your company for a new one at once.\n\n\
         You get this email at most once a day. It has no link, and nobody needs your password \
         for this.\n",
        lines.join("\n")
    )
}

fn list(mut lines: Vec<String>) -> String {
    let more = lines.len().saturating_sub(NAMED);
    lines.truncate(NAMED);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    lines.join("\n")
}

/// All of it, one after the other. Never `true`, so that the next ones wait for the next run.
pub async fn warn_about_sign_ins(emails: &AccountEmails) -> Result<bool, MailboxError> {
    judge(emails).await?;
    for _ in 0..AT_ONCE {
        if !warn_owner(emails).await? {
            break;
        }
    }
    for _ in 0..AT_ONCE {
        if !warn_administrators(emails).await? {
            break;
        }
    }
    for _ in 0..AT_ONCE {
        if !tell_owner_of_refusals(emails).await? {
            break;
        }
    }
    for _ in 0..AT_ONCE {
        if !tell_administrators_of_refusals(emails).await? {
            break;
        }
    }
    for _ in 0..AT_ONCE {
        if !tell_of_a_ban(emails).await? {
            break;
        }
    }
    Ok(false)
}

/// Whether a new country is worth a warning. Not in the first 14 days of a mailbox, and not if
/// three colleagues have used theirs from there for longer than that: the company works there
/// then. Colleagues who are new there as well do not count, because whoever steals one password
/// often has several. What the log learned later than a week after it is too old for an email.
async fn judge(emails: &AccountEmails) -> Result<(), MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    sqlx::query!(
        "WITH due AS (
             SELECT n.mailbox_id, n.country FROM trace.sign_in_countries n
             JOIN customer.customers c ON c.id = n.customer_id AND c.countries_since IS NOT NULL
             -- By then the mail server has taken back what it had to.
             WHERE NOT n.judged AND n.new_at < now() - interval '2 minutes'
               AND infrastructure.time_is_sure()
             ORDER BY 1, 2 LIMIT $1 FOR UPDATE OF n SKIP LOCKED
         ), worth AS (
             SELECT n.mailbox_id, n.country,
                 coalesce((SELECT r.country_warnings FROM customer.sign_in_rules r
                           WHERE r.customer_id = n.customer_id), true)
                 AND n.new_at > now() - interval '7 days'
                 AND EXISTS (SELECT 1 FROM mail.mailboxes m
                             WHERE m.id = n.mailbox_id AND m.kind = 'person' AND m.status <> 'deleted')
                 AND EXISTS (SELECT 1 FROM trace.sign_in_countries o
                             WHERE o.mailbox_id = n.mailbox_id AND o.country <> n.country
                               AND o.first_at <= n.new_at - interval '14 days')
                 AND (SELECT count(*) FROM trace.sign_in_countries o
                      WHERE o.customer_id = n.customer_id AND o.country = n.country
                        AND o.mailbox_id <> n.mailbox_id
                        AND o.first_at <= n.new_at - interval '14 days'
                        AND o.last_at > n.new_at - interval '180 days') < 3 AS yes
             FROM trace.sign_in_countries n JOIN due USING (mailbox_id, country)
         )
         UPDATE trace.sign_in_countries n
         SET judged = true, warn_owner = w.yes, warn_administrators = w.yes
         FROM worth w WHERE n.mailbox_id = w.mailbox_id AND n.country = w.country",
        JUDGED_AT_ONCE
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Into the mailbox, and to the private address: a thief can delete the first one.
async fn write_to_owner(
    conn: &mut PgConnection,
    emails: &AccountEmails,
    customer: Uuid,
    mailbox: Uuid,
    subject: &str,
    text: &str,
) -> Result<(), MailboxError> {
    let to = sqlx::query_scalar!(
        r#"SELECT v.address AS "address!" FROM mail.mailbox_details v
           WHERE v.id = $1 AND v.state = 'active' AND v.access IN ('full', 'no_sending')
             AND NOT v.domain_suspended
           UNION ALL
           -- A new one counts after a week. Until then the one from before, which the owner had.
           SELECT x.email FROM (
               SELECT CASE WHEN r.usable_from <= now() THEN r.email ELSE r.former_email END AS email
               FROM mail.mailbox_recovery r WHERE r.mailbox_id = $1) x
           WHERE x.email IS NOT NULL"#,
        mailbox
    )
    .fetch_all(&mut *conn)
    .await?;
    let post = Post::of(conn, emails, customer).await?;
    for address in to {
        post.send(conn, &address, subject, text.to_owned(), Some(USEFUL))
            .await?;
    }
    Ok(())
}

async fn warn_owner(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let mailbox = sqlx::query!(
        r#"UPDATE mail.mailboxes m SET countries_told_at = now()
           WHERE m.id = (
               SELECT m.id FROM mail.mailboxes m
               WHERE m.id IN (SELECT mailbox_id FROM trace.sign_in_countries WHERE warn_owner)
                 AND (m.countries_told_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
                 AND infrastructure.time_is_sure()
               LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED)
           RETURNING m.id, m.customer_id"#
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(mailbox) = mailbox else {
        return Ok(false);
    };
    let new = taken(tx.conn(), Whom::Owner(mailbox.id)).await?;
    if let Some(first) = new.first() {
        let text = owner_text(&first.address, &new);
        let subject = "Sign-in to your mailbox from a new country";
        let (customer, id) = (mailbox.customer_id, mailbox.id);
        write_to_owner(tx.conn(), emails, customer, id, subject, &text).await?;
    }
    tx.commit().await?;
    tracing::info!(mailbox_id = %mailbox.id, countries = new.len(), "a mailbox has a new country");
    Ok(true)
}

enum Whom {
    Owner(Uuid),
    Administrators(Uuid),
}

/// What waits for an email, which has it from now on.
async fn taken(conn: &mut PgConnection, whom: Whom) -> Result<Vec<New>, sqlx::Error> {
    let (mailbox, customer) = match whom {
        Whom::Owner(id) => (Some(id), None),
        Whom::Administrators(id) => (None, Some(id)),
    };
    let mut new = sqlx::query_as!(
        New,
        r#"UPDATE trace.sign_in_countries n
           SET warn_owner = n.warn_owner AND $1::uuid IS NULL,
               warn_administrators = n.warn_administrators AND $2::uuid IS NULL
           FROM mail.mailbox_details v
           WHERE v.id = n.mailbox_id
             AND ((n.mailbox_id = $1 AND n.warn_owner)
               OR (n.customer_id = $2 AND n.warn_administrators))
           RETURNING v.address AS "address!", n.country, n.way, n.new_at AS at"#,
        mailbox,
        customer
    )
    .fetch_all(conn)
    .await?;
    new.sort_by(|a, b| (&a.address, a.at).cmp(&(&b.address, b.at)));
    Ok(new)
}

/// One summary a day for each company.
async fn warn_administrators(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query_scalar!(
        "UPDATE customer.customers SET countries_told_at = now()
         WHERE id = (
             SELECT c.id FROM customer.customers c
             WHERE c.id IN (SELECT customer_id FROM trace.sign_in_countries WHERE warn_administrators)
               AND (c.countries_told_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
               AND infrastructure.time_is_sure()
             LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED)
         RETURNING id"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(customer) = customer else {
        return Ok(false);
    };
    let new = taken(tx.conn(), Whom::Administrators(customer)).await?;
    if !new.is_empty() {
        let lines = new.iter().map(|one| {
            let country = name(&one.country);
            format!(
                "{}: {country}, {}, {}",
                one.address,
                moment(one.at),
                by(&one.way)
            )
        });
        let text = format!(
            "Somebody signed in to these mailboxes from a country that is new for them:\n\n{}\n\n\
             The owners got an email as well. If one of them was not there, somebody else knows \
             the password: set a new one at once.\n\n\
             We guess the country by the network address, which can be wrong, for example with a \
             VPN. Nothing was blocked. You get this email at most once a day.\n\n\
             You find the mailboxes in your portal, and can switch these emails off there:",
            list(lines.collect())
        );
        let subject = "Sign-ins from a new country";
        tell_administrators_by(tx.conn(), emails, customer, subject, &text, "/mailboxes").await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Only as long as the company limits the networks of this mailbox. The count begins again, so
/// that a program which has stopped is not reported a second time tomorrow.
async fn tell_owner_of_refusals(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let found = sqlx::query!(
        r#"WITH due AS (
               SELECT w.mailbox_id, w.way FROM trace.wrong_networks w
               JOIN mail.mailboxes m ON m.id = w.mailbox_id
               WHERE w.count >= $1 AND w.last_at > now() - interval '1 day'
                 AND (w.told_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
                 AND m.status <> 'deleted'
                 AND mail.networks_of(m.customer_id, m.networks_exempt) <> '{}'
                 AND infrastructure.time_is_sure()
               LIMIT 1 FOR UPDATE OF w SKIP LOCKED)
           UPDATE trace.wrong_networks w
           SET told_at = now(), warn_administrators = true, count = 0
           FROM due, mail.mailbox_details v
           WHERE w.mailbox_id = due.mailbox_id AND v.id = due.mailbox_id
           RETURNING w.mailbox_id, v.customer_id AS "customer!", v.address AS "address!", w.way"#,
        STUBBORN
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(found) = found else {
        return Ok(false);
    };
    let text = format!(
        "A program tries again and again to open your mailbox {}, {}, with the right password. \
         It is refused, because your company allows sign-ins only from certain networks, and \
         this one is not among them.\n\n\
         If it is your own phone or computer, there is nothing wrong with it. It works again in \
         a network of your company. Until then, switch the mailbox off in the settings of the \
         program: otherwise the mail server can block the whole network that it is in for an \
         hour, for everybody there.\n\n\
         If you use no such program, somebody else knows your password. Ask the person who looks \
         after the mailboxes in your company for a new one at once.\n\n\
         You get this email at most once a day. It has no link, and nobody needs your password \
         for this.\n",
        found.address,
        by(&found.way)
    );
    let subject = "A program cannot open your mailbox from where it is";
    let (customer, id) = (found.customer, found.mailbox_id);
    write_to_owner(tx.conn(), emails, customer, id, subject, &text).await?;
    tx.commit().await?;
    tracing::info!(mailbox_id = %id, "a program keeps trying from a network that is not allowed");
    Ok(true)
}

async fn tell_administrators_of_refusals(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query_scalar!(
        "UPDATE customer.customers SET networks_told_at = now()
         WHERE id = (
             SELECT c.id FROM customer.customers c
             WHERE c.id IN (SELECT customer_id FROM trace.wrong_networks WHERE warn_administrators)
               AND (c.networks_told_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
               AND infrastructure.time_is_sure()
             LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED)
         RETURNING id"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(customer) = customer else {
        return Ok(false);
    };
    let mut lines = sqlx::query!(
        r#"UPDATE trace.wrong_networks w SET warn_administrators = false
           FROM mail.mailbox_details v
           WHERE v.id = w.mailbox_id AND w.customer_id = $1 AND w.warn_administrators
           RETURNING v.address AS "address!", w.way"#,
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    lines.sort_by(|a, b| a.address.cmp(&b.address));
    if !lines.is_empty() {
        let lines = lines
            .iter()
            .map(|one| format!("{}, {}", one.address, by(&one.way)));
        let text = format!(
            "Programs try again and again to open these mailboxes from a network that your \
             company does not allow:\n\n{}\n\n\
             They use the right password and are refused. Most often it is the phone of the \
             owner, who got an email as well. If the owner does not know the program, somebody \
             else knows the password: set a new one at once.\n\n\
             If somebody has to work from everywhere, exempt the mailbox from the networks, or \
             add the network. After too many refusals the mail server blocks an address for an \
             hour, for everybody there. You get this email at most once a day.\n\n\
             You find the mailboxes in your portal:",
            list(lines.collect())
        );
        let subject = "Programs are refused because of their network";
        tell_administrators_by(tx.conn(), emails, customer, subject, &text, "/mailboxes").await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Before the mail server shuts an address out, and with it everybody there. Once for each
/// company, address and hour. Only companies whose people are at that address: with the right
/// password they were refused there just now, or got in during the last 30 days. Otherwise
/// everybody who guesses passwords could send emails to all administrators.
async fn tell_of_a_ban(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let found = sqlx::query!(
        r#"WITH near AS (
               SELECT hour, address FROM trace.refused_addresses
               WHERE hour > now() - interval '2 hours' AND infrastructure.time_is_sure()
               GROUP BY 1, 2
               HAVING sum(count) >= $1 AND max(last_at) > now() - interval '1 hour'
           ), due AS (
               SELECT r.hour, r.address, r.customer_id FROM trace.refused_addresses r
               JOIN near USING (hour, address)
               WHERE r.told_at IS NULL AND (r.networks > 0 OR EXISTS (
                   SELECT 1 FROM trace.sign_ins s
                   WHERE s.customer_id = r.customer_id AND s.result = 'ok'
                     AND s.day >= (now() AT TIME ZONE 'UTC')::date - 30
                     AND s.address <<= r.address))
               LIMIT 1 FOR UPDATE OF r SKIP LOCKED)
           UPDATE trace.refused_addresses r SET told_at = now() FROM due
           WHERE r.hour = due.hour AND r.address = due.address AND r.customer_id = due.customer_id
           RETURNING r.hour, r.address, r.customer_id, r.count, r.networks"#,
        NEAR_A_BAN
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(found) = found else {
        return Ok(false);
    };
    let mailboxes = sqlx::query!(
        r#"SELECT DISTINCT v.address AS "address!", s.way FROM trace.sign_ins s
           JOIN mail.mailbox_details v ON v.id = s.mailbox_id AND v.customer_id = $1
           WHERE s.customer_id = $1 AND s.result IN ('wrong_password', 'wrong_network')
             AND s.day = ($3::timestamptz AT TIME ZONE 'UTC')::date
             AND s.address <<= $2 AND s.last_at >= $3
           ORDER BY 1, 2"#,
        found.customer_id,
        found.address,
        found.hour
    )
    .fetch_all(tx.conn())
    .await?;
    let lines = mailboxes
        .iter()
        .map(|one| format!("{}, {}", one.address, by(&one.way)))
        .collect();
    let (address, place) = if found.address.is_ipv4() {
        (found.address.ip().to_string(), "address")
    } else {
        (found.address.to_string(), "network")
    };
    let (count, networks) = (found.count, found.networks);
    let text = ban_text(
        &address,
        place,
        moment(found.hour),
        (count, networks),
        lines,
    );
    let subject = "Your people could soon be unable to open their mail";
    let customer = found.customer_id;
    tell_administrators_by(tx.conn(), emails, customer, subject, &text, "/mailboxes").await?;
    tx.commit().await?;
    tracing::info!(customer_id = %customer, "an address is near a ban by the mail server");
    Ok(true)
}

/// Only what happened at the mailboxes of this company: other companies can be at the same
/// address, and nobody may learn that.
fn ban_text(
    address: &str,
    place: &str,
    since: String,
    (count, networks): (i32, i32),
    mailboxes: Vec<String>,
) -> String {
    let mut causes = Vec::new();
    if networks > 0 {
        causes.push(
            "- Your company allows sign-ins only from certain networks, and this one is not \
             among them. If it is your office, add it to the list: Account, Sign-in rules.",
        );
    }
    if count > networks {
        causes.push(
            "- A program has a wrong password, most often a phone or computer with an old one. \
             Enter the new one there, or switch the mailbox off in it.",
        );
    }
    let mailboxes = if mailboxes.is_empty() {
        String::new()
    } else {
        format!(
            "These mailboxes were to be opened:\n\n{}\n\n",
            list(mailboxes)
        )
    };
    format!(
        "Since {since} the mail server has refused programs at the {place} {address} again and \
         again, {count} times at mailboxes of your company.\n\n\
         After too many refusals within an hour it blocks the {place} for an hour. Then nobody \
         there can open mail, neither with a program nor in the webmail, also people who did \
         nothing wrong.\n\n{mailboxes}\
         What to do:\n\n{}\n\n\
         A block that has begun does not end when you correct this. It ends by itself after an \
         hour. Until then mail can be opened from another network, for example that of a phone.\n\n\
         You get this email at most once an hour for each {place}.\n\n\
         You find the mailboxes in your portal:",
        causes.join("\n")
    )
}

impl Mailboxes {
    /// Whether the people of a company are told about sign-ins from a new country.
    pub async fn country_warnings(
        &self,
        actor: &Identity,
        customer: CustomerId,
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let on = warnings(tx.conn(), customer).await?;
        tx.commit().await?;
        Ok(on)
    }

    /// Off: also what waits for an email is forgotten. The countries are still noted, so that
    /// nobody has to learn them again.
    pub async fn set_country_warnings(
        &self,
        actor: &Identity,
        customer: CustomerId,
        on: bool,
        client: &Client,
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let id = customer.as_uuid();
        sqlx::query!(
            "INSERT INTO customer.sign_in_rules (customer_id) VALUES ($1) ON CONFLICT DO NOTHING",
            id
        )
        .execute(tx.conn())
        .await?;
        let before = sqlx::query_scalar!(
            "SELECT country_warnings FROM customer.sign_in_rules WHERE customer_id = $1 FOR UPDATE",
            id
        )
        .fetch_one(tx.conn())
        .await?;
        if before == on {
            tx.commit().await?;
            return Ok(on);
        }
        sqlx::query!(
            "UPDATE customer.sign_in_rules SET country_warnings = $2, updated_at = now()
             WHERE customer_id = $1",
            id,
            on
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: id,
            client,
        };
        let detail = json!({"enabled": on});
        entry
            .record(&mut tx, Action::SignInCountriesChanged, detail)
            .await?;
        let mut tx = tx.into_system().await?;
        if !on {
            sqlx::query!(
                "UPDATE trace.sign_in_countries SET warn_owner = false, warn_administrators = false
                 WHERE customer_id = $1 AND (warn_owner OR warn_administrators)",
                id
            )
            .execute(tx.conn())
            .await?;
        }
        if let Some(who) = outsider(actor) {
            let now = if on { "on" } else { "off" };
            let text = format!(
                "Somebody at {who} switched the emails about sign-ins from a new country {now} \
                 for your company. They warn the owners of mailboxes, you, and everybody with an \
                 account in the portal.\n\n\
                 If you did not ask for this, ask {who} for the reason. You can change it \
                 yourself at any time.\n\n\
                 You find it in your audit log as well:"
            );
            let subject = format!("Warnings about new countries are {now}");
            tell_administrators(tx.conn(), &self.auth, id, &subject, &text, "").await?;
        }
        tx.commit().await?;
        Ok(on)
    }
}

async fn warnings(conn: &mut PgConnection, customer: CustomerId) -> Result<bool, sqlx::Error> {
    let on = sqlx::query_scalar!(
        "SELECT country_warnings FROM customer.sign_in_rules WHERE customer_id = $1",
        customer.as_uuid()
    )
    .fetch_optional(conn)
    .await?;
    Ok(on.unwrap_or(true))
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn the_owner_reads_when_how_and_from_where() {
        let one = New {
            address: "anna@example.com".into(),
            country: "IN".into(),
            way: "imap".into(),
            at: datetime!(2026-12-28 07:02 UTC),
        };
        let text = owner_text("anna@example.com", &[one]);
        assert!(
            text.contains(
                "\n\nIndia, 28 December 2026 at 07:02 UTC, with a mail program (IMAP)\n\n"
            ),
            "{text}"
        );
        assert!(!text.contains("http") && !text.contains("  "), "{text}");
    }

    #[test]
    fn a_long_list_is_cut() {
        let text = list((0..60).map(|n| format!("m{n}")).collect());
        assert!(text.ends_with("m49\nand 10 more"));
        assert_eq!(list(vec!["m".into()]), "m");
    }
}
