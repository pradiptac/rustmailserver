//! Messages about subscriptions, to the administrators of whoever pays. None of
//! them contains an amount, and a reseller only learns that something above it
//! is missing, not what.

use resellermail_core::UserId;
use resellermail_crypto::Sealer;
use resellermail_notifications::{Job, Message};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::Date;

use crate::{BillingError, charge::Buyer};

/// Why a renewal was not possible, as the receiver may know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The wallet of the receiver is too low.
    Balance,
    /// The receiver sells the plan, but has no price for it.
    OwnPrice,
    /// The receiver has no billing address.
    Address,
    /// A direct customer has not paid yet.
    Payment,
    /// Something above the receiver.
    Seller,
}

impl Problem {
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::Balance => "The balance of your wallet is too low. Top it up.",
            Self::OwnPrice => "You have no price for the plan. Set one.",
            Self::Address => "Your billing address is missing. Enter it.",
            Self::Payment => "The payment has not arrived yet. Sign in to pay.",
            Self::Seller => "This is not possible at the moment. Please ask your seller.",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// A period ends soon and is renewed or, if it was cancelled, not.
    Ending {
        on: Date,
        cancelled: bool,
        /// Another plan begins then.
        change: bool,
        /// The last message before the end.
        tomorrow: bool,
    },
    Failed {
        problem: Problem,
        blocked_on: Date,
    },
    /// Tomorrow it is blocked.
    LastDay {
        problem: Problem,
    },
    Blocked {
        problem: Problem,
    },
    /// After a failure.
    Renewed {
        until: Date,
    },
    /// The smaller plan that was ordered does not fit or is no longer sold.
    ChangeNotPossible,
}

pub(crate) fn date(day: Date) -> String {
    format!("{} {} {}", day.day(), day.month(), day.year())
}

impl Notice {
    /// `customer` is `None` if the receiver is the customer.
    fn message(&self, to: &str, customer: Option<&str>, portal: &str) -> Message {
        let whose = customer.map_or_else(
            || "Your mail subscription".to_owned(),
            |name| format!("The mail subscription of {name}"),
        );
        let (subject, text) = match self {
            Self::Ending {
                on,
                cancelled: true,
                ..
            } => (
                "A mail subscription ends soon",
                format!(
                    "{whose} was cancelled and ends on {}. From then on the mailboxes are \
                     blocked. Incoming mail is still stored.",
                    date(*on)
                ),
            ),
            Self::Ending { on, change, .. } => (
                "A mail subscription is renewed soon",
                match customer {
                    Some(_) => format!(
                        "{whose} is renewed on {}. Please make sure that the balance of your \
                         wallet covers it.",
                        date(*on)
                    ),
                    None if *change => format!(
                        "{whose} is paid until {}. Then the plan changes: sign in from that day on \
                         to pay for it. Everything keeps working meanwhile.",
                        date(*on)
                    ),
                    None => format!("{whose} is paid until {}. Sign in to renew it.", date(*on)),
                },
            ),
            Self::Failed {
                problem,
                blocked_on,
            } => (
                "A mail subscription could not be renewed",
                format!(
                    "{whose} could not be renewed. {}\n\nEverything keeps working for now. If it \
                     is still unpaid on {}, the mailboxes are blocked.",
                    problem.text(),
                    date(*blocked_on)
                ),
            ),
            Self::LastDay { problem } => (
                "Mailboxes are blocked tomorrow",
                format!(
                    "{whose} is still unpaid. {}\n\nThis is the last day: after it nobody can use \
                     the mailboxes. Incoming mail is still stored.",
                    problem.text()
                ),
            ),
            Self::Blocked { problem } => (
                "Mailboxes were blocked",
                format!(
                    "{whose} is unpaid, so nobody can use the mailboxes any more. {}\n\nIncoming \
                     mail is still stored and nothing is deleted. The mailboxes open again once \
                     the subscription is paid.",
                    problem.text()
                ),
            ),
            Self::Renewed { until } => (
                "A mail subscription was renewed",
                format!("{whose} is paid again, until {}.", date(*until)),
            ),
            Self::ChangeNotPossible => (
                "A change of plan was not possible",
                format!(
                    "{whose} was to change to another plan, but more is in use than that plan \
                     allows, or it is no longer for sale. It is renewed with the present plan."
                ),
            ),
        };
        Message {
            to: to.to_owned(),
            subject: subject.to_owned(),
            text: format!("{text}\n\n{portal}\n"),
        }
    }
}

/// Queues messages in the transaction of what they are about.
pub struct Emails {
    sealer: Sealer,
    portal_url: String,
}

impl Emails {
    pub fn new(sealer: Sealer, portal_url: &str) -> Self {
        Self {
            sealer,
            portal_url: portal_url.trim_end_matches('/').to_owned(),
        }
    }

    /// `customer` is the name of the customer that the subscription is for.
    pub(crate) async fn tell(
        &self,
        conn: &mut PgConnection,
        payer: Buyer,
        customer: &str,
        notice: &Notice,
    ) -> Result<(), BillingError> {
        let customer = payer.reseller().map(|_| customer);
        self.send(conn, payer, |to| {
            notice.message(to, customer, &self.portal_url)
        })
        .await
    }

    /// One message about several customers.
    pub(crate) async fn tell_all(
        &self,
        conn: &mut PgConnection,
        payer: Buyer,
        subject: &str,
        text: &str,
    ) -> Result<(), BillingError> {
        self.send(conn, payer, |to| Message {
            to: to.to_owned(),
            subject: subject.to_owned(),
            text: format!("{text}\n\n{}\n", self.portal_url),
        })
        .await
    }

    /// To every administrator of the payer.
    async fn send(
        &self,
        conn: &mut PgConnection,
        payer: Buyer,
        message: impl Fn(&str) -> Message,
    ) -> Result<(), BillingError> {
        let admins = sqlx::query!(
            "SELECT u.id, u.email FROM identity.users u
             JOIN identity.user_roles r ON r.user_id = u.id
             WHERE (u.reseller_id = $1 OR u.customer_id = $2) AND u.status = 'active'
               AND r.role IN ('MASTER_RESELLER', 'RESELLER_ADMIN', 'CUSTOMER_ADMIN')
             ORDER BY u.id",
            payer.reseller(),
            payer.customer()
        )
        .fetch_all(&mut *conn)
        .await?;
        for admin in admins {
            let message = message(&admin.email);
            let user = Some(UserId::from_uuid(admin.id));
            resellermail_notifications::enqueue(conn, &self.sealer, user, &Job::Message(message))
                .await?;
        }
        Ok(())
    }
}
