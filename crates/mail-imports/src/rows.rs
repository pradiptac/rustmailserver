use std::collections::{BTreeMap, BTreeSet};

use resellermail_mail_source::presets::{Method, Preset};
use secrecy::{ExposeSecret, SecretString};

use crate::ImportError;

/// At once.
pub(crate) const MAX_ROWS: usize = 200;
const COLUMNS: [&str; 3] = ["address", "user", "password"];
const MAX_USER: usize = 320;
const MAX_PASSWORD: usize = 1000;

/// One old mailbox, and where its mail goes.
#[derive(Clone, Debug)]
pub struct NewRow {
    pub address: String,
    /// At the old provider. Absent: the address.
    pub source_user: Option<String>,
    pub password: Option<SecretString>,
}

#[derive(Clone, Debug)]
pub enum Rows {
    List(Vec<NewRow>),
    Csv(SecretString),
}

#[derive(Debug)]
pub(crate) struct Row {
    /// How people count it.
    pub number: usize,
    pub local_part: String,
    pub source_user: String,
    pub password: Option<SecretString>,
}

/// Errors by `row.column`, so that everything can be corrected at once.
#[derive(Debug, Default)]
pub(crate) struct Problems(BTreeMap<String, &'static str>);

impl Problems {
    pub fn add(&mut self, row: usize, column: &str, message: &'static str) {
        self.0.entry(format!("{row}.{column}")).or_insert(message);
    }

    pub fn check(self) -> Result<(), ImportError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(ImportError::Rows(self.0))
        }
    }
}

const fn invalid(field: &'static str, message: &'static str) -> ImportError {
    ImportError::Invalid { field, message }
}

fn read_csv(text: &str) -> Result<Vec<(usize, NewRow)>, ImportError> {
    if text.trim_matches(['\u{feff}', ' ', '\r', '\n']).is_empty() {
        return Err(invalid("csv", "This file is empty."));
    }
    let malformed = || invalid("csv", "This is not a valid CSV file in UTF-8.");
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Spreadsheets in some languages separate with semicolons.
    let header = text.lines().next().unwrap_or_default();
    let delimiter = if header.contains(';') { b';' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::Headers)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|_| malformed())?
        .iter()
        .map(str::to_ascii_lowercase)
        .collect();
    let known = headers.iter().all(|name| COLUMNS.contains(&name.as_str()));
    let once = headers.iter().collect::<BTreeSet<_>>().len() == headers.len();
    if !known || !once || !headers.iter().any(|name| name == "address") {
        return Err(invalid(
            "csv",
            "The first row must name the columns: address, password, and user if the name at the \
             old provider is another one.",
        ));
    }
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|_| malformed())?;
        let cell = |column: &str| {
            let position = headers.iter().position(|name| name == column)?;
            record.get(position).filter(|text| !text.trim().is_empty())
        };
        // The header is row 1.
        rows.push((
            index + 2,
            NewRow {
                address: cell("address").unwrap_or_default().to_owned(),
                source_user: cell("user").map(str::to_owned),
                password: cell("password").map(Into::into),
            },
        ));
        if rows.len() > MAX_ROWS {
            break;
        }
    }
    Ok(rows)
}

pub(crate) fn check_user(user: &str) -> Result<String, &'static str> {
    let user = user.trim();
    if user.is_empty() || user.len() > MAX_USER || user.chars().any(char::is_control) {
        return Err("Enter the user name at the old provider.");
    }
    Ok(user.to_owned())
}

pub(crate) fn check_password(
    password: Option<SecretString>,
    preset: &Preset,
) -> Result<Option<SecretString>, &'static str> {
    if preset.sign_in == Method::Microsoft {
        return match password {
            Some(_) => Err("Leave this empty: Microsoft 365 needs no passwords."),
            None => Ok(None),
        };
    }
    let password = password.ok_or("Enter the password of the old mailbox.")?;
    let text = password.expose_secret();
    if text.trim().is_empty() || text.len() > MAX_PASSWORD || text.chars().any(char::is_control) {
        return Err("This cannot be a password. Copy it again.");
    }
    if preset.id == "google" && is_shown_in_groups(text) {
        return Ok(Some(text.replace(' ', "").into()));
    }
    Ok(Some(password))
}

/// Google shows app passwords as `abcd efgh ijkl mnop`. The spaces are only for reading.
fn is_shown_in_groups(text: &str) -> bool {
    let groups: Vec<&str> = text.split(' ').collect();
    groups.len() == 4
        && groups.iter().all(|group| {
            group.len() == 4 && group.bytes().all(|letter| letter.is_ascii_lowercase())
        })
}

/// Checks everything that needs no database. The rows that can be read come back also if
/// others have errors.
pub(crate) fn read(
    rows: Rows,
    domain: &str,
    preset: &Preset,
) -> Result<(Vec<Row>, Problems), ImportError> {
    let (field, rows) = match rows {
        Rows::List(rows) => {
            let numbered = rows.into_iter().enumerate();
            ("mailboxes", numbered.map(|(i, row)| (i + 1, row)).collect())
        }
        Rows::Csv(text) => ("csv", read_csv(text.expose_secret())?),
    };
    if rows.is_empty() {
        return Err(invalid(field, "Name at least one mailbox."));
    }
    if rows.len() > MAX_ROWS {
        return Err(invalid(field, "Add at most 200 mailboxes at a time."));
    }
    let mut problems = Problems::default();
    let mut names = BTreeSet::new();
    let mut good = Vec::with_capacity(rows.len());
    for (number, row) in rows {
        let address = row.address.trim().to_lowercase();
        let (local_part, of) = address.rsplit_once('@').unwrap_or((&address, domain));
        if local_part.is_empty() || of != domain {
            let message = "Enter an address of a mailbox in this domain.";
            problems.add(number, "address", message);
            continue;
        }
        if !names.insert(local_part.to_owned()) {
            problems.add(number, "address", "This address appears twice.");
            continue;
        }
        let user = row
            .source_user
            .unwrap_or_else(|| format!("{local_part}@{domain}"));
        let user = check_user(&user).map_err(|text| problems.add(number, "source_user", text));
        let password = check_password(row.password, preset);
        let password = password.map_err(|text| problems.add(number, "password", text));
        if let (Ok(source_user), Ok(password)) = (user, password) {
            good.push(Row {
                number,
                local_part: local_part.to_owned(),
                source_user,
                password,
            });
        }
    }
    Ok((good, problems))
}

#[cfg(test)]
mod tests {
    use resellermail_mail_source::presets::find;

    use super::*;

    fn csv(text: &str, provider: &str) -> Result<Vec<Row>, ImportError> {
        let preset = find(provider).unwrap();
        let (rows, problems) = read(Rows::Csv(text.into()), "acme.example", preset)?;
        problems.check()?;
        Ok(rows)
    }

    #[test]
    fn a_file_of_a_spreadsheet() {
        let text = "\u{feff}Address;User;Password\r\n\
                    Anna@Acme.example;anna.old;a;b\r\n";
        assert!(csv(text, "imap").is_err());
        let text = "\u{feff}Address;User;Password\r\n\
                    Anna@Acme.example;anna.old;\"a;b\"\r\nbob;; with space \r\n";
        let rows = csv(text, "imap").unwrap();
        assert_eq!(rows[0].local_part, "anna");
        assert_eq!(rows[0].source_user, "anna.old");
        assert_eq!(rows[0].password.as_ref().unwrap().expose_secret(), "a;b");
        assert_eq!(rows[1].source_user, "bob@acme.example");
        let password = rows[1].password.as_ref().unwrap();
        assert_eq!(password.expose_secret(), " with space ");
        assert!(!format!("{rows:?}").contains("a;b"));
    }

    #[test]
    fn all_errors_at_once() {
        let text = "address,password\nanna,x\nanna,y\nbob@other.example,z\ncarl,\n";
        let Err(ImportError::Rows(rows)) = csv(text, "imap") else {
            panic!("no errors");
        };
        let keys: Vec<&str> = rows.keys().map(String::as_str).collect();
        assert_eq!(keys, ["3.address", "4.address", "5.password"]);
    }

    #[test]
    fn the_limit_counts_before_anything_else() {
        let mut text = "address,password\n".to_owned();
        for number in 0..=MAX_ROWS {
            text += &format!("a{number},x\n");
        }
        assert!(matches!(
            csv(&text, "imap"),
            Err(ImportError::Invalid { field: "csv", .. })
        ));
        assert!(csv("address,password\n", "imap").is_err());
        assert!(csv("name,password\na,b\n", "imap").is_err());
    }

    #[test]
    fn app_passwords_as_google_shows_them() {
        let one = |password: &str, provider| {
            let rows = csv(&format!("address,password\nanna,{password}\n"), provider).unwrap();
            rows[0]
                .password
                .as_ref()
                .unwrap()
                .expose_secret()
                .to_owned()
        };
        assert_eq!(one("abcd efgh ijkl mnop", "google"), "abcdefghijklmnop");
        assert_eq!(one("abcd efgh ijkl mnop", "imap"), "abcd efgh ijkl mnop");
        assert_eq!(one("abcd Efgh ijkl mnop", "google"), "abcd Efgh ijkl mnop");
    }

    #[test]
    fn microsoft_needs_no_password() {
        assert!(csv("address\nanna\n", "microsoft").is_ok());
        assert!(csv("address,password\nanna,x\n", "microsoft").is_err());
    }
}
