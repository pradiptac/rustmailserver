//! What the mail server would refuse of a message, and how it takes it nevertheless.

use time::{OffsetDateTime, format_description::well_known::Rfc2822};

/// One of these is enough for the server to take something for a message.
const KNOWN: [&str; 17] = [
    "from",
    "to",
    "cc",
    "bcc",
    "subject",
    "date",
    "message-id",
    "received",
    "return-path",
    "reply-to",
    "sender",
    "mime-version",
    "content-type",
    "content-transfer-encoding",
    "in-reply-to",
    "references",
    "list-id",
];

/// The name of the header that begins with this line, in small letters.
fn header(line: &[u8]) -> Option<String> {
    let name = line.split(|byte| *byte == b':').next()?;
    let is_name = name.len() < line.len()
        && !name.is_empty()
        && name.iter().all(|byte| byte.is_ascii_graphic());
    is_name.then(|| String::from_utf8_lossy(name).to_ascii_lowercase())
}

/// The message itself, or one with a `Date` in front if the server would not see a message in
/// it. Always the same for the same message, so its size is as well.
pub fn fit_to_import(content: Vec<u8>, at: i64) -> Vec<u8> {
    let mut lines = content.split(|byte| *byte == b'\n');
    let head = lines
        .by_ref()
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .take_while(|line| !line.is_empty())
        .take(1000);
    let mut begins_with_headers = None;
    for line in head {
        let name = header(line);
        // Old mailboxes have this line of their file format in front.
        let from_line = line.starts_with(b"From ") || line.starts_with(b">From ");
        if begins_with_headers.is_none() && !from_line {
            begins_with_headers = Some(name.is_some());
        }
        if name.is_some_and(|name| KNOWN.contains(&&*name)) {
            return content;
        }
    }
    let date = OffsetDateTime::from_unix_timestamp(at)
        .ok()
        .and_then(|time| time.format(&Rfc2822).ok())
        .unwrap_or_else(|| "Thu, 01 Jan 1970 00:00:00 +0000".into());
    let mut fitting = format!("Date: {date}\r\n").into_bytes();
    if begins_with_headers != Some(true) {
        fitting.extend_from_slice(b"\r\n");
    }
    fitting.extend_from_slice(&content);
    fitting
}

/// A keyword that the server takes, as RFC 8621 allows it. Not those that would teach the
/// spam filter: another provider has chosen them.
pub(super) fn keyword(word: &str) -> Option<String> {
    let word = word.to_ascii_lowercase();
    let is_valid = (1..=100).contains(&word.len())
        && word
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !b"()[]{%*\"\\".contains(&byte));
    let teaches = ["$junk", "$notjunk", "junk", "nonjunk", "notjunk"].contains(&&*word);
    // Set by the move of a domain to another server.
    (is_valid && !teaches && !word.starts_with("rmv-")).then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_message_stays_as_it_is() {
        for text in [
            "Subject: x\r\n\r\ny",
            "X-A: b\nsubject: x\n\ny",
            "From a@b Mon\r\nReceived: from x\r\n by y\r\n\r\n",
        ] {
            assert_eq!(fit_to_import(text.into(), 0), text.as_bytes(), "{text}");
        }
    }

    #[test]
    fn something_without_known_headers_gets_a_date() {
        let fitted = |text: &str| String::from_utf8(fit_to_import(text.into(), 1_600_000_000));
        let date = "Date: Sun, 13 Sep 2020 12:26:40 +0000\r\n";
        assert_eq!(
            fitted("X-Odd: a\r\n\r\nb").unwrap(),
            format!("{date}X-Odd: a\r\n\r\nb")
        );
        assert_eq!(
            fitted("no header at all").unwrap(),
            format!("{date}\r\nno header at all")
        );
        assert_eq!(fitted("").unwrap(), format!("{date}\r\n"));
        // Behind the empty line it is no header.
        assert_eq!(
            fitted("\r\nSubject: x").unwrap(),
            format!("{date}\r\n\r\nSubject: x")
        );
    }

    #[test]
    fn keywords_that_the_server_refuses_are_left_out() {
        assert_eq!(keyword("$Forwarded").as_deref(), Some("$forwarded"));
        for word in [
            "",
            "[Gmail]",
            "a b",
            "\\Foo",
            "\u{fc}ber",
            "$NotJunk",
            "Junk",
            "rmv-1-2",
        ] {
            assert_eq!(keyword(word), None, "{word}");
        }
        assert_eq!(keyword(&"x".repeat(101)), None);
    }
}
