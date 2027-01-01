//! What a company asks of the owners of its mailboxes, and what its administrators do for them:
//! the rule itself, a link for somebody who cannot get in, and reminders.
//!
//! The database gives each mailbox its date when the rule changes (migration 0055), and the
//! provisioning worker locks it (see [`crate::work`]).

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_auth::AccountEmails;
use resellermail_core::{Client, CustomerId, MailboxId};
use resellermail_notifications::Validity;
use resellermail_rbac::{Identity, Permission, ScopedTx, SystemTx, Tenant};
use resellermail_tenants::{refuse_while_moving, resolve_customer};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, Invited, Mailbox, MailboxError, Mailboxes, SendTo, invalid,
    links::{OWN_ADDRESS, SECURITY, end_links, hint, refusal, without_extension, write_link},
    manage::{find, not_deleted, of_a_person, target},
    own_page::PAGE,
    recovery::owner_addresses,
    told::{Post, outsider},
    words::moment,
};

const FEWEST_DAYS: i16 = 3;
const MOST_DAYS: i16 = 30;
/// From an administrator, who may have to find the owner first.
const LINK_MINUTES: i32 = 24 * 60;
/// Emails with such links in a day for one mailbox.
const LINKS_A_DAY: i64 = 20;
/// The summary names so many mailboxes.
const NAMED: usize = 50;

/// What a company asks of the owners of its mailboxes, and how far they are.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailboxSignInRules {
    /// Days that each owner has to set up two-step sign-in. Absent: it is not asked for.
    pub two_step_days: Option<i16>,
    /// The only networks from which the mailboxes can be opened. Empty: from everywhere.
    pub networks: Vec<String>,
    /// Mailboxes of people: the sum of the next four.
    pub people: i64,
    pub set_up: i64,
    pub missing: i64,
    /// The time is over, and the mailbox waits for its owner.
    pub locked: i64,
    pub exempt: i64,
    pub networks_exempt: i64,
}

impl Mailboxes {
    pub async fn sign_in_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
    ) -> Result<MailboxSignInRules, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let rules = rules_of(&mut tx, customer.as_uuid()).await?;
        tx.commit().await?;
        Ok(rules)
    }

    /// Turning it off opens every mailbox that waits.
    pub async fn set_sign_in_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
        two_step_days: Option<i16>,
        networks: Vec<IpNetwork>,
        client: &Client,
    ) -> Result<MailboxSignInRules, MailboxError> {
        if two_step_days.is_some_and(|days| !(FEWEST_DAYS..=MOST_DAYS).contains(&days)) {
            return Err(invalid("two_step_days", "Enter 3 to 30 days."));
        }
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
        let before = sqlx::query!(
            r#"SELECT mailbox_two_step_days AS days, mailbox_networks AS "networks!"
               FROM customer.sign_in_rules WHERE customer_id = $1 FOR UPDATE"#,
            id
        )
        .fetch_one(tx.conn())
        .await?;
        if before.days == two_step_days && before.networks == networks {
            let rules = rules_of(&mut tx, id).await?;
            tx.commit().await?;
            return Ok(rules);
        }
        sqlx::query!(
            "UPDATE customer.sign_in_rules SET mailbox_two_step_days = $2, mailbox_networks = $3,
                 updated_at = now(),
                 -- The administrators hear when it begins, not of each change.
                 mailbox_start_told = mailbox_start_told AND mailbox_two_step_days IS NOT NULL
             WHERE customer_id = $1",
            id,
            two_step_days,
            &networks
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: id,
            client,
        };
        let texts = |networks: &[IpNetwork]| -> Vec<String> {
            networks.iter().map(ToString::to_string).collect()
        };
        let detail = json!({
            "from": {"two_step_days": before.days, "networks": texts(&before.networks)},
            "to": {"two_step_days": two_step_days, "networks": texts(&networks)},
        });
        let action = Action::MailboxesSignInRulesChanged;
        entry.record(&mut tx, action, detail).await?;
        let rules = rules_of(&mut tx, id).await?;
        let mut tx = tx.into_system().await?;
        if let Some(who) = outsider(actor) {
            let two_step = two_step_days.map_or(
                "Two-step sign-in is not asked for.".to_owned(),
                |days| format!("Two-step sign-in is asked for, and each owner has {days} days to set it up."),
            );
            let from = if networks.is_empty() {
                "The mailboxes can be opened from every network.".to_owned()
            } else {
                format!(
                    "The mailboxes can be opened only from these networks: {}.",
                    rules.networks.join(", ")
                )
            };
            let text = format!(
                "Somebody at {who} changed how the owners of your mailboxes sign in.\n\n{two_step}\n\
                 {from}\n\nIf you did not ask for it, change it back, and ask {who} for the \
                 reason:"
            );
            let post = Post::of(tx.conn(), self.auth.emails(), id).await?;
            let subject = "Rules for signing in to your mailboxes were changed";
            post.tell_managers(tx.conn(), subject, &text, "/mailboxes")
                .await?;
        }
        tx.commit().await?;
        Ok(rules)
    }

    /// A link to the page of owners, for somebody who waits outside or has lost the phone. It
    /// needs the password as well.
    pub async fn two_step_link(
        &self,
        actor: &Identity,
        id: MailboxId,
        to: SendTo,
        client: &Client,
    ) -> Result<Invited, MailboxError> {
        let to = to.parse()?;
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        not_deleted(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        let now = Some(OffsetDateTime::now_utc());
        if refusal(tx.conn(), before.id, now).await?.is_some() {
            return Err(MailboxError::Conflict(
                "This mailbox, its domain or its customer is suspended. Restore it first.",
            ));
        }
        if let Some(email) = to.email() {
            let own = sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT 1 FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
                       WHERE a.mailbox_id = $1 AND a.local_part || '@' || d.name = $2) AS "own!""#,
                before.id,
                without_extension(email)
            )
            .fetch_one(tx.conn())
            .await?;
            if own {
                return Err(invalid("invite.email", OWN_ADDRESS));
            }
        }
        let mut detail = to.detail();
        detail["address"] = json!(before.address);
        let action = Action::MailboxTwoStepLink;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        let sent = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM mail.mailbox_links
               WHERE mailbox_id = $1 AND purpose = 'security'
                 AND created_at BETWEEN now() - interval '1 day' AND now() + interval '10 minutes'"#,
            before.id
        )
        .fetch_one(tx.conn())
        .await?;
        if to.email().is_some() && sent >= LINKS_A_DAY {
            return Err(MailboxError::Conflict(
                "Too many links were sent for this mailbox today. Try again tomorrow, or have \
                 the link shown.",
            ));
        }
        end_links(tx.conn(), before.id, &[SECURITY]).await?;
        let minutes = LINK_MINUTES;
        let token = write_link(tx.conn(), before.id, SECURITY, minutes, to.email()).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), before.customer).await?;
        let link = format!(
            "{}{PAGE}#token={}",
            post.envelope.portal,
            token.token.expose_secret()
        );
        let address = &before.address;
        // Whoever sees the link still needs the password, but the owner should know.
        let how = to.email().map_or_else(
            || "had it shown to pass it on".to_owned(),
            |email| format!("sent it to {}", hint(email)),
        );
        let who = outsider(actor).unwrap_or("an administrator");
        let told = format!(
            "Somebody ({who}) made a link with which two-step sign-in can be set up for the \
             mailbox {address}, and {how}. It works together with the password of the mailbox, \
             once and for 24 hours.\n\n\
             If you did not ask for it, ask your administrator for the reason.\n"
        );
        let subject = format!("Link for two-step sign-in of {address}");
        for owner in owner_addresses(tx.conn(), before.id, address).await? {
            post.send(tx.conn(), &owner, &subject, told.clone(), None)
                .await?;
        }
        if outsider(actor).is_some() {
            let text = format!("{told}\nYou find the mailbox here:");
            let path = format!("/mailboxes/{}", before.id);
            post.tell_managers(tx.conn(), &subject, &text, &path)
                .await?;
        }
        let shown = match to.email() {
            None => Some(SecretString::from(link)),
            Some(email) => {
                let text = format!(
                    "Your administrator sent you this link, so that you can set up two-step \
                     sign-in for the mailbox {address}. Open it, enter the password of the \
                     mailbox, and scan the code with an app on your phone. The link works once \
                     and for 24 hours:\n{link}\n\n\
                     Please do not pass the link on. If you do not know why you got it, ask your \
                     administrator.\n"
                );
                let validity = Validity {
                    minutes,
                    link: Some(token.hash),
                };
                post.send(tx.conn(), email, &subject, text, Some(validity))
                    .await?;
                None
            }
        };
        tx.commit().await?;
        Ok(Invited {
            mailbox,
            link: shown,
        })
    }

    /// Reminds the owner now. Once a day at most, whoever asks.
    pub(crate) async fn remind(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        not_deleted(&before)?;
        if before.two_step == Some(crate::TwoStepState::On) {
            return Err(MailboxError::Conflict("It has two-step sign-in already."));
        }
        let Some(due) = before.two_step_due_at else {
            return Err(MailboxError::Conflict(
                "Nobody asks for two-step sign-in of this mailbox.",
            ));
        };
        let first = sqlx::query!(
            "UPDATE mail.mailboxes SET two_step_reminded_at = now()
             WHERE id = $1 AND (two_step_reminded_at > now() - interval '1 day') IS NOT TRUE",
            before.id
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if first == 0 {
            return Err(MailboxError::Conflict(
                "The owner was reminded in the last 24 hours.",
            ));
        }
        let detail = json!({"address": before.address});
        let action = Action::MailboxTwoStepReminded;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        let post = Post::of(tx.conn(), self.auth.emails(), before.customer).await?;
        let when = if before.two_step_locked {
            When::Locked
        } else {
            // Whoever was not told in time has one day more.
            When::Until(due.max(OffsetDateTime::now_utc() + time::Duration::DAY))
        };
        remind_owner(&mut tx, &post, before.id, &before.address, when).await?;
        tx.commit().await?;
        Ok(mailbox)
    }
}

async fn rules_of(tx: &mut ScopedTx, customer: Uuid) -> Result<MailboxSignInRules, sqlx::Error> {
    sqlx::query_as!(
        MailboxSignInRules,
        r#"SELECT max(r.mailbox_two_step_days) AS two_step_days,
                  coalesce(max(r.mailbox_networks)::text[], '{}') AS "networks!",
                  count(m.id) AS "people!",
                  count(m.id) FILTER (WHERE m.two_step) AS "set_up!",
                  count(m.id) FILTER (WHERE m.two_step IS NOT TRUE AND NOT m.two_step_locked
                                      AND NOT m.two_step_exempt) AS "missing!",
                  count(m.id) FILTER (WHERE m.two_step IS NOT TRUE AND m.two_step_locked) AS "locked!",
                  count(m.id) FILTER (WHERE m.two_step IS NOT TRUE AND NOT m.two_step_locked
                                      AND m.two_step_exempt) AS "exempt!",
                  count(m.id) FILTER (WHERE m.networks_exempt) AS "networks_exempt!"
           FROM (SELECT $1::uuid AS id) c
           LEFT JOIN customer.sign_in_rules r ON r.customer_id = c.id
           LEFT JOIN mail.mailboxes m ON m.customer_id = c.id AND m.kind = 'person'
               AND m.status <> 'deleted' AND m.purge_at IS NULL"#,
        customer
    )
    .fetch_one(tx.conn())
    .await
}

// Reminders, by the notification worker ------------------------------------------------------

#[derive(Clone, Copy)]
enum When {
    Until(OffsetDateTime),
    Locked,
}

async fn remind_owner(
    tx: &mut SystemTx,
    post: &Post<'_>,
    mailbox: Uuid,
    address: &str,
    when: When,
) -> Result<(), MailboxError> {
    let mut first = None;
    let page = format!("{}{PAGE}", post.envelope.portal);
    let (subject, text) = match when {
        When::Until(due) => (
            format!("Set up two-step sign-in for {address}"),
            format!(
                "Your company asks for two-step sign-in for the mailbox {address}. Please set it \
                 up by {}. It takes a few minutes and an app on your phone:\n{page}\n\n\
                 After that day the password alone no longer opens the mailbox, also not in the \
                 webmail, until you have set it up. Mail still arrives. Phones and mail programs \
                 that use an app password go on, others need one, which you make on the same \
                 page.\n\n\
                 Never tell the code of the app to anybody.\n",
                moment(due)
            ),
        ),
        When::Locked => (
            format!("The mailbox {address} waits for two-step sign-in"),
            format!(
                "Your company asks for two-step sign-in, and the time to set it up for the \
                 mailbox {address} is over. The password alone no longer opens it. Your mail is \
                 all there, and new mail arrives.\n\n\
                 Set it up here, and the mailbox opens at once:\n{page}\n\n\
                 If that page asks you for a link and you do not get one, ask your administrator.\n"
            ),
        ),
    };
    for to in owner_addresses(tx.conn(), mailbox, address).await? {
        let queued = post.queue(tx.conn(), &to, &subject, text.clone(), None);
        let queued = queued.await?;
        // The one into the mailbox comes first.
        first.get_or_insert(queued);
    }
    // Nobody is locked before it has left (`reminders_have_left`).
    sqlx::query!(
        "UPDATE mail.mailboxes SET two_step_mail = $2
         WHERE id = $1 AND two_step_told_at IS NULL AND two_step_mail IS NULL",
        mailbox,
        first
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Since when the owners know of their date: an email that only waits says nothing to them.
async fn reminders_have_left(tx: &mut SystemTx) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes m SET two_step_mail = NULL,
             two_step_told_at = CASE WHEN e.status = 'done' THEN e.finished_at END
         FROM mail.mailboxes w LEFT JOIN identity.outgoing_emails e ON e.id = w.two_step_mail
         WHERE w.two_step_mail IS NOT NULL AND m.id = w.id AND e.status IS DISTINCT FROM 'queued'"
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Reminds one owner: at the start, 7, 3 and 1 days before the end, and when the mailbox is
/// locked. Before that it is once a day at most, whoever reminds. If the time is over and nothing
/// was sent, there is one day more. `false`: nobody has to be told now.
pub async fn remind_owners_of_two_step(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    // A mail server that was not asked yet may know that the owner has it already.
    let next = sqlx::query!(
        r#"WITH next AS (
               SELECT m.id, s.stage FROM mail.mailboxes m
               CROSS JOIN LATERAL (SELECT CASE
                   WHEN m.two_step_locked THEN 0
                   WHEN m.two_step_due_at <= now() AND m.two_step_told_at IS NOT NULL THEN NULL
                   WHEN m.two_step_due_at <= now() + interval '1 day' THEN 1
                   WHEN m.two_step_due_at <= now() + interval '3 days' THEN 3
                   WHEN m.two_step_due_at <= now() + interval '7 days' THEN 7
                   ELSE 30 END::smallint AS stage) s
               WHERE m.two_step_due_at IS NOT NULL AND m.kind = 'person' AND m.two_step = false
                 AND NOT m.two_step_exempt AND m.status = 'active' AND m.purge_at IS NULL
                 AND m.suspension_reason IS NULL
                 AND (s.stage = 0
                      OR (m.two_step_reminded_at > now() - interval '1 day') IS NOT TRUE)
                 AND s.stage IS NOT NULL AND (m.two_step_told IS NULL OR m.two_step_told > s.stage)
                 AND infrastructure.time_is_sure()
               LIMIT 1 FOR NO KEY UPDATE OF m SKIP LOCKED)
           UPDATE mail.mailboxes m SET two_step_told = next.stage,
               two_step_reminded_at = now()
           FROM next, mail.domains d WHERE m.id = next.id AND d.id = m.domain_id
           RETURNING m.id, m.customer_id, m.local_part || '@' || d.name AS "address!",
                     m.two_step_locked,
                     greatest(m.two_step_due_at, now() + interval '1 day') AS "due!""#
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(next) = next else {
        reminders_have_left(&mut tx).await?;
        tx.commit().await?;
        return Ok(false);
    };
    let post = Post::of(tx.conn(), emails, next.customer_id).await?;
    let when = if next.two_step_locked {
        When::Locked
    } else {
        When::Until(next.due)
    };
    remind_owner(&mut tx, &post, next.id, &next.address, when).await?;
    tx.commit().await?;
    Ok(true)
}

/// Tells the administrators of one company when the rule begins, who is about to be locked in 3
/// days, and who is. Once a day at most. `false`: there is nobody to tell.
pub async fn tell_administrators_of_two_step(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let rule = sqlx::query!(
        r#"SELECT r.customer_id, r.mailbox_two_step_days AS "days!", NOT r.mailbox_start_told AS "starts!"
           FROM customer.sign_in_rules r
           WHERE r.mailbox_two_step_days IS NOT NULL AND infrastructure.time_is_sure()
             AND (r.mailbox_summary_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
             AND (NOT r.mailbox_start_told OR EXISTS (
                 SELECT 1 FROM mail.mailboxes m
                 WHERE m.customer_id = r.customer_id AND m.kind = 'person' AND m.two_step = false
                   AND NOT m.two_step_exempt AND m.status = 'active' AND m.purge_at IS NULL
                   AND (m.two_step_locked AND m.two_step_summary IS DISTINCT FROM 0
                        OR m.two_step_summary IS NULL AND m.two_step_due_at > now()
                           AND m.two_step_due_at <= now() + interval '3 days')))
           LIMIT 1 FOR NO KEY UPDATE OF r SKIP LOCKED"#
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(rule) = rule else {
        return Ok(false);
    };
    let customer = rule.customer_id;
    sqlx::query!(
        "UPDATE customer.sign_in_rules SET mailbox_start_told = true, mailbox_summary_at = now()
         WHERE customer_id = $1",
        customer
    )
    .execute(tx.conn())
    .await?;
    let mut waiting = sqlx::query!(
        r#"UPDATE mail.mailboxes m
           SET two_step_summary = CASE WHEN m.two_step_locked THEN 0
                                       WHEN m.two_step_due_at <= now() + interval '3 days' THEN 3
                                  END
           FROM mail.domains d
           WHERE d.id = m.domain_id AND m.customer_id = $1 AND m.kind = 'person'
             AND m.two_step IS NOT TRUE AND NOT m.two_step_exempt AND m.status = 'active'
             AND m.purge_at IS NULL AND m.two_step_due_at IS NOT NULL
           RETURNING m.local_part || '@' || d.name AS "address!", m.two_step_locked AS locked,
                     m.two_step_due_at AS "due!",
                     m.two_step_due_at <= now() + interval '3 days' AS "soon!""#,
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    waiting.sort_by(|one, other| one.address.cmp(&other.address));
    let names = |mine: &dyn Fn(bool, bool) -> bool| -> (usize, String) {
        let mine: Vec<&str> = waiting
            .iter()
            .filter(|one| mine(one.locked, one.soon))
            .map(|one| one.address.as_str())
            .collect();
        let mut text = mine
            .iter()
            .take(NAMED)
            .fold(String::new(), |all, one| all + one + "\n");
        if mine.len() > NAMED {
            text.push_str(&format!("and {} more\n", mine.len() - NAMED));
        }
        (mine.len(), text)
    };
    let (locked, locked_names) = names(&|locked, _| locked);
    let (soon, soon_names) = names(&|locked, soon| soon && !locked);
    let mut text = String::new();
    if rule.starts {
        let missing = waiting.len() - locked;
        text.push_str(&format!(
            "Your company now asks for two-step sign-in for its mailboxes. Each owner has {} \
             days. {missing} have not set it up yet. They get an email in the mailbox, and again \
             7, 3 and 1 days before the end.\n\n",
            rule.days
        ));
    }
    if locked > 0 {
        text.push_str(&format!(
            "The time is over for these mailboxes. The password alone no longer opens them; mail \
             arrives and nothing is lost. Whoever cannot get in needs a link from you, which you \
             make on the page of the mailbox:\n\n{locked_names}\n"
        ));
    }
    if soon > 0 {
        let until = waiting
            .iter()
            .filter(|one| one.soon && !one.locked)
            .map(|one| one.due)
            .min();
        text.push_str(&format!(
            "In 3 days or less, first {}, these mailboxes close until two-step sign-in is set \
             up:\n\n{soon_names}\n",
            until.map(moment).unwrap_or_default()
        ));
    }
    if !text.is_empty() {
        text.push_str(
            "On the page of your mailboxes you can remind owners, or decide that a mailbox does \
             not need it:",
        );
        let post = Post::of(tx.conn(), emails, customer).await?;
        let subject = "Two-step sign-in for your mailboxes";
        post.tell_managers(tx.conn(), subject, &text, "/mailboxes")
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}
