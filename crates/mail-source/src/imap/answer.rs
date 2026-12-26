//! Reads one answer of an IMAP server: a line with the literals in it.
//!
//! Why this is our own is in `docs/03-rust-workspace.md`. It knows only the form of answers,
//! not what they mean, and it either understands one completely or says that it does not.

use crate::{
    error::{Limit, SourceError},
    wire::Wire,
};

/// The longest that we ask for is a message with many labels.
const LINE: usize = 64 * 1024;
/// All of an answer except the message itself.
const TEXT: usize = 1024 * 1024;
/// Our questions need three.
const DEPTH: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    Nil,
    /// Without quotes. `BODY[]` is one.
    Atom(Vec<u8>),
    /// In quotes or as a literal.
    Text(Vec<u8>),
    /// A message over the limit. It was read and forgotten.
    TooBig,
    List(Vec<Self>),
}

impl Value {
    /// The letters of everything but a list.
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Atom(bytes) | Self::Text(bytes) => Some(bytes),
            Self::Nil | Self::TooBig | Self::List(_) => None,
        }
    }

    pub fn list(&self) -> Option<&[Self]> {
        match self {
            Self::List(values) => Some(values),
            _ => None,
        }
    }

    pub fn number<T: std::str::FromStr>(&self) -> Option<T> {
        match self {
            Self::Atom(bytes) => std::str::from_utf8(bytes).ok()?.parse().ok(),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    Line(Vec<u8>),
    /// `None`: too big.
    Literal(Option<Vec<u8>>),
}

/// Lines and literals in turn, beginning and ending with a line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer(pub Vec<Piece>);

/// The size of the literal that a line announces at its end.
fn announced(line: &[u8]) -> Result<Option<usize>, SourceError> {
    let Some(inner) = line.strip_suffix(b"}") else {
        return Ok(None);
    };
    let Some(start) = inner.iter().rposition(|byte| *byte == b'{') else {
        return Ok(None);
    };
    let digits = &inner[start + 1..];
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Ok(None);
    }
    let size = std::str::from_utf8(digits)
        .ok()
        .and_then(|d| d.parse().ok());
    size.map(Some).ok_or(SourceError::TooMuch(Limit::Bytes))
}

fn is_body(line: &[u8]) -> bool {
    let word = line.rsplit(|byte| *byte == b' ' || *byte == b'(').nth(1);
    word.is_some_and(|word| {
        word.get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"BODY["))
    })
}

/// Text for people. A brace at its end means nothing.
fn is_status(line: &[u8]) -> bool {
    let mut words = line.split(|byte| *byte == b' ');
    let (first, second) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    first == b"+"
        || ["OK", "NO", "BAD", "BYE", "PREAUTH"]
            .iter()
            .any(|word| second.eq_ignore_ascii_case(word.as_bytes()))
}

impl Answer {
    /// Reads the next one. A message in it may have `body` bytes; a bigger one is left out.
    pub async fn read(wire: &mut Wire, body: usize) -> Result<Self, SourceError> {
        let mut line = wire.line(LINE).await?;
        if is_status(&line) {
            return Ok(Self(vec![Piece::Line(line)]));
        }
        let (mut pieces, mut text) = (Vec::new(), line.len());
        while let Some(size) = announced(&line)? {
            let content = if is_body(&line) {
                if size > body {
                    wire.skip(size).await?;
                    None
                } else {
                    Some(wire.exact(size).await?)
                }
            } else {
                text = text.saturating_add(size);
                if text > TEXT {
                    return Err(SourceError::TooMuch(Limit::Line));
                }
                Some(wire.exact(size).await?)
            };
            pieces.push(Piece::Line(line));
            pieces.push(Piece::Literal(content));
            line = wire.line(LINE).await?;
            text = text.saturating_add(line.len());
            if text > TEXT {
                return Err(SourceError::TooMuch(Limit::Line));
            }
        }
        pieces.push(Piece::Line(line));
        Ok(Self(pieces))
    }

    /// The first line, which says what it is about.
    pub fn head(&self) -> &[u8] {
        match self.0.first() {
            Some(Piece::Line(line)) => line,
            _ => &[],
        }
    }

    /// What stands behind the first `words` words.
    pub fn values(self, words: usize) -> Result<Vec<Value>, SourceError> {
        let mut open: Vec<Vec<Value>> = vec![Vec::new()];
        let mut skip = words;
        let mut pieces = self.0.into_iter().peekable();
        while let Some(piece) = pieces.next() {
            match piece {
                Piece::Line(line) => {
                    let mut rest = line.as_slice();
                    while skip > 0 {
                        let end = rest.iter().position(|byte| *byte == b' ');
                        let end = end.ok_or(SourceError::Protocol)?;
                        rest = &rest[end + 1..];
                        skip -= 1;
                    }
                    if matches!(pieces.peek(), Some(Piece::Literal(_))) {
                        let start = rest.iter().rposition(|byte| *byte == b'{');
                        rest = &rest[..start.ok_or(SourceError::Protocol)?];
                        // The mark of a binary literal.
                        rest = rest.strip_suffix(b"~").unwrap_or(rest);
                    }
                    words_of(rest, &mut open)?;
                }
                Piece::Literal(content) => {
                    let value = content.map_or(Value::TooBig, Value::Text);
                    open.last_mut().ok_or(SourceError::Protocol)?.push(value);
                }
            }
        }
        match (open.pop(), open.is_empty()) {
            (Some(values), true) => Ok(values),
            _ => Err(SourceError::Protocol),
        }
    }
}

/// Reads the values of a line. `open` are the lists that have not ended yet, the innermost
/// one last.
fn words_of(mut rest: &[u8], open: &mut Vec<Vec<Value>>) -> Result<(), SourceError> {
    let wrong = SourceError::Protocol;
    while let Some((&first, behind)) = rest.split_first() {
        let value = match first {
            b' ' => {
                rest = behind;
                continue;
            }
            b'(' => {
                if open.len() > DEPTH {
                    return Err(wrong);
                }
                open.push(Vec::new());
                rest = behind;
                continue;
            }
            b')' => {
                rest = behind;
                // The outermost one is no list.
                if open.len() < 2 {
                    return Err(wrong);
                }
                Value::List(open.pop().unwrap_or_default())
            }
            b'"' => {
                let (text, behind) = quoted(behind).ok_or(wrong.clone())?;
                rest = behind;
                Value::Text(text)
            }
            _ => {
                let (atom, behind) = atom(rest);
                rest = behind;
                if atom.eq_ignore_ascii_case(b"NIL") {
                    Value::Nil
                } else {
                    Value::Atom(atom.to_vec())
                }
            }
        };
        open.last_mut().ok_or(wrong.clone())?.push(value);
    }
    Ok(())
}

/// Up to the closing quote, and what is behind it.
fn quoted(text: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut plain = Vec::new();
    let mut at = 0;
    loop {
        match *text.get(at)? {
            b'"' => return Some((plain, &text[at + 1..])),
            b'\\' => {
                plain.push(*text.get(at + 1)?);
                at += 2;
            }
            byte => {
                plain.push(byte);
                at += 1;
            }
        }
    }
}

fn atom(text: &[u8]) -> (&[u8], &[u8]) {
    // `BODY[HEADER.FIELDS (DATE)]` has spaces and brackets inside.
    let section = text
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case(b"BODY["));
    let from = if section {
        text.iter().position(|byte| *byte == b']').unwrap_or(0)
    } else {
        0
    };
    let end = text[from..].iter().position(|byte| b" ()".contains(byte));
    text.split_at(end.map_or(text.len(), |end| from + end))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use proptest::prelude::*;
    use tokio::io::{AsyncWriteExt, duplex};

    use super::*;

    async fn read(text: &[u8], body: usize) -> Result<Answer, SourceError> {
        let (ours, mut theirs) = duplex(1 << 21);
        theirs.write_all(text).await.unwrap();
        drop(theirs);
        let mut wire = Wire::new(Box::new(ours));
        wire.allow(4 << 20, Duration::from_secs(5));
        Answer::read(&mut wire, body).await
    }

    fn a(text: &str) -> Value {
        Value::Atom(text.into())
    }
    fn t(text: &str) -> Value {
        Value::Text(text.into())
    }

    async fn values(text: &str, words: usize) -> Result<Vec<Value>, SourceError> {
        read(text.as_bytes(), 1000).await?.values(words)
    }

    #[tokio::test]
    async fn answers_of_known_servers() {
        // Google: labels are atoms, in quotes, or literals.
        let google = "* 1 FETCH (X-GM-LABELS (\"\\\\Inbox\" \\Sent Important \"Muy \\\"Importante\\\"\" {5}\r\na\"b\\c [x] &BB4-) UID 7 RFC822.SIZE 5000000000 INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" FLAGS (\\Seen $Phishing))\r\n";
        let labels = ["\\Inbox"].map(t).into_iter().chain([
            a("\\Sent"),
            a("Important"),
            t("Muy \"Importante\""),
            t("a\"b\\c"),
            a("[x]"),
            a("&BB4-"),
        ]);
        let found = values(google, 3).await.unwrap();
        assert_eq!(
            found,
            [Value::List(vec![
                a("X-GM-LABELS"),
                Value::List(labels.collect()),
                a("UID"),
                a("7"),
                a("RFC822.SIZE"),
                a("5000000000"),
                a("INTERNALDATE"),
                t("17-Jul-1996 02:44:25 -0700"),
                a("FLAGS"),
                Value::List(vec![a("\\Seen"), a("$Phishing")]),
            ])]
        );
        // Dovecot, Courier, and one with extended data.
        for (text, name) in [
            (
                "* LIST (\\HasNoChildren \\UnMarked \\Sent) \"/\" \"Sent Items\"\r\n",
                t("Sent Items"),
            ),
            (
                "* LIST (\\HasNoChildren) \".\" INBOX.Sent\r\n",
                a("INBOX.Sent"),
            ),
            (
                "* LIST (\\HasNoChildren) \"/\" {5}\r\na\"b\\c\r\n",
                t("a\"b\\c"),
            ),
            (
                "* LIST () \"/\" INBOX (\"CHILDINFO\" (\"SUBSCRIBED\"))\r\n",
                a("INBOX"),
            ),
        ] {
            assert_eq!(values(text, 2).await.unwrap()[2], name, "{text}");
        }
        assert_eq!(
            values("* LIST (\\Noselect) NIL \"\"\r\n", 2).await.unwrap()[1],
            Value::Nil
        );
    }

    #[tokio::test]
    async fn messages_come_as_literal_in_quotes_or_not_at_all() {
        for (text, wanted) in [
            ("* 1 FETCH (UID 5 BODY[] {5}\r\na)\r\nb)\r\n", t("a)\r\nb")),
            ("* 1 FETCH (UID 5 BODY[] {0}\r\n)\r\n", t("")),
            ("* 1 FETCH (UID 5 BODY[] \"a\\\"b\")\r\n", t("a\"b")),
            ("* 1 FETCH (UID 5 BODY[] NIL)\r\n", Value::Nil),
            ("* 1 FETCH (UID 5 BODY[]<0> NIL)\r\n", Value::Nil),
        ] {
            let values = values(text, 3).await.unwrap();
            assert_eq!(values[0].list().unwrap()[3], wanted, "{text}");
        }
        let big = format!(
            "* 1 FETCH (UID 5 BODY[] {{2000}}\r\n{})\r\n",
            "x".repeat(2000)
        );
        let values = values(&big, 3).await.unwrap();
        assert_eq!(values[0].list().unwrap()[3], Value::TooBig);
    }

    #[tokio::test]
    async fn text_for_people_announces_nothing() {
        let answer = read(b"* OK see {5}\r\nnext\r\n", 10).await.unwrap();
        assert_eq!(answer.head(), b"* OK see {5}");
    }

    #[tokio::test]
    async fn half_an_answer_is_an_error() {
        for text in [
            "* 1 FETCH (UID 5\r\n",
            "* 1 FETCH (UID 5))\r\n",
            "* 1 FETCH (UID \"5)\r\n",
            "* 1 FETCH\r\n",
            &format!("* 1 FETCH {}\r\n", "(".repeat(5000)),
        ] {
            assert_eq!(values(text, 3).await, Err(SourceError::Protocol), "{text}");
        }
        for text in [
            "* 1 FETCH (UID 5 BODY[] {50}\r\nabc",
            "* 1 FETCH (UID 5",
            "",
        ] {
            assert_eq!(values(text, 3).await, Err(SourceError::Lost), "{text}");
        }
    }

    #[tokio::test]
    async fn too_much_is_refused() {
        for text in [
            "* 1 FETCH (X {99999999999999999999999}\r\n",
            "* 1 FETCH (BODY[] {900000000}\r\n",
        ] {
            let error = values(text, 3).await.unwrap_err();
            assert_eq!(error, SourceError::TooMuch(Limit::Bytes), "{text}");
        }
        let error = values("* LIST () \"/\" {9000000}\r\n", 2)
            .await
            .unwrap_err();
        assert_eq!(error, SourceError::TooMuch(Limit::Line));
        let many = "x {60000}\r\n".to_owned() + &"y".repeat(60_000);
        let error = read(many.repeat(30).as_bytes(), 0).await.unwrap_err();
        assert_eq!(error, SourceError::TooMuch(Limit::Line));
    }

    /// Writes a value as a server would, in one of the ways that are allowed.
    fn written(value: &Value, literal: bool, out: &mut Vec<u8>) {
        match value {
            Value::Nil | Value::TooBig => out.extend(b"NIL"),
            Value::Atom(bytes) => out.extend(bytes),
            Value::Text(bytes) if literal || bytes.iter().any(|b| b"\r\n".contains(b)) => {
                out.extend(format!("{{{}}}\r\n", bytes.len()).bytes());
                out.extend(bytes);
            }
            Value::Text(bytes) => {
                out.push(b'"');
                for byte in bytes {
                    if b"\"\\".contains(byte) {
                        out.push(b'\\');
                    }
                    out.push(*byte);
                }
                out.push(b'"');
            }
            Value::List(values) => {
                out.push(b'(');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        out.push(b' ');
                    }
                    written(value, literal, out);
                }
                out.push(b')');
            }
        }
    }

    fn any_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Nil),
            "[A-Za-z0-9$&,+.\\\\\\[\\]-]{4,12}".prop_map(|text| Value::Atom(text.into())),
            proptest::collection::vec(any::<u8>(), 0..40).prop_map(Value::Text),
        ];
        leaf.prop_recursive(4, 40, 6, |inner| {
            proptest::collection::vec(inner, 0..6).prop_map(Value::List)
        })
    }

    fn block_on<T>(work: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        runtime.unwrap().block_on(work)
    }

    proptest! {
        #[test]
        fn what_was_written_is_read(value in any_value(), literal in any::<bool>()) {
            // A section of a message is written differently.
            prop_assume!(!format!("{value:?}").contains("BODY["));
            let mut text = b"* 1 FETCH ".to_vec();
            written(&value, literal, &mut text);
            text.extend(b"\r\n");
            let found = block_on(read(&text, 1000)).unwrap().values(3);
            prop_assert_eq!(found, Ok(vec![value]));
        }

        #[test]
        fn nothing_breaks_it(bytes in proptest::collection::vec(any::<u8>(), 0..300), body in 0_usize..100) {
            if let Ok(answer) = block_on(read(&bytes, body)) {
                let _ = answer.values(3);
            }
        }

        #[test]
        fn nor_what_looks_right(text in "(\\* (1 FETCH|LIST) )?([()\"\\\\{}0-9 ]|BODY\\[|\\]|NIL|\r\n){0,60}\r\n") {
            if let Ok(answer) = block_on(read(text.as_bytes(), 10)) {
                let _ = answer.values(3);
            }
        }
    }
}
