//! Copies of the mail of one mailbox for a supervisor.
//!
//! In many countries, staff have to know of that. So the owner gets an email when it begins,
//! changes and ends, and reads on the own page who gets copies; nobody can switch that off. Only
//! an administrator of the company itself can begin it: neither those above nor a key.

use std::collections::BTreeSet;

use resellermail_audit::Action;
use resellermail_core::{Client, MailboxId};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::refuse_while_moving;
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{RulesState, fits, provide, state, touch};
use crate::{
    Entry, MailboxError, Mailboxes,
    address::lock_customer,
    invalid,
    manage::{find, not_deleted, target},
    recovery::owner_addresses,
    told::{Post, outsider},
};

const MOST: usize = 3;

/// Who gets the copies.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Supervisor {
    pub id: Uuid,
    pub address: String,
    pub display_name: Option<String>,
    /// `false`: that mailbox is suspended or deleted, so it gets no copies just now.
    pub working: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailCopies)]
pub struct Copies {
    /// Empty: nobody gets copies.
    pub to: Vec<Supervisor>,
    pub incoming: bool,
    pub outgoing: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    pub state: RulesState,
    /// Only an administrator of the company itself may.
    pub may_change: bool,
}

/// For the owner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct CopiedTo {
    pub address: String,
    pub incoming: bool,
    pub outgoing: bool,
}

pub struct NewCopies {
    /// Empty: ends them.
    pub to: Vec<Uuid>,
    pub incoming: bool,
    pub outgoing: bool,
    /// Whoever sets this up has told the person.
    pub staff_told: bool,
}

/// One whose copies have ended.
pub(crate) struct Ended {
    pub mailbox: Uuid,
    pub address: String,
    pub supervisors: Vec<Uuid>,
}

async fn read(
    tx: &mut ScopedTx,
    actor: &Identity,
    mailbox: Uuid,
    customer: Uuid,
) -> Result<Copies, MailboxError> {
    let rows = sqlx::query!(
        r#"SELECT m.id, m.local_part || '@' || d.name AS "address!", m.display_name,
                  m.state = 'active' AS "working!", c.incoming, c.outgoing, c.created_at
           FROM mail.rule_copies c JOIN mail.mailboxes m ON m.id = c.to_mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE c.mailbox_id = $1 AND c.customer_id = $2 ORDER BY 2"#,
        mailbox,
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    let work = sqlx::query!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.rules_due WHERE customer_id = $1) AS "due!",
                  (SELECT last_error FROM mail.rules WHERE customer_id = $1) AS last_error"#,
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(Copies {
        incoming: rows.iter().any(|row| row.incoming),
        outgoing: rows.iter().any(|row| row.outgoing),
        since: rows.iter().map(|row| row.created_at).min(),
        to: rows
            .into_iter()
            .map(|row| Supervisor {
                id: row.id,
                address: row.address,
                display_name: row.display_name,
                working: row.working,
            })
            .collect(),
        state: state(work.due, work.last_error.as_deref()),
        may_change: outsider(actor).is_none()
            && actor.session().is_some()
            && actor.has(Permission::MailboxesManage),
    })
}

/// For the page of the owner.
pub(crate) async fn copied_to(
    conn: &mut PgConnection,
    mailbox: Uuid,
) -> Result<Vec<CopiedTo>, sqlx::Error> {
    sqlx::query_as!(
        CopiedTo,
        r#"SELECT m.local_part || '@' || d.name AS "address!", c.incoming, c.outgoing
           FROM mail.rule_copies c JOIN mail.mailboxes m ON m.id = c.to_mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id WHERE c.mailbox_id = $1 ORDER BY 1"#,
        mailbox
    )
    .fetch_all(conn)
    .await
}

fn by_hand(actor: &Identity) -> Result<(), MailboxError> {
    if outsider(actor).is_none() && actor.session().is_some() {
        return Ok(());
    }
    Err(MailboxError::Forbidden(
        "Only an administrator of the company itself can have mail copied, signed in to the \
         portal. You can end all copies of the company.",
    ))
}

/// Who may get copies: an active mailbox of the same company, whose own copies do not lead back
/// here. Between two servers, those would go round in a circle.
async fn check_supervisors(
    tx: &mut ScopedTx,
    customer: Uuid,
    mailbox: Uuid,
    new: &NewCopies,
) -> Result<Vec<Uuid>, MailboxError> {
    let to: BTreeSet<Uuid> = new.to.iter().copied().collect();
    let to: Vec<Uuid> = to.into_iter().collect();
    if to.len() > MOST {
        return Err(invalid("to", "Choose at most three mailboxes."));
    }
    if to.contains(&mailbox) {
        return Err(invalid(
            "to",
            "Choose another mailbox, not this one itself.",
        ));
    }
    if to.is_empty() {
        return Ok(to);
    }
    if !new.incoming && !new.outgoing {
        return Err(invalid(
            "incoming",
            "Choose copies of what arrives, of what is sent, or of both.",
        ));
    }
    if !new.staff_told {
        return Err(invalid(
            "staff_told",
            "Confirm that the person knows of it. We also send an email.",
        ));
    }
    let found = sqlx::query!(
        r#"WITH RECURSIVE onward AS (
               SELECT unnest($2::uuid[]) AS id
               UNION SELECT c.to_mailbox_id FROM mail.rule_copies c JOIN onward o ON o.id = c.mailbox_id)
           SELECT (SELECT count(*) FROM mail.mailboxes
                   WHERE id = ANY ($2) AND customer_id = $1 AND state = 'active') AS "active!",
                  EXISTS (SELECT 1 FROM mail.mailboxes
                          WHERE id = ANY ($2) AND customer_id = $1 AND inside_only) AS "inside!",
                  EXISTS (SELECT 1 FROM onward WHERE id = $3) AS "circle!""#,
        customer,
        &to,
        mailbox
    )
    .fetch_one(tx.conn())
    .await?;
    if usize::try_from(found.active).ok() != Some(to.len()) {
        return Err(invalid(
            "to",
            "Choose active mailboxes of the same company.",
        ));
    }
    if found.circle {
        return Err(invalid(
            "to",
            "This mailbox gets copies of the mail of somebody you chose. That cannot go both \
             ways.",
        ));
    }
    if found.inside && new.incoming {
        return Err(invalid(
            "to",
            "One of these mailboxes gets mail only from inside the company, so it cannot get what \
             strangers write.",
        ));
    }
    Ok(to)
}

impl Mailboxes {
    pub async fn mail_copies(
        &self,
        actor: &Identity,
        id: MailboxId,
    ) -> Result<Copies, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        let copies = read(&mut tx, actor, mailbox.id, mailbox.customer).await?;
        tx.commit().await?;
        Ok(copies)
    }

    /// Whether somebody may do that at all, before the password is asked for.
    pub async fn may_copy_mail(&self, actor: &Identity, id: MailboxId) -> Result<(), MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        by_hand(actor)
    }

    /// The caller has asked for the password once more.
    pub async fn set_mail_copies(
        &self,
        actor: &Identity,
        id: MailboxId,
        new: &NewCopies,
        client: &Client,
    ) -> Result<Copies, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let customer = find(&mut tx, id.as_uuid()).await?.customer;
        by_hand(actor)?;
        lock_customer(&mut tx, customer).await?;
        let (mailbox, _) = target(&mut tx, id).await?;
        not_deleted(&mailbox)?;
        refuse_while_moving(tx.conn(), mailbox.domain).await?;
        let to = check_supervisors(&mut tx, customer, mailbox.id, new).await?;
        let before = read(&mut tx, actor, mailbox.id, customer).await?;
        let mut had: Vec<Uuid> = before.to.iter().map(|one| one.id).collect();
        had.sort_unstable();
        let same = had == to
            && (to.is_empty()
                || (before.incoming, before.outgoing) == (new.incoming, new.outgoing));
        if same {
            tx.commit().await?;
            return Ok(before);
        }
        provide(&mut tx, customer).await?;
        sqlx::query!(
            "DELETE FROM mail.rule_copies WHERE mailbox_id = $1 AND to_mailbox_id <> ALL ($2)",
            mailbox.id,
            &to
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO mail.rule_copies AS c (mailbox_id, to_mailbox_id, customer_id, incoming, outgoing)
             SELECT $1, one, $2, $4, $5 FROM unnest($3::uuid[]) one
             ON CONFLICT (mailbox_id, to_mailbox_id) DO UPDATE SET incoming = $4, outgoing = $5
                 WHERE (c.incoming, c.outgoing) <> ($4, $5)",
            mailbox.id,
            customer,
            &to,
            new.incoming,
            new.outgoing
        )
        .execute(tx.conn())
        .await?;
        touch(&mut tx, customer).await?;
        fits(&mut tx, customer).await?;
        let after = read(&mut tx, actor, mailbox.id, customer).await?;
        let addresses = |copies: &Copies| -> Vec<String> {
            copies.to.iter().map(|one| one.address.clone()).collect()
        };
        let detail = json!({
            "address": mailbox.address, "from": addresses(&before), "to": addresses(&after),
            "incoming": after.incoming, "outgoing": after.outgoing,
        });
        let entry = |resource: Uuid| Entry {
            actor,
            resource: ("mailbox", resource),
            customer,
            client,
        };
        let action = Action::MailboxCopiesChanged;
        entry(mailbox.id).record(&mut tx, action, detail).await?;
        // Who supervises whom also stands at the other mailbox.
        for one in before
            .to
            .iter()
            .chain(&after.to)
            .filter(|one| had.contains(&one.id) != to.contains(&one.id))
        {
            let detail = json!({"address": one.address, "copies_of": mailbox.address,
                                "gets_them": to.contains(&one.id)});
            entry(one.id).record(&mut tx, action, detail).await?;
        }
        let mut tx = tx.into_system().await?;
        let post = Post::of(tx.conn(), self.auth.emails(), customer).await?;
        let now = (!after.to.is_empty()).then_some((&after, !before.to.is_empty()));
        tell_owner(tx.conn(), &post, mailbox.id, &mailbox.address, now).await?;
        tx.commit().await?;
        Ok(after)
    }

    pub(super) async fn note_copies_ended(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        client: &Client,
        customer: Uuid,
        ended: &Ended,
    ) -> Result<(), sqlx::Error> {
        let action = Action::MailboxCopiesChanged;
        for one in std::iter::once(&ended.mailbox).chain(&ended.supervisors) {
            let entry = Entry {
                actor,
                resource: ("mailbox", *one),
                customer,
                client,
            };
            let detail = json!({"copies_of": ended.address, "gets_them": false});
            entry.record(tx, action, detail).await?;
        }
        Ok(())
    }

    /// Ends every copy of the mail of this person and for this person, because the address goes
    /// to somebody else. Returns whose copies these were.
    pub(crate) async fn end_copies_of(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        client: &Client,
        customer: Uuid,
        person: Uuid,
    ) -> Result<Vec<Ended>, MailboxError> {
        let ended = end(tx, customer, Some(person)).await?;
        for one in &ended {
            self.note_copies_ended(tx, actor, client, customer, one)
                .await?;
        }
        if !ended.is_empty() {
            touch(tx, customer).await?;
        }
        Ok(ended)
    }
}

pub(super) async fn end_all(tx: &mut ScopedTx, customer: Uuid) -> Result<Vec<Ended>, sqlx::Error> {
    end(tx, customer, None).await
}

async fn end(
    tx: &mut ScopedTx,
    customer: Uuid,
    person: Option<Uuid>,
) -> Result<Vec<Ended>, sqlx::Error> {
    sqlx::query_as!(
        Ended,
        r#"WITH gone AS (
               DELETE FROM mail.rule_copies
               WHERE customer_id = $1 AND ($2::uuid IS NULL OR $2 IN (mailbox_id, to_mailbox_id))
               RETURNING mailbox_id, to_mailbox_id)
           SELECT m.id AS "mailbox!", m.local_part || '@' || d.name AS "address!",
                  array_agg(g.to_mailbox_id) AS "supervisors!"
           FROM gone g JOIN mail.mailboxes m ON m.id = g.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id GROUP BY m.id, d.name ORDER BY m.id"#,
        customer,
        person
    )
    .fetch_all(tx.conn())
    .await
}

/// Those who are left without any supervisor. The person who leaves hears of it otherwise.
pub(crate) async fn tell_ended(
    conn: &mut PgConnection,
    post: &Post<'_>,
    ended: &[Ended],
    person: Uuid,
) -> Result<(), MailboxError> {
    for one in ended.iter().filter(|one| one.mailbox != person) {
        if copied_to(conn, one.mailbox).await?.is_empty() {
            tell_owner(conn, post, one.mailbox, &one.address, None).await?;
        }
    }
    Ok(())
}

/// Nobody can switch this off. `now`: how it is from now on, and whether there were copies
/// before. `None`: they have ended.
pub(super) async fn tell_owner(
    conn: &mut PgConnection,
    post: &Post<'_>,
    mailbox: Uuid,
    address: &str,
    now: Option<(&Copies, bool)>,
) -> Result<(), MailboxError> {
    let (subject, text) = match now {
        None => (
            format!("Nobody gets copies of the mail of {address} any more"),
            format!(
                "Your company has ended the copies of mail of the mailbox {address}. What you get \
                 and send from now on goes to nobody else.\n"
            ),
        ),
        Some((copies, before)) => {
            let what = match (copies.incoming, copies.outgoing) {
                (true, true) => "mail that arrives and mail that you send",
                (true, false) => "mail that arrives",
                _ => "mail that you send",
            };
            let people: Vec<&str> = copies.to.iter().map(|one| one.address.as_str()).collect();
            let subject = if before {
                format!("Who gets copies of the mail of {address} was changed")
            } else {
                format!("Copies of the mail of {address} go to somebody else")
            };
            let text = format!(
                "An administrator of your company has set up that copies of the mail of the \
                 mailbox {address} go to:\n{}\n\nCopied from now on: {what}. Mail from before is \
                 not.\n\nYou see at any time who gets copies, on the page \"Security of my \
                 mailbox\":\n{}{}\n\nIf you have a question about this, ask your administrator.\n",
                people.join("\n"),
                post.envelope.portal,
                crate::own_page::PAGE
            );
            (subject, text)
        }
    };
    for to in owner_addresses(conn, mailbox, address).await? {
        post.send(conn, &to, &subject, text.clone(), None).await?;
    }
    Ok(())
}
