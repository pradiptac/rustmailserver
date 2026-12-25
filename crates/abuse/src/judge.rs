//! Whether the figures of a mailbox look as if somebody else used it.

use std::collections::BTreeMap;

use resellermail_config::AbuseSettings;
use time::{Duration, OffsetDateTime};

const REFUSED_WITHIN: Duration = Duration::hours(6);

/// One hour of a mailbox, without what was judged before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hour {
    pub start: OffsetDateTime,
    pub recipients: i32,
    pub outside: i32,
    pub refused: i32,
    pub unknown: i32,
    pub limited: i32,
}

/// Figures by the name of the sign, as in `abuse.cases`.
pub type Signs = BTreeMap<&'static str, i64>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgement {
    Nothing,
    /// People should look at it.
    Case(Signs),
    Block(Signs),
}

/// `hours` are those of the last day, and `networks` the number of networks from which
/// mail programs signed in within the last hour.
pub fn judge(
    hours: &[Hour],
    networks: i64,
    now: OffsetDateTime,
    limits: &AbuseSettings,
) -> Judgement {
    let sum = |hours: &mut dyn Iterator<Item = &Hour>, of: fn(&Hour) -> i32| {
        hours.map(|hour| i64::from(of(hour))).sum::<i64>()
    };
    let recipients = sum(&mut hours.iter(), |hour| hour.recipients);
    let outside = sum(&mut hours.iter(), |hour| hour.outside);
    // Somebody who writes to all colleagues reaches the limit too.
    let mostly_outside = outside > 0 && outside * 2 >= recipients;
    let limit = i64::from(limits.hourly_recipients);
    let at_limit = hours
        .iter()
        .filter(|hour| {
            i64::from(hour.outside) >= limit
                || (mostly_outside && (hour.limited > 0 || i64::from(hour.recipients) >= limit))
        })
        .count();
    let at_limit = i64::try_from(at_limit).unwrap_or(i64::MAX);

    let recent = || {
        hours
            .iter()
            .filter(|hour| hour.start > now - REFUSED_WITHIN)
    };
    let unknown = sum(&mut recent(), |hour| hour.unknown);
    let refused = sum(&mut recent(), |hour| hour.refused) + unknown;
    // The server did not take the unknown ones, so they are not among the recipients.
    let tried = (sum(&mut recent(), |hour| hour.recipients) + unknown).max(1);
    let many_refused = refused >= i64::from(limits.refused_recipients);
    let mostly_refused = refused * 100 > tried * i64::from(limits.refused_percent);

    let last = sum(
        &mut hours
            .iter()
            .filter(|hour| hour.start > now - Duration::hours(2)),
        |hour| hour.outside,
    );
    let many_networks = networks >= i64::from(limits.networks);

    let mut signs = Signs::new();
    if at_limit > 0 {
        signs.insert("hours_at_limit", at_limit);
        signs.insert("hourly_limit", limit);
    }
    if many_refused {
        signs.insert("refused_recipients", refused);
        signs.insert("refused_percent", (refused * 100 / tried).min(100));
    }
    if many_networks {
        signs.insert("networks_in_an_hour", networks);
    }
    if signs.is_empty() {
        return Judgement::Nothing;
    }
    signs.insert("recipients_in_a_day", recipients);
    signs.insert("recipients_elsewhere_in_a_day", outside);
    if at_limit >= i64::from(limits.hours_at_limit)
        || (many_refused && mostly_refused)
        || (many_networks && last >= i64::from(limits.networks_recipients))
    {
        Judgement::Block(signs)
    } else {
        Judgement::Case(signs)
    }
}

/// How many mailboxes of a customer have to look stolen before all of it is stopped.
/// Three of five are a break-in at the customer; three of five hundred are three people.
pub fn needed(mailboxes: i64, limits: &AbuseSettings) -> i64 {
    let share = (mailboxes * i64::from(limits.customer_percent) + 99) / 100;
    share.clamp(
        i64::from(limits.customer_mailboxes),
        i64::from(limits.customer_mailboxes_most),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half past three in the afternoon.
    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_798_126_200).unwrap()
    }

    /// `ago` hours before the current one.
    fn hour(ago: i64, recipients: i32, outside: i32) -> Hour {
        Hour {
            start: now() - Duration::minutes(30) - Duration::hours(ago),
            recipients,
            outside,
            refused: 0,
            unknown: 0,
            limited: 0,
        }
    }

    fn judged(hours: &[Hour], networks: i64) -> Judgement {
        judge(hours, networks, now(), &AbuseSettings::default())
    }

    fn blocked(hours: &[Hour], networks: i64) -> bool {
        matches!(judged(hours, networks), Judgement::Block(_))
    }

    fn only_a_case(hours: &[Hour], networks: i64) -> bool {
        matches!(judged(hours, networks), Judgement::Case(_))
    }

    #[test]
    fn the_limit_in_two_hours_of_a_day_blocks() {
        assert!(only_a_case(&[hour(0, 100, 100)], 1));
        assert!(blocked(&[hour(0, 100, 100), hour(9, 100, 100)], 1));
        // The rest was refused by the server, so the figures stay below.
        let limited = |ago, outside| Hour {
            limited: 40,
            ..hour(ago, outside, outside)
        };
        assert!(blocked(&[limited(0, 70), limited(1, 60)], 1));
        // The limit of the day: nothing at all is taken any more.
        assert!(blocked(&[limited(0, 0), hour(5, 100, 100)], 1));
        assert_eq!(
            judged(&[hour(0, 99, 99), hour(1, 99, 99)], 1),
            Judgement::Nothing
        );
    }

    #[test]
    fn a_letter_to_all_colleagues_is_no_sign() {
        let limited = |ago| Hour {
            limited: 400,
            ..hour(ago, 100, 3)
        };
        assert_eq!(
            judged(&[limited(0), limited(1), limited(2)], 1),
            Judgement::Nothing
        );
    }

    #[test]
    fn many_refusals_block_only_as_a_large_share() {
        let refused = |ago, recipients, refused, unknown| Hour {
            refused,
            unknown,
            ..hour(ago, recipients, recipients)
        };
        assert!(blocked(&[refused(0, 60, 20, 0)], 1));
        assert!(blocked(&[refused(1, 30, 8, 14)], 1));
        assert_eq!(judged(&[refused(0, 30, 19, 0)], 1), Judgement::Nothing);
        // An old address list: annoying, but its owner sends it.
        assert!(only_a_case(
            &[refused(0, 90, 10, 0), refused(1, 90, 12, 0)],
            1
        ));
        // Yesterday evening is over.
        assert_eq!(judged(&[refused(8, 60, 30, 0)], 1), Judgement::Nothing);
        // Nobody was reached at all.
        assert!(blocked(&[refused(0, 0, 0, 25)], 1));
    }

    #[test]
    fn many_networks_block_only_who_sends() {
        assert!(blocked(&[hour(0, 40, 40)], 6));
        assert!(blocked(&[hour(1, 40, 40)], 6));
        assert!(only_a_case(&[hour(0, 5, 5)], 6));
        assert!(only_a_case(&[hour(3, 60, 60)], 6));
        assert!(only_a_case(&[], 9));
        // On holiday: the hotel, the phone and home.
        assert_eq!(judged(&[hour(0, 60, 60)], 3), Judgement::Nothing);
    }

    #[test]
    fn a_large_customer_needs_more_stolen_mailboxes() {
        let limits = AbuseSettings::default();
        for (mailboxes, wanted) in [
            (0, 3),
            (5, 3),
            (30, 3),
            (31, 4),
            (100, 10),
            (500, 20),
            (100_000, 20),
        ] {
            assert_eq!(needed(mailboxes, &limits), wanted, "{mailboxes}");
        }
    }

    #[test]
    fn signs_have_figures() {
        let Judgement::Case(signs) = judged(&[hour(0, 120, 110)], 1) else {
            panic!("no case");
        };
        assert_eq!(
            signs,
            Signs::from([
                ("hourly_limit", 100),
                ("hours_at_limit", 1),
                ("recipients_elsewhere_in_a_day", 110),
                ("recipients_in_a_day", 120),
            ])
        );
    }
}
