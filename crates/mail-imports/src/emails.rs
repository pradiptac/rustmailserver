//! What the administrators of a customer are told. Never a password, and nothing that the old
//! mail server said.

use resellermail_config::Portals;
use resellermail_core::UserId;
use resellermail_crypto::Sealer;
use resellermail_notifications::{Envelope, Job, QueueError};
use sqlx::PgConnection;
use uuid::Uuid;

/// A mailbox that did not come along as a whole, and the word for why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unhappy {
    pub address: String,
    pub problem: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Somebody of the seller has set it up. The customer's own people know.
    StartedForYou { mailboxes: i64 },
    /// Everything old is here, and the rest waits for the MX record.
    ReadyToSwitch {
        hold_days: i16,
        /// Single messages or folders did not come.
        partly: bool,
        /// Of these mailboxes nothing came yet.
        missing: Vec<Unhappy>,
    },
    /// We delete these passwords in a few days, and the import goes on longer.
    PasswordsEnd(Vec<String>),
    /// Goes on only if a person does something.
    NeedsYou(Vec<Unhappy>),
    Ended {
        messages: i64,
        failed: i64,
        unhappy: Vec<Unhappy>,
    },
}

const NO_LOSS: &str =
    "The old mailboxes stay as they are: an import only reads them and deletes nothing.";

/// The first ones are enough: the portal shows them all.
const NAMED: usize = 20;

impl Notice {
    fn text(&self, domain: &str) -> (String, String) {
        match self {
            Self::StartedForYou { mailboxes } => (
                format!("Old mail for {domain} is being brought along"),
                format!(
                    "Your provider has started to copy the mail of {} from your old provider to \
                     your new mailboxes in {domain}.\n\n{NO_LOSS}\n\nIn the portal you see how far \
                     it is, and there you can also stop it.",
                    counted(*mailboxes, "old mailbox", "old mailboxes")
                ),
            ),
            Self::PasswordsEnd(addresses) => (
                format!("The import of old mail for {domain} needs its passwords once more"),
                format!(
                    "We keep the password of an old mailbox for {} days at most. In {} days we \
                     delete those for:{}\n\nThe import is not done with them yet. Please enter \
                     these passwords again in the portal. The import goes on where it is, and \
                     nothing that came is lost.",
                    crate::DAYS_OF_PASSWORD,
                    crate::DAYS_TO_ASK_AGAIN,
                    lines(addresses.iter().cloned())
                ),
            ),
            Self::ReadyToSwitch {
                hold_days,
                partly,
                missing,
            } => (
                format!("{domain}: you can change the MX record now"),
                format!(
                    "The old mail for {domain} is in your new mailboxes{}.{}{}\n\nPlease do this next: \
                     set the MX record of {domain} to us. It says where new mail goes. The portal \
                     shows what to enter on the page of the domain. As soon as we see it, the rest of the mail follows by \
                     itself, and for {} days also what still arrives in the old \
                     mailboxes.\n\nPlease keep the old mailboxes until the import has ended. We \
                     will tell you.",
                    match hold_days {
                        0 => String::new(),
                        1 => ", except for that of the last day".to_owned(),
                        days => format!(", except for that of the last {days} days"),
                    },
                    if *partly {
                        " Something could not be copied. The portal shows what, so please look \
                         there."
                    } else {
                        ""
                    },
                    if missing.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "\n\nNothing came yet from these mailboxes:{}\n\nYou can choose: \
                             first correct what is in the way there, or change the MX record \
                             without their old mail. It can still come afterwards, as long as the \
                             import has not ended.",
                            list(missing)
                        )
                    },
                    crate::DAYS_AFTER_SWITCH
                ),
            ),
            Self::NeedsYou(unhappy) => (
                format!("The import of old mail for {domain} needs your help"),
                format!(
                    "Something is in the way at these mailboxes:{}\n\nAfterwards the import goes on \
                     where it was. {NO_LOSS}",
                    list(unhappy)
                ),
            ),
            Self::Ended {
                messages,
                failed,
                unhappy,
            } => {
                let mut text = format!(
                    "The import of old mail for {domain} has ended. {} came along. We have deleted \
                     the passwords of the old mailboxes.",
                    counted(*messages, "message", "messages")
                );
                if *failed > 0 {
                    text += &format!(
                        "\n\n{} could not be copied, because of the size or because our mail \
                         server does not accept them. The portal lists them with folder, date and \
                         size, so you can find them in the old mailbox.",
                        counted(*failed, "message", "messages")
                    );
                }
                if !unhappy.is_empty() {
                    let why = unhappy
                        .iter()
                        .map(|one| format!("{}: {}", one.address, matter(&one.problem).0));
                    text += &format!(
                        "\n\nThese mailboxes are not complete:{}\n\nWhat is missing is still at \
                         your old provider. Please start another import for these mailboxes in the \
                         portal, or save that mail yourself.",
                        lines(why)
                    );
                }
                text += "\n\nBefore you cancel anything at your old provider, please look at a few \
                         of the new mailboxes. Contacts and calendars are not part of an import.";
                (
                    format!("The import of old mail for {domain} has ended"),
                    text,
                )
            }
        }
    }
}

fn counted(number: i64, one: &str, more: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { more })
}

fn list(unhappy: &[Unhappy]) -> String {
    lines(
        unhappy
            .iter()
            .map(|one| (one, matter(&one.problem)))
            .map(|(one, (what, help))| format!("{}: {what} {help}", one.address)),
    )
}

fn lines(all: impl ExactSizeIterator<Item = String>) -> String {
    let count = all.len();
    let named = all.take(NAMED).map(|one| format!("\n- {one}"));
    let mut lines: String = named.collect();
    if count > NAMED {
        lines += &format!("\n- and {} more, see the portal", count - NAMED);
    }
    lines
}

/// What is the matter, and what helps as long as the import goes on.
fn matter(problem: &str) -> (&'static str, &'static str) {
    match problem {
        "sign_in_refused" => (
            "The old provider does not accept the user name or the password.",
            "Please enter them again in the portal.",
        ),
        "app_password_needed" => (
            "The old provider wants an app password instead of the normal one.",
            "Please create one there and enter it in the portal.",
        ),
        "switched_off" => (
            "Access by mail programs is switched off in the old mailbox.",
            "Please switch it on there and check again in the portal.",
        ),
        "password_gone" => (
            "We have deleted the password, because we keep it only for a short time.",
            "Please enter it again in the portal.",
        ),
        "password_other_server" => (
            "The password was meant for another server.",
            "Please enter it again in the portal.",
        ),
        "all_mail_hidden" => (
            "Google hides the folder All Mail from mail programs.",
            "Please open the settings of Gmail, then Labels, and tick Show in IMAP for All Mail.",
        ),
        "mailbox_full" => (
            "The new mailbox is nearly full.",
            "Please make it larger; then the import goes on by itself.",
        ),
        "encrypted_mailbox" => (
            "The new mailbox encrypts what arrives with a key of its owner, so we cannot see what is there already.",
            "Please switch that off until the import has ended.",
        ),
        "certificate" | "no_encryption" | "no_sign_in_method" => (
            "The old mail server offers no connection that is safe enough for a password.",
            "Please ask the old provider for the right server name.",
        ),
        "address_invalid" | "address_unknown" | "address_refused" => (
            "We cannot use the address of the old mail server.",
            "Please ask the old provider for the right server name.",
        ),
        "too_much" => (
            "The old mailbox has more folders or messages than we can copy.",
            "Please ask us about it.",
        ),
        "microsoft_consent" => (
            "Nobody has allowed us to read the mailboxes of your company at Microsoft, or not any more.",
            "Please connect Microsoft 365 in the portal once more.",
        ),
        "microsoft_permission" => (
            "Microsoft does not let us into this mailbox yet.",
            "Please run the commands for Exchange Online that the portal shows. It can take an hour until Microsoft knows them.",
        ),
        "microsoft_domain" => (
            "The address at Microsoft is not in one of your domains here any more.",
            "Please add its domain again, or take this mailbox out of the import.",
        ),
        "folders_unread" => (
            "The old mail server does not let us read some folders, so their mail is missing here. The portal names them.",
            "Please ask the old provider, or save that mail yourself before you close the old mailbox.",
        ),
        "too_many_sign_ins" | "too_many_servers" => (
            "There were too many failed sign-ins for a while.",
            "We go on by ourselves.",
        ),
        "wrong_sizes" | "unreachable" | "timeout" | "connection_lost" | "throttled"
        | "protocol" | "folder_gone" | "folder_refused" => (
            "The old mail server did not answer as it should.",
            "We go on trying.",
        ),
        "incomplete" | "provider_limit" => ("Not everything was read.", "We go on by ourselves."),
        "suspended" => (
            "The new mailbox is suspended, so nothing was copied into it any more.",
            "The import goes on when that has ended.",
        ),
        _ => (
            "Something kept it from being complete.",
            "The portal shows more.",
        ),
    }
}

/// Queues the message to all administrators of the customer, in the transaction of what it is
/// about. `import`: its ID, for the link, and its domain.
pub async fn tell(
    conn: &mut PgConnection,
    sealer: &Sealer,
    portals: &Portals,
    customer: Uuid,
    (import, domain): (Uuid, &str),
    notice: &Notice,
) -> Result<(), QueueError> {
    let admins = sqlx::query!(
        "SELECT u.id, u.email FROM identity.users u
         JOIN identity.user_roles r ON r.user_id = u.id
         WHERE u.customer_id = $1 AND u.status = 'active' AND r.role = 'CUSTOMER_ADMIN'
         ORDER BY u.id",
        customer
    )
    .fetch_all(&mut *conn)
    .await?;
    let (subject, text) = notice.text(domain);
    for admin in admins {
        let user = UserId::from_uuid(admin.id);
        let envelope = Envelope::of(conn, portals, user).await?;
        let text = format!("{text}\n\n{}/imports/{import}\n", envelope.portal);
        let job = Job::Message(envelope.message(&admin.email, &subject, text));
        resellermail_notifications::enqueue(conn, sealer, Some(user), &job).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_is_cut() {
        let one = |n: usize| Unhappy {
            address: format!("a{n}@example.com"),
            problem: "mailbox_full".into(),
        };
        let (_, text) = Notice::NeedsYou((0..25).map(one).collect()).text("example.com");
        assert!(text.contains("a19@example.com") && !text.contains("a20@example.com"));
        assert!(text.contains("and 5 more"));
    }

    #[test]
    fn the_end_names_what_is_missing_only_if_something_is() {
        let ended = |failed, unhappy| {
            let notice = Notice::Ended {
                messages: 1,
                failed,
                unhappy,
            };
            notice.text("example.com").1
        };
        let good = ended(0, Vec::new());
        assert!(good.contains("1 message came along") && !good.contains("not complete"));
        assert!(!good.contains("could not be copied"));
        assert!(ended(2, Vec::new()).contains("2 messages could not be copied"));
        // Nothing can be entered any more, and nobody has to be asked.
        for problem in [
            "sign_in_refused",
            "too_many_sign_ins",
            "unreachable",
            "new_one",
        ] {
            let unhappy = Unhappy {
                address: "a@example.com".into(),
                problem: problem.into(),
            };
            let text = ended(0, vec![unhappy]);
            assert!(text.contains("start another import"), "{text}");
            assert!(
                !text.contains("ask us") && !text.contains("enter"),
                "{text}"
            );
        }
    }

    #[test]
    fn before_the_change_of_the_mx_record_everybody_knows_who_is_missing() {
        let text = |missing| {
            let notice = Notice::ReadyToSwitch {
                hold_days: 7,
                partly: false,
                missing,
            };
            notice.text("example.com").1
        };
        assert!(!text(Vec::new()).contains("Nothing came yet"));
        let bob = Unhappy {
            address: "bob@example.com".into(),
            problem: "sign_in_refused".into(),
        };
        let text = text(vec![bob]);
        assert!(text.contains("bob@example.com: The old provider does not accept"));
        assert!(text.contains("without their old mail"));
    }
}
