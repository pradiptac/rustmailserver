//! What the administrators of a customer are told. Never which servers.

use resellermail_config::Portals;
use resellermail_core::UserId;
use resellermail_crypto::Sealer;
use resellermail_notifications::{Envelope, Job, QueueError};
use sqlx::PgConnection;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum Notice {
    Planned {
        close_at: OffsetDateTime,
    },
    Changed {
        close_at: OffsetDateTime,
    },
    /// Mailboxes were closed already, and are open again.
    Cancelled {
        closed: bool,
        /// Mailboxes that cannot move, and the word for why.
        hurdles: Vec<(String, String)>,
    },
    Finished,
}

const AFTERWARDS: &str = "\
- Mail programs load everything again. With large mailboxes this can take hours.
- App passwords and passkeys no longer work. Whoever uses them has to create new ones.
- Programs that use POP3 may download all messages a second time.
- Booking pages and polls are not kept.
- Masked email addresses become normal aliases. One with an end date does not end any more.
- Folders that somebody shares with people in another domain are no longer shared, and whoever \
has subscribed to a folder of somebody else has to do so again.";

/// The platform does not know time zones, so it says which one it means.
fn moment(time: OffsetDateTime) -> String {
    let time = time.to_offset(UtcOffset::UTC);
    format!(
        "{} {} {} at {:02}:{:02} UTC",
        time.day(),
        time.month(),
        time.year(),
        time.hour(),
        time.minute()
    )
}

impl Notice {
    fn text(&self, domain: &str) -> (String, String) {
        match self {
            Self::Planned { close_at } => (
                format!("{domain} moves to another mail server"),
                format!(
                    "The mail of {domain} moves to another server on {}.\n\n\
                     The move begins then or up to half an hour later and takes up to an hour. \
                     During the move nobody can sign in, read or send. Mail that arrives \
                     meanwhile is not lost.\n\n\
                     You do not have to change anything in your DNS. Addresses, passwords, \
                     messages, folders, filters, calendars, contacts and files stay the \
                     same.\n\nAfter the move:\n{AFTERWARDS}\n\n\
                     Please tell everybody who has a mailbox in this domain.",
                    moment(*close_at)
                ),
            ),
            Self::Changed { close_at } => (
                format!("New time: {domain} moves to another mail server"),
                format!(
                    "The mail of {domain} moves at another time than we told you: on {}.\n\n\
                     Nothing else changes. The move takes up to an hour, and nobody can use the \
                     mailboxes meanwhile. Please tell everybody who has a mailbox in this domain.",
                    moment(*close_at)
                ),
            ),
            Self::Cancelled { closed, hurdles } => (
                format!("{domain} does not move for now"),
                format!(
                    "The move of the mail of {domain} to another server was cancelled. {}\n\n\
                     Nothing was lost.{}If we plan a new time, we will tell you.",
                    if *closed {
                        "The mailboxes work as before the move again."
                    } else {
                        "Everything keeps working as before."
                    },
                    what_to_do(hurdles)
                ),
            ),
            Self::Finished => (
                format!("{domain} has moved to another mail server"),
                format!(
                    "The mail of {domain} has moved. The mailboxes can be used again as before, \
                     with the same addresses and passwords.\n\nPlease note:\n{AFTERWARDS}"
                ),
            ),
        }
    }
}

fn what_to_do(hurdles: &[(String, String)]) -> String {
    if hurdles.is_empty() {
        return " You do not have to do anything. ".into();
    }
    let list: String = hurdles
        .iter()
        .map(|(address, problem)| {
            let why = match problem.as_str() {
                "encrypted_mailbox" => {
                    "uses encryption at rest with a key that we cannot read. Please switch the \
                     encryption off."
                }
                "folders_too_deep" => {
                    "has folders inside folders, more than 10 levels deep. Please move them \
                     further up."
                }
                "refused_message" => {
                    "has a message that the new server does not accept. It has to be deleted. \
                     Please ask us which one it is."
                }
                _ => "has something that we cannot move. Please ask us about it.",
            };
            format!("\n- {address} {why}")
        })
        .collect();
    format!(" The domain can only move after this has changed:{list}\n\n")
}

/// Whoever sends messages about moves.
pub(crate) struct Emails {
    pub sealer: Sealer,
    pub portals: Portals,
}

/// Queues the message in the transaction of what it is about.
pub(crate) async fn tell(
    conn: &mut PgConnection,
    sealer: &Sealer,
    portals: &Portals,
    customer: Uuid,
    domain: &str,
    notice: Notice,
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
        let text = format!("{text}\n\n{}\n", envelope.portal);
        let job = Job::Message(envelope.message(&admin.email, &subject, text));
        resellermail_notifications::enqueue(conn, sealer, Some(user), &job).await?;
    }
    Ok(())
}
