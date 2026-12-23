//! TXT data in presentation format (RFC 1035, 5.1), and text from strangers.

/// Longest string inside a TXT record.
const STRING_BYTES: usize = 255;
const SHOWN: usize = 10;
const SHOWN_CHARS: usize = 512;

/// Joins the strings of a TXT record. Cloudflare returns `"a" "b"`, Google the
/// joined text without quotes, so anything that isn't completely quoted is
/// taken as it is.
pub(crate) fn decode(data: &str) -> String {
    quoted(data).unwrap_or_else(|| data.to_owned())
}

fn quoted(data: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(data.len());
    let mut chars = data.trim().chars();
    let mut inside = false;
    let mut buffer = [0; 4];
    while let Some(c) = chars.next() {
        match (inside, c) {
            (_, '"') => inside = !inside,
            (false, c) if c.is_ascii_whitespace() => {}
            (false, _) => return None,
            (true, '\\') => match chars.next()? {
                first if first.is_ascii_digit() => {
                    let code: String = [first, chars.next()?, chars.next()?].iter().collect();
                    bytes.push(code.parse::<u8>().ok()?);
                }
                c => bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes()),
            },
            (true, c) => bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes()),
        }
    }
    (!inside).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// The opposite of [`decode`]. Expects printable ASCII.
pub(crate) fn encode(value: &str) -> String {
    let strings: Vec<_> = value
        .as_bytes()
        .chunks(STRING_BYTES)
        .map(|chunk| {
            let text = String::from_utf8_lossy(chunk)
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            format!("\"{text}\"")
        })
        .collect();
    strings.join(" ")
}

pub(crate) fn is_printable(text: &str) -> bool {
    text.bytes().all(|b| (b' '..=b'~').contains(&b))
}

/// Shortens and drops control characters, and those that hide text or change
/// its direction.
pub(crate) fn clean(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars().filter(|c| {
        !c.is_control()
            && !matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    });
    let mut shown: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        shown.pop();
        shown.push('…');
    }
    shown
}

/// For values that are stored and shown.
pub(crate) fn clean_all<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut shown = Vec::new();
    for value in values {
        let value = clean(value, SHOWN_CHARS);
        if !shown.contains(&value) {
            shown.push(value);
        }
        if shown.len() == SHOWN {
            break;
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_quoted_strings_and_keeps_plain_text() {
        for (data, expected) in [
            (r#""v=spf1 mx -all""#, "v=spf1 mx -all"),
            (r#""a" "b""#, "ab"),
            (r#""a""b""#, "ab"),
            (r#""a b" " c""#, "a b c"),
            (r#""say \"hi\" \\ \195\188""#, r#"say "hi" \ ü"#),
            (r#""""#, ""),
            ("v=spf1 mx -all", "v=spf1 mx -all"),
            // Not a sequence of quoted strings.
            (r#""a" b"#, r#""a" b"#),
            (r#""a"#, r#""a"#),
            (r#""\999""#, r#""\999""#),
        ] {
            assert_eq!(decode(data), expected, "{data}");
        }
    }

    #[test]
    fn encoding_splits_and_escapes() {
        assert_eq!(encode(r#"a"b\c"#), r#""a\"b\\c""#);
        let long = "x".repeat(300);
        let encoded = encode(&long);
        assert_eq!(
            encoded,
            format!("\"{}\" \"{}\"", "x".repeat(255), "x".repeat(45))
        );
        assert_eq!(decode(&encoded), long);
    }

    #[test]
    fn shown_text_is_bounded_and_harmless() {
        assert_eq!(clean("a\n\u{1b}[31m\u{202e}b", 20), "a[31mb");
        assert_eq!(clean("abcdef", 4), "abc…");
        let many: Vec<String> = (0..50).map(|n| n.to_string().repeat(1000)).collect();
        let shown = clean_all(many.iter().map(String::as_str));
        assert_eq!(shown.len(), 10);
        assert!(shown.iter().all(|value| value.chars().count() <= 512));
    }
}
