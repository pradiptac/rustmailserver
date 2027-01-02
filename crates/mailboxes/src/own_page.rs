//! The page "Security of my mailbox": what the owner of a mailbox does without an administrator.
//!
//! Whoever is here has shown the password of the mailbox, and stolen passwords are what the rules
//! of a company are for. So the password alone sets up nothing: that takes a link which only the
//! owner can read, or a recovery code. And while the company asks for two-step sign-in, everything
//! that would open the mailbox past it is closed until it is set up.
//!
//! The mail server alone can say whether a password or a code is right. The API asks it with the
//! address of the visitor. What only a key of the platform can do waits in
//! `mail.mailbox_security` for the provisioning worker, and the page waits for that.

use std::{collections::BTreeMap, net::IpAddr, sync::Arc, time::Duration};

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_auth::{Auth, AuthError};
use resellermail_core::Client;
use resellermail_crypto::{OpaqueToken, Sealer, random_bytes, sha256};
use resellermail_mail_engine::{MailError, NewAppPassword, OwnerCheck, OwnerSignIn, Owners};
use resellermail_notifications::Validity;
use resellermail_rbac::SystemTx;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use tokio::time::Instant;
use totp_rs::{Algorithm, Builder, Secret, Totp};
use uuid::Uuid;

use crate::{
    AppPassword, MailboxError,
    address::Address,
    invalid,
    links::{
        ADDRESS, CODE, CONFIRM, INVITE, Owner, RESET, SECURITY, end_links, hint, hold, look,
        record_own, take, write_link,
    },
    own_work::sealed_for,
    phone_profile::{self, PhoneProfileLink, PhoneSettings},
    phones::{self, PhoneServer, Phones},
    recovery::{owner_addresses, usable, within_budget_of},
    rules::{CopiedTo, copied_to},
    told::Post,
};

pub(crate) const PAGE: &str = "/mailbox/security";
const SESSION_MINUTES: i32 = 15;
/// To the owner.
const LINK_MINUTES: i32 = 60;
const SETUP_MINUTES: i32 = 15;
const SECRET_BYTES: usize = 20;
pub(crate) const RECOVERY_CODES: usize = 10;
const MOST_APP_PASSWORDS: usize = 20;
const LONGEST_NAME: usize = 60;
const LONGEST_DAYS: u16 = 3650;
/// A request of the portal ends after 30 seconds.
const PATIENCE: Duration = Duration::from_secs(12);
const LOOK_AGAIN: Duration = Duration::from_millis(300);

const NOT_SET_UP: &str = "Your company asks for two-step sign-in. Set it up first.";
const ONLY_SET_UP: &str = "You came with a recovery code. Set up two-step sign-in again first.";
const BUSY: &str = "The last change is still being made. Try again in a minute.";
/// What the API seals for the worker to try its key on.
pub(crate) const KEY_SHOWN: &str = "mailbox key";

const UNAVAILABLE: &str =
    "Two-step sign-in cannot be set up here at the moment. Ask your administrator.";

#[derive(Clone)]
pub struct OwnPage {
    auth: Arc<Auth>,
    /// By the name of the mail server.
    owners: Arc<BTreeMap<String, Arc<dyn Owners>>>,
    /// Without it nobody can set up two-step sign-in.
    sealer: Option<Arc<Sealer>>,
    phones: PhoneServer,
}

/// Who says that a mailbox is his.
pub enum Claim {
    Address(String),
    /// From a link.
    Link(SecretString),
}

pub struct Proof {
    pub password: SecretString,
    /// From the app of the owner.
    pub code: Option<SecretString>,
}

/// Whose tries a sign-in counts among. Strangers can use up only their own.
pub enum Visitor {
    /// A network from which the owner has signed in before.
    Known(IpNetwork),
    /// Whoever has a link. The name of the link, which is no secret.
    Link(String),
    Stranger,
}

/// For the limits, which count before the mail server is asked. For an address that nobody has
/// it is the address, so that nobody learns that from the limit.
pub struct Asked {
    pub limited_as: String,
    pub from: Visitor,
    claim: Claim,
    mailbox: Option<Uuid>,
}

pub struct Session {
    hash: [u8; 32],
    pub mailbox: Uuid,
    proven: bool,
    recovering: bool,
    created_at: OffsetDateTime,
    ends_at: OffsetDateTime,
}

/// What the owner has to show besides the password before two-step sign-in is set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProofNeeded {
    None,
    /// The code of the present app.
    Code,
    /// A link that we send to the private address.
    Private,
    /// A link that we send into the mailbox.
    Mailbox,
    /// A link from the administrator.
    Administrator,
}

#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct MayUse {
    pub imap: bool,
    pub pop3: bool,
    pub sending: bool,
    pub dav: bool,
    /// All three switches: of the platform, the company and the mailbox.
    pub active_sync: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailboxSecurity {
    pub address: String,
    pub display_name: Option<String>,
    /// The name of the brand.
    pub product: String,
    pub webmail_url: String,
    /// What a mail program needs as the name of the server, with an app password.
    pub mail_server: Option<String>,
    pub two_step: bool,
    /// The company asks for two-step sign-in.
    pub asked: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub due_at: Option<OffsetDateTime>,
    /// That time is over: the password alone opens nothing until it is set up.
    pub locked: bool,
    /// Came with a recovery code: a new set-up and a new password are all that is possible.
    pub recovering: bool,
    pub proof: ProofNeeded,
    pub recovery_codes_left: i64,
    /// Of the private address that works now.
    pub recovery_hint: Option<String>,
    /// The mailbox can be opened only from the networks of the company.
    pub networks_limited: bool,
    /// Who gets copies of what arrives here and is sent, set up by the company. To be shown
    /// always, if it is not empty.
    pub copied_to: Vec<CopiedTo>,
    pub app_passwords: Vec<AppPassword>,
    /// `false`: two-step sign-in has to be set up first.
    pub app_passwords_allowed: bool,
    pub may_use: MayUse,
    /// What a phone needs, with an app password of its own.
    pub phones: PhoneSettings,
    /// The mail server does not have the last change yet.
    pub pending: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub ends_at: OffsetDateTime,
}

/// What the page behind a link shows before the password is asked for.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SecurityLink {
    pub address: String,
    pub product: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

pub struct TwoStepSetup {
    /// For typing into the app by hand.
    pub secret: SecretString,
    /// `otpauth://` address for the QR code.
    pub url: SecretString,
    pub expires_at: OffsetDateTime,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SentTo {
    /// `private` or `mailbox`.
    pub to: ProofNeeded,
    /// Of the private address.
    pub hint: Option<String>,
}

pub struct MadeForOwner {
    pub id: String,
    pub password: SecretString,
    pub address: String,
}

/// What the worker does while the page waits.
#[derive(Clone, Copy)]
enum Wait<'a> {
    Written,
    /// The mail server takes one more app password.
    Place,
    /// It has this one, with its rights, and no place is left.
    AppPassword(&'a str),
}

impl<'a> Wait<'a> {
    const fn app_password(self) -> Option<&'a str> {
        match self {
            Self::AppPassword(id) => Some(id),
            Self::Written | Self::Place => None,
        }
    }
}

struct Found {
    id: Uuid,
    customer: Uuid,
    address: String,
    display_name: Option<String>,
    /// On the mail server.
    account: Option<String>,
    node: Option<String>,
    /// Also when only the worker has to write it.
    two_step: bool,
    /// It is confirmed, and the mail server does not have it yet: the password alone still opens.
    being_written: bool,
    due_at: Option<OffsetDateTime>,
    locked: bool,
    networks: Vec<IpNetwork>,
    inside: bool,
    refused: bool,
}

impl Found {
    fn asked(&self) -> bool {
        self.due_at.is_some()
    }
    /// It opens with a second factor, or nobody asks for one.
    fn past_the_rule(&self) -> bool {
        self.two_step && !self.being_written || !self.asked()
    }
    fn past_the_rule_or(&self, otherwise: &'static str) -> Result<(), MailboxError> {
        if self.being_written {
            return Err(MailboxError::Conflict(BUSY));
        }
        if !self.past_the_rule() {
            return Err(MailboxError::Conflict(otherwise));
        }
        Ok(())
    }
}

/// Until the mail server has the two-step sign-in that the owner has just confirmed, the password
/// alone counts there. Nothing that it opens may undo the set-up. The mailbox is held.
pub(crate) async fn refuse_while_written(
    conn: &mut PgConnection,
    mailbox: Uuid,
) -> Result<(), MailboxError> {
    let waits = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.mailbox_security
                          WHERE mailbox_id = $1 AND step = 'confirmed') AS "waits!""#,
        mailbox
    )
    .fetch_one(conn)
    .await?;
    if waits {
        return Err(MailboxError::Conflict(BUSY));
    }
    Ok(())
}

fn totp(secret: Vec<u8>, account: &str, issuer: &str) -> Result<Totp, MailboxError> {
    // Colons separate the parts of the otpauth label. Everything else is what every app and
    // the mail server take for granted.
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(Secret::from(secret))
        .with_issuer(Some(issuer.replace(':', " ")))
        .with_account_name(account.replace(':', "_"))
        .build()
        .map_err(|_| MailboxError::Data("TOTP parameters"))
}

/// 80 random bits as `xxxx-xxxx-xxxx-xxxx`, without signs that look alike.
fn recovery_code() -> Result<String, MailboxError> {
    const ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let bytes = random_bytes::<16>()?;
    let mut code = String::with_capacity(19);
    for (i, byte) in bytes.iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            code.push('-');
        }
        code.push(char::from(ALPHABET[usize::from(byte % 32)]));
    }
    Ok(code)
}

/// Of a recovery code as people type it.
fn recovery_hash(mailbox: Uuid, code: &str) -> [u8; 32] {
    let code: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    sha256(format!("mailbox-recovery:{mailbox}:{code}").as_bytes())
}

fn six_digits(code: &SecretString) -> Option<String> {
    let code: String = code
        .expose_secret()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    (code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())).then_some(code)
}

const fn session_ended() -> MailboxError {
    MailboxError::Auth(AuthError::SessionEnded)
}

impl From<MailError> for MailboxError {
    fn from(error: MailError) -> Self {
        match error {
            // The mail server does not let the visitor in, for example after too many tries.
            MailError::Forbidden(_) | MailError::Unauthorized => Self::Refused,
            MailError::Busy => Self::Conflict(BUSY),
            other => Self::MailServer(other),
        }
    }
}

impl OwnPage {
    pub fn new(auth: Arc<Auth>) -> Self {
        Self {
            auth,
            owners: Arc::default(),
            sealer: None,
            phones: PhoneServer::default(),
        }
    }

    #[must_use]
    pub fn with_phones(mut self, server: PhoneServer) -> Self {
        self.phones = server;
        self
    }

    #[must_use]
    pub fn with(
        mut self,
        owners: BTreeMap<String, Arc<dyn Owners>>,
        sealer: Option<Sealer>,
    ) -> Self {
        self.owners = Arc::new(owners);
        self.sealer = sealer.map(Arc::new);
        self
    }

    pub fn can_set_up(&self) -> Result<(), MailboxError> {
        if self.sealer.is_none() || self.owners.is_empty() {
            return Err(MailboxError::Conflict(UNAVAILABLE));
        }
        Ok(())
    }

    /// Lets the worker see whether it has the same key ([`Worker::check_key`](crate::Worker)).
    pub async fn show_key(&self) -> Result<(), MailboxError> {
        let mut tx = self.begin().await?;
        let Some(sealer) = &self.sealer else {
            sqlx::query!("DELETE FROM infrastructure.mailbox_key")
                .execute(tx.conn())
                .await?;
            tx.commit().await?;
            return Ok(());
        };
        let there = sqlx::query_scalar!("SELECT sealed FROM infrastructure.mailbox_key")
            .fetch_optional(tx.conn())
            .await?;
        let newest = sealer.marks().into_iter().next().unwrap_or_default();
        let right = there.is_some_and(|sealed| {
            sealed.starts_with(&newest) && sealer.open(KEY_SHOWN, &sealed).is_ok()
        });
        if !right {
            sqlx::query!(
                "INSERT INTO infrastructure.mailbox_key (sealed) VALUES ($1)
                 ON CONFLICT (single) DO UPDATE SET sealed = excluded.sealed, readable = NULL",
                sealer.seal(KEY_SHOWN, b"").map_err(AuthError::from)?
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn begin(&self) -> Result<SystemTx, sqlx::Error> {
        self.auth.db().begin_system().await
    }

    /// `trusted`: when somebody whom the platform trusts gave the owner this way in. That counts
    /// also for a mailbox that was blocked before.
    async fn found(
        tx: &mut SystemTx,
        mailbox: Uuid,
        trusted: Option<OffsetDateTime>,
        ip: IpAddr,
    ) -> Result<Found, MailboxError> {
        let trusted = trusted.unwrap_or(OffsetDateTime::UNIX_EPOCH);
        let ip = IpNetwork::from(ip.to_canonical());
        sqlx::query_as!(
            Found,
            r#"SELECT m.id, m.customer_id AS customer,
                      m.local_part || '@' || d.name AS "address!", m.display_name,
                      m.engine_id AS account, n.name AS "node?",
                      coalesce(m.two_step, false) OR w.written AS "two_step!",
                      w.written AS "being_written!", m.two_step_due_at AS due_at,
                      m.two_step_locked AS locked, a.networks AS "networks!",
                      a.networks = '{}' OR $3::inet <<= ANY (a.networks::inet[]) AS "inside!",
                      mail.password_refused(m.id, $2) IS NOT NULL AS "refused!"
               FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
               LEFT JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
               CROSS JOIN LATERAL (
                   SELECT mail.networks_of(m.customer_id, m.networks_exempt) AS networks) a
               CROSS JOIN LATERAL (
                   SELECT EXISTS (SELECT 1 FROM mail.mailbox_security s
                                  WHERE s.mailbox_id = m.id AND s.step = 'confirmed') AS written) w
               WHERE m.id = $1 AND m.status <> 'deleted'"#,
            mailbox,
            trusted,
            ip
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MailboxError::Refused)
    }

    /// Asks the mail server whether password and code are right.
    async fn check(
        &self,
        found: &Found,
        proof: &Proof,
        client: &Client,
    ) -> Result<OwnerCheck, MailboxError> {
        if found.refused || !found.inside || found.account.is_none() {
            return Ok(OwnerCheck::Wrong);
        }
        let owners = self.owners_of(found)?;
        Ok(owners.check(&Self::sign_in(found, proof, client)).await?)
    }

    fn owners_of(&self, found: &Found) -> Result<&Arc<dyn Owners>, MailboxError> {
        let node = found.node.as_deref().unwrap_or_default();
        self.owners.get(node).ok_or_else(|| {
            MailboxError::MailServer(MailError::Unavailable(format!(
                "no settings for the mail server {node}"
            )))
        })
    }

    fn sign_in(found: &Found, proof: &Proof, client: &Client) -> OwnerSignIn {
        OwnerSignIn {
            address: found.address.clone(),
            password: proof.password.clone(),
            code: proof.code.as_ref().and_then(six_digits).map(Into::into),
            from: client.ip,
        }
    }

    // Signing in -------------------------------------------------------------------------------

    pub async fn asked(&self, claim: Claim, client: &Client) -> Result<Asked, MailboxError> {
        let mut tx = self.begin().await?;
        let mut from = Visitor::Stranger;
        let (mailbox, name) = match &claim {
            Claim::Address(text) => {
                let name: String = text.trim().chars().take(320).collect::<String>();
                let name = name.to_lowercase();
                let found = Self::named(&mut tx, &name).await?;
                if let Some(mailbox) = found
                    && let Some(network) = Self::known_network(&mut tx, mailbox, client.ip).await?
                {
                    from = Visitor::Known(network);
                }
                (found, name)
            }
            Claim::Link(token) => {
                let token = token.expose_secret();
                let link = look(tx.conn(), token, &[SECURITY]).await?;
                let hash = sha256(token.as_bytes());
                let name = hash[..8].iter();
                from = Visitor::Link(name.map(|byte| format!("{byte:02x}")).collect());
                (Some(link.mailbox), String::new())
            }
        };
        tx.commit().await?;
        Ok(Asked {
            limited_as: mailbox.map_or(name, |id| id.to_string()),
            from,
            claim,
            mailbox,
        })
    }

    /// The network of a visitor, if the owner has signed in from there: with a mail program, or
    /// in the webmail while the mail log goes back so far.
    async fn known_network(
        tx: &mut SystemTx,
        mailbox: Uuid,
        ip: IpAddr,
    ) -> Result<Option<IpNetwork>, sqlx::Error> {
        sqlx::query_scalar!(
            r#"WITH v AS (SELECT network(set_masklen($2::inet,
                              CASE family($2::inet) WHEN 4 THEN 24 ELSE 48 END)) AS network)
               SELECT v.network::inet AS "network!: IpNetwork" FROM v
               WHERE EXISTS (SELECT 1 FROM abuse.sign_in_networks n
                             WHERE n.mailbox_id = $1 AND n.network = v.network)
                  OR EXISTS (SELECT 1 FROM trace.sign_ins s
                             WHERE s.mailbox_id = $1 AND s.result = 'ok'
                               AND s.address <<= v.network)"#,
            mailbox,
            IpNetwork::from(ip.to_canonical())
        )
        .fetch_optional(tx.conn())
        .await
    }

    /// Only by its first address: with that it signs in.
    async fn named(tx: &mut SystemTx, name: &str) -> Result<Option<Uuid>, sqlx::Error> {
        let Ok(address) = Address::parse(name) else {
            return Ok(None);
        };
        sqlx::query_scalar!(
            "SELECT m.id FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
             WHERE d.name = $1 AND m.local_part = $2 AND m.kind = 'person'
               AND m.status <> 'deleted'",
            address.domain,
            address.local_part
        )
        .fetch_optional(tx.conn())
        .await
    }

    /// For the page behind a link. Does not use it.
    pub async fn open_link(&self, token: &SecretString) -> Result<SecurityLink, MailboxError> {
        let mut tx = self.begin().await?;
        let link = look(tx.conn(), token.expose_secret(), &[SECURITY]).await?;
        let owner = hold(tx.conn(), link.mailbox)
            .await?
            .ok_or(MailboxError::Auth(AuthError::InvalidLink))?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        tx.commit().await?;
        Ok(SecurityLink {
            address: owner.address,
            product: post.envelope.product,
            expires_at: link.expires_at,
        })
    }

    /// Every reason against it gives the same answer, except that the code is missing: that
    /// says no more than the sign-in of the mail server does.
    pub async fn open(
        &self,
        asked: Asked,
        proof: &Proof,
        recovery_code: Option<&SecretString>,
        client: &Client,
    ) -> Result<(SecretString, Session), MailboxError> {
        let mailbox = asked.mailbox.ok_or(MailboxError::Refused)?;
        let mut tx = self.begin().await?;
        let trusted = match &asked.claim {
            Claim::Address(_) => None,
            Claim::Link(token) => {
                let link = look(tx.conn(), token.expose_secret(), &[SECURITY]).await?;
                Some(link.created_at)
            }
        };
        let found = Self::found(&mut tx, mailbox, trusted, client.ip).await?;
        tx.commit().await?;

        let answer = self.check(&found, proof, client).await?;
        let mut recovering = false;
        match answer {
            OwnerCheck::Wrong => return Err(MailboxError::Refused),
            OwnerCheck::Right => {}
            // The link stands for the code, and where nobody has one it is not asked for. What
            // such a session can do says `proof_needed`.
            OwnerCheck::CodeNeeded if trusted.is_some() || found.locked && !found.two_step => {}
            OwnerCheck::CodeNeeded if recovery_code.is_some() => recovering = true,
            OwnerCheck::CodeNeeded => return Err(MailboxError::CodeNeeded),
        }

        let mut tx = self.begin().await?;
        let owner = match &asked.claim {
            Claim::Address(_) => hold(tx.conn(), mailbox).await?,
            Claim::Link(token) => {
                let (_, owner) = take(tx.conn(), token.expose_secret(), &[SECURITY]).await?;
                Some(owner)
            }
        };
        let owner = owner.ok_or(MailboxError::Refused)?;
        // The password was right, so this says nothing to strangers.
        refuse_while_written(tx.conn(), mailbox).await?;
        if let Some(code) = recovery_code.filter(|_| recovering) {
            self.use_recovery_code(&mut tx, &owner, code, client)
                .await?;
        }
        sqlx::query!(
            "DELETE FROM mail.mailbox_sessions
             WHERE mailbox_id = $1 AND (expires_at <= now() OR proven AND $2)",
            mailbox,
            trusted.is_some()
        )
        .execute(tx.conn())
        .await?;
        let token = OpaqueToken::generate()?;
        let row = sqlx::query!(
            "INSERT INTO mail.mailbox_sessions
                 (token_hash, mailbox_id, customer_id, proven, recovering, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(mins => $6))
             RETURNING created_at, expires_at",
            &token.hash[..],
            mailbox,
            owner.customer,
            trusted.is_some(),
            recovering,
            SESSION_MINUTES
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        let session = Session {
            hash: token.hash,
            mailbox,
            proven: trusted.is_some(),
            recovering,
            created_at: row.created_at,
            ends_at: row.expires_at,
        };
        Ok((token.token, session))
    }

    async fn use_recovery_code(
        &self,
        tx: &mut SystemTx,
        owner: &Owner,
        code: &SecretString,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let used = sqlx::query!(
            "UPDATE mail.mailbox_recovery_codes SET used_at = now()
             WHERE mailbox_id = $1 AND code_hash = $2 AND used_at IS NULL",
            owner.id,
            &recovery_hash(owner.id, code.expose_secret())[..]
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if used == 0 {
            return Err(MailboxError::Refused);
        }
        let action = Action::MailboxRecoveryCodeUsed;
        record_own(tx.conn(), action, owner, client, json!({})).await?;
        let text = format!(
            "Somebody signed in to the security page of the mailbox {} with the password and a \
             recovery code. With that, two-step sign-in can be set up on another phone, and a new \
             password goes with it.",
            owner.address
        );
        let subject = format!("Recovery code used for {}", owner.address);
        self.tell(tx, owner, &subject, &text).await
    }

    pub async fn session(&self, token: &SecretString) -> Result<Session, MailboxError> {
        let hash = sha256(token.expose_secret().as_bytes());
        let mut tx = self.begin().await?;
        let row = sqlx::query!(
            "SELECT mailbox_id, proven, recovering, created_at, expires_at
             FROM mail.mailbox_sessions WHERE token_hash = $1 AND expires_at > now()",
            &hash[..]
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(session_ended)?;
        tx.commit().await?;
        Ok(Session {
            hash,
            mailbox: row.mailbox_id,
            proven: row.proven,
            recovering: row.recovering,
            created_at: row.created_at,
            ends_at: row.expires_at,
        })
    }

    /// Nothing open is well too.
    pub async fn close(&self, token: &SecretString) -> Result<(), MailboxError> {
        let mut tx = self.begin().await?;
        sqlx::query!(
            "DELETE FROM mail.mailbox_sessions WHERE token_hash = $1",
            &sha256(token.expose_secret().as_bytes())[..]
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The mailbox of a session, unless it was closed or cannot be opened from here meanwhile.
    async fn of(
        tx: &mut SystemTx,
        session: &Session,
        client: &Client,
    ) -> Result<Found, MailboxError> {
        let trusted = session.proven.then_some(session.created_at);
        let found = Self::found(tx, session.mailbox, trusted, client.ip).await;
        match found {
            Ok(found) if !found.refused && found.inside => Ok(found),
            Ok(_) | Err(MailboxError::Refused) => Err(session_ended()),
            Err(error) => Err(error),
        }
    }

    /// Locks the mailbox, and looks again whether the session is there.
    async fn hold(tx: &mut SystemTx, session: &Session) -> Result<Owner, MailboxError> {
        let owner = hold(tx.conn(), session.mailbox).await?;
        let there = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.mailbox_sessions
                              WHERE token_hash = $1 AND expires_at > now()) AS "there!""#,
            &session.hash[..]
        )
        .fetch_one(tx.conn())
        .await?;
        owner.filter(|_| there).ok_or_else(session_ended)
    }

    async fn proof_needed(
        tx: &mut SystemTx,
        session: &Session,
        found: &Found,
    ) -> Result<(ProofNeeded, Option<String>), MailboxError> {
        let private = usable(tx.conn(), found.id).await?;
        let needed = if session.proven || session.recovering {
            ProofNeeded::None
        } else if found.two_step {
            ProofNeeded::Code
        } else if private.is_some() {
            // Whoever stole the password reads what comes into the mailbox, but not this.
            ProofNeeded::Private
        } else if found.locked
            || found
                .due_at
                .is_some_and(|at| at <= OffsetDateTime::now_utc())
        {
            ProofNeeded::Administrator
        } else {
            ProofNeeded::Mailbox
        };
        Ok((needed, private))
    }

    pub async fn state(
        &self,
        session: &Session,
        client: &Client,
    ) -> Result<MailboxSecurity, MailboxError> {
        let mut tx = self.begin().await?;
        let found = Self::of(&mut tx, session, client).await?;
        let (proof, private) = Self::proof_needed(&mut tx, session, &found).await?;
        let more = sqlx::query!(
            r#"SELECT m.credentials AS "app_passwords!: sqlx::types::Json<Vec<AppPassword>>",
                      (SELECT count(*) FROM mail.mailbox_recovery_codes c
                       WHERE c.mailbox_id = m.id AND c.used_at IS NULL) AS "codes!",
                      m.password_hash IS NOT NULL OR coalesce(s.step IN ('confirmed', 'removing')
                          OR s.place_until IS NOT NULL OR s.removing <> '{}', false) AS "pending!"
               FROM mail.mailboxes m
               LEFT JOIN mail.mailbox_security s ON s.mailbox_id = m.id
               WHERE m.id = $1"#,
            found.id
        )
        .fetch_one(tx.conn())
        .await?;
        let post = Post::of(tx.conn(), self.auth.emails(), found.customer).await?;
        let webmail = &post.envelope.webmail;
        let about = phone_profile::about(&mut tx, found.id, &self.phones, webmail).await?;
        let copied_to = copied_to(tx.conn(), found.id).await?;
        tx.commit().await?;
        Ok(MailboxSecurity {
            copied_to,
            two_step: found.two_step,
            asked: found.asked(),
            due_at: found.due_at,
            locked: found.locked,
            recovering: session.recovering,
            proof,
            recovery_codes_left: more.codes,
            recovery_hint: private.as_deref().map(hint),
            networks_limited: !found.networks.is_empty(),
            app_passwords: more.app_passwords.0,
            app_passwords_allowed: found.past_the_rule_or(NOT_SET_UP).is_ok()
                && !session.recovering,
            may_use: about.may,
            phones: about.settings,
            pending: more.pending,
            ends_at: session.ends_at,
            address: found.address,
            display_name: found.display_name,
            product: post.envelope.product,
            webmail_url: post.envelope.webmail,
            mail_server: about.mail_server,
        })
    }

    // Two-step sign-in -------------------------------------------------------------------------

    /// Sends the link that proves who the owner is.
    pub async fn send_link(
        &self,
        session: &Session,
        client: &Client,
    ) -> Result<SentTo, MailboxError> {
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let found = Self::of(&mut tx, session, client).await?;
        let (needed, private) = Self::proof_needed(&mut tx, session, &found).await?;
        let to = match (needed, private.as_deref()) {
            (ProofNeeded::Private, Some(private)) => private,
            (ProofNeeded::Mailbox, _) => &owner.address,
            _ => {
                return Err(MailboxError::Conflict(
                    "No link is needed or possible here.",
                ));
            }
        };
        let asker = within_budget_of(tx.conn(), owner.id, SECURITY, client.ip).await?;
        let Some(asker) = asker else {
            return Err(MailboxError::Conflict(
                "Too many links were sent today. Try again tomorrow, or ask your administrator.",
            ));
        };
        let link = write_link(tx.conn(), owner.id, SECURITY, LINK_MINUTES, Some(to)).await?;
        asker.note(tx.conn(), &link).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let address = &owner.address;
        let text = format!(
            "You want to set up two-step sign-in for the mailbox {address}. Open this link and \
             enter the password of the mailbox. It works once and for one hour:\n\
             {}{PAGE}#token={}\n\n\
             If this was not you, somebody else knows the password of the mailbox. Do not open \
             the link, and ask your administrator at once for a new password.\n",
            post.envelope.portal,
            link.token.expose_secret()
        );
        let validity = Validity {
            minutes: LINK_MINUTES,
            link: Some(link.hash),
        };
        let subject = format!("Two-step sign-in for {address}");
        post.send(tx.conn(), to, &subject, text, Some(validity))
            .await?;
        tx.commit().await?;
        Ok(SentTo {
            to: needed,
            hint: (needed == ProofNeeded::Private).then(|| hint(to)),
        })
    }

    /// Shows what the app of the owner needs. Nothing changes before [`Self::confirm`].
    pub async fn begin_two_step(
        &self,
        session: &Session,
        proof: &Proof,
        new_password: Option<&SecretString>,
        client: &Client,
    ) -> Result<TwoStepSetup, MailboxError> {
        let sealer = self
            .sealer
            .as_ref()
            .ok_or(MailboxError::Conflict(UNAVAILABLE))?;
        let mut tx = self.begin().await?;
        let found = Self::of(&mut tx, session, client).await?;
        let (needed, _) = Self::proof_needed(&mut tx, session, &found).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), found.customer).await?;
        tx.commit().await?;
        if !matches!(needed, ProofNeeded::None | ProofNeeded::Code) {
            return Err(MailboxError::Forbidden(
                "First open the link that shows that you are the owner.",
            ));
        }
        if session.recovering != new_password.is_some() {
            return Err(invalid(
                "new_password",
                if session.recovering {
                    "Choose a new password as well."
                } else {
                    "Change the password on its own."
                },
            ));
        }
        if needed == ProofNeeded::Code && proof.code.is_none() {
            return Err(MailboxError::CodeNeeded);
        }
        match self.check(&found, proof, client).await? {
            OwnerCheck::Right => {}
            OwnerCheck::CodeNeeded if needed == ProofNeeded::None => {}
            OwnerCheck::CodeNeeded => return Err(MailboxError::CodeNeeded),
            OwnerCheck::Wrong => return Err(MailboxError::Refused),
        }
        if let Some(new) = new_password {
            self.may_be_password(&found, new, &proof.password).await?;
        }
        let password = new_password.unwrap_or(&proof.password);
        let hash = self.auth.hash_password(password).await?;

        let secret = random_bytes::<SECRET_BYTES>()?;
        let text = SecretString::from(Secret::from(&secret[..]).to_base32());
        let totp = totp(secret.to_vec(), &found.address, &post.envelope.product)?;

        let attempt = Uuid::new_v4();
        let sealed = sealer.seal(
            &sealed_for(found.id, attempt),
            text.expose_secret().as_bytes(),
        )?;
        let mut tx = self.begin().await?;
        Self::hold(&mut tx, session).await?;
        let expires_at = sqlx::query_scalar!(
            r#"INSERT INTO mail.mailbox_security AS s (mailbox_id, customer_id, step, step_id,
                   sealed_secret, password_hash, new_password, step_until)
               VALUES ($1, $2, 'shown', $3, $4, $5, $6, now() + make_interval(mins => $7))
               ON CONFLICT (mailbox_id) DO UPDATE SET step = 'shown', step_id = excluded.step_id,
                   sealed_secret = excluded.sealed_secret, password_hash = excluded.password_hash,
                   new_password = excluded.new_password, step_until = excluded.step_until
               WHERE s.step IS NULL OR s.step = 'shown'
               RETURNING step_until AS "until!""#,
            found.id,
            found.customer,
            attempt,
            sealed,
            hash,
            new_password.is_some(),
            SETUP_MINUTES
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MailboxError::Conflict(BUSY))?;
        tx.commit().await?;
        Ok(TwoStepSetup {
            url: totp
                .to_url()
                .map_err(|_| MailboxError::Data("TOTP parameters"))?
                .into(),
            secret: text,
            expires_at,
        })
    }

    async fn may_be_password(
        &self,
        found: &Found,
        new: &SecretString,
        old: &SecretString,
    ) -> Result<(), MailboxError> {
        if new.expose_secret() == old.expose_secret() {
            return Err(invalid("new_password", "Choose another one than before."));
        }
        let mut context = vec![found.address.clone()];
        context.extend(found.display_name.clone());
        match self.auth.check_password(new, context).await {
            Err(AuthError::WeakPassword(why)) => Err(invalid("new_password", why)),
            other => Ok(other?),
        }
    }

    /// The app of the owner works. Returns the recovery codes, which are shown only now.
    pub async fn confirm_two_step(
        &self,
        session: &Session,
        code: &SecretString,
        client: &Client,
    ) -> Result<Vec<SecretString>, MailboxError> {
        let wrong = || MailboxError::Auth(AuthError::InvalidCode);
        let sealer = self
            .sealer
            .as_ref()
            .ok_or(MailboxError::Conflict(UNAVAILABLE))?;
        let code = six_digits(code).ok_or_else(wrong)?;
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let found = Self::of(&mut tx, session, client).await?;
        let step = sqlx::query!(
            r#"SELECT step_id AS "id!", sealed_secret AS "sealed!", new_password
               FROM mail.mailbox_security
               WHERE mailbox_id = $1 AND step = 'shown' AND step_until > now() FOR UPDATE"#,
            owner.id
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MailboxError::Conflict(
            "This took too long, or was begun again somewhere else. Begin again.",
        ))?;
        let opened = sealer
            .open(&sealed_for(owner.id, step.id), &step.sealed)
            .map_err(|_| MailboxError::Conflict("Begin again."))?;
        let secret = Secret::try_from_base32(String::from_utf8_lossy(&opened))
            .map_err(|_| MailboxError::Data("a sealed secret"))?;
        let totp = totp(secret.as_ref().to_vec(), &owner.address, "")?;
        let now = u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or_default();
        if totp.check(&code, now).is_none() {
            return Err(wrong());
        }
        sqlx::query!(
            "UPDATE mail.mailbox_security
             SET step = 'confirmed', step_until = now() + make_interval(mins => $2)
             WHERE mailbox_id = $1",
            owner.id,
            SETUP_MINUTES
        )
        .execute(tx.conn())
        .await?;
        let codes = Self::new_recovery_codes(&mut tx, &owner).await?;
        // Whoever else is here may not be the owner.
        sqlx::query!(
            "DELETE FROM mail.mailbox_sessions WHERE mailbox_id = $1 AND token_hash <> $2",
            owner.id,
            &session.hash[..]
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE mail.mailbox_sessions SET proven = false, recovering = false
             WHERE token_hash = $1",
            &session.hash[..]
        )
        .execute(tx.conn())
        .await?;
        end_links(tx.conn(), owner.id, &[SECURITY]).await?;
        if step.new_password {
            Self::password_is_new(&mut tx, owner.id).await?;
        }
        let detail = json!({"again": found.two_step, "new_password": step.new_password});
        let action = Action::MailboxTwoStepSet;
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let address = &owner.address;
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let password = if step.new_password {
            " The password is new as well, and all app passwords have stopped working."
        } else {
            " App passwords from before work as before."
        };
        let text = format!(
            "Two-step sign-in was set up for the mailbox {address}. Signing in with the password \
             now takes a code from the app on your phone.{password} Mail programs need an app \
             password, which you make here:\n{}{PAGE}",
            post.envelope.portal
        );
        let subject = format!("Two-step sign-in is on for {address}");
        self.tell(&mut tx, &owner, &subject, &text).await?;
        Self::wake(&mut tx, owner.id).await?;
        tx.commit().await?;
        self.until_written(owner.id).await?;
        Ok(codes)
    }

    async fn new_recovery_codes(
        tx: &mut SystemTx,
        owner: &Owner,
    ) -> Result<Vec<SecretString>, MailboxError> {
        let codes = (0..RECOVERY_CODES)
            .map(|_| recovery_code())
            .collect::<Result<Vec<_>, _>>()?;
        let hashes: Vec<Vec<u8>> = codes
            .iter()
            .map(|code| recovery_hash(owner.id, code).to_vec())
            .collect();
        sqlx::query!(
            "DELETE FROM mail.mailbox_recovery_codes WHERE mailbox_id = $1",
            owner.id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO mail.mailbox_recovery_codes (mailbox_id, customer_id, code_hash)
             SELECT $1, $2, hash FROM unnest($3::bytea[]) hash",
            owner.id,
            owner.customer,
            &hashes
        )
        .execute(tx.conn())
        .await?;
        Ok(codes.into_iter().map(Into::into).collect())
    }

    /// New ones instead of the old ones.
    pub async fn renew_recovery_codes(
        &self,
        session: &Session,
        proof: &Proof,
        client: &Client,
    ) -> Result<Vec<SecretString>, MailboxError> {
        let found = self.right(session, proof, client).await?;
        if !found.two_step {
            return Err(MailboxError::Conflict("Set up two-step sign-in first."));
        }
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let codes = Self::new_recovery_codes(&mut tx, &owner).await?;
        let detail = json!({"only_recovery_codes": true});
        let action = Action::MailboxTwoStepSet;
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let address = &owner.address;
        let subject = format!("New recovery codes for {address}");
        let text = format!(
            "New recovery codes were made for the mailbox {address}. The old ones have stopped \
             working."
        );
        self.tell(&mut tx, &owner, &subject, &text).await?;
        tx.commit().await?;
        Ok(codes)
    }

    pub async fn remove_two_step(
        &self,
        session: &Session,
        proof: &Proof,
        client: &Client,
    ) -> Result<(), MailboxError> {
        const ASKED: &str = "Your company asks for two-step sign-in, so it stays on.";
        let found = self.right(session, proof, client).await?;
        if !found.two_step {
            return Ok(());
        }
        let hash = self.auth.hash_password(&proof.password).await?;
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        if Self::of(&mut tx, session, client).await?.asked() {
            return Err(MailboxError::Conflict(ASKED));
        }
        let begun = sqlx::query!(
            "INSERT INTO mail.mailbox_security AS s
                 (mailbox_id, customer_id, step, step_id, password_hash, step_until)
             VALUES ($1, $2, 'removing', $3, $4, now() + make_interval(mins => $5))
             ON CONFLICT (mailbox_id) DO UPDATE SET step = 'removing', step_id = excluded.step_id,
                 sealed_secret = NULL, password_hash = excluded.password_hash,
                 new_password = false, step_until = excluded.step_until
             WHERE s.step IS NULL OR s.step = 'shown'",
            owner.id,
            owner.customer,
            Uuid::new_v4(),
            hash,
            SETUP_MINUTES
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if begun == 0 {
            return Err(MailboxError::Conflict(BUSY));
        }
        sqlx::query!(
            "DELETE FROM mail.mailbox_recovery_codes WHERE mailbox_id = $1",
            owner.id
        )
        .execute(tx.conn())
        .await?;
        let action = Action::MailboxTwoStepOff;
        record_own(tx.conn(), action, &owner, client, json!({})).await?;
        let address = &owner.address;
        let subject = format!("Two-step sign-in is off for {address}");
        let text = format!(
            "Two-step sign-in was turned off for the mailbox {address}. The password alone opens \
             it now."
        );
        self.tell(&mut tx, &owner, &subject, &text).await?;
        Self::wake(&mut tx, owner.id).await?;
        tx.commit().await?;
        self.until_written(owner.id).await
    }

    // Password ---------------------------------------------------------------------------------

    /// The password and, with two-step sign-in, a code are right. For everything except the
    /// set-up itself.
    async fn right(
        &self,
        session: &Session,
        proof: &Proof,
        client: &Client,
    ) -> Result<Found, MailboxError> {
        let mut tx = self.begin().await?;
        let found = Self::of(&mut tx, session, client).await?;
        tx.commit().await?;
        if session.recovering {
            return Err(MailboxError::Conflict(ONLY_SET_UP));
        }
        found.past_the_rule_or(NOT_SET_UP)?;
        match self.check(&found, proof, client).await? {
            OwnerCheck::Right => Ok(found),
            OwnerCheck::CodeNeeded => Err(MailboxError::CodeNeeded),
            OwnerCheck::Wrong => Err(MailboxError::Refused),
        }
    }

    async fn password_is_new(tx: &mut SystemTx, mailbox: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE mail.mailboxes SET password_changed_at = now(), awaiting_password = false,
                 invited_to = NULL, invitation_expires_at = NULL
             WHERE id = $1",
            mailbox
        )
        .execute(tx.conn())
        .await?;
        // Not the one that takes back a change of the private address.
        let ended = [INVITE, CODE, RESET, ADDRESS, CONFIRM, SECURITY];
        end_links(tx.conn(), mailbox, &ended).await
    }

    /// App passwords end, two-step sign-in stays.
    pub async fn change_password(
        &self,
        session: &Session,
        proof: &Proof,
        new: &SecretString,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let found = self.right(session, proof, client).await?;
        self.may_be_password(&found, new, &proof.password).await?;
        let hash = self.auth.hash_password(new).await?;
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        // The rule may have come meanwhile.
        let now = Self::of(&mut tx, session, client).await?;
        now.past_the_rule_or(NOT_SET_UP)?;
        // Ends everybody who is signed in here, and what they have begun.
        sqlx::query!(
            "UPDATE mail.mailboxes SET password_hash = $2, urgent = true, next_run_at = now()
             WHERE id = $1",
            owner.id,
            hash
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO mail.mailbox_sessions
                 (token_hash, mailbox_id, customer_id, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5)",
            &session.hash[..],
            owner.id,
            owner.customer,
            session.created_at,
            session.ends_at
        )
        .execute(tx.conn())
        .await?;
        Self::password_is_new(&mut tx, owner.id).await?;
        let action = Action::MailboxPasswordChangedByOwner;
        record_own(tx.conn(), action, &owner, client, json!({})).await?;
        let address = &owner.address;
        let subject = format!("New password for {address}");
        let text = format!(
            "The password of the mailbox {address} was changed on its security page. The old \
             password and all app passwords have stopped working."
        );
        self.tell(&mut tx, &owner, &subject, &text).await?;
        tx.commit().await?;
        self.until_written(owner.id).await
    }

    // App passwords ----------------------------------------------------------------------------

    /// Goes on when the visitor does not wait: otherwise there would be an app password whose
    /// owner has never seen it.
    pub async fn make_app_password(
        &self,
        session: &Session,
        proof: Proof,
        description: &str,
        days: Option<u16>,
        active_sync: bool,
        client: &Client,
    ) -> Result<MadeForOwner, MailboxError> {
        let description = description.trim().to_owned();
        if description.is_empty()
            || description.chars().count() > LONGEST_NAME
            || description.chars().any(char::is_control)
        {
            return Err(invalid(
                "description",
                "Enter a name of at most 60 letters, for example the phone it is for.",
            ));
        }
        if days.is_some_and(|days| days == 0 || days > LONGEST_DAYS) {
            return Err(invalid("days", "Enter 1 to 3650 days."));
        }
        let found = self.right(session, &proof, client).await?;
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let now = Self::of(&mut tx, session, client).await?;
        now.past_the_rule_or(NOT_SET_UP)?;
        if active_sync && !phones::allowed(&mut tx, owner.id, &self.phones).await? {
            return Err(MailboxError::Conflict(
                "This mailbox may not be used by ActiveSync. Phones can use IMAP, CalDAV and CardDAV.",
            ));
        }
        let there = sqlx::query_scalar!(
            r#"SELECT jsonb_array_length(credentials) AS "n!" FROM mail.mailboxes WHERE id = $1"#,
            owner.id
        )
        .fetch_one(tx.conn())
        .await?;
        if usize::try_from(there).unwrap_or(usize::MAX) >= MOST_APP_PASSWORDS {
            return Err(MailboxError::Conflict(
                "There are 20 app passwords already. Remove one that you do not need.",
            ));
        }
        let asked = sqlx::query!(
            "INSERT INTO mail.mailbox_security AS s (mailbox_id, customer_id, place_until)
             VALUES ($1, $2, now() + make_interval(secs => $3))
             ON CONFLICT (mailbox_id) DO UPDATE SET place_until = excluded.place_until
             WHERE s.place_until IS NULL",
            owner.id,
            owner.customer,
            crate::own_work::PLACE_SECONDS
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if asked == 0 {
            return Err(MailboxError::Conflict(BUSY));
        }
        Self::wake(&mut tx, owner.id).await?;
        tx.commit().await?;

        let new = NewAppPassword {
            networks: found.networks.iter().map(ToString::to_string).collect(),
            expires_at: days
                .map(|days| OffsetDateTime::now_utc() + time::Duration::days(days.into())),
            description,
            active_sync,
        };
        let (page, client) = (self.clone(), client.clone());
        let work = tokio::spawn(async move {
            let made = page.make(&found, &owner, &proof, &new, &client).await;
            if made.is_err() {
                page.close_place(owner.id).await;
            }
            made
        });
        work.await
            .map_err(|_| MailboxError::Data("the work on an app password ended"))?
    }

    async fn make(
        &self,
        found: &Found,
        owner: &Owner,
        proof: &Proof,
        new: &NewAppPassword,
        client: &Client,
    ) -> Result<MadeForOwner, MailboxError> {
        let slow = || MailboxError::MailServer(MailError::Unavailable("no place in time".into()));
        if !self.until(owner.id, Wait::Place).await? {
            return Err(slow());
        }
        let account = found.account.as_deref().unwrap_or_default();
        let who = Self::sign_in(found, proof, client);
        let made = self
            .owners_of(found)?
            .make_app_password(&who, account, new)
            .await?;

        let mut tx = self.begin().await?;
        let there = hold(tx.conn(), owner.id).await?;
        let stored = sqlx::query!(
            "UPDATE mail.mailbox_security SET made = $2
             WHERE mailbox_id = $1 AND place_open AND place_until > now()",
            owner.id,
            made.id
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        let owner = there.filter(|_| stored == 1).ok_or_else(slow)?;
        let detail = json!({"description": new.description, "active_sync": new.active_sync,
            "expires_at": new.expires_at
            .map(|at| at.date().to_string())});
        let action = Action::MailboxAppPasswordCreated;
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let address = &owner.address;
        let subject = format!("New app password for {address}");
        let name = crate::words::plain(&new.description).unwrap_or_else(|| "no name".into());
        let text = format!(
            "An app password was made for the mailbox {address}: {name}. A program with it can \
             read and send mail without a code. You can remove it on the security page of your \
             mailbox."
        );
        self.tell(&mut tx, &owner, &subject, &text).await?;
        Self::wake(&mut tx, owner.id).await?;
        tx.commit().await?;
        let there = self.until(owner.id, Wait::AppPassword(&made.id)).await?;
        if !there {
            tracing::warn!(mailbox_id = %owner.id, "an app password was made, and the mail server has it late");
        }
        Ok(MadeForOwner {
            id: made.id,
            password: made.password,
            address: owner.address,
        })
    }

    /// The worker closes it at its next visit, and removes what may have come.
    async fn close_place(&self, mailbox: Uuid) {
        let close = async {
            let mut tx = self.begin().await?;
            sqlx::query!(
                "UPDATE mail.mailbox_security SET place_until = now()
                 WHERE mailbox_id = $1 AND place_until > now() AND made IS NULL",
                mailbox
            )
            .execute(tx.conn())
            .await?;
            Self::wake(&mut tx, mailbox).await?;
            tx.commit().await
        };
        if let Err(error) = close.await {
            tracing::warn!(%error, mailbox_id = %mailbox, "the place closes by itself in two minutes");
        }
    }

    /// `id`: `None` for all.
    pub async fn remove_app_passwords(
        &self,
        session: &Session,
        id: Option<&str>,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let found = Self::of(&mut tx, session, client).await?;
        if session.recovering {
            return Err(MailboxError::Conflict(ONLY_SET_UP));
        }
        // Whoever only knows the password does not turn the phone of the owner off.
        if !session.proven {
            found.past_the_rule_or(NOT_SET_UP)?;
        }
        let there = sqlx::query_scalar!(
            r#"SELECT credentials AS "all!: sqlx::types::Json<Vec<AppPassword>>"
               FROM mail.mailboxes WHERE id = $1"#,
            owner.id
        )
        .fetch_one(tx.conn())
        .await?;
        let mut going = there.0;
        going.retain(|one| !one.id.is_empty() && id.is_none_or(|id| id == one.id));
        if going.is_empty() {
            return if id.is_some() {
                Err(MailboxError::NotFound)
            } else {
                Ok(())
            };
        }
        let ids: Vec<String> = going.iter().map(|one| one.id.clone()).collect();
        sqlx::query!(
            "INSERT INTO mail.mailbox_security AS s (mailbox_id, customer_id, removing)
             VALUES ($1, $2, $3)
             ON CONFLICT (mailbox_id) DO UPDATE
             SET removing = ARRAY(SELECT unnest(s.removing) UNION SELECT unnest(excluded.removing))",
            owner.id,
            owner.customer,
            &ids
        )
        .execute(tx.conn())
        .await?;
        let names: Vec<&str> = going.iter().map(|one| one.description.as_str()).collect();
        let detail = json!({"descriptions": names});
        let action = Action::MailboxAppPasswordRemoved;
        record_own(tx.conn(), action, &owner, client, detail).await?;
        let address = &owner.address;
        let subject = format!("App password of {address} removed");
        let text = format!(
            "{} removed from the mailbox {address}. Programs that used it ask for a password now.",
            if going.len() == 1 {
                "An app password was".to_owned()
            } else {
                format!("{} app passwords were", going.len())
            }
        );
        self.tell(&mut tx, &owner, &subject, &text).await?;
        Self::wake(&mut tx, owner.id).await?;
        tx.commit().await?;
        self.until_written(owner.id).await
    }

    // Phones -----------------------------------------------------------------------------------

    pub async fn phones(&self, session: &Session, client: &Client) -> Result<Phones, MailboxError> {
        let mut tx = self.begin().await?;
        let found = Self::of(&mut tx, session, client).await?;
        let seen = phones::of_owner(&mut tx, found.id, &self.phones).await?;
        tx.commit().await?;
        Ok(seen)
    }

    /// Its app password still works, and with it the phone comes back.
    pub async fn remove_phone(
        &self,
        session: &Session,
        phone: &str,
        client: &Client,
    ) -> Result<Phones, MailboxError> {
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        let found = Self::of(&mut tx, session, client).await?;
        if session.recovering {
            return Err(MailboxError::Conflict(ONLY_SET_UP));
        }
        if !session.proven {
            found.past_the_rule_or(NOT_SET_UP)?;
        }
        let left = phones::remove_as_owner(&mut tx, &owner, phone, &self.phones, client).await?;
        tx.commit().await?;
        Ok(left)
    }

    /// The settings for an iPhone, behind an address for its camera.
    pub async fn make_phone_profile(
        &self,
        session: &Session,
        client: &Client,
    ) -> Result<PhoneProfileLink, MailboxError> {
        let mut tx = self.begin().await?;
        let owner = Self::hold(&mut tx, session).await?;
        Self::of(&mut tx, session, client).await?;
        if session.recovering {
            return Err(MailboxError::Conflict(ONLY_SET_UP));
        }
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let link = phone_profile::make_link(&mut tx, &owner, &self.phones, &post).await?;
        let action = Action::MailboxPhoneProfile;
        record_own(tx.conn(), action, &owner, client, json!({})).await?;
        tx.commit().await?;
        Ok(link)
    }

    /// The profile behind such a link, made anew from what holds now.
    pub async fn phone_profile(&self, token: &SecretString) -> Result<String, MailboxError> {
        let mut tx = self.begin().await?;
        let mailbox = phone_profile::open_link(&mut tx, token.expose_secret()).await?;
        let customer = sqlx::query_scalar!(
            "SELECT customer_id FROM mail.mailboxes WHERE id = $1",
            mailbox
        )
        .fetch_one(tx.conn())
        .await?;
        let post = Post::of(tx.conn(), self.auth.emails(), customer).await?;
        let webmail = &post.envelope.webmail;
        let about = phone_profile::about(&mut tx, mailbox, &self.phones, webmail).await?;
        tx.commit().await?;
        let (settings, name) = (&about.settings, about.display_name.as_deref());
        Ok(phone_profile::profile(
            mailbox,
            settings,
            &post.envelope.product,
            name,
        ))
    }

    // Shared -----------------------------------------------------------------------------------

    /// In the mailbox and at the private address, so that an owner who did not do it hears of it.
    async fn tell(
        &self,
        tx: &mut SystemTx,
        owner: &Owner,
        subject: &str,
        text: &str,
    ) -> Result<(), MailboxError> {
        let post = Post::of(tx.conn(), self.auth.emails(), owner.customer).await?;
        let text = format!(
            "{text}\n\nIf this was not you, somebody else can open your mailbox. Ask your \
             administrator at once to set a new password.\n"
        );
        for to in owner_addresses(tx.conn(), owner.id, &owner.address).await? {
            post.send(tx.conn(), &to, subject, text.clone(), None)
                .await?;
        }
        Ok(())
    }

    /// Somebody waits for the worker.
    async fn wake(tx: &mut SystemTx, mailbox: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE mail.mailboxes SET urgent = true, next_run_at = now() WHERE id = $1",
            mailbox
        )
        .execute(tx.conn())
        .await?;
        Ok(())
    }

    async fn until_written(&self, mailbox: Uuid) -> Result<(), MailboxError> {
        self.until(mailbox, Wait::Written).await?;
        Ok(())
    }

    /// `false`: it takes too long. The page then says that it is still being done.
    async fn until(&self, mailbox: Uuid, what: Wait<'_>) -> Result<bool, MailboxError> {
        let end = Instant::now() + PATIENCE;
        loop {
            if self.is_done(mailbox, what).await? {
                return Ok(true);
            }
            if Instant::now() > end {
                return Ok(false);
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }

    async fn is_done(&self, mailbox: Uuid, what: Wait<'_>) -> Result<bool, MailboxError> {
        let mut tx = self.begin().await?;
        let row = sqlx::query!(
            r#"SELECT m.password_hash IS NOT NULL OR coalesce(
                   s.step IN ('confirmed', 'removing') OR s.removing <> '{}', false) AS "waits!",
                   coalesce(s.place_open, false) AS "open!", s.place_until IS NULL AS "closed!",
                   EXISTS (SELECT 1 FROM jsonb_array_elements(m.credentials) c
                           WHERE c ->> 'id' = $2) AS "there!"
               FROM mail.mailboxes m
               LEFT JOIN mail.mailbox_security s ON s.mailbox_id = m.id WHERE m.id = $1"#,
            mailbox,
            what.app_password()
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(match what {
            Wait::Written => !row.waits,
            Wait::Place => row.open,
            Wait::AppPassword(_) => row.closed && row.there,
        })
    }
}
