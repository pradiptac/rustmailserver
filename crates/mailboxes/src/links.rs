//! Links that let the owner of a mailbox choose its password: invitations from administrators,
//! and what a right code for a forgotten password is exchanged for (see [`crate::recovery`]).
//!
//! Whoever has such a link gets into the mailbox. So it has 256 random bits, of which only the
//! hash is stored, stands behind the `#` of the address, works once, and everything that would
//! forbid it is looked at again while the mailbox is locked. The database says what that is, in
//! `mail.password_refused`.

use resellermail_audit::{Action, Event, record};
use resellermail_auth::{AuthError, normalize_email};
use resellermail_core::{Client, CustomerId, MailboxId, UserId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_domains::normalize_name;
use resellermail_notifications::Validity;
use resellermail_rbac::{Credential, Identity, Permission, ScopedTx, SystemTx, Tenant};
use resellermail_tenants::refuse_while_moving;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Mailbox, MailboxError, Mailboxes,
    address::lock_customer,
    import::generate_password,
    invalid,
    limits::Limits,
    manage::{find, not_deleted, of_a_person, target},
    own_page,
    own_page::PAGE,
    recovery::{self, Stays, drop_address},
    told::{Post, outsider},
    words::plain,
};

const INVITATION_DAYS: i32 = 3;
const DAY_MINUTES: i32 = 24 * 60;
/// Emails with invitations in a day to one address, whichever customer sends them.
const TO_ONE_ADDRESS: i64 = 20;

pub(crate) const INVITE: &str = "invite";
pub(crate) const CODE: &str = "code";
pub(crate) const RESET: &str = "reset";
pub(crate) const ADDRESS: &str = "address";
pub(crate) const CONFIRM: &str = "confirm";
pub(crate) const UNDO: &str = "undo";
/// Opens the page of [`crate::own_page`] and stands for the owner there.
pub(crate) const SECURITY: &str = "security";
/// Gives the profile for an iPhone, see [`crate::phone_profile`].
pub(crate) const PHONE: &str = "phone";
pub(crate) const ALL: [&str; 8] = [INVITE, CODE, RESET, ADDRESS, CONFIRM, UNDO, SECURITY, PHONE];

const PASSWORD_PAGE: &str = "/mailbox/password";

/// Of a mailbox whose owner is to choose the password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = MailboxInvitation)]
pub struct Invitation {
    /// Absent if the link was shown to an administrator and not sent.
    pub sent_to: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub expired: bool,
}

/// Where the link goes.
#[derive(Clone, Debug)]
pub enum SendTo {
    /// To a private address, or another one that the owner reads.
    Email(String),
    /// To the administrator who asks, who then knows it as well.
    Caller,
}

pub struct Invited {
    pub mailbox: Mailbox,
    /// Shown only this once.
    pub link: Option<SecretString>,
}

/// What the page behind a link shows.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct PasswordLink {
    pub address: String,
    /// `invite` or `reset`.
    pub purpose: String,
    /// The name of the brand.
    pub product: String,
    pub webmail_url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    /// The address that got the invitation, if it can help with a forgotten password later.
    pub sent_to_hint: Option<String>,
}

pub(crate) const fn invalid_link() -> MailboxError {
    MailboxError::Auth(AuthError::InvalidLink)
}

/// Enough for its owner to recognise it, and for nobody else to write to it.
pub(crate) fn hint(email: &str) -> String {
    let (name, domain) = email.rsplit_once('@').unwrap_or((email, ""));
    let first: String = name.chars().take(1).collect();
    format!("{first}•••@{domain}")
}

/// Lower case, domain in punycode, so that it can be compared with the domains here.
pub(crate) fn outside_address(text: &str, field: &'static str) -> Result<String, MailboxError> {
    let wrong = || invalid(field, "Enter a complete address, like name@example.com.");
    let email = normalize_email(text).ok_or_else(wrong)?;
    let (name, domain) = email.rsplit_once('@').ok_or_else(wrong)?;
    let domain = normalize_name(domain).map_err(|_| wrong())?;
    Ok(format!("{name}@{domain}"))
}

/// `name+extra@` arrives where `name@` does.
pub(crate) fn without_extension(email: &str) -> String {
    match email.rsplit_once('@') {
        Some((name, domain)) => {
            format!("{}@{domain}", name.split('+').next().unwrap_or(name))
        }
        None => email.to_owned(),
    }
}

/// A mailbox that is locked, together with what decides about it.
pub(crate) struct Owner {
    pub id: Uuid,
    pub customer: Uuid,
    pub domain: Uuid,
    pub address: String,
    pub display_name: Option<String>,
    /// Since it was created, neither its owner nor an administrator has chosen a password.
    pub never_used: bool,
}

/// Locks from the customer down to the mailbox, as everywhere. `None`: destroyed.
pub(crate) async fn hold(
    conn: &mut PgConnection,
    mailbox: Uuid,
) -> Result<Option<Owner>, sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM customer.customers
         WHERE id = (SELECT customer_id FROM mail.mailboxes WHERE id = $1) FOR SHARE",
        mailbox
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM mail.domains
         WHERE id = (SELECT domain_id FROM mail.mailboxes WHERE id = $1) FOR SHARE",
        mailbox
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query_as!(
        Owner,
        r#"SELECT m.id, m.customer_id AS customer, m.domain_id AS domain,
                  m.local_part || '@' || d.name AS "address!", m.display_name,
                  m.awaiting_password AND m.password_changed_at IS NULL AS "never_used!"
           FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.id = $1 AND m.status <> 'deleted' FOR UPDATE OF m"#,
        mailbox
    )
    .fetch_optional(conn)
    .await
}

/// Why a link cannot change the mailbox now. `invited_at`: when an administrator made it;
/// `None` if the owner helps himself.
pub(crate) async fn refusal(
    conn: &mut PgConnection,
    mailbox: Uuid,
    invited_at: Option<OffsetDateTime>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT mail.password_refused($1, $2)", mailbox, invited_at)
        .fetch_one(conn)
        .await
}

/// The same for somebody who has the link. It stays good.
pub(crate) async fn may_change(
    conn: &mut PgConnection,
    mailbox: Uuid,
    domain: Uuid,
    invited_at: Option<OffsetDateTime>,
) -> Result<(), MailboxError> {
    if refusal(conn, mailbox, invited_at).await?.is_none() {
        return Ok(());
    }
    refuse_while_moving(conn, domain).await?;
    Err(MailboxError::Conflict(
        "This cannot be changed here at the moment. Ask your administrator.",
    ))
}

/// Ends the open links of a mailbox for these purposes. Needs a connection without tenant
/// limits, like everything about links.
pub(crate) async fn end_links(
    conn: &mut PgConnection,
    mailbox: Uuid,
    purposes: &[&str],
) -> Result<(), sqlx::Error> {
    let purposes: Vec<String> = purposes.iter().map(|&purpose| purpose.to_owned()).collect();
    sqlx::query!(
        "UPDATE mail.mailbox_links SET used_at = now()
         WHERE mailbox_id = $1 AND used_at IS NULL AND purpose = ANY ($2)",
        mailbox,
        &purposes
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn write_link(
    conn: &mut PgConnection,
    mailbox: Uuid,
    purpose: &str,
    minutes: i32,
    email: Option<&str>,
) -> Result<OpaqueToken, MailboxError> {
    let token = OpaqueToken::generate()?;
    sqlx::query!(
        "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at)
         SELECT $1, id, customer_id, $3, $4, now() + make_interval(mins => $5)
         FROM mail.mailboxes WHERE id = $2",
        &token.hash[..],
        mailbox,
        purpose,
        email,
        minutes
    )
    .execute(conn)
    .await?;
    Ok(token)
}

pub(crate) struct Link {
    pub mailbox: Uuid,
    pub purpose: String,
    pub email: Option<String>,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

/// Looks at a link without using it.
pub(crate) async fn look(
    conn: &mut PgConnection,
    token: &str,
    purposes: &[&str],
) -> Result<Link, MailboxError> {
    let purposes: Vec<String> = purposes.iter().map(|&purpose| purpose.to_owned()).collect();
    sqlx::query_as!(
        Link,
        "SELECT mailbox_id AS mailbox, purpose, email, created_at, expires_at
         FROM mail.mailbox_links
         WHERE token_hash = $1 AND purpose = ANY ($2) AND used_at IS NULL AND expires_at > now()",
        &sha256(token.as_bytes())[..],
        &purposes
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(invalid_link)
}

/// Uses a link up, exactly once, and locks its mailbox.
pub(crate) async fn take(
    conn: &mut PgConnection,
    token: &str,
    purposes: &[&str],
) -> Result<(Link, Owner), MailboxError> {
    let link = look(conn, token, purposes).await?;
    let owner = hold(conn, link.mailbox).await?.ok_or_else(invalid_link)?;
    // Somebody may have been faster, or have ended it, while we waited.
    let used = sqlx::query!(
        "UPDATE mail.mailbox_links SET used_at = now()
         WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now()",
        &sha256(token.as_bytes())[..]
    )
    .execute(conn)
    .await?
    .rows_affected();
    if used == 0 {
        return Err(invalid_link());
    }
    Ok((link, owner))
}

/// What the owner of a mailbox did. Nobody is signed in, so there is no actor.
pub(crate) async fn record_own(
    conn: &mut PgConnection,
    action: Action,
    owner: &Owner,
    client: &Client,
    mut detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    detail["address"] = json!(owner.address);
    let event = Event {
        action,
        actor: None::<UserId>,
        resource: ("mailbox", owner.id),
        tenant: Tenant::Customer(CustomerId::from_uuid(owner.customer)),
        client: Some(client),
        detail,
    };
    record(conn, event).await
}

/// The shared mailboxes that open with the password of this one, in words, or nothing.
pub(crate) async fn also_opens(
    conn: &mut PgConnection,
    mailbox: Uuid,
) -> Result<String, sqlx::Error> {
    let shared = sqlx::query_scalar!(
        r#"SELECT s.local_part || '@' || d.name AS "address!"
           FROM mail.mailbox_members b
           JOIN mail.mailboxes s ON s.id = b.mailbox_id AND s.status <> 'deleted'
           JOIN mail.domains d ON d.id = s.domain_id
           WHERE b.member_id = $1 ORDER BY 1"#,
        mailbox
    )
    .fetch_all(conn)
    .await?;
    Ok(if shared.is_empty() {
        String::new()
    } else {
        format!(
            " It also opens these shared mailboxes: {}.",
            shared.join(", ")
        )
    })
}

impl SendTo {
    /// Checked and in the form of the database.
    pub(crate) fn parse(self) -> Result<Self, MailboxError> {
        Ok(match self {
            Self::Email(email) => Self::Email(outside_address(&email, "invite.email")?),
            Self::Caller => Self::Caller,
        })
    }

    pub(crate) fn email(&self) -> Option<&str> {
        match self {
            Self::Email(email) => Some(email),
            Self::Caller => None,
        }
    }

    pub(crate) fn detail(&self) -> serde_json::Value {
        match self {
            Self::Email(email) => json!({"sent_to": hint(email)}),
            Self::Caller => json!({"link_shown": true}),
        }
    }
}

pub(crate) const OWN_ADDRESS: &str =
    "This is an address of the mailbox itself. Enter one that its owner can read already.";
const TOO_MANY: &str = "Too many invitations were sent today. Try again tomorrow, or have the \
                        link shown and pass it on yourself.";

/// Notes on the mailbox that it has an invitation. The customer is locked. `unknown`: nobody
/// knows the password that it has now.
pub(crate) async fn note_invitation(
    tx: &mut ScopedTx,
    mailbox: Uuid,
    to: &SendTo,
    unknown: bool,
) -> Result<(), MailboxError> {
    if let Some(email) = to.email() {
        let own = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
                   WHERE a.mailbox_id = $1 AND a.local_part || '@' || d.name = $2) AS "own!""#,
            mailbox,
            without_extension(email)
        )
        .fetch_one(tx.conn())
        .await?;
        if own {
            return Err(invalid("invite.email", OWN_ADDRESS));
        }
    }
    sqlx::query!(
        "UPDATE mail.mailboxes SET invited_to = $2, awaiting_password = awaiting_password OR $4,
             invitation_expires_at = now() + make_interval(days => $3)
         WHERE id = $1",
        mailbox,
        to.email(),
        INVITATION_DAYS,
        unknown
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Emails with invitations go to anybody, so a customer can send only so many. It is locked, so
/// that nobody else counts at the same time. A time that is ahead of a corrected clock does
/// not count for ever.
pub(crate) async fn check_budget(
    tx: &mut SystemTx,
    customer: Uuid,
    most: i64,
    addresses: &[&str],
) -> Result<(), MailboxError> {
    if addresses.is_empty() {
        return Ok(());
    }
    let more = i64::try_from(addresses.len()).unwrap_or(i64::MAX);
    let sent = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM mail.mailbox_links
           WHERE customer_id = $1 AND purpose = 'invite' AND email IS NOT NULL
             AND created_at BETWEEN now() - interval '1 day' AND now() + interval '10 minutes'"#,
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    let owned: Vec<String> = addresses.iter().map(|&email| email.to_owned()).collect();
    let most_to_one = sqlx::query_scalar!(
        r#"SELECT coalesce(max(n), 0) AS "n!" FROM (
               SELECT count(*) AS n FROM (
                   SELECT email FROM unnest($1::text[]) email
                   UNION ALL
                   SELECT email FROM mail.mailbox_links
                   WHERE purpose = 'invite' AND email = ANY ($1)
                     AND created_at BETWEEN now() - interval '1 day' AND now() + interval '10 minutes'
               ) one GROUP BY email) counted"#,
        &owned
    )
    .fetch_one(tx.conn())
    .await?;
    if sent + more > most || most_to_one > TO_ONE_ADDRESS {
        return Err(MailboxError::Conflict(TOO_MANY));
    }
    Ok(())
}

/// The email with the link. A customer writes the names in it, and it goes to anybody, so they
/// are only words ([`plain`]).
fn invitation(
    post: &Post<'_>,
    actor: &Identity,
    names: &Names,
    address: &str,
    link: &str,
) -> (String, String) {
    let product = &post.envelope.product;
    let person = names.person.as_deref().and_then(plain);
    let hello = person.map_or("Hello".to_owned(), |name| format!("Hello {name}"));
    let company = plain(&names.company).unwrap_or_else(|| "your company".to_owned());
    let works = format!("The link works once and for {INVITATION_DAYS} days:\n{link}");
    let end = format!(
        "{company} gets its mailboxes from {product}. Please do not pass the link on: whoever \
         opens it chooses the password."
    );
    let webmail = &post.envelope.webmail;
    if names.first {
        // The provider is nobody whom the owner of the mailbox knows.
        let inviter = plain(&actor.display_name).filter(|_| {
            outsider(actor).is_none() && matches!(actor.credential, Credential::Session(_))
        });
        let choose = inviter.map_or("Choose your password here.".to_owned(), |name| {
            format!("{name} invites you to choose its password.")
        });
        let text = format!(
            "{hello},\n\n{company} has a mailbox for you: {address}\n\n{choose} {works}\n\n\
             Then you can read your email at {webmail}\n\n\
             {end} If this is not for you, you can ignore this email.\n"
        );
        return (format!("Choose the password for {address}"), text);
    }
    let who = match outsider(actor) {
        None => "Your administrator at",
        Some(_) => "The email provider of",
    };
    let now = if names.stopped {
        "Your old password does not work any more."
    } else {
        "Until you do, your present password works."
    };
    let text = format!(
        "{hello},\n\n{who} {company} sent you this link, so that you can choose a new password \
         for {address}. {now}\n\n{works}\n\n\
         You read your email at {webmail} as before.\n\n\
         {end} If you do not know why you got it, ask your administrator.\n"
    );
    (format!("New password for {address}"), text)
}

struct Names {
    person: Option<String>,
    company: String,
    /// Nobody has had a password for the mailbox yet.
    first: bool,
    /// Nobody knows the present one.
    stopped: bool,
}

/// Writes the link and queues its email, or returns it. Earlier ones end.
pub(crate) async fn send_invitation(
    tx: &mut SystemTx,
    post: &Post<'_>,
    actor: &Identity,
    mailbox: Uuid,
    address: &str,
    to: &SendTo,
) -> Result<Option<SecretString>, MailboxError> {
    end_links(tx.conn(), mailbox, &[INVITE]).await?;
    let minutes = INVITATION_DAYS * DAY_MINUTES;
    let token = write_link(tx.conn(), mailbox, INVITE, minutes, to.email()).await?;
    let link = format!(
        "{}{PASSWORD_PAGE}#token={}",
        post.envelope.portal,
        token.token.expose_secret()
    );
    let Some(email) = to.email() else {
        return Ok(Some(link.into()));
    };
    let names = sqlx::query_as!(
        Names,
        r#"SELECT m.display_name AS person, c.name AS company, m.awaiting_password AS stopped,
                  m.awaiting_password AND m.password_changed_at IS NULL AS "first!"
           FROM mail.mailboxes m JOIN customer.customers c ON c.id = m.customer_id
           WHERE m.id = $1"#,
        mailbox
    )
    .fetch_one(tx.conn())
    .await?;
    let (subject, text) = invitation(post, actor, &names, address, &link);
    let validity = Validity {
        minutes,
        link: Some(token.hash),
    };
    post.send(tx.conn(), email, &subject, text, Some(validity))
        .await?;
    Ok(None)
}

impl Mailboxes {
    /// Lets the owner choose a password. With `lock`, the present one stops working at once,
    /// also in mail programs; otherwise when the owner has chosen.
    pub async fn invite(
        &self,
        actor: &Identity,
        id: MailboxId,
        to: SendTo,
        lock: bool,
        client: &Client,
    ) -> Result<Invited, MailboxError> {
        actor.require(Permission::MailboxesManage)?;
        let to = to.parse()?;
        // Hashed before anything is locked. Nobody ever sees it.
        let hash = if lock {
            self.get(actor, id).await?;
            Some(self.auth.hash_password(&generate_password()?).await?)
        } else {
            None
        };
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let customer = find(&mut tx, id.as_uuid()).await?.customer;
        lock_customer(&mut tx, customer).await?;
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
        // Whoever loses the private address by this still hears there why.
        let told = recovery::owner_addresses(tx.conn(), before.id, &before.address).await?;
        let most = Limits::of(&mut tx, customer).await?.invitations();
        note_invitation(&mut tx, before.id, &to, lock).await?;
        let mut removed = None;
        if let Some(hash) = hash {
            sqlx::query!(
                "UPDATE mail.mailboxes SET password_hash = $2, urgent = true, next_run_at = now(),
                     -- Nobody loses a password that nobody has had.
                     password_changed_at = CASE WHEN password_changed_at IS NULL AND $3 THEN NULL
                                                ELSE now() END
                 WHERE id = $1",
                before.id,
                hash,
                before.awaiting_password
            )
            .execute(tx.conn())
            .await?;
            removed = drop_address(tx.conn(), before.id, Stays::Only(to.email())).await?;
        }
        let mut detail = to.detail();
        detail["address"] = json!(before.address);
        detail["lock"] = json!(lock);
        self.note(
            &mut tx,
            actor,
            &before,
            client,
            Action::MailboxInvited,
            detail,
        )
        .await?;
        if removed.is_some() {
            self.note_removed(&mut tx, actor, &before, client).await?;
        }
        let mailbox = find(&mut tx, before.id).await?;

        let mut tx = tx.into_system().await?;
        let addresses: Vec<&str> = to.email().into_iter().collect();
        check_budget(&mut tx, customer, most, &addresses).await?;
        if lock {
            end_links(tx.conn(), before.id, &ALL).await?;
        }
        let post = Post::of(tx.conn(), self.auth.emails(), customer).await?;
        let link = send_invitation(&mut tx, &post, actor, before.id, &before.address, &to).await?;
        self.tell_about_invitation(&mut tx, &post, actor, &before, &told, (&to, lock))
            .await?;
        if let Some(removed) = removed {
            recovery::tell_removed(&mut tx, &post, before.id, &before.address, &removed).await?;
        }
        tx.commit().await?;
        Ok(Invited { mailbox, link })
    }

    /// Whoever makes a link and sees it can use it, so the owner of a mailbox in use hears of
    /// it at once, and so does the customer if the link was made by somebody above.
    async fn tell_about_invitation(
        &self,
        tx: &mut SystemTx,
        post: &Post<'_>,
        actor: &Identity,
        mailbox: &Mailbox,
        told: &[String],
        (to, lock): (&SendTo, bool),
    ) -> Result<(), MailboxError> {
        if mailbox.awaiting_password {
            return Ok(());
        }
        let address = &mailbox.address;
        let who = outsider(actor).unwrap_or("an administrator");
        let how = match to {
            SendTo::Email(email) => format!("sent it to {}", hint(email)),
            SendTo::Caller => "had it shown to pass it on".to_owned(),
        };
        let now = if lock {
            "The present password and all app passwords have stopped working."
        } else {
            "The present password works until then."
        };
        let also = also_opens(tx.conn(), mailbox.id).await?;
        let owner = format!(
            "Somebody ({who}) made a link that sets a new password for the mailbox {address}, and \
             {how}. {now}\n\n\
             Whoever opens the link chooses the password and can then read the mail.{also} If you \
             did not ask for it, ask your administrator for the reason.\n"
        );
        let subject = format!("Link for a new password of {address}");
        for to in told {
            post.send(tx.conn(), to, &subject, owner.clone(), None)
                .await?;
        }
        if outsider(actor).is_some() {
            let text = format!(
                "Somebody at {who} made a link that sets a new password for the mailbox \
                 {address}, and {how}. {now}\n\n\
                 Whoever opens the link chooses the password and can then read the mail.{also} If \
                 you did not ask for it, set a password yourself, which ends the link, and ask \
                 {who} for the reason.\n\n\
                 You find it in your audit log as well:"
            );
            post.tell_managers(tx.conn(), &subject, &text, "").await?;
        }
        Ok(())
    }

    /// Nothing open is well too.
    pub async fn cancel_invitation(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        if before.invitation.is_none() {
            return Ok(before);
        }
        sqlx::query!(
            "UPDATE mail.mailboxes SET invited_to = NULL, invitation_expires_at = NULL WHERE id = $1",
            before.id
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"address": before.address});
        let action = Action::MailboxInvitationCancelled;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        end_links(tx.conn(), before.id, &[INVITE]).await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    /// For the page behind the link. Does not use it.
    pub async fn open_password_link(&self, token: &str) -> Result<PasswordLink, MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        let (link, owner) = self.look_at_password_link(&mut tx, token).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let mut sent_to_hint = None;
        if let Some(email) = link.email.as_deref().filter(|_| link.purpose == INVITE)
            && recovery::could_keep(tx.conn(), owner.id, email).await?
        {
            sent_to_hint = Some(hint(email));
        }
        tx.commit().await?;
        Ok(PasswordLink {
            address: owner.address,
            purpose: link.purpose,
            product: post.envelope.product,
            webmail_url: post.envelope.webmail,
            expires_at: link.expires_at,
            sent_to_hint,
        })
    }

    async fn look_at_password_link(
        &self,
        tx: &mut SystemTx,
        token: &str,
    ) -> Result<(Link, Owner), MailboxError> {
        let link = look(tx.conn(), token, &[INVITE, RESET]).await?;
        let owner = sqlx::query_as!(
            Owner,
            r#"SELECT m.id, m.customer_id AS customer, m.domain_id AS domain,
                      m.local_part || '@' || d.name AS "address!", m.display_name,
                      false AS "never_used!"
               FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id WHERE m.id = $1"#,
            link.mailbox
        )
        .fetch_one(tx.conn())
        .await?;
        let invited_at = (link.purpose == INVITE).then_some(link.created_at);
        may_change(tx.conn(), owner.id, owner.domain, invited_at).await?;
        Ok((link, owner))
    }

    /// Sets the password that the owner has chosen. App passwords end, two-step sign-in stays.
    /// `keep_recovery`: the address that got the invitation helps with a forgotten password.
    pub async fn choose_password(
        &self,
        token: &str,
        password: &SecretString,
        keep_recovery: bool,
        client: &Client,
    ) -> Result<(), MailboxError> {
        // Everything once before the expensive hash, and again under the lock.
        let mut tx = self.auth.db().begin_system().await?;
        let (_, owner) = self.look_at_password_link(&mut tx, token).await?;
        tx.commit().await?;
        let mut context = vec![owner.address];
        context.extend(owner.display_name);
        self.auth.check_password(password, context).await?;
        let hash = self.auth.hash_password(password).await?;

        let mut tx = self.auth.db().begin_system().await?;
        let (link, owner) = take(tx.conn(), token, &[INVITE, RESET]).await?;
        let invited = link.purpose == INVITE;
        let invited_at = invited.then_some(link.created_at);
        may_change(tx.conn(), owner.id, owner.domain, invited_at).await?;
        // Whoever loses the private address by this still hears there why.
        let told = recovery::owner_addresses(tx.conn(), owner.id, &owner.address).await?;
        let mut removed = None;
        if invited {
            let stays = Stays::Only(link.email.as_deref());
            removed = drop_address(tx.conn(), owner.id, stays).await?;
        } else {
            // It would end the set-up that the mail server does not have yet.
            own_page::refuse_while_written(tx.conn(), owner.id).await?;
            // The administrator may have removed the address, or the owner changed it.
            let email = link.email.as_deref().unwrap_or_default();
            if recovery::usable(tx.conn(), owner.id).await?.as_deref() != Some(email) {
                return Err(invalid_link());
            }
        }
        sqlx::query!(
            "UPDATE mail.mailboxes SET password_hash = $2, password_changed_at = now(),
                 urgent = true, next_run_at = now(), awaiting_password = false,
                 invited_to = NULL, invitation_expires_at = NULL,
                 password_recovered_at = CASE WHEN $3 THEN password_recovered_at ELSE now() END
             WHERE id = $1",
            owner.id,
            hash,
            invited
        )
        .execute(tx.conn())
        .await?;
        if invited && owner.never_used {
            self.first_password(&mut tx, &owner, client).await?;
        }
        // Not the one that takes back a change of the private address.
        end_links(
            tx.conn(),
            owner.id,
            &[INVITE, CODE, RESET, ADDRESS, CONFIRM, SECURITY],
        )
        .await?;
        let (action, detail) = if invited {
            let shown = link.email.is_none();
            (Action::MailboxPasswordChosen, json!({"link_shown": shown}))
        } else {
            (Action::MailboxPasswordRecovered, json!({}))
        };
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        self.tell_new_password(&mut tx, &post, &owner, &told, &link)
            .await?;
        if let Some(removed) = removed {
            let detail = json!({"by_password": true});
            record_own(
                tx.conn(),
                Action::MailboxRecoveryRemoved,
                &owner,
                client,
                detail,
            )
            .await?;
            recovery::tell_removed(&mut tx, &post, owner.id, &owner.address, &removed).await?;
        }
        if let Some(email) = link.email.as_deref().filter(|_| invited && keep_recovery)
            && recovery::could_keep(tx.conn(), owner.id, email).await?
        {
            recovery::put(&mut tx, &post, &owner, email, owner.never_used, client).await?;
        }
        if let Some(email) = link.email.as_deref().filter(|_| invited) {
            recovery::vouch(tx.conn(), owner.id, email).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// A mailbox can wait for weeks for its owner. So the days for two-step sign-in begin when
    /// somebody comes. Only with the first password, which there is once.
    async fn first_password(
        &self,
        tx: &mut SystemTx,
        owner: &Owner,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let unlocked = sqlx::query_scalar!(
            r#"UPDATE mail.mailboxes m SET two_step_locked = false,
                   two_step_due_at = greatest(m.two_step_due_at,
                                              now() + make_interval(days => r.mailbox_two_step_days))
               FROM customer.sign_in_rules r
               WHERE m.id = $1 AND r.customer_id = m.customer_id AND m.two_step_due_at IS NOT NULL
                 AND r.mailbox_two_step_days IS NOT NULL AND m.two_step IS NOT TRUE
               RETURNING old.two_step_locked AS "locked!""#,
            owner.id
        )
        .fetch_optional(tx.conn())
        .await?;
        if unlocked == Some(true) {
            let action = Action::MailboxUnlocked;
            record_own(tx.conn(), action, owner, client, json!({})).await?;
        }
        Ok(())
    }

    async fn tell_new_password(
        &self,
        tx: &mut SystemTx,
        post: &Post<'_>,
        owner: &Owner,
        told: &[String],
        link: &Link,
    ) -> Result<(), MailboxError> {
        let address = &owner.address;
        let how = match &link.email {
            Some(email) if link.purpose == INVITE => {
                format!("with a link that an administrator sent to {}", hint(email))
            }
            Some(email) => format!(
                "with a code that we sent to {}, because the old password was forgotten",
                hint(email)
            ),
            None => "with a link that an administrator had shown, and so knew".to_owned(),
        };
        let also = also_opens(tx.conn(), owner.id).await?;
        let two_step = sqlx::query_scalar!(
            "SELECT two_step FROM mail.mailboxes WHERE id = $1",
            owner.id
        )
        .fetch_one(tx.conn())
        .await?;
        let (subject, has, stopped) = if owner.never_used {
            (
                format!("Your password for {address} is set"),
                "its first password",
                String::new(),
            )
        } else {
            let second = match two_step {
                Some(true) => "Two-step sign-in stays.".to_owned(),
                // Perhaps its owner believes that it is on: old mail that went to colleagues ends it.
                Some(false) => off(post),
                None => "Two-step sign-in, if you use it, stays.".to_owned(),
            };
            (
                format!("New password for {address}"),
                "a new password",
                format!(
                    "The old password and all app passwords have stopped working. {second}\n\n"
                ),
            )
        };
        let text = format!(
            "The mailbox {address} has {has}. It was chosen {how}.{also}\n\n{stopped}\
             If this was not you, ask your administrator to set a new password now. Then somebody \
             else can read your mail.\n"
        );
        for to in told {
            post.send(tx.conn(), to, &subject, text.clone(), None)
                .await?;
        }
        Ok(())
    }
}

/// For whoever gets a new password.
fn off(post: &Post<'_>) -> String {
    format!(
        "Two-step sign-in is off, so the password alone opens the mailbox. Set it up here:\n{}{PAGE}",
        post.envelope.portal
    )
}

/// Old mail for colleagues replaces the password and ends two-step sign-in. If an administrator
/// sets the next one, nothing else would say that to the owner.
pub(crate) async fn tell_two_step_is_off(
    conn: &mut PgConnection,
    post: &Post<'_>,
    address: &str,
) -> Result<(), MailboxError> {
    let text = format!(
        "An administrator set a new password for the mailbox {address}. {}\n\nIt went when the \
         mailbox was closed and its old mail was given to colleagues. App passwords are gone as \
         well.\n",
        off(post)
    );
    let subject = format!("Two-step sign-in is off for {address}");
    post.send(conn, address, &subject, text, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_does_not_say_the_address() {
        assert_eq!(hint("ravi.k@example.com"), "r•••@example.com");
        assert_eq!(hint("x@example.com"), "x•••@example.com");
        assert_eq!(hint("äb@example.com"), "ä•••@example.com");
    }

    #[test]
    fn private_addresses_are_compared_in_one_form() {
        let parsed = |text| outside_address(text, "email").ok();
        assert_eq!(
            parsed(" Ravi@Exämple.COM ").as_deref(),
            Some("ravi@xn--exmple-cua.com")
        );
        for wrong in [
            "",
            "ravi",
            "ravi@localhost",
            "ravi@192.0.2.1",
            "a@b.test\r\nBcc: c@d.test",
        ] {
            assert_eq!(parsed(wrong), None, "{wrong}");
        }
        assert_eq!(without_extension("a+b+c@d.test"), "a@d.test");
        assert_eq!(without_extension("a@d.test"), "a@d.test");
    }
}
