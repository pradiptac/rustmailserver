//! Dates as IMAP and the heads of messages write them.

use time::{Date, Duration, Month, OffsetDateTime, Time, UtcOffset, macros::datetime};

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn month(text: &str) -> Option<Month> {
    let text = text.get(..3)?.to_ascii_lowercase();
    let number = MONTHS.iter().position(|name| *name == text)? + 1;
    Month::try_from(u8::try_from(number).ok()?).ok()
}

fn clock(text: &str) -> Option<Time> {
    let mut parts = text.split(':').map(str::parse::<u8>);
    let hour = parts.next()?.ok()?;
    let minute = parts.next()?.ok()?;
    let second = parts.next().transpose().ok()?.unwrap_or(0);
    // A leap second.
    Time::from_hms(hour, minute, second.min(59)).ok()
}

/// An unknown name of a zone means UTC, as RFC 5322 says.
fn zone(text: Option<&str>) -> UtcOffset {
    let known = |text: &str| {
        let sign = match text.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let digits = text.get(1..5)?;
        let hours: i8 = digits.get(..2)?.parse().ok()?;
        let minutes: i8 = digits.get(2..)?.parse().ok()?;
        UtcOffset::from_hms(sign * hours, sign * minutes, 0).ok()
    };
    text.and_then(known).unwrap_or(UtcOffset::UTC)
}

/// Before there was mail, or ahead of us: nobody knows then.
fn believable(date: OffsetDateTime) -> Option<OffsetDateTime> {
    let ahead = OffsetDateTime::now_utc() + Duration::days(1);
    (date > datetime!(1970-01-02 0:00 UTC) && date < ahead).then_some(date)
}

fn moment(
    year: i32,
    month: Month,
    day: &str,
    time: &str,
    offset: Option<&str>,
) -> Option<OffsetDateTime> {
    let date = Date::from_calendar_date(year, month, day.parse().ok()?).ok()?;
    believable(date.with_time(clock(time)?).assume_offset(zone(offset)))
}

/// `17-Jul-1996 02:44:25 -0700`, the day also with a space in front.
pub(crate) fn internal(text: &str) -> Option<OffsetDateTime> {
    let mut words = text.split_ascii_whitespace();
    let mut date = words.next()?.split('-');
    let (day, name, year) = (date.next()?, date.next()?, date.next()?);
    let year = year.parse().ok()?;
    moment(year, month(name)?, day, words.next()?, words.next())
}

/// `Tue, 1 Jul 2003 10:52:37 +0200 (CEST)`, with or without the day of the week.
fn written(text: &str) -> Option<OffsetDateTime> {
    let text = text.split('(').next()?;
    let text = text.split_once(',').map_or(text, |(_, rest)| rest);
    let mut words = text.split_ascii_whitespace();
    let (day, name, year) = (words.next()?, words.next()?, words.next()?);
    // From the time before 2000.
    let year: i32 = match year.parse().ok()? {
        short @ 0..50 => short + 2000,
        short @ 50..1000 => short + 1900,
        year => year,
    };
    moment(year, month(name)?, day, words.next()?, words.next())
}

/// When a message arrived: the uppermost `Received` was written by the server that has it.
/// Without one, when it was written.
pub(crate) fn of_head(head: &[u8]) -> Option<OffsetDateTime> {
    let head = String::from_utf8_lossy(head).replace("\r\n", "\n");
    let head = head.split("\n\n").next()?;
    // A line that begins with a space belongs to the one before.
    let head = head.replace("\n ", " ").replace("\n\t", " ");
    let field = |wanted: &str| {
        head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim_end()
                .eq_ignore_ascii_case(wanted)
                .then_some(value)
        })
    };
    field("Received")
        .and_then(|value| written(value.rsplit_once(';')?.1))
        .or_else(|| written(field("Date")?))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn dates_of_imap() {
        let date = datetime!(1996-07-17 02:44:25 -7);
        assert_eq!(internal("17-Jul-1996 02:44:25 -0700"), Some(date));
        assert_eq!(
            internal(" 7-Jul-1996 02:44:25 +0530"),
            Some(datetime!(1996-07-07 02:44:25 +5:30))
        );
        for text in [
            "",
            "NIL",
            "17-Jul-1996",
            "32-Jul-1996 02:44:25 +0000",
            "17-Jul-9996 02:44:25 +0000",
            "01-Jan-1970 00:00:00 +0000",
        ] {
            assert_eq!(internal(text), None, "{text}");
        }
    }

    #[test]
    fn dates_of_heads() {
        let head = b"Return-Path: <a@example.com>\r\nReceived: from x (y; z)\r\n\tby b.example with SMTP id 5\r\n\t; Tue, 1 Jul 2003 10:52:37 +0200 (CEST)\r\nReceived: by c; Mon, 30 Jun 2003 10:00:00 +0000\r\nDate: Sun, 29 Jun 2003 10:00 GMT\r\n\r\nReceived: x; 1 Jan 2001 00:00 +0000";
        assert_eq!(of_head(head), Some(datetime!(2003-07-01 10:52:37 +2)));
        assert_eq!(
            of_head(b"date : 29 Jun 03 10:00 GMT\n\n"),
            Some(datetime!(2003-06-29 10:00 UTC))
        );
        assert_eq!(
            of_head(b"Received: nothing\r\nDate: 29 Jun 99 10:00 EST\r\n"),
            Some(datetime!(1999-06-29 10:00 UTC))
        );
        assert_eq!(
            of_head(b"Subject: x\r\n\r\nDate: 29 Jun 99 10:00 EST\r\n"),
            None
        );
    }

    proptest! {
        #[test]
        fn nothing_breaks_it(text in "\\PC{0,60}", bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = internal(&text);
            let _ = written(&text);
            let _ = of_head(&bytes);
            let _ = internal(&format!("17-Jul-1996 02:44:25 {text}"));
        }
    }
}
