//! Settings from files. A variable is visible in `docker inspect` and to every program
//! that the process starts; a file only to its owner.

use std::{collections::HashMap, ffi::OsString, io::Read};

use crate::ConfigError;

const PREFIX: &str = "RM__";
const SUFFIX: &str = "__FILE";
/// Nothing that belongs into a setting is longer.
const MOST_BYTES: u64 = 64 * 1024;

/// Replaces each `RM__X__Y__FILE=/path` by `RM__X__Y` with the content of the file.
/// Empty variables count as absent, so that a Compose file can pass on what is not set.
pub(crate) fn resolve(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<HashMap<String, String>, ConfigError> {
    let mut settings = HashMap::new();
    let mut files = Vec::new();
    for (name, value) in variables {
        // Names in small letters work as well.
        let Some(name) = name.to_str().map(str::to_ascii_uppercase) else {
            continue;
        };
        if !name.starts_with(PREFIX) || value.is_empty() {
            continue;
        }
        let setting = name.strip_suffix(SUFFIX);
        if let Some(setting) = setting.filter(|setting| setting.len() > PREFIX.len()) {
            files.push((setting.to_owned(), value));
        } else {
            let Ok(value) = value.into_string() else {
                return Err(problem(&name, "is not text"));
            };
            settings.insert(name, value);
        }
    }
    for (setting, path) in files {
        let content = read(&path).map_err(|text| problem(&format!("{setting}{SUFFIX}"), &text))?;
        if settings.insert(setting.clone(), content).is_some() {
            let text = format!("is set twice, also as {setting}{SUFFIX}. Remove one of them");
            return Err(problem(&setting, &text));
        }
    }
    Ok(settings)
}

/// The content without one line break at the end, which editors and `echo` add. The
/// message never contains it.
fn read(path: &OsString) -> Result<String, String> {
    let shown = path.display();
    let unreadable =
        |error: std::io::Error| format!("names {shown}, which cannot be read: {error}");
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let mut content = Vec::new();
    let mut limited = file.take(MOST_BYTES + 1);
    limited.read_to_end(&mut content).map_err(unreadable)?;
    if content.len() as u64 > MOST_BYTES {
        return Err(format!("names {shown}, which is too long for a setting"));
    }
    let mut content =
        String::from_utf8(content).map_err(|_| format!("names {shown}, which is not text"))?;
    if content.ends_with('\n') {
        content.pop();
        if content.ends_with('\r') {
            content.pop();
        }
    }
    if content.trim().is_empty() {
        return Err(format!("names {shown}, which is empty"));
    }
    Ok(content)
}

fn problem(setting: &str, text: &str) -> ConfigError {
    ConfigError::Setting(format!("{setting} {text}"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A folder of its own for each test, removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("resellermail-config-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, content: impl AsRef<[u8]>) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, content).unwrap();
            path.to_str().unwrap().to_owned()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn all(variables: &[(&str, &str)]) -> Result<HashMap<String, String>, ConfigError> {
        resolve(
            variables
                .iter()
                .map(|(name, value)| (name.into(), value.into())),
        )
    }

    #[test]
    fn a_setting_comes_from_a_variable_or_a_file() {
        let folder = Folder::new("sources");
        let key = folder.file("key", "from the file");
        let found = all(&[
            ("RM__DATABASE__URL", "plain"),
            ("RM__MAIL_NODES__NODE01__API_KEY__FILE", &key),
            ("rm__redis__url__file", &key),
            // Absent, as Compose passes on what is not set.
            ("RM__SMTP__PASSWORD__FILE", ""),
            ("RM__SMTP__PASSWORD", ""),
            ("RM__AUTH__SIGNING_KEY", ""),
            ("RM__AUTH__SIGNING_KEY__FILE", &key),
            // Not ours.
            ("POSTGRES_PASSWORD__FILE", "/nowhere"),
            ("PATH", "/bin"),
        ])
        .unwrap();
        assert_eq!(found.len(), 4, "{found:?}");
        assert_eq!(found["RM__DATABASE__URL"], "plain");
        for name in [
            "RM__MAIL_NODES__NODE01__API_KEY",
            "RM__REDIS__URL",
            "RM__AUTH__SIGNING_KEY",
        ] {
            assert_eq!(found[name], "from the file", "{name}");
        }
    }

    #[test]
    fn one_line_break_at_the_end_does_not_count() {
        let folder = Folder::new("ends");
        for (content, expected) in [
            ("secret", "secret"),
            ("secret\n", "secret"),
            ("secret\r\n", "secret"),
            ("secret\n\n", "secret\n"),
            ("\n secret \n", "\n secret "),
        ] {
            let path = folder.file("value", content);
            let found = all(&[("RM__REDIS__URL__FILE", &path)]).unwrap();
            assert_eq!(found["RM__REDIS__URL"], expected, "{content:?}");
        }
    }

    #[test]
    fn a_wrong_file_is_named_but_not_shown() {
        let folder = Folder::new("wrong");
        let good = folder.file("good", "hunter2");
        let long = "hunter2".repeat(10_000);
        for (path, reason) in [
            (folder.file("empty", ""), "empty"),
            (folder.file("line", "\n"), "empty"),
            (folder.file("binary", b"hunter2\xff"), "not text"),
            (folder.file("long", long), "too long"),
            (format!("{good}-gone"), "cannot be read"),
            (folder.0.to_str().unwrap().to_owned(), "cannot be read"),
        ] {
            let error = all(&[("RM__AUTH__SIGNING_KEY__FILE", &path)]).unwrap_err();
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(text.contains("RM__AUTH__SIGNING_KEY__FILE"), "{text}");
                assert!(text.contains(reason) && !text.contains("hunter2"), "{text}");
            }
        }
        let twice = [
            ("RM__AUTH__SIGNING_KEY__FILE", good.as_str()),
            ("RM__AUTH__SIGNING_KEY", "hunter3"),
        ];
        let text = all(&twice).unwrap_err().to_string();
        assert!(
            text.contains("RM__AUTH__SIGNING_KEY is set twice"),
            "{text}"
        );
        assert!(!text.contains("hunter"), "{text}");
    }
}
