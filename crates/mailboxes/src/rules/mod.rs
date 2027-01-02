//! Rules of a company for its mail: a footer, kinds of files, names that strangers use, the spam
//! filter, blocked and allowed senders ([`senders`]), mailboxes that are only for the inside
//! ([`inside`]) and copies for a supervisor ([`copies`]).
//!
//! Here they are only written to the database. [`work`] brings them to the mail servers, whose
//! scripts apply them (`sending` in scripts/stalwart_bootstrap.py).
//!
//! Only the company itself sets them. Whoever is above it sees them, and can switch a part off
//! if it does harm; the company hears of that.

mod copies;
pub(crate) mod inside;
mod senders;
mod work;

use std::collections::BTreeSet;

use resellermail_audit::Action;
use resellermail_auth::normalize_email;
use resellermail_core::{Client, CustomerId};
use resellermail_domains::normalize_name;
use resellermail_mail_engine::MOST_RULE_BYTES;
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::resolve_customer;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, MailboxError, Mailboxes,
    address::lock_customer,
    invalid,
    told::{Post, outsider},
};

pub use copies::{CopiedTo, Copies, NewCopies, Supervisor};
pub(crate) use copies::{copied_to, tell_ended};
pub use senders::{NewSender, RuleSender, SenderFilter, SenderKind};
pub use work::RuleWorker;

const MOST_LETTERS: usize = 1000;
const MOST_ENDINGS: usize = 100;
const MOST_NAMES: usize = 20;
const MOST_ADDRESSES: usize = 5;
/// Programs, and files that Windows opens like programs. What a person offers first, no more.
const DANGEROUS: [&str; 27] = [
    "ade", "apk", "bat", "chm", "cmd", "com", "cpl", "dll", "exe", "hta", "img", "iso", "jar",
    "js", "jse", "lnk", "msi", "msp", "pif", "ps1", "reg", "scr", "vb", "vbe", "vbs", "vhd", "wsf",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = MailFooter)]
pub struct Footer {
    /// Plain text of 1 to 1,000 characters. Line breaks stay.
    pub text: String,
    /// Also under mail inside the company. Otherwise only under what leaves it.
    #[serde(default)]
    pub everywhere: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = BlockedAttachments)]
pub struct Attachments {
    /// Endings such as `exe`, 1 to 100. Nobody in the company gets or sends such files.
    pub blocked: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = FalseNameAction)]
pub enum OnFalseName {
    /// The webmail shows a warning.
    Warn,
    /// Into the junk folder. Names that only look alike still get the warning.
    Junk,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectedName {
    /// Of a person, at least two words.
    pub name: String,
    /// 1 to 5 complete addresses that may use it, also private ones.
    pub allowed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectedNames {
    pub action: OnFalseName,
    /// 1 to 20.
    pub people: Vec<ProtectedName>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpamStrictness {
    Gentle,
    #[default]
    Normal,
    Strict,
}

impl SpamStrictness {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Gentle => "gentle",
            Self::Normal => "normal",
            Self::Strict => "strict",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RulesState {
    /// Every mail server has them.
    Active,
    /// Will be there in some seconds.
    Pending,
    /// A mail server does not answer, or is not ready for rules yet. It goes on by itself.
    Waiting,
}

/// A part that can be switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RulePart {
    Footer,
    Attachments,
    Names,
    /// Back to normal.
    Spam,
    /// Removes all blocked and allowed senders.
    Senders,
    /// Ends all copies.
    Copies,
}

impl RulePart {
    const fn words(self) -> &'static str {
        match self {
            Self::Footer => "the footer under your mail",
            Self::Attachments => "the blocked kinds of files",
            Self::Names => "the protection of names",
            Self::Spam => "the strictness of the spam filter (it is normal again)",
            Self::Senders => "your blocked and allowed senders",
            Self::Copies => "the copies of mail to supervisors",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct RuleSenders {
    pub blocked: i64,
    pub allowed: i64,
}

/// The rules of a company for its mail.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailRules {
    pub footer: Option<Footer>,
    pub attachments: Option<Attachments>,
    pub names: Option<ProtectedNames>,
    pub spam: SpamStrictness,
    /// How many there are. Everything else about them is at `/mail-rules/senders`.
    pub senders: RuleSenders,
    /// Mailboxes that write only to the inside, and get mail only from there.
    pub inside_only: i64,
    /// Mailboxes whose mail is copied to somebody.
    pub copied: i64,
    pub state: RulesState,
    /// Endings that are worth blocking.
    pub suggested_attachments: Vec<&'static str>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub changed_at: Option<OffsetDateTime>,
    /// Only the company itself sets rules. Whoever is above it can switch parts off.
    pub may_change: bool,
}

/// The whole document.
#[derive(Clone, Debug)]
pub struct ChangeRules {
    pub footer: Option<Footer>,
    pub attachments: Option<Attachments>,
    pub names: Option<ProtectedNames>,
    pub spam: SpamStrictness,
}

const ONLY_ITSELF: MailboxError = MailboxError::Forbidden(
    "Only an administrator of the company itself can change its mail rules. You can switch them \
     off.",
);

/// Rules can hide mail from people, or show it to somebody else. So nobody above sets them.
fn by_itself(actor: &Identity) -> Result<(), MailboxError> {
    if outsider(actor).is_some() {
        return Err(ONLY_ITSELF);
    }
    Ok(())
}

impl Mailboxes {
    pub async fn mail_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
    ) -> Result<MailRules, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let rules = read(&mut tx, actor, customer.as_uuid()).await?;
        tx.commit().await?;
        Ok(rules)
    }

    pub async fn set_mail_rules(
        &self,
        actor: &Identity,
        customer: CustomerId,
        new: ChangeRules,
        client: &Client,
    ) -> Result<MailRules, MailboxError> {
        let id = customer.as_uuid();
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, id).await?;
        by_itself(actor)?;
        let new = new.checked()?;
        lock_rules(&mut tx, id).await?;
        let before = read(&mut tx, actor, id).await?;
        let mut changed = Vec::new();
        if before.footer != new.footer {
            changed.push("footer");
        }
        if before.attachments != new.attachments {
            changed.push("attachments");
        }
        if before.names != new.names {
            changed.push("names");
        }
        if before.spam != new.spam {
            changed.push("spam");
        }
        if changed.is_empty() {
            tx.commit().await?;
            return Ok(before);
        }
        store(&mut tx, id, &new).await?;
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: id,
            client,
        };
        // Not the names and private addresses of people.
        let detail = json!({
            "changed": changed,
            "footer": new.footer,
            "attachments": new.attachments,
            "names": new.names.as_ref().map(|names| {
                json!({"action": names.action, "people": names.people.len()})
            }),
            "spam": new.spam,
        });
        entry
            .record(&mut tx, Action::MailRulesChanged, detail)
            .await?;
        let rules = read(&mut tx, actor, id).await?;
        tx.commit().await?;
        Ok(rules)
    }

    /// For a rule that does harm. Also for those above, and the company hears of that.
    pub async fn switch_rules_off(
        &self,
        actor: &Identity,
        customer: CustomerId,
        part: RulePart,
        client: &Client,
    ) -> Result<MailRules, MailboxError> {
        let id = customer.as_uuid();
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, id).await?;
        lock_rules(&mut tx, id).await?;
        let before = read(&mut tx, actor, id).await?;
        let on = match part {
            RulePart::Footer => before.footer.is_some(),
            RulePart::Attachments => before.attachments.is_some(),
            RulePart::Names => before.names.is_some(),
            RulePart::Spam => before.spam != SpamStrictness::Normal,
            RulePart::Senders => before.senders != RuleSenders::default(),
            RulePart::Copies => before.copied > 0,
        };
        if !on {
            tx.commit().await?;
            return Ok(before);
        }
        let mut ended = Vec::new();
        match part {
            RulePart::Senders => {
                sqlx::query!("DELETE FROM mail.rule_senders WHERE customer_id = $1", id)
                    .execute(tx.conn())
                    .await?;
                touch(&mut tx, id).await?;
            }
            RulePart::Copies => {
                ended = copies::end_all(&mut tx, id).await?;
                touch(&mut tx, id).await?;
            }
            _ => {
                let mut new = ChangeRules {
                    footer: before.footer,
                    attachments: before.attachments,
                    names: before.names,
                    spam: before.spam,
                };
                match part {
                    RulePart::Footer => new.footer = None,
                    RulePart::Attachments => new.attachments = None,
                    RulePart::Names => new.names = None,
                    _ => new.spam = SpamStrictness::Normal,
                }
                store(&mut tx, id, &new).await?;
            }
        }
        let entry = Entry {
            actor,
            resource: Tenant::Customer(customer).as_resource(),
            customer: id,
            client,
        };
        let detail = json!({"part": part});
        entry.record(&mut tx, Action::MailRulesOff, detail).await?;
        for copied in &ended {
            self.note_copies_ended(&mut tx, actor, client, id, copied)
                .await?;
        }
        let rules = read(&mut tx, actor, id).await?;
        let mut tx = tx.into_system().await?;
        let post = Post::of(tx.conn(), self.auth.emails(), id).await?;
        for copied in &ended {
            copies::tell_owner(tx.conn(), &post, copied.mailbox, &copied.address, None).await?;
        }
        if let Some(who) = outsider(actor) {
            let what = part.words();
            let text = format!(
                "Somebody at {who} switched off a part of the rules for your mail: {what}.\n\n\
                 Ask {who} for the reason before you switch it on again. You find the rules here:"
            );
            post.tell_managers(
                tx.conn(),
                "A rule for your mail was switched off",
                &text,
                "/mail-rules",
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rules)
    }
}

/// Locks the customer, and with it all its rules. Mailboxes are changed under the same lock.
async fn lock_rules(tx: &mut ScopedTx, customer: Uuid) -> Result<(), sqlx::Error> {
    lock_customer(tx, customer).await?;
    provide(tx, customer).await
}

/// The row that all others hang on.
pub(crate) async fn provide(tx: &mut ScopedTx, customer: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO mail.rules (customer_id) VALUES ($1) ON CONFLICT DO NOTHING",
        customer
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// After a change by a person. A trigger has noted already that there is something to do; this
/// ends the pause after a failure.
pub(crate) async fn touch(tx: &mut ScopedTx, customer: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.rules SET changed_at = now(), next_run_at = now(), failures = 0
         WHERE customer_id = $1",
        customer
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn read(
    tx: &mut ScopedTx,
    actor: &Identity,
    customer: Uuid,
) -> Result<MailRules, MailboxError> {
    let counted = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM mail.rule_senders WHERE customer_id = $1 AND kind = 'blocked') AS "blocked!",
                  (SELECT count(*) FROM mail.rule_senders WHERE customer_id = $1 AND kind = 'allowed') AS "allowed!",
                  (SELECT count(*) FROM mail.mailboxes WHERE customer_id = $1 AND inside_only
                       AND status <> 'deleted') AS "inside!",
                  (SELECT count(DISTINCT mailbox_id) FROM mail.rule_copies WHERE customer_id = $1) AS "copied!",
                  EXISTS (SELECT 1 FROM mail.rules_due WHERE customer_id = $1) AS "due!""#,
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    let found = sqlx::query!(
        "SELECT footer, footer_everywhere, blocked_files, names_action, spam, changed_at, last_error
         FROM mail.rules WHERE customer_id = $1",
        customer
    )
    .fetch_optional(tx.conn())
    .await?;
    let mut rules = MailRules {
        footer: None,
        attachments: None,
        names: None,
        spam: SpamStrictness::Normal,
        senders: RuleSenders {
            blocked: counted.blocked,
            allowed: counted.allowed,
        },
        inside_only: counted.inside,
        copied: counted.copied,
        state: RulesState::Active,
        suggested_attachments: DANGEROUS.to_vec(),
        changed_at: None,
        may_change: outsider(actor).is_none() && actor.has(Permission::MailboxesManage),
    };
    let Some(found) = found else {
        return Ok(rules);
    };
    rules.state = state(counted.due, found.last_error.as_deref());
    rules.changed_at = found.changed_at;
    rules.footer = found.footer.map(|text| Footer {
        text,
        everywhere: found.footer_everywhere,
    });
    rules.attachments = (!found.blocked_files.is_empty()).then_some(Attachments {
        blocked: found.blocked_files,
    });
    rules.spam = match found.spam.as_str() {
        "gentle" => SpamStrictness::Gentle,
        "normal" => SpamStrictness::Normal,
        "strict" => SpamStrictness::Strict,
        _ => return Err(MailboxError::Data("spam filter")),
    };
    let action = match found.names_action.as_deref() {
        None => return Ok(rules),
        Some("warn") => OnFalseName::Warn,
        Some("junk") => OnFalseName::Junk,
        Some(_) => return Err(MailboxError::Data("action for false names")),
    };
    let people = sqlx::query_as!(
        ProtectedName,
        "SELECT name, allowed FROM mail.rule_names WHERE customer_id = $1 ORDER BY position",
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    rules.names = Some(ProtectedNames { action, people });
    Ok(rules)
}

const fn state(due: bool, last_error: Option<&str>) -> RulesState {
    match (due, last_error) {
        (false, _) => RulesState::Active,
        (true, None) => RulesState::Pending,
        (true, Some(_)) => RulesState::Waiting,
    }
}

async fn store(tx: &mut ScopedTx, customer: Uuid, new: &ChangeRules) -> Result<(), sqlx::Error> {
    let footer = new.footer.as_ref();
    let files = new.attachments.as_ref().map(|files| files.blocked.clone());
    let action = new.names.as_ref().map(|names| match names.action {
        OnFalseName::Warn => "warn",
        OnFalseName::Junk => "junk",
    });
    sqlx::query!(
        "UPDATE mail.rules SET footer = $2, footer_everywhere = $3, blocked_files = $4,
             names_action = $5, spam = $6
         WHERE customer_id = $1",
        customer,
        footer.map(|footer| footer.text.as_str()),
        footer.is_some_and(|footer| footer.everywhere),
        &files.unwrap_or_default(),
        action,
        new.spam.as_str()
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "DELETE FROM mail.rule_names WHERE customer_id = $1",
        customer
    )
    .execute(tx.conn())
    .await?;
    let people = new.names.as_ref().map(|names| names.people.as_slice());
    for (position, person) in (1_i16..).zip(people.unwrap_or_default()) {
        sqlx::query!(
            "INSERT INTO mail.rule_names (customer_id, position, name, allowed)
             VALUES ($1, $2, $3, $4)",
            customer,
            position,
            person.name,
            &person.allowed
        )
        .execute(tx.conn())
        .await?;
    }
    touch(tx, customer).await
}

impl ChangeRules {
    fn checked(self) -> Result<Self, MailboxError> {
        let footer = self.footer.map(Footer::checked).transpose()?;
        let attachments = self.attachments.map(Attachments::checked).transpose()?;
        Ok(Self {
            footer,
            attachments,
            names: self.names.map(ProtectedNames::checked).transpose()?,
            spam: self.spam,
        })
    }
}

impl Footer {
    fn checked(self) -> Result<Self, MailboxError> {
        let text = self.text.replace("\r\n", "\n");
        let text = text.trim_matches('\n').trim_end().to_owned();
        let strange = |c: char| c.is_control() && c != '\n' && c != '\t';
        if text.is_empty() || text.chars().count() > MOST_LETTERS || text.chars().any(strange) {
            return Err(invalid(
                "footer.text",
                "Enter a text of up to 1,000 characters.",
            ));
        }
        Ok(Self { text, ..self })
    }
}

impl Attachments {
    /// Small letters, sorted, without repetitions.
    fn checked(self) -> Result<Self, MailboxError> {
        let mut endings = BTreeSet::new();
        for ending in &self.blocked {
            let ending = ending.trim().trim_start_matches('.').to_ascii_lowercase();
            let letters = ending.bytes().all(|byte| byte.is_ascii_alphanumeric());
            if !letters || !(1..=10).contains(&ending.len()) {
                return Err(invalid(
                    "attachments.blocked",
                    "Enter endings of up to 10 letters and digits, like exe. For something like \
                     tar.gz, enter gz.",
                ));
            }
            endings.insert(ending);
        }
        if !(1..=MOST_ENDINGS).contains(&endings.len()) {
            return Err(invalid(
                "attachments.blocked",
                "Enter between 1 and 100 endings, or switch this rule off.",
            ));
        }
        Ok(Self {
            blocked: endings.into_iter().collect(),
        })
    }
}

impl ProtectedNames {
    fn checked(self) -> Result<Self, MailboxError> {
        if !(1..=MOST_NAMES).contains(&self.people.len()) {
            return Err(invalid(
                "names.people",
                "Enter between 1 and 20 people, or switch this rule off.",
            ));
        }
        let mut names = BTreeSet::new();
        let mut people = Vec::with_capacity(self.people.len());
        for person in self.people {
            let words: Vec<&str> = person.name.split_whitespace().collect();
            let name = words.join(" ");
            let strange = |c: char| c.is_control() || matches!(c, '|' | '=');
            // Half of the world is called Ann.
            if words.len() < 2 || name.chars().count() > 100 || name.chars().any(strange) {
                return Err(invalid(
                    "names.people",
                    "Enter each name with first and last name, without | and =, up to 100 \
                     characters.",
                ));
            }
            if !names.insert(name.to_lowercase()) {
                return Err(invalid("names.people", "A name is there twice."));
            }
            let mut allowed = BTreeSet::new();
            for address in &person.allowed {
                allowed.insert(complete_address(address).ok_or(invalid(
                    "names.people",
                    "Enter complete addresses, like name@example.com.",
                ))?);
            }
            if !(1..=MOST_ADDRESSES).contains(&allowed.len()) {
                return Err(invalid(
                    "names.people",
                    "Enter between 1 and 5 addresses for each name.",
                ));
            }
            people.push(ProtectedName {
                name,
                allowed: allowed.into_iter().collect(),
            });
        }
        Ok(Self { people, ..self })
    }
}

/// Lower case, domain in punycode, and without what divides the lists of the mail server.
fn complete_address(text: &str) -> Option<String> {
    let email = normalize_email(text)?;
    let (name, domain) = email.rsplit_once('@')?;
    let plain =
        name.is_ascii() && !name.contains(['|', ',']) && !name.contains(char::is_whitespace);
    let domain = normalize_name(domain).ok()?;
    (plain && !name.is_empty()).then(|| format!("{name}@{domain}"))
}

/// Whether the mail server can take what depends on the number of mailboxes and domains, in the
/// longest of the domains. The rest has limits of its own. To be asked after a change.
pub(crate) async fn fits(tx: &mut ScopedTx, customer: Uuid) -> Result<(), MailboxError> {
    // The number of an account has 20 digits at most.
    let longest = sqlx::query_scalar!(
        r#"WITH longest AS (SELECT coalesce(max(length(name)), 0) AS letters FROM mail.domains
                            WHERE customer_id = $1 AND status <> 'deleted')
           SELECT greatest(
               (SELECT sum(22 + length(m.local_part) + l.letters + 2
                           + (SELECT coalesce(sum(length(a.local_part) + l.letters + 2), 0)
                              FROM mail.addresses a WHERE a.mailbox_id = m.id))
                FROM mail.mailboxes m, longest l
                WHERE m.customer_id = $1 AND m.inside_only AND m.status <> 'deleted'),
               (SELECT sum(2 * (26 + length(t.local_part) + l.letters + 2))
                FROM mail.rule_copies c JOIN mail.mailboxes t ON t.id = c.to_mailbox_id, longest l
                WHERE c.customer_id = $1), 0)::bigint AS "longest!""#,
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    if usize::try_from(longest).is_ok_and(|longest| longest <= MOST_RULE_BYTES) {
        return Ok(());
    }
    Err(MailboxError::Conflict(
        "The mail server cannot keep so many rules for single mailboxes of one company.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> ChangeRules {
        ChangeRules {
            footer: None,
            attachments: None,
            names: None,
            spam: SpamStrictness::Normal,
        }
    }

    #[test]
    fn a_footer_is_plain_text() {
        let checked = |text: &str| {
            let footer = Footer {
                text: text.into(),
                everywhere: false,
            };
            footer.checked().ok().map(|footer| footer.text)
        };
        assert_eq!(checked("\r\nAcme\r\n\r\nLtd \r\n").unwrap(), "Acme\n\nLtd");
        for text in ["", "  \n ", "a\0b", "a\u{1b}[1m", &"a".repeat(1001)] {
            assert_eq!(checked(text), None);
        }
        assert!(checked(&"ü".repeat(1000)).is_some());
    }

    #[test]
    fn endings_have_one_form() {
        let checked = |endings: &[&str]| {
            let blocked = endings.iter().map(|&ending| ending.into()).collect();
            let files = Attachments { blocked };
            files.checked().ok().map(|files| files.blocked)
        };
        assert_eq!(checked(&[".EXE", "js", "exe "]).unwrap(), ["exe", "js"]);
        for endings in [
            &[][..],
            &["tar.gz"],
            &["a|b"],
            &[""],
            &["abcdefghijk"],
            &["ä"],
        ] {
            assert_eq!(checked(endings), None, "{endings:?}");
        }
        assert!(
            Attachments {
                blocked: DANGEROUS.map(String::from).to_vec()
            }
            .checked()
            .is_ok()
        );
    }

    #[test]
    fn names_are_those_of_people() {
        let checked = |name: &str, allowed: &[&str]| {
            let names = ProtectedNames {
                action: OnFalseName::Warn,
                people: vec![ProtectedName {
                    name: name.into(),
                    allowed: allowed.iter().map(|&address| address.into()).collect(),
                }],
            };
            let names = names.checked().ok()?;
            names.people.into_iter().next()
        };
        let ann = checked("  Ann   Director ", &["Ann@A.example", "ann@a.example"]).unwrap();
        assert_eq!(
            (ann.name.as_str(), ann.allowed.as_slice()),
            ("Ann Director", &["ann@a.example".to_owned()][..])
        );
        let own = &["ann@a.example"][..];
        for (name, allowed) in [
            ("Ann", own),
            ("Ann | Director", own),
            ("Ann = Director", own),
            ("Ann Director", &[]),
            ("Ann Director", &["ann"]),
            ("Ann Director", &["a|b@a.example"]),
            (
                "Ann Director",
                &[
                    "1@a.example",
                    "2@a.example",
                    "3@a.example",
                    "4@a.example",
                    "5@a.example",
                    "6@a.example",
                ],
            ),
        ] {
            assert!(checked(name, allowed).is_none(), "{name} {allowed:?}");
        }
        let twice = ProtectedNames {
            action: OnFalseName::Warn,
            people: vec![
                ann.clone(),
                ProtectedName {
                    name: "ANN director".into(),
                    ..ann
                },
            ],
        };
        assert!(
            ChangeRules {
                names: Some(twice),
                ..rules()
            }
            .checked()
            .is_err()
        );
    }
}
