//! Help with a forgotten password: a private address, which the owner names and confirms, and
//! codes that are sent there.
//!
//! Anybody can ask for any mailbox. So a request is only written down, and the notification
//! worker looks the mailbox up: the answer and its time say nothing. A code has few digits,
//! because people type it. It works for 15 minutes, five tries, and only in the browser that
//! asked, so strangers cannot guess at a code that the owner has asked for. What strangers ask
//! for has a budget of its own: they cannot use up that of the owner.
//!
//! Whoever sits in the mailbox of somebody else could name an own address, to come back after
//! a new password. So a new address works after 7 days, the one from before and the
//! administrators hear of it at once, and both can take it back.
//!
//! An app password is enough to read the link into the mailbox. So while the company asks for
//! two-step sign-in and it is not set up, nobody names an address with it, and one that did not
//! work yet when the company began to ask helps with nothing. Otherwise a stolen app password
//! would lead to a new password, and from there to two-step sign-in of the thief.

use std::net::IpAddr;

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_auth::{AccountEmails, AuthError};
use resellermail_core::{Client, CustomerId, MailboxId};
use resellermail_crypto::{OpaqueToken, random_bytes, sha256};
use resellermail_notifications::{Job, QueueError, Validity, enqueue_valid};
use resellermail_rbac::{Identity, Permission, SystemTx, Tenant};
use resellermail_tenants::resolve_customer;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, Mailbox, MailboxError, Mailboxes, Recovery,
    address::Address,
    invalid,
    links::{
        ADDRESS, CODE, CONFIRM, Owner, RESET, UNDO, also_opens, end_links, hint, hold, look,
        may_change, outside_address, record_own, refusal, take, write_link,
    },
    manage::{find, of_a_person, target},
    told::Post,
    words::moment,
};

const CODE_MINUTES: i32 = 15;
const DIGITS: usize = 8;
const TRIES: i16 = 5;
/// A link into the mailbox, to name an address.
const ADDRESS_MINUTES: i32 = 60;
const CONFIRM_MINUTES: i32 = 24 * 60;
/// Until a new address works, and as long as the change can be undone.
const WAIT_DAYS: i32 = 7;
/// Emails to one mailbox in a day: for one network, for all networks together from which its
/// owner never signed in, and for those from which it is used.
const TO_NETWORK: i64 = 3;
const TO_STRANGERS: i64 = 10;
const TO_KNOWN: i64 = 5;
/// Emails to new addresses in a day, for one mailbox and to one address.
const CONFIRMATIONS: i64 = 5;

const RECOVERY_PAGE: &str = "/mailbox/recovery";

const TWO_STEP_FIRST: &str = "Your company asks for two-step sign-in. Set it up first: until \
                              then the private address cannot be changed here.";

const HERE_AS_WELL: &str = "This address is on this platform as well. Enter a private address \
                            at another provider, which works when you cannot sign in here.";

/// What the page behind a link of an address shows.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct RecoveryLink {
    pub address: String,
    /// `address`: name one. `confirm`: the new one. `undo`: bring back the one from before.
    pub purpose: String,
    pub product: String,
    /// The one that works now, the new one, or the one that would come back.
    pub email_hint: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// The same answer for every reason.
const fn invalid_code() -> MailboxError {
    MailboxError::Auth(AuthError::InvalidCode)
}

/// Whoever reads the database cannot find the code by trying all of them: that would need the
/// value which only the browser has.
fn code_hash(browser: &str, code: &str) -> [u8; 32] {
    sha256(format!("{browser}:{code}").as_bytes())
}

fn new_code() -> Result<String, MailboxError> {
    let number = u64::from_be_bytes(random_bytes()?) % 10_u64.pow(8);
    Ok(format!("{number:0DIGITS$}"))
}

/// Without what people put between digits.
fn typed(code: &str) -> Option<String> {
    let code: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (code.len() == DIGITS && code.bytes().all(|b| b.is_ascii_digit())).then_some(code)
}

/// By its address or an alias, also in a second domain. Only for those without a sign-in, so
/// the caller must not say what came out.
async fn mailbox_at(conn: &mut PgConnection, address: &str) -> Result<Option<Uuid>, sqlx::Error> {
    let Ok(address) = Address::parse(address) else {
        return Ok(None);
    };
    sqlx::query_scalar!(
        r#"SELECT a.mailbox_id AS "id!" FROM mail.addresses a
           JOIN mail.domains d ON d.id = a.domain_id
           WHERE d.name = $1 AND d.status = 'active' AND a.local_part = $2
             AND a.mailbox_id IS NOT NULL"#,
        address.domain,
        address.local_part
    )
    .fetch_optional(conn)
    .await
}

/// The address that can help now. While the clock may be wrong, nobody knows whether the wait
/// is over. Before two-step sign-in is set up where the company asks for it, only one that worked
/// before that, or to which an administrator sent an invitation.
pub(crate) async fn usable(
    conn: &mut PgConnection,
    mailbox: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT email FROM mail.mailbox_recovery
         WHERE mailbox_id = $1 AND usable_from <= now() AND mail.is_outside(email)
           AND (SELECT infrastructure.time_is_sure())
           AND (vouched OR NOT mail.waits_for_two_step($1)
                OR usable_from <= (SELECT two_step_asked_at FROM mail.mailboxes WHERE id = $1))",
        mailbox
    )
    .fetch_optional(conn)
    .await
}

/// Whether somebody who only reads the mail may name an address.
async fn may_name(conn: &mut PgConnection, mailbox: Uuid) -> Result<(), MailboxError> {
    if waits_for_two_step(conn, mailbox).await? {
        return Err(MailboxError::Conflict(TWO_STEP_FIRST));
    }
    Ok(())
}

async fn waits_for_two_step(conn: &mut PgConnection, mailbox: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT mail.waits_for_two_step($1) AS "waits!""#, mailbox)
        .fetch_one(conn)
        .await
}

/// An administrator has sent an invitation to this address, so he knows it.
pub(crate) async fn vouch(
    conn: &mut PgConnection,
    mailbox: Uuid,
    email: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailbox_recovery SET vouched = true WHERE mailbox_id = $1 AND email = $2",
        mailbox,
        email
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Where the owner reads what happened: in the mailbox, and at the private address. One that
/// waits is not told, but the one from before.
pub(crate) async fn owner_addresses(
    conn: &mut PgConnection,
    mailbox: Uuid,
    address: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let outside = sqlx::query_scalar!(
        "SELECT CASE WHEN usable_from <= now() THEN email ELSE former_email END
         FROM mail.mailbox_recovery WHERE mailbox_id = $1",
        mailbox
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    let own = reads_own_address(conn, mailbox).await?;
    let own = own.then(|| address.to_owned());
    Ok(own.into_iter().chain(outside).collect())
}

/// Not while the mailbox is handed over: colleagues read what goes to its address.
async fn reads_own_address(conn: &mut PgConnection, mailbox: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT release_requested_at IS NULL AS "own!" FROM mail.mailboxes WHERE id = $1"#,
        mailbox
    )
    .fetch_one(conn)
    .await
}

/// Whether the address that got an invitation can help later. Does not say why not.
pub(crate) async fn could_keep(
    conn: &mut PgConnection,
    mailbox: Uuid,
    email: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT c.mailbox_password_help AND mail.is_outside($2) AND NOT mail.opens_a_portal(m.id)
                  AND NOT EXISTS (SELECT 1 FROM mail.mailbox_recovery r
                                  WHERE r.mailbox_id = m.id AND r.email = $2) AS "could!"
           FROM mail.mailboxes m JOIN customer.customers c ON c.id = m.customer_id
           WHERE m.id = $1"#,
        mailbox,
        email
    )
    .fetch_one(conn)
    .await
}

/// Which private address may stay when an administrator is behind a new password.
#[derive(Clone, Copy)]
pub(crate) enum Stays<'a> {
    /// The administrator says that the owner is still the same.
    Any,
    /// The owner is asked there for the new password, so it is the same person.
    Only(Option<&'a str>),
}

/// Removes the private address, because an administrator is behind a new password. Whoever had
/// the mailbox until now may have left, and would be in again with a code. What may stay goes
/// as well if it is younger than 30 days: perhaps somebody else was in the mailbox, who named
/// it. While the clock may be wrong, nobody knows how old one is, and every address goes.
pub(crate) async fn drop_address(
    conn: &mut PgConnection,
    mailbox: Uuid,
    stays: Stays<'_>,
) -> Result<Option<String>, sqlx::Error> {
    let (any, only) = match stays {
        Stays::Any => (true, None),
        Stays::Only(email) => (false, email),
    };
    sqlx::query_scalar!(
        "DELETE FROM mail.mailbox_recovery WHERE mailbox_id = $1
             AND (confirmed_at > now() - interval '30 days' OR usable_from > now()
                  OR NOT (SELECT infrastructure.time_is_sure())
                  OR NOT ($2 OR email IS NOT DISTINCT FROM $3))
         RETURNING email",
        mailbox,
        any,
        only
    )
    .fetch_optional(conn)
    .await
}

pub(crate) async fn tell_removed(
    tx: &mut SystemTx,
    post: &Post<'_>,
    mailbox: Uuid,
    address: &str,
    removed: &str,
) -> Result<(), MailboxError> {
    end_links(tx.conn(), mailbox, &[ADDRESS, CONFIRM, UNDO, CODE, RESET]).await?;
    let text = format!(
        "The private address {} no longer helps with a forgotten password of the mailbox \
         {address}. An administrator removed it, or gave the mailbox a new password.\n\n\
         If you still want help with a forgotten password, add a private address again:\n\
         {}{RECOVERY_PAGE}\n",
        hint(removed),
        post.envelope.portal
    );
    let subject = format!("Private address of {address} removed");
    let own = reads_own_address(tx.conn(), mailbox).await?;
    for to in own.then_some(address).into_iter().chain([removed]) {
        post.send(tx.conn(), to, &subject, text.clone(), None)
            .await?;
    }
    Ok(())
}

/// Writes a confirmed address. `at_once`: nobody can have been in the mailbox before.
pub(crate) async fn put(
    tx: &mut SystemTx,
    post: &Post<'_>,
    owner: &Owner,
    email: &str,
    at_once: bool,
    client: &Client,
) -> Result<OffsetDateTime, MailboxError> {
    let before = sqlx::query!(
        r#"SELECT email, confirmed_at, vouched, former_email, former_confirmed_at,
                  former_vouched, usable_from,
                  usable_from <= now() AS "usable!"
           FROM mail.mailbox_recovery WHERE mailbox_id = $1"#,
        owner.id
    )
    .fetch_optional(tx.conn())
    .await?;
    if let Some(same) = before.as_ref().filter(|before| before.email == email) {
        return Ok(same.usable_from);
    }
    // The last one that worked. Changing twice does not make the first one forget.
    let former = before.and_then(|before| {
        if before.usable {
            Some((before.email, before.confirmed_at, before.vouched))
        } else {
            let former = before.former_email.zip(before.former_confirmed_at);
            former.map(|(email, at)| (email, at, before.former_vouched))
        }
    });
    let back = former.as_ref().is_some_and(|(former, ..)| former == email);
    let confirmed_at = former.as_ref().filter(|_| back).map(|(_, at, _)| *at);
    let vouched = former
        .as_ref()
        .is_some_and(|(.., vouched)| back && *vouched);
    let former = former.filter(|_| !back);
    let now = at_once || back;
    let usable_from = sqlx::query_scalar!(
        "INSERT INTO mail.mailbox_recovery
             (mailbox_id, customer_id, email, confirmed_at, usable_from, former_email,
              former_confirmed_at, vouched, former_vouched)
         VALUES ($1, $2, $3, coalesce($4, now()), now() + make_interval(days => $5), $6, $7, $8, $9)
         ON CONFLICT (mailbox_id) DO UPDATE SET email = excluded.email,
             confirmed_at = excluded.confirmed_at, usable_from = excluded.usable_from,
             former_email = excluded.former_email, former_confirmed_at = excluded.former_confirmed_at,
             vouched = excluded.vouched, former_vouched = excluded.former_vouched
         RETURNING usable_from",
        owner.id,
        owner.customer,
        email,
        confirmed_at,
        if now { 0 } else { WAIT_DAYS },
        former.as_ref().map(|(former, ..)| former),
        former.as_ref().map(|(_, at, _)| *at),
        vouched,
        former.as_ref().is_some_and(|(.., vouched)| *vouched)
    )
    .fetch_one(tx.conn())
    .await?;
    end_links(tx.conn(), owner.id, &[UNDO, CODE, RESET, ADDRESS, CONFIRM]).await?;
    let detail = json!({"to": hint(email)});
    record_own(tx.conn(), Action::MailboxRecoverySet, owner, client, detail).await?;

    let address = &owner.address;
    let subject = format!("New private address for {address}");
    let when = if now {
        "It can be used from now on.".to_owned()
    } else {
        format!(
            "It can be used from {}, and until then nobody can replace a forgotten password.",
            moment(usable_from)
        )
    };
    let what = format!(
        "The private address {} was confirmed for the mailbox {address}. Whoever reads the email \
         there can replace a forgotten password of the mailbox. {when}",
        hint(email)
    );
    let own = format!(
        "{what}\n\n\
         If this was not you, somebody else can open your mailbox. Ask your administrator at once \
         to set a new password. That removes this address as well.\n"
    );
    post.send(tx.conn(), address, &subject, own, None).await?;
    if let Some((former, ..)) = &former {
        let minutes = WAIT_DAYS * 24 * 60;
        let token = write_link(tx.conn(), owner.id, UNDO, minutes, Some(former)).await?;
        let text = format!(
            "{what}\n\nIt replaces your address, which no longer works for that. If this was \
             not you, bring your address back within {WAIT_DAYS} days:\n\
             {}{RECOVERY_PAGE}/undo#token={}\n\n\
             Then ask your administrator to set a new password for the mailbox, because somebody \
             else could open it.\n",
            post.envelope.portal,
            token.token.expose_secret()
        );
        let validity = Validity {
            minutes,
            link: Some(token.hash),
        };
        post.send(tx.conn(), former, &subject, text, Some(validity))
            .await?;
    }
    // With a new mailbox, the administrator chose the address.
    if !now {
        let text = format!(
            "{what}\n\n\
             If the owner of the mailbox does not know about it, somebody else can open the \
             mailbox. Then set a new password, which removes this address as well:"
        );
        let path = format!("/mailboxes/{}", owner.id);
        post.tell_managers(tx.conn(), &subject, &text, &path)
            .await?;
    }
    Ok(usable_from)
}

/// How many emails for this purpose went to a mailbox in a day, and whether one more may go to
/// `ip`. `None`: no. Otherwise whether the mailbox is used from there.
async fn within_budget(
    conn: &mut PgConnection,
    mailbox: Uuid,
    purpose: &str,
    ip: IpNetwork,
) -> Result<Option<bool>, sqlx::Error> {
    let sent = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE l.known) AS "known!",
                  count(*) FILTER (WHERE NOT l.known) AS "strangers!",
                  count(*) FILTER (WHERE NOT l.known AND $3 <<= l.network) AS "network!",
                  EXISTS (SELECT 1 FROM abuse.sign_in_networks n
                          WHERE n.mailbox_id = $1 AND $3 <<= n.network) AS "is_known!"
           FROM mail.mailbox_links l
           WHERE l.mailbox_id = $1 AND l.purpose = $2
             AND l.created_at BETWEEN now() - interval '1 day' AND now() + interval '10 minutes'"#,
        mailbox,
        purpose,
        ip
    )
    .fetch_one(conn)
    .await?;
    let free = if sent.is_known {
        sent.known < TO_KNOWN
    } else {
        sent.network < TO_NETWORK && sent.strangers < TO_STRANGERS
    };
    Ok(free.then_some(sent.is_known))
}

/// Who asks for a link, for the budget.
pub(crate) struct Asker {
    ip: IpNetwork,
    known: bool,
}

/// `None`: so many were sent today that nobody there gets another one.
pub(crate) async fn within_budget_of(
    conn: &mut PgConnection,
    mailbox: Uuid,
    purpose: &str,
    ip: IpAddr,
) -> Result<Option<Asker>, sqlx::Error> {
    let ip = IpNetwork::from(ip.to_canonical());
    let known = within_budget(conn, mailbox, purpose, ip).await?;
    Ok(known.map(|known| Asker { ip, known }))
}

impl Asker {
    pub async fn note(
        &self,
        conn: &mut PgConnection,
        link: &OpaqueToken,
    ) -> Result<(), sqlx::Error> {
        note_asker(conn, link, self.ip, self.known).await
    }
}

/// Notes for the budget who asked.
async fn note_asker(
    conn: &mut PgConnection,
    link: &OpaqueToken,
    ip: IpNetwork,
    known: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailbox_links SET known = $3,
             network = network(set_masklen($2::inet, CASE family($2::inet) WHEN 4 THEN 24 ELSE 48 END))
         WHERE token_hash = $1",
        &link.hash[..],
        ip,
        known
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Worker side of [`Mailboxes::request_code`]: sends one, unless anything speaks against it.
pub async fn code_requested(
    emails: &AccountEmails,
    tx: &mut SystemTx,
    address: &str,
    browser: &str,
    ip: IpAddr,
) -> Result<(), MailboxError> {
    let Some(mailbox) = mailbox_at(tx.conn(), address).await? else {
        return Ok(());
    };
    let Some(owner) = hold(tx.conn(), mailbox).await? else {
        return Ok(());
    };
    if refusal(tx.conn(), mailbox, None).await?.is_some() {
        return Ok(());
    }
    let Some(email) = usable(tx.conn(), mailbox).await? else {
        return Ok(());
    };
    let ip = IpNetwork::from(ip.to_canonical());
    let Some(known) = within_budget(tx.conn(), mailbox, CODE, ip).await? else {
        return Ok(());
    };
    let browser_hash = sha256(browser.as_bytes());
    sqlx::query!(
        "UPDATE mail.mailbox_links SET used_at = now()
         WHERE mailbox_id = $1 AND browser_hash = $2 AND used_at IS NULL",
        mailbox,
        &browser_hash[..]
    )
    .execute(tx.conn())
    .await?;
    let code = new_code()?;
    // Nobody has the token of this row: a code is looked up by mailbox and browser.
    let link = OpaqueToken::generate()?;
    sqlx::query!(
        "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email,
             code_hash, browser_hash, expires_at)
         VALUES ($1, $2, $3, 'code', $4, $5, $6, now() + make_interval(mins => $7))",
        &link.hash[..],
        mailbox,
        owner.customer,
        email,
        &code_hash(browser, &code)[..],
        &browser_hash[..],
        CODE_MINUTES
    )
    .execute(tx.conn())
    .await?;
    note_asker(tx.conn(), &link, ip, known).await?;
    let post = Post::of(tx.conn(), emails, owner.customer).await?;
    let (first, second) = code.split_at(DIGITS / 2);
    let text = format!(
        "Your code for a new password of the mailbox {}:\n\n{first} {second}\n\n\
         Enter it on the page where you asked for it, in the same browser. It works for \
         {CODE_MINUTES} minutes.\n\n\
         If you did not ask for it, you can ignore this email: nothing changes without the code. \
         Never tell it to anybody, also not to people who say that they are from {}.\n",
        owner.address, post.envelope.product
    );
    let validity = Validity {
        minutes: CODE_MINUTES,
        link: Some(link.hash),
    };
    let subject = "Code for a new password";
    post.send(tx.conn(), &email, subject, text, Some(validity))
        .await
}

/// Worker side of [`Mailboxes::request_address`]: a link into the mailbox itself, so that only
/// who can read its mail names an address.
pub async fn address_requested(
    emails: &AccountEmails,
    tx: &mut SystemTx,
    address: &str,
    ip: IpAddr,
) -> Result<(), MailboxError> {
    let Some(mailbox) = mailbox_at(tx.conn(), address).await? else {
        return Ok(());
    };
    let Some(owner) = hold(tx.conn(), mailbox).await? else {
        return Ok(());
    };
    let refused = refusal(tx.conn(), mailbox, None).await?;
    let portal = match refused.as_deref() {
        None => false,
        Some("portal") => true,
        Some(_) => return Ok(()),
    };
    let ip = IpNetwork::from(ip.to_canonical());
    let Some(known) = within_budget(tx.conn(), mailbox, ADDRESS, ip).await? else {
        return Ok(());
    };
    let two_step_first = !portal && waits_for_two_step(tx.conn(), mailbox).await?;
    end_links(tx.conn(), mailbox, &[ADDRESS]).await?;
    let link = write_link(tx.conn(), mailbox, ADDRESS, ADDRESS_MINUTES, None).await?;
    note_asker(tx.conn(), &link, ip, known).await?;
    let post = Post::of(tx.conn(), emails, owner.customer).await?;
    let address = &owner.address;
    let (text, validity) = if portal {
        // Only for the budget.
        end_links(tx.conn(), mailbox, &[ADDRESS]).await?;
        let text = format!(
            "You wanted to add a private address that helps when you forget the password of \
             {address}. That is not possible for this mailbox: somebody signs in to a portal of \
             {} with an address whose mail arrives here, and who gets into the mailbox could get \
             into the portal as well.\n\n\
             If you forget the password, ask your administrator for a new one.\n",
            post.envelope.product
        );
        (text, None)
    } else if two_step_first {
        // Only for the budget.
        end_links(tx.conn(), mailbox, &[ADDRESS]).await?;
        let text = format!(
            "You wanted to add or change the private address that helps when you forget the \
             password of {address}. Your company asks for two-step sign-in, so please set that \
             up first:\n\
             {}{}\n\n\
             After that you can ask for this link again. If you cannot set it up, ask your \
             administrator.\n",
            post.envelope.portal,
            crate::own_page::PAGE
        );
        (text, None)
    } else {
        let text = format!(
            "Add a private address to the mailbox {address}: one of your own at another provider, \
             which you can read without this mailbox. If you forget the password, we send a code \
             there. The link works for one hour:\n\
             {}{RECOVERY_PAGE}#token={}\n\n\
             If you did not ask for this email, you can ignore it. Nothing changes without the \
             link.\n",
            post.envelope.portal,
            link.token.expose_secret()
        );
        let validity = Validity {
            minutes: ADDRESS_MINUTES,
            link: Some(link.hash),
        };
        (text, Some(validity))
    };
    let subject = "Add a private address for a forgotten password";
    post.send(tx.conn(), address, subject, text, validity).await
}

/// Tells the administrators of a customer which passwords were replaced with a code. The first
/// time at once, and then once a day at most. `false`: there is nobody to tell.
pub async fn tell_recovered_passwords(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query_scalar!(
        "SELECT c.id FROM customer.customers c
         WHERE c.id IN (SELECT m.customer_id FROM mail.mailboxes m WHERE m.password_recovered_at IS NOT NULL)
           AND (c.recovered_told_at BETWEEN now() - interval '1 day' AND now()) IS NOT TRUE
         LIMIT 1 FOR NO KEY UPDATE OF c SKIP LOCKED"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(customer) = customer else {
        return Ok(false);
    };
    sqlx::query!(
        "UPDATE customer.customers SET recovered_told_at = now() WHERE id = $1",
        customer
    )
    .execute(tx.conn())
    .await?;
    let mut told = sqlx::query!(
        r#"UPDATE mail.mailboxes m SET password_recovered_at = NULL FROM mail.domains d
           WHERE d.id = m.domain_id AND m.customer_id = $1 AND m.password_recovered_at IS NOT NULL
           RETURNING m.id, m.local_part || '@' || d.name AS "address!""#,
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    told.sort_by(|one, other| one.address.cmp(&other.address));
    let mut list = String::new();
    for mailbox in &told {
        let also = also_opens(tx.conn(), mailbox.id).await?;
        let end = if also.is_empty() { "" } else { "." };
        list.push_str(&format!("{}{end}{also}\n", mailbox.address));
    }
    if !told.is_empty() {
        let text = format!(
            "The owners of these mailboxes had forgotten their password and set a new one, with a \
             code that we sent to the private address which they had confirmed:\n\n{list}\n\
             You do not have to do anything. If an owner does not know about it, somebody else \
             did it: then set a new password yourself, and remove the private address.\n\n\
             This email comes once a day at most. You can turn the help off on the page of your \
             mailboxes:"
        );
        let post = Post::of(tx.conn(), emails, customer).await?;
        let subject = "Owners replaced a forgotten password";
        post.tell_managers(tx.conn(), subject, &text, "/mailboxes")
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

impl Mailboxes {
    /// Without a sign-in. Only writes the request down.
    pub async fn request_code(
        &self,
        address: &str,
        browser: &SecretString,
        client: &Client,
    ) -> Result<(), MailboxError> {
        self.request(Job::MailboxCode {
            address: address.chars().take(320).collect(),
            browser: browser.expose_secret().to_owned(),
            ip: client.ip,
        })
        .await
    }

    /// Without a sign-in. Only writes the request down.
    pub async fn request_address(
        &self,
        address: &str,
        client: &Client,
    ) -> Result<(), MailboxError> {
        self.request(Job::MailboxAddress {
            address: address.chars().take(320).collect(),
            ip: client.ip,
        })
        .await
    }

    async fn request(&self, job: Job) -> Result<(), MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        // Whoever asked has gone away by then.
        let validity = Validity {
            minutes: CODE_MINUTES,
            link: None,
        };
        let sealer = self.auth.email_sealer();
        let queued: Result<(), QueueError> =
            enqueue_valid(tx.conn(), sealer, None, &job, Some(validity)).await;
        queued?;
        tx.commit().await?;
        Ok(())
    }

    /// Exchanges the right code for a link that sets the password. Every try counts, also when
    /// many come at once.
    pub async fn check_code(
        &self,
        address: &str,
        browser: &str,
        code: &str,
    ) -> Result<SecretString, MailboxError> {
        let code = typed(code).ok_or_else(invalid_code)?;
        let mut tx = self.auth.db().begin_system().await?;
        let Some(mailbox) = mailbox_at(tx.conn(), address).await? else {
            return Err(invalid_code());
        };
        let Some(owner) = hold(tx.conn(), mailbox).await? else {
            return Err(invalid_code());
        };
        let tried = sqlx::query!(
            "UPDATE mail.mailbox_links SET tries = tries + 1
             WHERE token_hash = (SELECT token_hash FROM mail.mailbox_links
                                 WHERE mailbox_id = $1 AND purpose = 'code' AND browser_hash = $2
                                   AND used_at IS NULL AND expires_at > now()
                                 ORDER BY created_at DESC LIMIT 1)
               AND tries < $3
             RETURNING token_hash, code_hash, email",
            mailbox,
            &sha256(browser.as_bytes())[..],
            TRIES
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(tried) = tried else {
            return Err(invalid_code());
        };
        let right = tried.code_hash.as_deref() == Some(&code_hash(browser, &code)[..]);
        let mut token = None;
        if right
            && refusal(tx.conn(), owner.id, None).await?.is_none()
            && let Some(email) = usable(tx.conn(), owner.id).await?
            && tried.email.as_deref() == Some(email.as_str())
        {
            end_links(tx.conn(), owner.id, &[CODE, RESET]).await?;
            let link = write_link(tx.conn(), owner.id, RESET, CODE_MINUTES, Some(&email)).await?;
            token = Some(link.token);
        }
        // Also a wrong try, or it would not count.
        tx.commit().await?;
        token.ok_or_else(invalid_code)
    }

    /// For the page behind the link. Does not use it.
    pub async fn open_recovery_link(&self, token: &str) -> Result<RecoveryLink, MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        let link = look(tx.conn(), token, &[ADDRESS, CONFIRM, UNDO]).await?;
        let owner = hold(tx.conn(), link.mailbox)
            .await?
            .ok_or(MailboxError::Auth(AuthError::InvalidLink))?;
        let undo = (link.purpose == UNDO).then(OffsetDateTime::now_utc);
        may_change(tx.conn(), owner.id, owner.domain, undo).await?;
        if link.purpose != UNDO {
            may_name(tx.conn(), owner.id).await?;
        }
        let email = if link.purpose == ADDRESS {
            sqlx::query_scalar!(
                "SELECT email FROM mail.mailbox_recovery WHERE mailbox_id = $1",
                owner.id
            )
            .fetch_optional(tx.conn())
            .await?
        } else {
            link.email
        };
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        tx.commit().await?;
        Ok(RecoveryLink {
            address: owner.address,
            purpose: link.purpose,
            product: post.envelope.product,
            email_hint: email.as_deref().map(hint),
            expires_at: link.expires_at,
        })
    }

    /// Sends a link to the new address. The link from the mailbox stays good, for a mistake in
    /// typing.
    pub async fn name_address(&self, token: &str, email: &str) -> Result<(), MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        let link = look(tx.conn(), token, &[ADDRESS]).await?;
        let owner = hold(tx.conn(), link.mailbox)
            .await?
            .ok_or(MailboxError::Auth(AuthError::InvalidLink))?;
        // Whoever ended it holds the lock that we waited for.
        look(tx.conn(), token, &[ADDRESS]).await?;
        may_change(tx.conn(), owner.id, owner.domain, None).await?;
        may_name(tx.conn(), owner.id).await?;
        let email = outside_address(email, "email")?;
        let outside = sqlx::query_scalar!(r#"SELECT mail.is_outside($1) AS "outside!""#, email)
            .fetch_one(tx.conn())
            .await?;
        if !outside {
            return Err(invalid("email", HERE_AS_WELL));
        }
        let sent = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE mailbox_id = $1) AS "mailbox!",
                      count(*) FILTER (WHERE email = $2) AS "address!"
               FROM mail.mailbox_links
               WHERE purpose = 'confirm' AND (mailbox_id = $1 OR email = $2)
                 AND created_at BETWEEN now() - interval '1 day' AND now() + interval '10 minutes'"#,
            owner.id,
            email
        )
        .fetch_one(tx.conn())
        .await?;
        if sent.mailbox >= CONFIRMATIONS || sent.address >= CONFIRMATIONS {
            return Err(MailboxError::Conflict(
                "Too many emails were sent for this today. Try again tomorrow.",
            ));
        }
        end_links(tx.conn(), owner.id, &[CONFIRM]).await?;
        let link = write_link(tx.conn(), owner.id, CONFIRM, CONFIRM_MINUTES, Some(&email)).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let product = &post.envelope.product;
        let text = format!(
            "Somebody named this address to help with a forgotten password of a mailbox at \
             {product}: {}\n\n\
             If this is your mailbox, confirm it within one day:\n\
             {}{RECOVERY_PAGE}/confirm#token={}\n\n\
             If it is not, ignore this email.\n",
            owner.address,
            post.envelope.portal,
            link.token.expose_secret()
        );
        let validity = Validity {
            minutes: CONFIRM_MINUTES,
            link: Some(link.hash),
        };
        let subject = format!("Confirm your private address for {}", owner.address);
        post.send(tx.conn(), &email, &subject, text, Some(validity))
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn confirm_address(
        &self,
        token: &str,
        client: &Client,
    ) -> Result<Recovery, MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        let (link, owner) = take(tx.conn(), token, &[CONFIRM]).await?;
        may_change(tx.conn(), owner.id, owner.domain, None).await?;
        may_name(tx.conn(), owner.id).await?;
        let email = link.email.unwrap_or_default();
        // Its domain may have come here since.
        let outside = sqlx::query_scalar!(r#"SELECT mail.is_outside($1) AS "outside!""#, email)
            .fetch_one(tx.conn())
            .await?;
        if !outside {
            return Err(MailboxError::Conflict(HERE_AS_WELL));
        }
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let usable_from = put(&mut tx, &post, &owner, &email, false, client).await?;
        tx.commit().await?;
        Ok(Recovery {
            email_hint: hint(&email),
            usable_from,
        })
    }

    /// Brings back the address from before, which got this link.
    pub async fn undo_address(&self, token: &str, client: &Client) -> Result<(), MailboxError> {
        let mut tx = self.auth.db().begin_system().await?;
        let (link, owner) = take(tx.conn(), token, &[UNDO]).await?;
        let now = Some(OffsetDateTime::now_utc());
        may_change(tx.conn(), owner.id, owner.domain, now).await?;
        let undone = sqlx::query_scalar!(
            r#"WITH before AS (
                   SELECT mailbox_id, email FROM mail.mailbox_recovery
                   WHERE mailbox_id = $1 AND former_email = $2)
               UPDATE mail.mailbox_recovery r SET email = r.former_email,
                   -- Since when it has worked says whether it helps before two-step sign-in is
                   -- set up.
                   confirmed_at = r.former_confirmed_at, vouched = r.former_vouched,
                   usable_from = least(now(), r.former_confirmed_at + make_interval(days => $3)),
                   former_email = NULL, former_confirmed_at = NULL, former_vouched = false
               FROM before WHERE r.mailbox_id = before.mailbox_id
               RETURNING before.email AS "email!""#,
            owner.id,
            link.email,
            WAIT_DAYS
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MailboxError::Auth(AuthError::InvalidLink))?;
        end_links(tx.conn(), owner.id, &[UNDO, CODE, RESET, ADDRESS, CONFIRM]).await?;
        let detail = json!({"undone": true, "to": link.email.as_deref().map(hint)});
        let action = Action::MailboxRecoveryRemoved;
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let (address, undone) = (&owner.address, hint(&undone));
        let subject = format!("Change of the private address of {address} undone");
        let text = format!(
            "The address {undone} was removed from the mailbox {address}, and the one from before \
             works again. Whoever reads the email there wanted that: perhaps somebody else could \
             open the mailbox and had named {undone}.\n\n\
             Please set a new password for the mailbox now:"
        );
        let own = format!(
            "The address {undone} was removed from your mailbox {address}, and the one from before \
             works again.\n\n\
             If you did not name {undone}, somebody else could open your mailbox. Ask your \
             administrator to set a new password.\n"
        );
        post.send(tx.conn(), address, &subject, own, None).await?;
        let path = format!("/mailboxes/{}", owner.id);
        post.tell_managers(tx.conn(), &subject, &text, &path)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Removes the private address of a mailbox. None is well too.
    pub async fn remove_recovery(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        resellermail_tenants::refuse_while_moving(tx.conn(), before.domain).await?;
        let removed = sqlx::query_scalar!(
            "DELETE FROM mail.mailbox_recovery WHERE mailbox_id = $1 RETURNING email",
            before.id
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(removed) = removed else {
            return Ok(before);
        };
        let detail = json!({"address": before.address});
        let action = Action::MailboxRecoveryRemoved;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        let post = Post::of(tx.conn(), self.auth.emails(), before.customer).await?;
        tell_removed(&mut tx, &post, before.id, &before.address, &removed).await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    /// Whether owners of the mailboxes of a customer can replace a forgotten password.
    pub async fn password_help(
        &self,
        actor: &Identity,
        customer: CustomerId,
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let enabled = sqlx::query_scalar!(
            "SELECT mailbox_password_help FROM customer.customers WHERE id = $1",
            customer.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(enabled)
    }

    /// Off: no code is sent and none works any more. The addresses stay, for when it is on
    /// again.
    pub async fn set_password_help(
        &self,
        actor: &Identity,
        customer: CustomerId,
        enabled: bool,
        client: &Client,
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let before = sqlx::query_scalar!(
            "SELECT mailbox_password_help FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
            customer.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if before == enabled {
            return Ok(enabled);
        }
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: customer.as_uuid(),
            client,
        };
        let detail = json!({"enabled": enabled});
        entry
            .record(&mut tx, Action::CustomerPasswordHelpChanged, detail)
            .await?;
        // A customer cannot write its own row, because of the other columns.
        let mut tx = tx.into_system().await?;
        sqlx::query!(
            "UPDATE customer.customers SET mailbox_password_help = $2 WHERE id = $1",
            customer.as_uuid(),
            enabled
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_as_people_type_it() {
        for text in ["12345678", "1234 5678", " 1234-5678 "] {
            assert_eq!(typed(text).as_deref(), Some("12345678"), "{text}");
        }
        for text in ["", "1234567", "123456789", "1234567a", "１２３４５６７８"] {
            assert_eq!(typed(text), None, "{text}");
        }
    }

    #[test]
    fn a_code_has_eight_digits_and_belongs_to_a_browser() {
        for _ in 0..200 {
            let code = new_code().ok().unwrap();
            assert_eq!(typed(&code), Some(code));
        }
        assert_ne!(code_hash("one", "12345678"), code_hash("other", "12345678"));
    }
}
