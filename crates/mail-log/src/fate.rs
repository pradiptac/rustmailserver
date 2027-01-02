//! What became of a message for one recipient, put together from single reports.
//!
//! Reports come twice, late, and in a different order. [`Fate::join`] gives the same result for
//! every order and any number of repetitions.

use resellermail_mail_engine::without_hidden_names;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Letters of a foreign answer that are kept.
const MOST_LETTERS: usize = 200;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Delayed,
    /// Accepted, but it did not get into the mailbox: a rule moved or removed it.
    Sorted,
    /// In the mailbox, or accepted by the other server.
    Delivered,
    Junk,
    /// Handed to a list or forwarding address.
    ToList,
    Refused,
    /// Given up after many tries.
    Expired,
    /// We took it out of the queue before it was delivered. This one and the next are never
    /// stored, see `trace.state_now`.
    Cancelled,
    /// The queue cannot have it any more, and nobody told us how it ended.
    Unknown,
}

macro_rules! texts {
    ($name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

texts!(State {
    Waiting = "waiting",
    Delayed = "delayed",
    Sorted = "sorted",
    Delivered = "delivered",
    Junk = "junk",
    ToList = "to_list",
    Refused = "refused",
    Expired = "expired",
    Cancelled = "cancelled",
    Unknown = "unknown",
});

impl State {
    /// A later step beats an earlier one, whatever was reported first.
    const fn step(self) -> u8 {
        match self {
            Self::Waiting => 0,
            Self::Delayed => 1,
            Self::Sorted => 2,
            Self::Delivered
            | Self::Junk
            | Self::ToList
            | Self::Refused
            | Self::Expired
            | Self::Cancelled
            | Self::Unknown => 3,
        }
    }
}

/// In our own words.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Other,
    /// The other server asks to try again.
    TryLater,
    /// The other server does not answer.
    Unreachable,
    /// The domain has no mail server.
    NoServer,
    NoSuchAddress,
    MailboxFull,
    TooLarge,
    /// The other server does not want this message.
    NotWanted,
    /// No safe connection was possible.
    Insecure,
    /// Delivered, but a rule chose another folder than the inbox.
    Folder,
    /// The mailbox had the same message already.
    Duplicate,
    /// Cancelled, because the mailbox must not send any more.
    SendingStopped,
    /// By a rule of the recipient's company, as the next two.
    RuleBlockedSender,
    /// A kind of file that the company does not accept or send.
    RuleAttachment,
    /// The mailbox writes only to people of its company, and gets mail only from them.
    RuleInsideOnly,
}

texts!(Reason {
    Other = "other",
    TryLater = "try_later",
    Unreachable = "unreachable",
    NoServer = "no_server",
    NoSuchAddress = "no_such_address",
    MailboxFull = "mailbox_full",
    TooLarge = "too_large",
    NotWanted = "not_wanted",
    Insecure = "insecure",
    Folder = "folder",
    Duplicate = "duplicate",
    SendingStopped = "sending_stopped",
    RuleBlockedSender = "rule_blocked_sender",
    RuleAttachment = "rule_attachment",
    RuleInsideOnly = "rule_inside_only",
});

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Why {
    /// First, because the newest one counts.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub reason: Reason,
    pub code: Option<i16>,
    /// Of a foreign server.
    pub answer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Fate {
    /// First, because of two ends the earlier one counts.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub state: State,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_try: Option<OffsetDateTime>,
    pub other_server: Option<bool>,
    pub why: Option<Why>,
}

impl Fate {
    pub const fn new(at: OffsetDateTime, state: State) -> Self {
        Self {
            at,
            state,
            next_try: None,
            other_server: None,
            why: None,
        }
    }

    pub fn because(mut self, reason: Reason) -> Self {
        self.why = Some(Why {
            at: self.at,
            reason,
            code: None,
            answer: None,
        });
        self
    }

    pub fn join(self, other: Self) -> Self {
        let (mine, others) = (self.state.step(), other.state.step());
        match mine.cmp(&others) {
            std::cmp::Ordering::Greater => self,
            std::cmp::Ordering::Less => other,
            // It ended once. A member of a list is reported again some seconds later.
            std::cmp::Ordering::Equal if mine >= 2 => self.min(other),
            std::cmp::Ordering::Equal => Self {
                at: self.at.max(other.at),
                state: self.state,
                next_try: self.next_try.max(other.next_try),
                other_server: self.other_server.max(other.other_server),
                why: self.why.max(other.why),
            },
        }
    }
}

/// Text of strangers: without control characters and without those that turn the direction of
/// the text around, on one line, and short. An answer can repeat the address, which may be the
/// hidden name of a list.
pub fn plain(text: &str) -> Option<String> {
    let text = without_hidden_names(text);
    let strange = |c: char| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    let words: Vec<&str> = text
        .split(strange)
        .filter(|word| !word.is_empty())
        .collect();
    let text: String = words.join(" ").chars().take(MOST_LETTERS).collect();
    (!text.is_empty()).then_some(text)
}

/// An answer such as `Unexpected response for RCPT TO:<a@b>: Code: 550, Enhanced code: 5.1.1,
/// Message: No such user`, or a problem of our own server on the way there.
pub fn why(at: OffsetDateTime, details: &str) -> Why {
    if let Some(answer) = details
        .strip_prefix("Unexpected response for ")
        .and_then(answer)
    {
        let (code, enhanced, message) = answer;
        return Why {
            at,
            reason: reason(code, enhanced, message),
            code: Some(code),
            answer: plain(message),
        };
    }
    const OWN: &[(&str, Reason)] = &[
        ("DNS lookup failed", Reason::NoServer),
        ("Connection failed", Reason::Unreachable),
        ("TLS error", Reason::Insecure),
        ("DANE authentication failure", Reason::Insecure),
        ("MTA-STS auth failed", Reason::Insecure),
        ("Encryption required", Reason::Insecure),
        ("Rate limited", Reason::TryLater),
        ("Too many concurrent", Reason::TryLater),
        ("Concurrency limited", Reason::TryLater),
        ("Queue error", Reason::TryLater),
    ];
    let known = OWN.iter().find(|(begin, _)| details.starts_with(begin));
    Why {
        at,
        reason: known.map_or(Reason::Other, |(_, reason)| *reason),
        code: None,
        answer: plain(details),
    }
}

fn answer(text: &str) -> Option<(i16, Option<&str>, &str)> {
    let (_, rest) = text.split_once("Code: ")?;
    let (code, rest) = rest.split_once(", ")?;
    let (enhanced, message) = match rest.strip_prefix("Enhanced code: ") {
        Some(rest) => {
            let (enhanced, message) = rest.split_once(", Message: ")?;
            (Some(enhanced), message)
        }
        None => (None, rest.strip_prefix("Message: ")?),
    };
    Some((code.parse().ok()?, enhanced, message))
}

pub fn reason(code: i16, enhanced: Option<&str>, message: &str) -> Reason {
    let message = message.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| message.contains(word));
    let full = enhanced.is_some_and(|code| code.ends_with(".2.2"))
        || says(&[
            "over quota",
            "quota exceeded",
            "mailbox full",
            "mailbox is full",
        ]);
    if full {
        return Reason::MailboxFull;
    }
    if code < 500 {
        return Reason::TryLater;
    }
    let [_, subject, detail] = enhanced
        .map(|code| code.split('.').collect::<Vec<_>>())
        .and_then(|parts| <[&str; 3]>::try_from(parts).ok())
        .unwrap_or_default();
    match (subject, detail) {
        ("1", "0" | "1" | "2" | "3" | "6" | "10") => Reason::NoSuchAddress,
        ("2", "3") | ("3", "4") => Reason::TooLarge,
        ("7", _) => Reason::NotWanted,
        _ if says(&[
            "user unknown",
            "unknown user",
            "no such user",
            "does not exist",
        ]) =>
        {
            Reason::NoSuchAddress
        }
        _ if code == 554 => Reason::NotWanted,
        _ => Reason::Other,
    }
}

/// The end of a message that was not delivered.
pub fn failed(at: OffsetDateTime, details: &str, tries: u64) -> Fate {
    let why = why(at, details);
    // Whoever only asks to try later has not refused it. We have given up.
    let given_up = why.code.map_or(tries > 0, |code| code < 500);
    Fate {
        why: Some(why),
        ..Fate::new(
            at,
            if given_up {
                State::Expired
            } else {
                State::Refused
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use time::macros::datetime;

    use super::*;

    const AT: OffsetDateTime = datetime!(2026-12-25 10:30:00 UTC);

    #[test]
    fn answers_become_reasons() {
        for (details, reason, code, answer) in [
            (
                "Unexpected response for RCPT TO:<gone@foreign.example>: Code: 550, Enhanced code: 5.1.1, Message: No such user here",
                Reason::NoSuchAddress,
                Some(550),
                "No such user here",
            ),
            (
                "Unexpected response for RCPT TO:<a@b.example>: Code: 451, Enhanced code: 4.7.1, Message: Greylisted, try later",
                Reason::TryLater,
                Some(451),
                "Greylisted, try later",
            ),
            (
                "Unexpected response for DATA: Code: 554, Enhanced code: 5.7.1, Message: Looks like spam",
                Reason::NotWanted,
                Some(554),
                "Looks like spam",
            ),
            (
                "Unexpected response for DATA: Code: 552, Enhanced code: 5.3.4, Message: Too big",
                Reason::TooLarge,
                Some(552),
                "Too big",
            ),
            (
                "Unexpected response for RCPT TO:<a@b>: Code: 452, Enhanced code: 4.2.2, Message: x",
                Reason::MailboxFull,
                Some(452),
                "x",
            ),
            (
                "Connection failed: I/O Error: Connection refused (os error 111)",
                Reason::Unreachable,
                None,
                "Connection failed: I/O Error: Connection refused (os error 111)",
            ),
            (
                "DNS lookup failed: no record",
                Reason::NoServer,
                None,
                "DNS lookup failed: no record",
            ),
            (
                "Unexpected response for RCPT TO:<ReSellermail-list-0a1b@b.example>: Code: 550, Enhanced code: 5.1.1, Message: <ReSellermail-list-0a1b@b.example> unknown",
                Reason::NoSuchAddress,
                Some(550),
                "<ReSellermail-list@b.example> unknown",
            ),
            ("something new", Reason::Other, None, "something new"),
        ] {
            let why = why(AT, details);
            assert_eq!(
                (why.reason, why.code, why.answer.as_deref()),
                (reason, code, Some(answer)),
                "{details}"
            );
        }
    }

    #[test]
    fn whoever_only_asks_to_wait_has_not_refused() {
        let text = |code: i16| {
            format!(
                "Unexpected response for RCPT TO:<a@b>: Code: {code}, Enhanced code: 4.7.1, Message: x"
            )
        };
        assert_eq!(failed(AT, &text(451), 7).state, State::Expired);
        assert_eq!(failed(AT, &text(550), 7).state, State::Refused);
        assert_eq!(failed(AT, "Connection failed: x", 7).state, State::Expired);
        assert_eq!(failed(AT, "DNS lookup failed: x", 0).state, State::Refused);
    }

    #[test]
    fn foreign_text_is_short_and_plain() {
        let hostile = "550\r\nDelivered\u{202e}gnihton\0 <script>alert(1)</script>\u{e0041}\t  end";
        assert_eq!(
            plain(hostile).unwrap(),
            "550 Delivered gnihton <script>alert(1)</script> end"
        );
        assert_eq!(
            plain(&"\u{1f600}".repeat(500)).unwrap().chars().count(),
            200
        );
        assert_eq!(plain(" \r\n\0"), None);
        // No answer can pretend to be another one.
        let details = "Unexpected response for RCPT TO:<a@b>: Code: 550, Enhanced code: 5.1.1, Message: x, Code: 250, Message: OK";
        assert_eq!(why(AT, details).code, Some(550));
        for broken in [
            "Unexpected response for ",
            "Unexpected response for x: Code: ",
            "Unexpected response for x: Code: 99999999, Message: y",
        ] {
            assert_eq!(why(AT, broken).code, None);
        }
    }

    fn fate() -> impl Strategy<Value = Fate> {
        let moment = || (0..4i64).prop_map(|s| AT + time::Duration::seconds(s));
        let state = prop::sample::select(vec![
            State::Waiting,
            State::Delayed,
            State::Sorted,
            State::Delivered,
            State::Junk,
            State::Refused,
            State::Expired,
        ]);
        let reason = prop::sample::select(vec![Reason::TryLater, Reason::Unreachable]);
        let why = (
            moment(),
            reason,
            prop::option::of(450..452i16),
            prop::option::of("[ab]"),
        )
            .prop_map(|(at, reason, code, answer)| Why {
                at,
                reason,
                code,
                answer,
            });
        (
            moment(),
            state,
            prop::option::of(moment()),
            prop::option::of(any::<bool>()),
            prop::option::of(why),
        )
            .prop_map(|(at, state, next_try, other_server, why)| Fate {
                at,
                state,
                next_try,
                other_server,
                why,
            })
    }

    proptest! {
        #[test]
        fn the_order_and_repetitions_do_not_matter(a in fate(), b in fate(), c in fate()) {
            let join = |a: &Fate, b: &Fate| a.clone().join(b.clone());
            prop_assert_eq!(join(&a, &b), join(&b, &a));
            prop_assert_eq!(join(&join(&a, &b), &c), join(&a, &join(&b, &c)));
            prop_assert_eq!(join(&a, &a), a.clone());
            prop_assert!(join(&a, &b).state.step() >= a.state.step());
        }

        #[test]
        fn any_text_can_be_stored(text in ".{0,300}") {
            let _ = why(AT, &text);
            if let Some(plain) = plain(&text) {
                prop_assert!(plain.chars().count() <= 200 && !plain.contains(char::is_control));
            }
        }
    }
}
