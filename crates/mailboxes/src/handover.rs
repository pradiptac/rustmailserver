//! Somebody has left, and colleagues go on with his work: his mailbox is closed, and a new shared
//! mailbox gets its address and, if wanted, a copy of the old mail ([`crate::old_mail`]).
//!
//! The closed mailbox keeps all its mail. So the hand-over can be taken back, and nobody else sees
//! what the person has kept from the colleagues.

use resellermail_audit::Action;
use resellermail_core::{Client, MailboxId};
use resellermail_rbac::{Identity, Permission, ScopedTx, SystemTx};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    MAX_QUOTA, MIB, MIN_QUOTA, Mailbox, MailboxError, MailboxKind, MailboxStatus, Mailboxes,
    address::{Address, Owner, Place, lock_customer, place, reserve},
    invalid,
    limits::Limits,
    links::{self, end_links},
    manage::{
        Source, Spec, find, insert_nameless, may_remove, not_deleted, target, touch, valid_name,
    },
    names::{
        WaitingMail, in_domain, not_blocked_for_abuse, refuse_portal_address, release_address,
        take_address_back,
    },
    recovery::owner_addresses,
    rules::tell_ended,
    shared::{add_members, people},
    told::{Post, outsider},
};

const REASON: std::ops::RangeInclusive<usize> = 5..=500;
/// Of the folder with the copy.
const LONGEST_FOLDER: usize = 100;
/// The copy ends before the shared mailbox is so full that new mail has no room, in percent.
pub(crate) const FULL: i64 = 90;
/// The mail server has to know the new address of the shared mailbox before the person can get the
/// old one back. Otherwise the first attempt fails, which is only slower.
const AFTER_THE_OTHER: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OldMailState {
    /// Nobody wanted a copy.
    None,
    Waiting,
    Copying,
    Done,
    /// It stopped for good. What was copied stays.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OldMailProblem {
    /// The mail server keeps the mailbox encrypted with a key of its owner, so a copy would be of
    /// no use for anybody.
    Encrypted,
    /// All of it would have filled the shared mailbox to 90 percent.
    Full,
    SharedDeleted,
    /// The mail server did not take some of the messages. All others are there.
    MessagesRefused,
    Other,
}

impl OldMailProblem {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Encrypted => "encrypted",
            Self::Full => "full",
            Self::SharedDeleted => "shared_deleted",
            Self::MessagesRefused => "messages_refused",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct HandedOver {
    /// The shared mailbox.
    pub to: Uuid,
    /// That it has now.
    pub address: String,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub old_mail: OldMailState,
    /// Only if it failed.
    pub old_mail_problem: Option<OldMailProblem>,
    /// Messages. Absent before they are counted.
    pub copied: Option<i64>,
    /// Without junk and trash, which stay behind.
    pub total: Option<i64>,
    /// So many of them are encrypted for the person. Colleagues cannot read their copies.
    pub unreadable: Option<i64>,
}

pub struct HandOver {
    /// People who can open the shared mailbox.
    pub members: Vec<Uuid>,
    pub old_mail: bool,
    /// Why somebody may read the old mail. For the audit log.
    pub reason: Option<String>,
    /// Of the shared mailbox. `None`: that of the person.
    pub display_name: Option<String>,
}

const TOO_FULL: MailboxError = invalid(
    "old_mail",
    "This mailbox is so full that a copy of its mail does not fit into a new one. Give it more \
     space first, or hand it over without the old mail.",
);

fn valid_reason(new: &HandOver) -> Result<Option<String>, MailboxError> {
    let reason = new.reason.as_deref().map(str::trim).unwrap_or_default();
    if !new.old_mail && reason.is_empty() {
        return Ok(None);
    }
    let unusual = |letter: char| letter.is_control() && letter != '\n';
    if !REASON.contains(&reason.chars().count()) || reason.chars().any(unusual) {
        return Err(invalid(
            "reason",
            "Say in 5 to 500 characters why colleagues may read the old mail.",
        ));
    }
    Ok(Some(reason.to_owned()))
}

/// As a mail program can show it, without what separates folders.
fn folder(mailbox: &Mailbox) -> String {
    let name = mailbox.display_name.as_deref().unwrap_or(&mailbox.address);
    let plain = |letter: char| match letter {
        '/' | '\\' | '%' | '*' | '"' => ' ',
        letter if letter.is_control() => ' ',
        letter => letter,
    };
    let name: String = name.chars().map(plain).take(LONGEST_FOLDER).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.starts_with('.') {
        return mailbox.address.clone();
    }
    name
}

/// The size of the shared mailbox: that of the person, or more if the old mail needs it.
fn size(mailbox: &Mailbox, old_mail: bool, limits: &Limits) -> Result<i64, MailboxError> {
    let most = limits.storage().clamp(MIN_QUOTA, MAX_QUOTA);
    // Less than that person has, if the company has not so much left. That mailbox counts as
    // well until it is destroyed.
    let size = match limits.left() {
        Some(left) if left < mailbox.quota_bytes.min(most) => {
            let size = left / MIB * MIB;
            limits.room(size.max(MIN_QUOTA))?;
            size
        }
        _ => mailbox.quota_bytes.min(most),
    };
    let used = mailbox.used_bytes.unwrap_or(0);
    if !old_mail || used < size / 100 * FULL {
        return Ok(size);
    }
    let needed = (used / FULL + 1).saturating_mul(100);
    if needed > most {
        return Err(TOO_FULL);
    }
    let size = needed.max(size);
    limits.room(size)?;
    Ok(size)
}

/// The address and all aliases of the person belong to the shared mailbox from this transaction
/// on, the one in which the mail server has confirmed that the person does not have them any more.
/// So nobody else can take them in between.
pub(crate) async fn give_to_colleagues(tx: &mut SystemTx, person: Uuid) -> Result<(), sqlx::Error> {
    let shared = sqlx::query_scalar!(
        "UPDATE mail.handovers SET address_moved_at = now(), next_run_at = now()
         WHERE mailbox_id = $1 AND address_moved_at IS NULL AND undone_at IS NULL
         RETURNING shared_id",
        person
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(shared) = shared else {
        return Ok(());
    };
    sqlx::query!(
        "INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id, alias)
         SELECT n.domain_id, n.local_part, n.customer_id, $2, n.alias
         FROM mail.former_names n WHERE n.mailbox_id = $1 AND n.returns",
        person,
        shared
    )
    .execute(tx.conn())
    .await?;
    // Until the mail server has it, mail for the address is refused.
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET revision = revision + 1, urgent = true, next_run_at = now(), leased_until = NULL
         WHERE id = $1",
        shared
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

struct Known {
    shared_id: Uuid,
    address_moved: bool,
    open_there: bool,
    password_gone: bool,
}

/// `mailbox` has been read within the scope of the transaction. Locked, because the copy may just
/// replace the password. As in [`give_to_colleagues`], after the person and before the shared
/// mailbox.
async fn known(tx: &mut ScopedTx, mailbox: &Mailbox) -> Result<Known, MailboxError> {
    sqlx::query_as!(
        Known,
        r#"SELECT shared_id, address_moved_at IS NOT NULL AS "address_moved!", open_there,
                  password_gone
           FROM mail.handovers
           WHERE mailbox_id = $1 AND customer_id = $2 AND undone_at IS NULL FOR UPDATE"#,
        mailbox.id,
        mailbox.customer
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MailboxError::Conflict("This mailbox is not handed over."))
}

/// The domain and its second names, before any mailbox: [`takes_over`] changes them.
async fn lock_domains(tx: &mut ScopedTx, domain: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM mail.domains WHERE id = $1 OR main_domain_id = $1
         ORDER BY main_domain_id IS NOT NULL, id FOR NO KEY UPDATE",
        domain
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(())
}

/// The mail server gives mail to names that nobody has to the mailbox for that, if the domain has
/// one. While neither `from` nor `to` has the address there, that would be the wrong person. So
/// the server has no such mailbox until `to` has all names, and `from` keeps them until then.
async fn takes_over(tx: &mut ScopedTx, to: Uuid, from: Option<Uuid>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes SET takes_over_from = $2 WHERE id = $1",
        to,
        from
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

impl Mailboxes {
    /// Closes the mailbox of a person and gives its address to a new shared mailbox.
    pub async fn hand_over(
        &self,
        actor: &Identity,
        id: MailboxId,
        new: &HandOver,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let found = find(&mut tx, id.as_uuid()).await?;
        let reason = valid_reason(new)?;
        let wanted_name = new.display_name.as_deref().map(valid_name).transpose()?;
        if new.members.is_empty() {
            return Err(invalid(
                "members",
                "Choose at least one person who can open the shared mailbox.",
            ));
        }
        if new.members.contains(&id.as_uuid()) {
            return Err(invalid(
                "members",
                "Choose colleagues, not the person whose mailbox is handed over.",
            ));
        }
        let own = Address::parse(&found.address)?;
        lock_customer(&mut tx, found.customer).await?;
        lock_domains(&mut tx, found.domain).await?;
        let place = place(&mut tx, &own.domain).await?;
        let members = people(&mut tx, place, &new.members).await?;
        let (before, rank) = target(&mut tx, id).await?;
        self.may_hand_over(&mut tx, &before).await?;
        may_remove(&mut tx, actor, &before, rank).await?;
        let limits = Limits::of(&mut tx, before.customer).await?;
        limits
            .mailboxes(&mut tx, before.customer, MailboxKind::Shared, 1)
            .await?;

        let mut spec = Spec::new(&before.address, None, None, &[])?;
        spec.kind = MailboxKind::Shared;
        spec.display_name = wanted_name.unwrap_or_else(|| before.display_name.clone());
        let source = Source {
            import: None,
            request_key: None,
            position: 0,
        };
        let bytes = size(&before, new.old_mail, &limits)?;
        let shared = insert_nameless(&mut tx, place, &spec, bytes, None, &source).await?;
        add_members(&mut tx, place, shared, &new.members).await?;
        sqlx::query!(
            "INSERT INTO mail.handovers
                 (mailbox_id, shared_id, domain_id, customer_id, folder, old_mail)
             VALUES ($1, $2, $3, $4, $5, CASE WHEN $6 THEN 'waiting' ELSE 'none' END)",
            before.id,
            shared.as_uuid(),
            before.domain,
            before.customer,
            folder(&before),
            new.old_mail
        )
        .execute(tx.conn())
        .await?;
        release_address(&mut tx, id, WaitingMail::GoesToNewHolder).await?;
        takes_over(&mut tx, shared.as_uuid(), Some(before.id)).await?;
        // Nobody writes to the person here any more. It also stays off after taking this back.
        self.absence_ends(&mut tx, actor, &before, client).await?;
        // Copies were for this person or of this person, not for whoever reads the address now.
        let copies = self
            .end_copies_of(&mut tx, actor, client, before.customer, before.id)
            .await?;
        if let Some(who) = outsider(actor) {
            let text = format!(
                "{} was closed and handed over to colleagues by {who}.\n\n\
                 These people open its address as a shared mailbox now:\n{}\n\n{}\n\n\
                 If you do not expect this, ask {who}. You can take it back here:",
                before.address,
                members.join("\n"),
                if new.old_mail {
                    "They also get a copy of its old mail, without junk and trash."
                } else {
                    "They do not see its old mail."
                }
            );
            let subject = format!("{}: handed over to colleagues", before.address);
            self.tell(&mut tx, &before, &subject, &text).await?;
        }
        let mut detail = json!({
            "address": before.address, "to": shared.as_uuid(), "members": members,
            "aliases": before.aliases, "old_mail": new.old_mail,
        });
        if let Some(reason) = reason {
            detail["reason"] = json!(reason);
        }
        sqlx::query!(
            "UPDATE mail.mailboxes SET invited_to = NULL, invitation_expires_at = NULL WHERE id = $1",
            before.id
        )
        .execute(tx.conn())
        .await?;
        let action = Action::MailboxHandedOver;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        refuse_portal_address(&mut tx, before.id).await?;
        // Colleagues read what is sent to the address, and perhaps the old mail. None of these
        // links works again after taking this back.
        end_links(tx.conn(), before.id, &links::ALL).await?;
        let address = &before.address;
        let text = format!(
            "Your mailbox {address} was closed by an administrator, and nobody signs in to it any \
             more. Mail to {address} now goes to colleagues.{}\n\n\
             If you have a question about this, ask your administrator.\n",
            if new.old_mail {
                " They also get a copy of the mail that is in it, without junk and trash."
            } else {
                " They do not see the mail that is in it."
            }
        );
        let subject = format!("Your mailbox {address} was handed over");
        let post = Post::of(tx.conn(), self.auth.emails(), before.customer).await?;
        tell_ended(tx.conn(), &post, &copies, before.id).await?;
        // The own address is not among them, because it is given away.
        let outside = owner_addresses(tx.conn(), before.id, address).await?;
        self.tell_person(&mut tx, &before, &outside, &subject, &text)
            .await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    /// Outside, because the person cannot read the mailbox itself.
    async fn tell_person(
        &self,
        tx: &mut SystemTx,
        mailbox: &Mailbox,
        outside: &[String],
        subject: &str,
        text: &str,
    ) -> Result<(), MailboxError> {
        let post = Post::of(tx.conn(), self.auth.emails(), mailbox.customer).await?;
        for to in outside {
            post.send(tx.conn(), to, subject, text.to_owned(), None)
                .await?;
        }
        Ok(())
    }

    async fn may_hand_over(
        &self,
        tx: &mut ScopedTx,
        mailbox: &Mailbox,
    ) -> Result<(), MailboxError> {
        if mailbox.kind == MailboxKind::Shared {
            return Err(MailboxError::Conflict(
                "Only the mailbox of a person can be handed over. Change the members of a shared \
                 mailbox instead.",
            ));
        }
        if mailbox.handed_over.is_some() {
            return Err(MailboxError::Conflict(
                "This mailbox is handed over already.",
            ));
        }
        not_deleted(mailbox)?;
        not_blocked_for_abuse(mailbox)?;
        self.refuse_before_move(tx, mailbox.domain).await?;
        let state = sqlx::query!(
            r#"SELECT engine_id IS NOT NULL AS "on_server!",
                      EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.mailbox_id = m.id
                              AND i.state IN ('checking', 'ready', 'running')) AS "importing!",
                      EXISTS (SELECT 1 FROM mail.handovers h WHERE h.mailbox_id = m.id)
                          AS "cleaning!"
               FROM mail.mailboxes m WHERE m.id = $1"#,
            mailbox.id
        )
        .fetch_one(tx.conn())
        .await?;
        let message = if !state.on_server {
            "This mailbox is still being created. Try again in a moment."
        } else if state.importing {
            "Old mail is still being imported into this mailbox. Wait until that has ended, or \
             stop it."
        } else if state.cleaning {
            "The hand-over before is still being taken back. Try again in a moment."
        } else {
            return Ok(());
        };
        Err(MailboxError::Conflict(message))
    }

    /// Gives the address and the aliases back to the person. The shared mailbox stays, with
    /// everything in it, under another address. If the address was lost since, because the shared
    /// mailbox was destroyed or gave it away, the person gets `address`.
    pub async fn undo_hand_over(
        &self,
        actor: &Identity,
        id: MailboxId,
        address_for_shared: &str,
        address: Option<&str>,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let found = find(&mut tx, id.as_uuid()).await?;
        lock_customer(&mut tx, found.customer).await?;
        lock_domains(&mut tx, found.domain).await?;
        let (before, rank) = target(&mut tx, id).await?;
        if before.status == MailboxStatus::Deleting || before.status == MailboxStatus::Purging {
            not_deleted(&before)?;
        }
        let handover = known(&mut tx, &before).await?;
        let own = Address::parse(&before.address)?;
        let wanted = in_domain(address_for_shared, &own.domain).map_err(for_shared)?;
        let shared_id = MailboxId::from_uuid(handover.shared_id);
        // It can be destroyed by now.
        let shared = match target(&mut tx, shared_id).await {
            Ok(found) => Some(found),
            Err(MailboxError::NotFound) => None,
            Err(error) => return Err(error),
        };
        self.refuse_before_move(&mut tx, before.domain).await?;
        may_remove(&mut tx, actor, &before, rank).await?;
        if let Some((shared, rank)) = &shared {
            // Whoever has to stay out must not come back in with the address.
            not_blocked_for_abuse(shared)?;
            may_remove(&mut tx, actor, shared, *rank).await?;
            if shared.status == MailboxStatus::Purging || shared.address_releasing {
                return Err(MailboxError::Conflict(
                    "The shared mailbox is just being destroyed, or gives the address away. Try \
                     again in a moment.",
                ));
            }
        }
        let outside = owner_addresses(tx.conn(), before.id, &before.address).await?;
        let removed = drop_unsafe(&mut tx, &before, &handover).await?;
        let no_password = handover.password_gone || before.awaiting_password;
        let shared = shared.map(|(shared, _)| shared);
        let holder = shared.as_ref().filter(|shared| !shared.address_released);
        if let Some(shared) = holder {
            if address.is_some() {
                return Err(invalid(
                    "address",
                    "The person gets the own address back, because the shared mailbox still has \
                     it. Leave this empty.",
                ));
            }
            take_names(&mut tx, &before, shared).await?;
        }
        take_address_back(&mut tx, &before, address).await?;
        if let Some(shared) = holder {
            takes_over(&mut tx, shared.id, None).await?;
            takes_over(&mut tx, before.id, Some(shared.id)).await?;
            rename_shared(&mut tx, &before, shared, &wanted).await?;
        }
        if handover.open_there {
            // The worker closes it first, and then the row goes.
            sqlx::query!(
                "UPDATE mail.handovers SET undone_at = now(), next_run_at = now()
                 WHERE mailbox_id = $1",
                before.id
            )
            .execute(tx.conn())
            .await?;
        } else {
            sqlx::query!(
                "DELETE FROM mail.handovers WHERE mailbox_id = $1",
                before.id
            )
            .execute(tx.conn())
            .await?;
        }
        if handover.password_gone {
            // Nobody knows the password that the copy has left. With the time, it does not count as
            // a new mailbox, whose owner can add a private address that works at once.
            sqlx::query!(
                "UPDATE mail.mailboxes SET awaiting_password = true, two_step = false,
                     password_changed_at = coalesce(password_changed_at, now())
                 WHERE id = $1",
                before.id
            )
            .execute(tx.conn())
            .await?;
        }
        sqlx::query!(
            "UPDATE mail.mailboxes
             SET revision = revision + 1, next_run_at = now() + make_interval(secs => $2)
             WHERE id = $1",
            before.id,
            if handover.address_moved {
                AFTER_THE_OTHER
            } else {
                0.0
            }
        )
        .execute(tx.conn())
        .await?;
        let after = match holder {
            Some(shared) => Some(find(&mut tx, shared.id).await?.address),
            None => None,
        };
        let address = find(&mut tx, before.id).await?.address;
        if let Some(who) = outsider(actor) {
            let text = format!(
                "{} belongs to its person again. {who} took the hand-over to colleagues back.\n\n\
                 {}{}\n\nThe mailbox:",
                address,
                after.as_ref().map_or_else(String::new, |address| format!(
                    "The shared mailbox stays with all its mail, as {address}. "
                )),
                if no_password {
                    "The person needs an invitation, or a new password from you."
                } else {
                    "The person gets in with the password from before."
                }
            );
            let subject = format!("{address}: given back");
            self.tell(&mut tx, &before, &subject, &text).await?;
        }
        let detail = json!({
            "address": address,
            "shared": {"id": handover.shared_id, "to": after,
                       "from": shared.map(|shared| shared.address)},
        });
        let action = Action::MailboxHandoverUndone;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        if removed {
            let detail = json!({"address": before.address, "by_handover": true});
            let action = Action::MailboxRecoveryRemoved;
            self.note(&mut tx, actor, &before, client, action, detail)
                .await?;
        }
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        let text = format!(
            "The mailbox {address} is yours again, with the mail that was in it. Mail that arrived \
             meanwhile stays with the colleagues who got it.\n\n{}{}\n",
            if no_password {
                "The old password does not work any more. You get a new one, or a link to choose \
                 one, from your administrator. Two-step sign-in is off, and app passwords are \
                 gone: set them up again as soon as you are in."
            } else {
                "You sign in with your password from before."
            },
            if removed {
                "\n\nThis address no longer helps when you forget the password. You can add it \
                 again once you are in the mailbox."
            } else {
                ""
            }
        );
        let subject = format!("Your mailbox {address} is open again");
        self.tell_person(&mut tx, &before, &outside, &subject, &text)
            .await?;
        tx.commit().await?;
        Ok(mailbox)
    }
}

/// Removes the private address, unless it was good before the hand-over: 30 days old, as for a
/// new password from an administrator. Also when the password is gone, because then only an
/// administrator lets the person in again. While the clock may be wrong, none counts as old.
async fn drop_unsafe(
    tx: &mut ScopedTx,
    person: &Mailbox,
    handover: &Known,
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query!(
        "DELETE FROM mail.mailbox_recovery r USING mail.handovers h
         WHERE r.mailbox_id = $1 AND h.mailbox_id = r.mailbox_id
           AND ($2 OR r.confirmed_at > h.requested_at - interval '30 days'
                OR r.usable_from > h.requested_at
                OR NOT (SELECT infrastructure.time_is_sure()))",
        person.id,
        handover.password_gone
    )
    .execute(tx.conn())
    .await?;
    Ok(removed.rows_affected() > 0)
}

/// The shared mailbox no longer has any name that was the person's.
async fn take_names(
    tx: &mut ScopedTx,
    person: &Mailbox,
    shared: &Mailbox,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH gone AS (
             DELETE FROM mail.addresses a USING mail.former_names n
             WHERE n.mailbox_id = $1 AND n.returns AND a.mailbox_id = $2
               AND a.domain_id = n.domain_id AND a.local_part = n.local_part
             RETURNING a.domain_id, a.customer_id, a.local_part, a.alias)
         INSERT INTO mail.former_names
             (mailbox_id, domain_id, customer_id, local_part, alias, reason)
         SELECT $2, domain_id, customer_id, local_part, alias, 'released' FROM gone",
        person.id,
        shared.id
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// If it had a name of its own by now, that stays as an alias.
async fn rename_shared(
    tx: &mut ScopedTx,
    person: &Mailbox,
    shared: &Mailbox,
    wanted: &Address,
) -> Result<(), MailboxError> {
    let id = MailboxId::from_uuid(shared.id);
    let place = Place {
        customer: person.customer,
        domain: person.domain,
    };
    // Its present address, or an alias of its own, is no problem.
    sqlx::query!(
        "DELETE FROM mail.addresses
         WHERE mailbox_id = $1 AND domain_id = $2 AND local_part = $3",
        shared.id,
        person.domain,
        wanted.local_part
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "UPDATE mail.addresses SET alias = true
         WHERE mailbox_id = $1 AND NOT alias AND NOT mirrored",
        shared.id
    )
    .execute(tx.conn())
    .await?;
    let name = std::slice::from_ref(&wanted.local_part);
    if !reserve(tx, place, Owner::Mailbox(shared.id), name).await? {
        return Err(invalid(
            "address_for_shared",
            "This address is already in use.",
        ));
    }
    sqlx::query!(
        "UPDATE mail.mailboxes SET local_part = $2 WHERE id = $1",
        shared.id,
        wanted.local_part
    )
    .execute(tx.conn())
    .await?;
    touch(tx, id, true).await?;
    Ok(())
}

fn for_shared(error: MailboxError) -> MailboxError {
    match error {
        MailboxError::Invalid { message, .. } => invalid("address_for_shared", message),
        error => error,
    }
}
