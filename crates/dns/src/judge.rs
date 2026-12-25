//! Compares published records with the expected one by meaning, not by text.
//! The values come from strangers and can be anything.

use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, Ipv6Addr},
    str::FromStr,
};

use crate::{ExpectedRecord, RecordPurpose, text};

/// Longest SPF records that are merged, and longest result. Real ones are far
/// shorter.
const MERGE_INPUT: usize = 16 * 1024;
const MERGE_OUTPUT: usize = 2048;
/// With more, mail servers ignore the record (RFC 7208, 4.6.4).
const SPF_LOOKUPS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Nothing,
    Wrong,
    Right,
}

pub(crate) struct Judgement {
    pub verdict: Verdict,
    /// Ready to be shown.
    pub found: Vec<String>,
    pub suggestion: Option<String>,
}

/// `answers` are all values of the record type at the name.
pub(crate) fn judge(expected: &ExpectedRecord, answers: &[String]) -> Judgement {
    let relevant: Vec<&str> = answers
        .iter()
        .map(String::as_str)
        .filter(|value| is_relevant(expected, value))
        .collect();
    let right: Vec<&str> = relevant
        .iter()
        .copied()
        .filter(|value| is_right(expected, value))
        .collect();
    let verdict = if relevant.is_empty() {
        Verdict::Nothing
    } else {
        let good = match expected.purpose {
            RecordPurpose::Ownership => !right.is_empty(),
            RecordPurpose::Mx => right.len() == relevant.len(),
            // With two of these, mail servers ignore both or pick one.
            RecordPurpose::Spf | RecordPurpose::Dkim | RecordPurpose::Dmarc => {
                right.len() == 1 && relevant.len() == 1
            }
        };
        if good { Verdict::Right } else { Verdict::Wrong }
    };
    let suggestion = (expected.purpose == RecordPurpose::Spf && verdict == Verdict::Wrong)
        .then(|| merge_spf(&expected.value, &relevant))
        .flatten();
    let shown = if expected.purpose == RecordPurpose::Ownership && verdict == Verdict::Right {
        right
    } else {
        relevant
    };
    Judgement {
        verdict,
        found: text::clean_all(shown),
        suggestion,
    }
}

/// One SRV record at the name, for this port and server. Priority and weight only choose
/// between several.
pub(crate) fn judge_service(expected: &str, answers: &[String]) -> Judgement {
    let place = |value: &str| {
        let mut words = value.split_ascii_whitespace().skip(2);
        let port: u16 = words.next()?.parse().ok()?;
        let host = words.next()?.trim_end_matches('.').to_ascii_lowercase();
        words.next().is_none().then_some((port, host))
    };
    let right = |value: &String| place(value).is_some() && place(value) == place(expected);
    Judgement {
        verdict: match answers {
            [] => Verdict::Nothing,
            all if all.iter().all(right) => Verdict::Right,
            _ => Verdict::Wrong,
        },
        found: text::clean_all(answers.iter().map(String::as_str)),
        suggestion: None,
    }
}

/// Whether a value is an attempt at the expected record. Everything else at the
/// name belongs to other services.
pub(crate) fn is_relevant(expected: &ExpectedRecord, value: &str) -> bool {
    match expected.purpose {
        RecordPurpose::Mx | RecordPurpose::Dkim => true,
        RecordPurpose::Spf => spf_terms(value).is_some(),
        // Loose, so that a misspelt record is shown instead of "missing".
        RecordPurpose::Dmarc => without_whitespace(value)
            .to_ascii_lowercase()
            .starts_with("v=dmarc"),
        RecordPurpose::Ownership => {
            // Such a name is only used for the token.
            expected.name.starts_with('_')
                || value == expected.value
                || match expected.value.split_once('=') {
                    Some((key, _)) => value
                        .strip_prefix(key)
                        .is_some_and(|rest| rest.starts_with('=')),
                    None => false,
                }
        }
    }
}

/// Whether a value is right, taken alone.
pub(crate) fn is_right(expected: &ExpectedRecord, value: &str) -> bool {
    match expected.purpose {
        RecordPurpose::Ownership => value == expected.value,
        RecordPurpose::Mx => match (mx_host(&expected.value), mx_host(value)) {
            (Some(ours), Some(theirs)) => ours.eq_ignore_ascii_case(theirs),
            _ => false,
        },
        RecordPurpose::Spf => spf_allows(&expected.value, value),
        RecordPurpose::Dkim => match (dkim_key(&expected.value), dkim_key(value)) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => false,
        },
        RecordPurpose::Dmarc => dmarc_policy(value).is_some(),
    }
}

/// The host of `10 mail.example.net.`, without the last dot.
fn mx_host(value: &str) -> Option<&str> {
    let mut words = value.split_ascii_whitespace();
    let (priority, host) = (words.next()?, words.next()?);
    priority.parse::<u16>().ok()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (words.next().is_none() && !host.is_empty()).then_some(host)
}

fn without_whitespace(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}

struct Tags {
    first: (String, String),
    all: BTreeMap<String, String>,
}

/// `a=b; c=d` of DKIM and DMARC. A repeated tag makes the record invalid.
fn tags(value: &str) -> Option<Tags> {
    let mut first = None;
    let mut all = BTreeMap::new();
    for tag in without_whitespace(value).split(';') {
        if tag.is_empty() {
            continue;
        }
        let (name, value) = tag.split_once('=')?;
        let (name, value) = (name.to_owned(), value.to_owned());
        first.get_or_insert_with(|| (name.clone(), value.clone()));
        if all.insert(name, value).is_some() {
            return None;
        }
    }
    Some(Tags { first: first?, all })
}

/// Key type and key. None if invalid or revoked, which is an empty key.
fn dkim_key(value: &str) -> Option<(String, String)> {
    let mut tags = tags(value)?.all;
    if tags.get("v").is_some_and(|version| version != "DKIM1") {
        return None;
    }
    let key = tags.remove("p").filter(|key| !key.is_empty())?;
    let kind = tags.remove("k").unwrap_or_else(|| "rsa".to_owned());
    Some((kind.to_ascii_lowercase(), key))
}

/// Higher is stricter. None if the record is invalid.
pub(crate) fn dmarc_policy(value: &str) -> Option<u8> {
    let tags = tags(value)?;
    if tags.first != ("v".to_owned(), "DMARC1".to_owned()) {
        return None;
    }
    match tags.all.get("p")?.to_ascii_lowercase().as_str() {
        "none" => Some(0),
        "quarantine" => Some(1),
        "reject" => Some(2),
        _ => None,
    }
}

struct Mechanism {
    qualifier: char,
    /// In lower case, such as `include:example.net`.
    body: String,
    text: String,
}

impl Mechanism {
    /// None if mail servers would not understand it (RFC 7208, 5).
    fn parse(term: &str) -> Option<Self> {
        let (qualifier, body) = match term.chars().next()? {
            c @ ('+' | '-' | '~' | '?') => (c, &term[1..]),
            _ => ('+', term),
        };
        let body = body.to_ascii_lowercase();
        let end = body.find([':', '/']).unwrap_or(body.len());
        let (name, rest) = body.split_at(end);
        let value = rest.strip_prefix(':');
        let valid = match name {
            "all" => rest.is_empty(),
            "include" | "exists" => value.is_some_and(|value| !value.is_empty()),
            "ptr" => rest.is_empty() || value.is_some_and(|value| !value.is_empty()),
            "a" | "mx" => is_host_range(rest),
            "ip4" => value.is_some_and(|value| is_network::<Ipv4Addr>(value, 32)),
            "ip6" => value.is_some_and(|value| is_network::<Ipv6Addr>(value, 128)),
            _ => false,
        };
        valid.then(|| Self {
            qualifier,
            text: term.to_owned(),
            body,
        })
    }

    fn needs_lookup(&self) -> bool {
        let name = self.body.split([':', '/']).next();
        name.is_some_and(|name| ["include", "exists", "ptr", "a", "mx"].contains(&name))
    }
}

fn is_prefix_length(text: &str, max: u8) -> bool {
    text.bytes().all(|b| b.is_ascii_digit()) && text.parse::<u8>().is_ok_and(|n| n <= max)
}

fn is_network<A: FromStr>(value: &str, max: u8) -> bool {
    let (address, length) = match value.split_once('/') {
        Some((address, length)) => (address, Some(length)),
        None => (value, None),
    };
    address.parse::<A>().is_ok() && length.is_none_or(|length| is_prefix_length(length, max))
}

/// What may follow `a` and `mx`: `:example.net/24//64`, each part optional.
fn is_host_range(rest: &str) -> bool {
    let (rest, v6) = match rest.split_once("//") {
        Some((rest, length)) => (rest, Some(length)),
        None => (rest, None),
    };
    let (host, v4) = match rest.split_once('/') {
        Some((host, length)) => (host, Some(length)),
        None => (rest, None),
    };
    (host.is_empty() || host.strip_prefix(':').is_some_and(|host| !host.is_empty()))
        && v4.is_none_or(|length| is_prefix_length(length, 32))
        && v6.is_none_or(|length| is_prefix_length(length, 128))
}

/// What follows `v=spf1`. None if it is no SPF record.
fn spf_terms(value: &str) -> Option<&str> {
    let (version, terms) = value.split_once(' ').unwrap_or((value, ""));
    version.eq_ignore_ascii_case("v=spf1").then_some(terms)
}

/// A valid SPF record.
struct Spf {
    /// Up to `all`. Nothing after it is ever evaluated.
    mechanisms: Vec<Mechanism>,
    /// The qualifier of `all`.
    all: Option<char>,
    /// Such as `redirect=example.net`: name in lower case and the whole term.
    modifiers: BTreeMap<String, String>,
}

impl Spf {
    /// None if it has an error anywhere: mail servers then ignore all of it.
    fn parse(value: &str) -> Option<Self> {
        let terms = spf_terms(value)?;
        let mut spf = Self {
            mechanisms: Vec::new(),
            all: None,
            modifiers: BTreeMap::new(),
        };
        for term in terms.split(' ').filter(|term| !term.is_empty()) {
            // The first of these characters tells modifiers from mechanisms.
            let end = term.find([':', '/', '=']);
            if let Some(end) = end.filter(|at| term[*at..].starts_with('=')) {
                let name = term[..end].to_ascii_lowercase();
                let valid = name.starts_with(|c: char| c.is_ascii_alphabetic())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
                let known = ["redirect", "exp"].contains(&name.as_str());
                let empty = end + 1 == term.len();
                let repeated = spf.modifiers.insert(name, term.to_owned()).is_some();
                if !valid || known && (empty || repeated) {
                    return None;
                }
                continue;
            }
            let mechanism = Mechanism::parse(term)?;
            if spf.all.is_some() {
                continue;
            }
            if mechanism.body == "all" {
                spf.all = Some(mechanism.qualifier);
            } else {
                spf.mechanisms.push(mechanism);
            }
        }
        Some(spf)
    }

    /// Lookups of this record alone. Included records need more, which we don't
    /// follow.
    fn lookups(&self) -> usize {
        let redirect = self.all.is_none() && self.modifiers.contains_key("redirect");
        let mechanisms = self.mechanisms.iter().filter(|m| m.needs_lookup());
        mechanisms.count() + usize::from(redirect)
    }

    fn allowed(&self) -> impl Iterator<Item = &Mechanism> {
        self.mechanisms.iter().filter(|m| m.qualifier == '+')
    }

    /// The first match decides, so anything that does not allow must not come
    /// before. A `redirect` is not followed: it only counts when nothing before
    /// it matches.
    fn allows(&self, body: &str) -> bool {
        let mut first = self.mechanisms.iter().take_while(|m| m.qualifier == '+');
        first.any(|m| m.body == body)
    }
}

fn spf_allows(expected: &str, value: &str) -> bool {
    let (Some(expected), Some(theirs)) = (Spf::parse(expected), Spf::parse(value)) else {
        return false;
    };
    // `+all` allows the whole world.
    theirs.all != Some('+')
        && theirs.lookups() <= SPF_LOOKUPS
        && expected.allowed().all(|ours| theirs.allows(&ours.body))
}

/// One record that allows what all of theirs allow, and ours. None if theirs
/// cannot be taken over.
fn merge_spf(expected: &str, theirs: &[&str]) -> Option<String> {
    let usable = theirs.iter().map(|value| value.len()).sum::<usize>() <= MERGE_INPUT
        && theirs.iter().all(|value| text::is_printable(value));
    if !usable {
        return None;
    }
    let expected = Spf::parse(expected)?;
    let mut merged = Spf {
        mechanisms: Vec::new(),
        all: None,
        modifiers: BTreeMap::new(),
    };
    for value in theirs {
        let spf = Spf::parse(value)?;
        let mut mechanisms = spf.mechanisms;
        for (name, term) in spf.modifiers {
            if name == "redirect" {
                // Without effect next to `all`.
                if spf.all.is_some() {
                    continue;
                }
                if theirs.len() > 1 {
                    // Only works at the end of a record of its own.
                    let (_, target) = term.split_once('=')?;
                    mechanisms.push(Mechanism::parse(&format!("include:{target}"))?);
                    continue;
                }
            }
            merged.modifiers.entry(name).or_insert(term);
        }
        for mechanism in mechanisms {
            if merged.mechanisms.iter().all(|m| m.body != mechanism.body) {
                merged.mechanisms.push(mechanism);
            }
        }
        // The more lenient end, so that nobody's mail is refused by the merge.
        let all = spf.all.map(|q| if q == '+' { '~' } else { q });
        let leniency = |q: &char| ['-', '~', '?'].iter().position(|known| known == q);
        merged.all = merged.all.into_iter().chain(all).max_by_key(leniency);
    }
    // What one record refuses must not hide what another allows.
    if theirs.len() > 1 {
        merged.mechanisms.sort_by_key(|m| m.qualifier != '+');
    }
    for (at, ours) in expected.allowed().enumerate() {
        if merged.allows(&ours.body) {
            continue;
        }
        merged.mechanisms.retain(|m| m.body != ours.body);
        let refuses = merged.mechanisms.iter().any(|m| m.qualifier != '+');
        let end = merged.mechanisms.len();
        let ours = Mechanism::parse(&ours.text)?;
        let at = if refuses { at.min(end) } else { end };
        merged.mechanisms.insert(at, ours);
    }
    if merged.lookups() > SPF_LOOKUPS {
        return None;
    }

    let mut text = String::from("v=spf1");
    let mechanisms = merged.mechanisms.into_iter().map(|m| m.text);
    let all = merged.all.map(|qualifier| format!("{qualifier}all"));
    for term in mechanisms.chain(all).chain(merged.modifiers.into_values()) {
        text.push(' ');
        text.push_str(&term);
    }
    (text.len() <= MERGE_OUTPUT).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::{Nothing, Right, Wrong};

    fn check(purpose: RecordPurpose, value: &str, answers: &[&str]) -> Judgement {
        let answers: Vec<_> = answers.iter().map(|a| (*a).to_owned()).collect();
        let expected = ExpectedRecord {
            purpose,
            name: "example.test".into(),
            value: value.into(),
        };
        judge(&expected, &answers)
    }

    fn verdicts(purpose: RecordPurpose, value: &str, cases: &[(&[&str], Verdict)]) {
        for (answers, verdict) in cases {
            assert_eq!(
                check(purpose, value, answers).verdict,
                *verdict,
                "{answers:?}"
            );
        }
    }

    #[test]
    fn a_service_has_one_place() {
        let ours = "0 1 993 mail.example.net";
        let of = |answers: &[&str]| {
            let answers: Vec<String> = answers.iter().map(|&a| a.into()).collect();
            judge_service(ours, &answers).verdict
        };
        assert_eq!(of(&[]), Verdict::Nothing);
        assert_eq!(of(&["10 5 993 Mail.Example.net."]), Verdict::Right);
        for wrong in [
            "0 1 143 mail.example.net",
            "0 0 0 .",
            "0 1 993 other.net",
            "mail.example.net",
            "0 1 993",
        ] {
            assert_eq!(of(&[wrong]), Verdict::Wrong, "{wrong}");
        }
        assert_eq!(of(&[ours, "0 1 993 other.net"]), Verdict::Wrong);
    }

    #[test]
    fn ownership_needs_the_exact_token() {
        verdicts(
            RecordPurpose::Ownership,
            "rm-verify=Abc123",
            &[
                (&[], Nothing),
                (&["v=spf1 -all", "rm-verify=Abc123"], Right),
                (&["rm-verify=old", "rm-verify=Abc123"], Right),
                (&["rm-verify=abc123"], Wrong),
                (&["rm-verify=Abc1234"], Wrong),
                (&["x rm-verify=Abc123"], Nothing),
                // Other services have their tokens at the apex.
                (&["google-site-verification=x"], Nothing),
            ],
        );
        let judged = check(RecordPurpose::Ownership, "t=1", &["a=1", "t=2", "t=1"]);
        assert_eq!(judged.found, ["t=1"]);
    }

    #[test]
    fn at_an_underscore_name_every_value_is_an_attempt() {
        let expected = ExpectedRecord {
            purpose: RecordPurpose::Ownership,
            name: "_verify.example.test".into(),
            value: "rm-verify=Abc123".into(),
        };
        let judged = judge(&expected, &["Abc123".to_owned()]);
        assert_eq!(judged.verdict, Wrong);
        assert_eq!(judged.found, ["Abc123"]);
    }

    #[test]
    fn mx_compares_hosts_only() {
        verdicts(
            RecordPurpose::Mx,
            "10 mail.example.net",
            &[
                (&[], Nothing),
                (&["10 mail.example.net."], Right),
                (&["50 MAIL.Example.NET"], Right),
                (&["10 mail.example.net.", "20 mail.example.net."], Right),
                (&["10 mail.example.net.", "20 mx.other.test."], Wrong),
                (&["10 mx.other.test."], Wrong),
                (&["10 mail.example.net.other.test."], Wrong),
                (&["0 ."], Wrong),
                (&["nonsense"], Wrong),
            ],
        );
    }

    #[test]
    fn spf_contains_ours() {
        verdicts(
            RecordPurpose::Spf,
            "v=spf1 mx -all",
            &[
                (&[], Nothing),
                (&["google-site-verification=x", "v=spf10 mx"], Nothing),
                (&["v=spf1 mx -all"], Right),
                (&["V=SPF1  +MX include:other.test ~all", "token"], Right),
                (&["v=spf1 mx"], Right),
                (&["v=spf1 mx ?all"], Right),
                (&["v=spf1 mx redirect=_spf.other.test"], Right),
                (&["v=spf1 include:other.test -all"], Wrong),
                (&["v=spf1 mx:other.test -all"], Wrong),
                (&["v=spf1 redirect=_spf.other.test"], Wrong),
                // Nothing after `all` counts.
                (&["v=spf1 -all mx"], Wrong),
                (&["v=spf1 ~mx -all"], Wrong),
                (&["v=spf1 -mx mx -all"], Wrong),
                (&["v=spf1 mx +all"], Wrong),
                (&["v=spf1 mx all"], Wrong),
                // Errors anywhere make mail servers ignore the whole record.
                (&["v=spf1 foo mx -all"], Wrong),
                (&["v=spf1 mx -all foo"], Wrong),
                (&["v=spf1 mx include -all"], Wrong),
                (&["v=spf1 mx ip4:192.0.2.300 -all"], Wrong),
                (&["v=spf1 mx ip6:2001:db8::/129 -all"], Wrong),
                (
                    &["v=spf1 ip4:192.0.2.0/24 ip6:2001:db8::/32 a/24 a:x.test/24//64 mx x=y -all"],
                    Right,
                ),
                // These could refuse us before ours is reached.
                (&["v=spf1 -ip4:0.0.0.0/0 mx -all"], Wrong),
                (&["v=spf1 ?include:other.test mx -all"], Wrong),
                (&["v=spf1 mx -include:other.test -all"], Right),
                (&["v=spf1 mx -all", "v=spf1 include:other.test -all"], Wrong),
            ],
        );
        verdicts(
            RecordPurpose::Spf,
            "v=spf1 mx include:spf.example.net -all",
            &[
                (&["v=spf1 mx -all"], Wrong),
                (&["v=spf1 include:SPF.example.net a mx -all"], Right),
            ],
        );
    }

    #[test]
    fn spf_suggestion_keeps_theirs() {
        for (answers, merged) in [
            (
                &["v=spf1 include:other.test ip4:192.0.2.1 ~all"][..],
                "v=spf1 include:other.test ip4:192.0.2.1 mx ~all",
            ),
            (&["v=spf1 a"], "v=spf1 a mx"),
            (
                &["v=spf1 a redirect=_spf.other.test"],
                "v=spf1 a mx redirect=_spf.other.test",
            ),
            (
                &["v=spf1 a exp=why.other.test -all"],
                "v=spf1 a mx -all exp=why.other.test",
            ),
            (&["v=spf1 -all mx"], "v=spf1 mx -all"),
            (&["v=spf1 ~mx a -all"], "v=spf1 a mx -all"),
            (
                &["v=spf1 -ip4:192.0.2.0/24 a mx -all"],
                "v=spf1 mx -ip4:192.0.2.0/24 a -all",
            ),
            // `+all` lets everybody send.
            (&["v=spf1 mx +all"], "v=spf1 mx ~all"),
            // Two records are invalid; the more lenient end wins.
            (
                &["v=spf1 mx -all", "v=spf1 MX include:other.test ~all"],
                "v=spf1 mx include:other.test ~all",
            ),
            (
                &["v=spf1 mx -all", "v=spf1 redirect=_spf.other.test"],
                "v=spf1 mx include:_spf.other.test -all",
            ),
        ] {
            let judged = check(RecordPurpose::Spf, "v=spf1 mx -all", answers);
            assert_eq!(judged.verdict, Wrong, "{answers:?}");
            assert_eq!(judged.suggestion.as_deref(), Some(merged), "{answers:?}");
            let again = check(RecordPurpose::Spf, "v=spf1 mx -all", &[merged]);
            assert_eq!(again.verdict, Right, "{merged}");
        }
        let apex = check(
            RecordPurpose::Spf,
            "v=spf1 mx -all",
            &["token=1", "v=spf1 a -all"],
        );
        assert_eq!(apex.found, ["v=spf1 a -all"]);
    }

    #[test]
    fn spf_stays_within_ten_lookups() {
        let spf = |count: usize| {
            let includes = (0..count).map(|n| format!("include:s{n}.test "));
            format!("v=spf1 {}ip4:192.0.2.1", includes.collect::<String>())
        };
        let nine = check(RecordPurpose::Spf, "v=spf1 mx -all", &[&spf(9)]);
        assert_eq!(nine.suggestion, Some(format!("{} mx", spf(9))));
        let ten = check(RecordPurpose::Spf, "v=spf1 mx -all", &[&spf(10)]);
        assert_eq!((ten.verdict, ten.suggestion), (Wrong, None));
        for (record, verdict) in [
            (format!("{} mx", spf(9)), Right),
            (format!("{} mx", spf(10)), Wrong),
            (format!("{} mx redirect=x.test", spf(9)), Wrong),
        ] {
            let judged = check(RecordPurpose::Spf, "v=spf1 mx -all", &[&record]);
            assert_eq!(judged.verdict, verdict, "{record}");
        }
    }

    #[test]
    fn no_suggestion_from_unusable_or_huge_records() {
        let huge = format!("v=spf1 {} -all", "ip4:192.0.2.1/28 a:x.test ".repeat(300));
        let long: String = (0..500).map(|n| format!("a:h{n}.other.test ")).collect();
        let long = format!("v=spf1 {long}-all");
        for answer in [
            "v=spf1 foo -all",
            "v=spf1 a\u{7} -all",
            "v=spf1 a:\u{fc}.test -all",
            &long,
        ] {
            let judged = check(RecordPurpose::Spf, "v=spf1 mx -all", &[answer]);
            assert_eq!(judged.verdict, Wrong);
            assert_eq!(judged.suggestion, None);
        }
        // Repeated mechanisms are dropped.
        let judged = check(RecordPurpose::Spf, "v=spf1 mx -all", &[&huge]);
        assert_eq!(
            judged.suggestion.as_deref(),
            Some("v=spf1 ip4:192.0.2.1/28 a:x.test mx -all")
        );
    }

    #[test]
    fn dkim_compares_tags() {
        verdicts(
            RecordPurpose::Dkim,
            "v=DKIM1; k=rsa; h=sha256; p=AAbb+/=",
            &[
                (&[], Nothing),
                (&["v=DKIM1; k=rsa; h=sha256; p=AAbb+/="], Right),
                (&["v=DKIM1;p=AA bb+/=;"], Right),
                (&["k=rsa; t=s; p=AAbb+/="], Right),
                (&["v=DKIM1; k=ed25519; p=AAbb+/="], Wrong),
                (&["v=DKIM1; p=AABB+/="], Wrong),
                (&["v=DKIM1; k=rsa; p="], Wrong),
                (&["v=DKIM1; k=rsa"], Wrong),
                (&["v=DKIM2; p=AAbb+/="], Wrong),
                (&["p=AAbb+/=; p=other"], Wrong),
                (&["v=DKIM1; p=AAbb+/=", "v=DKIM1; p=old"], Wrong),
            ],
        );
        verdicts(
            RecordPurpose::Dkim,
            "v=DKIM1; k=ed25519; p=AA",
            &[(&["v=DKIM1; k=ed25519; p=AA"], Right), (&["p=AA"], Wrong)],
        );
    }

    #[test]
    fn dmarc_accepts_every_valid_policy() {
        verdicts(
            RecordPurpose::Dmarc,
            "v=DMARC1; p=none",
            &[
                (&[], Nothing),
                (&["v=DMARC1; p=none"], Right),
                (&["v=DMARC1;p=Quarantine;rua=mailto:a@b.test"], Right),
                (&["v=DMARC1 ; p = reject", "unrelated"], Right),
                (&["v=DMARC1"], Wrong),
                (&["v=DMARC1; p=block"], Wrong),
                (&["p=none; v=DMARC1"], Nothing),
                (&["v=dmarc1; p=none"], Wrong),
                (&["v=DMARC1; p=none", "v=DMARC1; p=reject"], Wrong),
                // A wildcard record of the zone.
                (&["v=spf1 -all"], Nothing),
            ],
        );
    }

    proptest::proptest! {
        /// Strangers write what DNS answers.
        #[test]
        fn a_merged_record_allows_us_and_can_be_read_again(
            theirs in proptest::collection::vec(
                "v=spf1( [+~?-]?(a|mx|ptr|all|include:[a-z.]{1,9}|a:x/24//64|ip4:192\\.0\\.2\\.[0-9]{1,3}(/[0-9]{1,2})?|ip6:::1|exp=x|redirect=[a-z.]{0,5}|\\PC{0,6})){0,6}|\\PC{0,30}",
                1..4),
        ) {
            let ours = "v=spf1 include:spf.platform.test ~all";
            let theirs: Vec<&str> = theirs.iter().map(String::as_str).collect();
            for value in &theirs {
                spf_allows(ours, value);
            }
            if let Some(merged) = merge_spf(ours, &theirs) {
                assert!(spf_allows(ours, &merged), "{merged}");
                assert_eq!(merge_spf(ours, &[&merged]).as_deref(), Some(merged.as_str()));
            }
        }
    }
}
