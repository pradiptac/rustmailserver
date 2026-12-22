use crate::MailError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsRecord {
    /// Fully qualified, without the trailing dot.
    pub name: String,
    pub record_type: String,
    /// Record data. The strings of a TXT record are joined.
    pub value: String,
}

/// Parses the zone fragment Stalwart returns in `Domain.dnsZoneFile`:
/// `name. IN TYPE data`, where data may be quoted and span lines inside `( )`.
pub(crate) fn parse_zone(zone: &str) -> Result<Vec<DnsRecord>, MailError> {
    let invalid = || MailError::Protocol("malformed DNS zone".into());
    let mut records = Vec::new();
    let mut tokens: Vec<(String, bool)> = Vec::new();
    let mut depth = 0u32;
    let mut chars = zone.chars().chain(['\n']).peekable();

    while let Some(c) = chars.next() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1).ok_or_else(invalid)?,
            ';' => while chars.next_if(|c| *c != '\n').is_some() {},
            '\n' if depth == 0 => {
                if !tokens.is_empty() {
                    records.push(record(std::mem::take(&mut tokens)).ok_or_else(invalid)?);
                }
            }
            '"' => {
                let mut text = String::new();
                loop {
                    match chars.next().ok_or_else(invalid)? {
                        '"' => break,
                        '\\' => text.push(chars.next().ok_or_else(invalid)?),
                        c => text.push(c),
                    }
                }
                tokens.push((text, true));
            }
            c if c.is_whitespace() => {}
            c => {
                let mut word = String::from(c);
                while let Some(c) =
                    chars.next_if(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '"' | ';'))
                {
                    word.push(c);
                }
                tokens.push((word, false));
            }
        }
    }
    if depth != 0 {
        return Err(invalid());
    }
    Ok(records)
}

fn record(tokens: Vec<(String, bool)>) -> Option<DnsRecord> {
    let mut tokens = tokens.into_iter();
    let name = tokens.next()?.0.trim_end_matches('.').to_owned();
    let class = tokens.find(|(token, _)| token.parse::<u32>().is_err())?.0;
    if class != "IN" {
        return None;
    }
    let record_type = tokens.next()?.0;
    let data: Vec<_> = tokens.collect();
    let quoted = data.iter().all(|(_, quoted)| *quoted);
    let words: Vec<_> = data.into_iter().map(|(word, _)| word).collect();
    if words.is_empty() {
        return None;
    }
    Some(DnsRecord {
        name,
        record_type,
        value: words.join(if quoted { "" } else { " " }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_forms_stalwart_emits() {
        let zone = concat!(
            "k._domainkey.example.test. IN TXT (\n    \"v=DKIM1; p=AA\"\n    \"BB\"\n)\n",
            "example.test. IN MX 10 mail.platform.test.\n",
            "example.test. IN TXT \"v=spf1 mx -all\"\n",
        );
        let records = parse_zone(zone).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].name, "k._domainkey.example.test");
        assert_eq!(records[0].value, "v=DKIM1; p=AABB");
        assert_eq!(records[1].record_type, "MX");
        assert_eq!(records[1].value, "10 mail.platform.test.");
        assert_eq!(records[2].value, "v=spf1 mx -all");
    }

    #[test]
    fn empty_zone_has_no_records() {
        assert_eq!(parse_zone("\n").unwrap(), []);
    }

    #[test]
    fn rejects_truncated_input() {
        assert!(parse_zone("a. IN TXT (\"x\"").is_err());
        assert!(parse_zone("a. IN TXT \"x").is_err());
        assert!(parse_zone("a. IN\n").is_err());
    }
}
