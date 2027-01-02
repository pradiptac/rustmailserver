//! The rules of a company for its mail, as the scripts of `scripts/stalwart_bootstrap.py` read
//! them: one entry per domain in each of several lists. [`DomainRules::entries`] is the only
//! place that knows their form, apart from the scripts and `scripts/test-rules.py`.

use std::collections::{BTreeMap, BTreeSet};

use crate::{MailError, queue::number_of};

/// All domains of the company. Without it the scripts do not look at the others.
pub(crate) const COMPANY: &str = "company";
const FOOTERS: &str = "footers";
const KINDS: &str = "kinds";
const BLOCKED: &str = "blocked";
const ALLOWED: &str = "allowed";
const NAMES: &str = "names";
const JUNK_NAMES: &str = "junk-names";
const INSIDE: &str = "inside";
const COPIES: &str = "copies";
const SPAM: &str = "spam";
pub(crate) const COMPANY_LISTS: [&str; 10] = [
    COMPANY, FOOTERS, KINDS, BLOCKED, ALLOWED, NAMES, JUNK_NAMES, INSIDE, COPIES, SPAM,
];
/// What the server takes for one entry, in bytes.
pub const MOST_RULE_BYTES: usize = 200_000;

/// What the lists say about one domain: the value for each list and key.
pub type RuleEntries = BTreeMap<(String, String), String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameAction {
    Warn,
    /// Into the junk folder. Names that only look alike still get the warning.
    Junk,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpamFilter {
    Gentle,
    #[default]
    Normal,
    Strict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Supervised {
    /// Addresses of this server or another one of ours.
    pub incoming: Vec<String>,
    pub outgoing: Vec<String>,
}

/// The rules of a company at one of its domains on one server. The accounts are those of the
/// server, so the same rules look different on another one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DomainRules {
    /// All domains of the company, on whatever server.
    pub company: BTreeSet<String>,
    /// Plain text, lines end with `\n`.
    pub footer: Option<String>,
    pub footer_everywhere: bool,
    /// Endings in small letters.
    pub blocked_files: Vec<String>,
    /// Addresses, or "@" and a domain.
    pub blocked: Vec<String>,
    pub allowed: Vec<String>,
    /// Names with the addresses that may use them.
    pub names: Vec<(String, Vec<String>)>,
    pub names_action: Option<NameAction>,
    pub spam: SpamFilter,
    /// Accounts for the inside only, with their addresses in this domain.
    pub inside: BTreeMap<String, Vec<String>>,
    pub copies: BTreeMap<String, Supervised>,
}

impl DomainRules {
    /// Without the domains of the company there is no rule at all. Fails for an account that the
    /// server cannot have: a mailbox for the inside must never be left out in silence.
    pub fn entries(&self, domain: &str) -> Result<RuleEntries, MailError> {
        let mut entries = RuleEntries::new();
        if self.company.is_empty() {
            return Ok(entries);
        }
        let mut put = |list: &str, key: String, value: String| {
            entries.insert((list.to_owned(), key), value);
        };
        let key = || domain.to_owned();
        put(COMPANY, key(), between(&self.company));
        if let Some(footer) = &self.footer {
            let lines: Vec<&str> = footer.lines().collect();
            put(FOOTERS, key(), lines.join("\r\n"));
            let html: Vec<String> = lines.iter().map(|line| escaped(line)).collect();
            put(FOOTERS, format!("html|{domain}"), html.join("<br>"));
            if self.footer_everywhere {
                put(FOOTERS, format!("all|{domain}"), "1".to_owned());
            }
        }
        for (list, values) in [
            (KINDS, &self.blocked_files),
            (BLOCKED, &self.blocked),
            (ALLOWED, &self.allowed),
        ] {
            if !values.is_empty() {
                put(list, key(), between(values));
            }
        }
        if let Some(action) = self.names_action
            && !self.names.is_empty()
        {
            let names = || {
                self.names
                    .iter()
                    .map(|(name, allowed)| (name.to_lowercase(), allowed))
            };
            let lines: Vec<String> = names()
                .map(|(name, allowed)| format!("{name}{}", between(allowed)))
                .collect();
            put(NAMES, key(), lines.join("\n"));
            if action == NameAction::Junk {
                let pairs = names().flat_map(|(name, allowed)| {
                    allowed
                        .iter()
                        .map(move |address| format!("{name}={address}"))
                });
                put(JUNK_NAMES, key(), between(pairs));
            }
        }
        match self.spam {
            SpamFilter::Normal => {}
            SpamFilter::Gentle => put(SPAM, key(), "gentle".to_owned()),
            SpamFilter::Strict => put(SPAM, key(), "strict".to_owned()),
        }
        let number = |account: &str| {
            number_of(account)
                .ok_or_else(|| MailError::Protocol("an account without a number".into()))
        };
        let mut inside = Vec::new();
        for (account, addresses) in &self.inside {
            inside.push(number(account)?.to_string());
            inside.extend(addresses.iter().cloned());
        }
        if !inside.is_empty() {
            put(INSIDE, key(), between(inside));
        }
        let mut copies = Vec::new();
        for (account, to) in &self.copies {
            let number = number(account)?;
            for (way, to) in [("in", &to.incoming), ("out", &to.outgoing)] {
                if !to.is_empty() {
                    copies.push(format!("{way}{number}={}", to.join(",")));
                }
            }
        }
        if !copies.is_empty() {
            put(COPIES, key(), between(copies));
        }
        if entries.values().any(|value| value.len() > MOST_RULE_BYTES) {
            return Err(MailError::InvalidInput {
                message: "the rules of this company are too long".into(),
                properties: Vec::new(),
            });
        }
        Ok(entries)
    }
}

/// The domain of a key, such as `html|acme.example`.
pub(crate) fn domain_of(key: &str) -> &str {
    key.rsplit_once('|').map_or(key, |(_, domain)| domain)
}

fn between<T: AsRef<str>>(values: impl IntoIterator<Item = T>) -> String {
    let mut text = String::from("|");
    for value in values {
        text.push_str(value.as_ref());
        text.push('|');
    }
    text
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn rules() -> DomainRules {
        DomainRules {
            company: BTreeSet::from(["a.test".to_owned(), "a2.test".to_owned()]),
            ..DomainRules::default()
        }
    }

    fn of<'a>(entries: &'a RuleEntries, list: &str, key: &str) -> Option<&'a str> {
        entries
            .get(&(list.to_owned(), key.to_owned()))
            .map(String::as_str)
    }

    #[test]
    fn entries_have_the_form_that_the_scripts_read() {
        let entries = DomainRules {
            footer: Some("Acme <Ltd> & \"Co\"\nSecond".to_owned()),
            footer_everywhere: true,
            blocked_files: words(&["exe", "js"]),
            blocked: words(&["person@bad.example", "@worse.example"]),
            allowed: words(&["@good.example"]),
            names: vec![(
                "Ann Director".to_owned(),
                words(&["ann@a.test", "ann@home.example"]),
            )],
            names_action: Some(NameAction::Junk),
            spam: SpamFilter::Strict,
            inside: BTreeMap::from([("bb".to_owned(), words(&["kid@a.test", "k@a.test"]))]),
            copies: BTreeMap::from([(
                "b".to_owned(),
                Supervised {
                    incoming: words(&["boss@a.test", "chief@a.test"]),
                    outgoing: words(&["boss@a.test"]),
                },
            )]),
            ..rules()
        }
        .entries("a.test")
        .unwrap();
        for (list, key, value) in [
            ("company", "a.test", "|a.test|a2.test|"),
            ("footers", "a.test", "Acme <Ltd> & \"Co\"\r\nSecond"),
            (
                "footers",
                "html|a.test",
                "Acme &lt;Ltd&gt; &amp; &quot;Co&quot;<br>Second",
            ),
            ("footers", "all|a.test", "1"),
            ("kinds", "a.test", "|exe|js|"),
            ("blocked", "a.test", "|person@bad.example|@worse.example|"),
            ("allowed", "a.test", "|@good.example|"),
            (
                "names",
                "a.test",
                "ann director|ann@a.test|ann@home.example|",
            ),
            (
                "junk-names",
                "a.test",
                "|ann director=ann@a.test|ann director=ann@home.example|",
            ),
            // "bb" is 1 * 32 + 1.
            ("inside", "a.test", "|33|kid@a.test|k@a.test|"),
            (
                "copies",
                "a.test",
                "|in1=boss@a.test,chief@a.test|out1=boss@a.test|",
            ),
            ("spam", "a.test", "strict"),
        ] {
            assert_eq!(of(&entries, list, key), Some(value), "{list} {key}");
        }
        assert_eq!(entries.len(), 12);
        assert!(entries.keys().all(|(_, key)| domain_of(key) == "a.test"));
    }

    #[test]
    fn what_is_off_has_no_entry() {
        let mut with = rules();
        with.names = vec![("ann director".to_owned(), words(&["ann@a.test"]))];
        assert_eq!(
            with.entries("a.test").unwrap().len(),
            1,
            "only the company itself"
        );
        with.names_action = Some(NameAction::Warn);
        let entries = with.entries("a.test").unwrap();
        assert!(of(&entries, "names", "a.test").is_some());
        assert_eq!(of(&entries, "junk-names", "a.test"), None);
        assert!(DomainRules::default().entries("a.test").unwrap().is_empty());
        with.inside = BTreeMap::from([("No Id".to_owned(), Vec::new())]);
        assert!(with.entries("a.test").is_err(), "never without a word");
    }
}
