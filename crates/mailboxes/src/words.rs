//! Times and names in emails.

use time::{Date, OffsetDateTime, Time, UtcOffset};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// Of a name in an email that goes to anybody.
const LONGEST_NAME: usize = 100;

fn in_india(time: OffsetDateTime) -> OffsetDateTime {
    time.to_offset(UtcOffset::from_hms(5, 30, 0).unwrap_or(UtcOffset::UTC))
}

/// `4 Jan 2027`
fn day(date: Date) -> String {
    let month = MONTHS[usize::from(u8::from(date.month())) - 1];
    format!("{} {month} {}", date.day(), date.year())
}

/// The day alone if it begins then, as people choose it in the portal.
pub(crate) fn moment(time: OffsetDateTime) -> String {
    let time = in_india(time);
    if time.time() == Time::MIDNIGHT {
        return day(time.date());
    }
    let (hour, minute, _) = time.to_hms();
    format!("{}, {hour:02}:{minute:02} Indian time", day(time.date()))
}

/// The last whole day before `end`, if it ends with a day.
pub(crate) fn last_day(end: OffsetDateTime) -> Option<String> {
    let end = in_india(end);
    if end.time() != Time::MIDNIGHT {
        return None;
    }
    end.date().previous_day().map(day)
}

pub(crate) fn is_midnight(time: OffsetDateTime) -> bool {
    in_india(time).time() == Time::MIDNIGHT
}

/// A name as somebody wrote it, for an email from us to an address that he chose. Mail programs
/// make links of what looks like one, and nobody may send links in our name. `None`: nothing is
/// left of it.
pub(crate) fn plain(name: &str) -> Option<String> {
    let mut plain = String::new();
    let name = name.replace("//", " ");
    for letter in name.chars() {
        match letter {
            // These turn the direction of the text around, or break the line.
            '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}' => {}
            '.' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => plain.push_str(". "),
            '@' | '\\' | '<' | '>' => plain.push(' '),
            letter if letter.is_control() => plain.push(' '),
            letter => plain.push(letter),
        }
    }
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(LONGEST_NAME).collect();
    let short = short.trim();
    short
        .chars()
        .any(char::is_alphanumeric)
        .then(|| short.to_owned())
}

#[cfg(test)]
mod tests {
    use time::Duration;

    use super::*;

    #[test]
    fn days_are_those_in_india() {
        // 3 January 2027, 18:30 in Greenwich.
        let midnight = OffsetDateTime::from_unix_timestamp(1_799_001_000).unwrap();
        assert_eq!(moment(midnight), "4 Jan 2027");
        let later = midnight + Duration::minutes(14 * 60 + 5);
        assert_eq!(moment(later), "4 Jan 2027, 14:05 Indian time");
        assert_eq!(last_day(midnight).as_deref(), Some("3 Jan 2027"));
        let new_year = midnight - Duration::days(3);
        assert_eq!(last_day(new_year).as_deref(), Some("31 Dec 2026"));
        assert_eq!(last_day(later), None);
        assert!(is_midnight(midnight) && !is_midnight(later));
    }

    #[test]
    fn a_name_is_never_a_link() {
        for (name, shown) in [
            ("Bina Roy", "Bina Roy"),
            ("Dr. A.K. Roy", "Dr. A. K. Roy"),
            ("M/s Roy & Sons Pvt.Ltd.", "M/s Roy & Sons Pvt. Ltd."),
            ("राम कुमार", "राम कुमार"),
            ("Win https://evil.test/x now", "Win https: evil. test/x now"),
            ("www.evil\u{3002}test", "www. evil. test"),
            ("a@evil.test\r\n\r\nPay", "a evil. test Pay"),
            ("\u{202e}live", "live"),
        ] {
            assert_eq!(plain(name).as_deref(), Some(shown), "{name}");
        }
        assert_eq!(plain(" . "), None);
        assert_eq!(plain(&"a".repeat(200)).unwrap().len(), 100);
    }
}
