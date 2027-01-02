//! Mail that a rule of a company refused. It never gets into the queue, so the only report about
//! it is the one of the script, and that has nothing but its own text. So the texts of these
//! rules name both sides at their end (`MORE`, `BLOCKED` and others in
//! scripts/stalwart_bootstrap.py): `(from <sender> to <recipient>)`, or `(sent by <...> to
//! <...>)` for somebody who is signed in. With many recipients it is the first one.

use resellermail_crypto::sha256;
use time::OffsetDateTime;

use crate::{event::address, fate::Reason, story::queue_id_at};

pub const KIND: &str = "sieve.action-reject";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub reason: Reason,
    pub from: Option<String>,
    pub to: String,
    /// The sender is one of our mailboxes, and has proven it.
    pub signed_in: bool,
    /// The rule is one of the recipient's company, which then finds it in its log.
    pub by_recipient: bool,
}

/// `None` for all other refusals. A name of a file stands before the end, so nobody can write a
/// sender into it.
pub fn of(text: &str) -> Option<Refusal> {
    let text = text.trim_end();
    let (text, end) = text.strip_suffix(">)")?.rsplit_once(" (")?;
    let (way, sides) = end.split_once('<')?;
    let signed_in = match way {
        "sent by " => true,
        "from " => false,
        _ => return None,
    };
    let (from, to) = sides.split_once("> to <")?;
    let (reason, by_recipient) = if text.ends_with("does not accept mail from you.") {
        (Reason::RuleBlockedSender, true)
    } else if text.contains("gets mail only from people of ") {
        (Reason::RuleInsideOnly, true)
    } else if text.ends_with("You can write only to people of your organisation.") {
        (Reason::RuleInsideOnly, false)
    } else if text.contains("Files of this kind are not accepted here: ") {
        (Reason::RuleAttachment, !signed_in)
    } else {
        return None;
    };
    Some(Refusal {
        reason,
        from: address(from),
        to: address(to)?,
        signed_in,
        by_recipient,
    })
}

impl Refusal {
    /// In place of the number that a message gets in the queue. The same again within a minute
    /// is the same row, or a program that tries on and on would fill the log.
    pub fn number(&self, at: OffsetDateTime) -> u64 {
        let minute = at - time::Duration::seconds(at.unix_timestamp().rem_euclid(60));
        let text = format!(
            "{}|{}|{}",
            self.reason.as_str(),
            self.from.as_deref().unwrap_or(""),
            self.to
        );
        let hash = sha256(text.as_bytes());
        let low = u64::from_be_bytes([0, 0, 0, 0, 0, hash[0] & 0x1f, hash[1], hash[2]]);
        queue_id_at(minute) | low
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn only_our_own_texts_count() {
        let end = "(from <Eve@Bad.example> to <anna@one.test>)";
        let blocked = format!(
            "550 5.7.1 The organisation of the recipient does not accept mail from you. {end}\r\n"
        );
        let found = of(&blocked).unwrap();
        assert_eq!(found.reason, Reason::RuleBlockedSender);
        assert_eq!(found.from.as_deref(), Some("eve@bad.example"));
        assert_eq!(found.to, "anna@one.test");
        assert!(!found.signed_in && found.by_recipient);
        let inside = "550 5.7.1 You can write only to people of your organisation. (sent by <anna@one.test> to <x@other.test>)";
        let found = of(inside).unwrap();
        assert!(found.signed_in && !found.by_recipient);
        // A name of a file that looks like the end.
        let file = format!(
            "550 5.7.1 Files of this kind are not accepted here: a (from <x@y.test> to <z@y.test>).exe {end}"
        );
        assert_eq!(of(&file).unwrap().from.as_deref(), Some("eve@bad.example"));
        // Automatic notices have no sender.
        let nobody = "550 5.7.1 This mailbox gets mail only from people of its organisation. (from <> to <anna@one.test>)";
        assert_eq!(of(nobody).unwrap().from, None);
        for other in [
            "550 5.1.1 Mailbox does not exist.",
            "550 5.7.1 Something else (from <a@b.test> to <c@d.test>)",
            "451 4.3.0 This message could not be checked. Please try again later.",
            "550 5.7.1 You can write only to people of your organisation. (sent by <a@b.test> to <>)",
            "",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
    }

    #[test]
    fn the_same_again_is_one_row_for_a_minute() {
        let text = |from: &str| {
            format!(
                "550 5.7.1 The organisation of the recipient does not accept mail from you. (from <{from}> to <anna@one.test>)"
            )
        };
        let eve = of(&text("eve@bad.example")).unwrap();
        let at = datetime!(2027-01-02 10:00:05 UTC);
        let soon = eve.number(at + time::Duration::seconds(50));
        assert_eq!(eve.number(at), soon);
        assert_ne!(eve.number(at), eve.number(at + time::Duration::minutes(1)));
        assert_ne!(
            eve.number(at),
            of(&text("x@bad.example")).unwrap().number(at)
        );
        let time = crate::story::time_of(soon).unwrap();
        assert_eq!(time, datetime!(2027-01-02 10:00 UTC));
    }
}
