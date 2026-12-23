//! Compares published records with the expected one by meaning, not by text.
//! The values come from strangers and can be anything.

use std::collections::BTreeMap;

use crate::{ExpectedRecord, RecordPurpose, text};

/// Longest SPF records that are merged, and longest result. Real ones are far
/// shorter.
const MERGE_INPUT: usize = 16 * 1024;
const MERGE_OUTPUT: usize = 2048;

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

/// The terms after `v=spf1`. None if it is no SPF record.
fn spf_terms(value: &str) -> Option<impl Iterator<Item = &str>> {
    let (version, terms) = value.split_once(' ').unwrap_or((value, ""));
    version
        .eq_ignore_ascii_case("v=spf1")
        .then(|| terms.split(' ').filter(|term| !term.is_empty()))
}

struct Mechanism {
    qualifier: char,
    /// In lower case, such as `include:example.net`.
    body: String,
}

/// None for modifiers, such as `redirect=example.net`.
fn mechanism(term: &str) -> Option<Mechanism> {
    let (qualifier, body) = match term.chars().next()? {
        c @ ('+' | '-' | '~' | '?') => (c, &term[1..]),
        _ => ('+', term),
    };
    let end = body.find([':', '/', '=']);
    if end.is_some_and(|at| body[at..].starts_with('=')) {
        return None;
    }
    Some(Mechanism {
        qualifier,
        body: body.to_ascii_lowercase(),
    })
}

/// The mechanisms before `all`, and the qualifier of `all`. Nothing after `all`
/// is ever evaluated.
fn spf_mechanisms(value: &str) -> Option<(Vec<Mechanism>, Option<char>)> {
    let mut before = Vec::new();
    for mechanism in spf_terms(value)?.filter_map(mechanism) {
        if mechanism.body == "all" {
            return Some((before, Some(mechanism.qualifier)));
        }
        before.push(mechanism);
    }
    Some((before, None))
}

/// What the expected record allows to send.
fn spf_ours(expected: &str) -> Option<Vec<String>> {
    let (mechanisms, _) = spf_mechanisms(expected)?;
    let ours = mechanisms.into_iter().filter(|m| m.qualifier == '+');
    Some(ours.map(|m| m.body).collect())
}

/// A `redirect` is not followed: it only counts when nothing before it matches,
/// so ours has to be in the record itself.
fn spf_allows(expected: &str, value: &str) -> bool {
    let (Some(ours), Some((theirs, all))) = (spf_ours(expected), spf_mechanisms(value)) else {
        return false;
    };
    // `+all` allows the whole world.
    all != Some('+')
        && ours.iter().all(|body| {
            // The first match decides.
            theirs
                .iter()
                .find(|m| m.body == *body)
                .is_some_and(|m| m.qualifier == '+')
        })
}

/// One record that allows what all of theirs allow, and ours. None if theirs
/// cannot be taken over.
fn merge_spf(expected: &str, theirs: &[&str]) -> Option<String> {
    let usable = theirs.iter().map(|value| value.len()).sum::<usize>() <= MERGE_INPUT
        && theirs.iter().all(|value| text::is_printable(value));
    if !usable {
        return None;
    }
    let mut terms: Vec<(Mechanism, String)> = Vec::new();
    let mut all: Option<char> = None;
    let mut modifiers: BTreeMap<String, &str> = BTreeMap::new();
    for value in theirs {
        let own_all = spf_mechanisms(value)?.1;
        let mut ended = false;
        for term in spf_terms(value)? {
            if let Some(known) = mechanism(term) {
                ended |= known.body == "all";
                if !ended && terms.iter().all(|(other, _)| other.body != known.body) {
                    terms.push((known, term.to_owned()));
                }
                continue;
            }
            let (name, target) = term.split_once('=')?;
            let name = name.to_ascii_lowercase();
            if name != "redirect" {
                modifiers.entry(name).or_insert(term);
            } else if own_all.is_some() {
                // Without effect next to `all`.
            } else if theirs.len() == 1 {
                modifiers.entry(name).or_insert(term);
            } else {
                // Only works at the end of a record of its own.
                let include = format!("include:{target}");
                terms.extend(mechanism(&include).map(|m| (m, include)));
            }
        }
        // The more lenient end, so that nobody's mail is refused by the merge.
        let own_all = own_all.map(|q| if q == '+' { '~' } else { q });
        let leniency = |q: &char| ['-', '~', '?'].iter().position(|known| known == q);
        all = all.into_iter().chain(own_all).max_by_key(leniency);
    }
    let ours = spf_ours(expected)?;
    // A term that refuses what ours allows would win, because it comes first.
    terms.retain(|(m, _)| m.qualifier == '+' || !ours.contains(&m.body));
    let missing: Vec<String> = ours
        .into_iter()
        .filter(|body| terms.iter().all(|(m, _)| m.body != *body))
        .collect();

    let mut merged = String::from("v=spf1");
    let texts = terms.into_iter().map(|(_, text)| text).chain(missing);
    let end = all.map(|qualifier| format!("{qualifier}all"));
    let modifiers = modifiers.into_values().map(str::to_owned);
    for term in texts.chain(end).chain(modifiers) {
        merged.push(' ');
        merged.push_str(&term);
    }
    (merged.len() <= MERGE_OUTPUT).then_some(merged)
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
    fn no_suggestion_from_unusable_or_huge_records() {
        let huge = format!("v=spf1 {} -all", "ip4:192.0.2.1/28 a:x.test ".repeat(300));
        let long: String = (0..500).map(|n| format!("a:h{n}.other.test ")).collect();
        let long = format!("v=spf1 {long}-all");
        for answer in ["v=spf1 a\u{7} -all", "v=spf1 a:\u{fc}.test -all", &long] {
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
}
