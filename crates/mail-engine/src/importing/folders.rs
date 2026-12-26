//! Finds the folder for old mail, or makes it. Never renames or moves one.

use serde_json::json;

use crate::{
    ImportFolder, ImportRole, MailError,
    moving::{DEEPEST, Folder, Side, created_id, refusal},
};

/// The server takes 255 bytes.
const NAME_BYTES: usize = 200;

const fn role(role: ImportRole) -> (&'static str, &'static str) {
    match role {
        ImportRole::Inbox => ("inbox", "Inbox"),
        ImportRole::Sent => ("sent", "Sent"),
        ImportRole::Drafts => ("drafts", "Drafts"),
        ImportRole::Archive => ("archive", "Archive"),
    }
}

/// A name that the server takes: with letters, without control characters, not too long.
fn name(text: &str) -> String {
    let mut name: String = text
        .chars()
        .filter(|c| !c.is_control())
        // Mail programs take it for the border between two folders.
        .map(|c| if c == '/' { '\u{2215}' } else { c })
        .collect();
    let end = (0..=NAME_BYTES.min(name.len()))
        .rev()
        .find(|end| name.is_char_boundary(*end));
    name.truncate(end.unwrap_or(0));
    let name = name.trim();
    if name.is_empty() { "Folder" } else { name }.to_owned()
}

/// Names from the top. What lies deeper than the server allows is joined into the last one.
fn names(path: &[String]) -> Vec<String> {
    let inbox = path.len() > 1 && path[0].eq_ignore_ascii_case("inbox");
    // Some servers keep everything below the inbox.
    let path = &path[usize::from(inbox)..];
    let (above, deep) = path.split_at(path.len().min(DEEPEST - 1));
    let mut names: Vec<String> = above.iter().map(|text| name(text)).collect();
    if !deep.is_empty() {
        names.push(name(&deep.join(" - ")));
    }
    names
}

pub(super) async fn find_or_create(
    side: &Side,
    there: &mut Vec<Folder>,
    wanted: &ImportFolder,
) -> Result<String, MailError> {
    match wanted {
        ImportFolder::Role(wanted) => {
            let (role, name) = role(*wanted);
            if let Some(found) = there.iter().find(|f| f.role.as_deref() == Some(role)) {
                return Ok(found.id.clone());
            }
            // The owner may have a folder with this name and without the role.
            child(side, there, None, name, Some(role)).await
        }
        ImportFolder::Path(path) => {
            let mut parent: Option<String> = None;
            for name in names(path) {
                match child(side, there, parent.as_deref(), &name, None).await {
                    Ok(id) => parent = Some(id),
                    // No room for more folders. The mail is worth more than its place.
                    Err(MailError::InvalidInput { .. }) if parent.is_some() => break,
                    Err(MailError::InvalidInput { .. }) => {
                        let archive = ImportFolder::Role(ImportRole::Inbox);
                        return Box::pin(find_or_create(side, there, &archive)).await;
                    }
                    Err(error) => return Err(error),
                }
            }
            parent.ok_or_else(|| MailError::Protocol("a folder without a name".into()))
        }
    }
}

async fn child(
    side: &Side,
    there: &mut Vec<Folder>,
    parent: Option<&str>,
    name: &str,
    role: Option<&str>,
) -> Result<String, MailError> {
    // As the server compares them, for almost all letters. It says so for the others.
    let same = name.to_lowercase();
    let found = there
        .iter()
        .find(|folder| folder.parent_id.as_deref() == parent && folder.name.to_lowercase() == same);
    if let Some(found) = found {
        return Ok(found.id.clone());
    }
    let new = json!({"name": name, "parentId": parent, "role": role, "isSubscribed": true});
    let mut done = side
        .client
        .change("Mailbox", &side.account, json!({"create": {"new": new}}))
        .await?;
    let id = match done.not_created.remove("new") {
        None => created_id("Mailbox", &done, "new")?,
        Some(refused) if refused.existing_id.is_some() => refused.existing_id.unwrap_or_default(),
        Some(refused) if refused.properties.iter().any(|p| p == "parentId") => {
            // The one above has just gone, or lies too deep in the mailbox.
            return Err(MailError::Busy);
        }
        Some(refused) if refused.kind == "overQuota" => {
            return Err(MailError::InvalidInput {
                message: "Mailbox: too many folders".into(),
                properties: Vec::new(),
            });
        }
        Some(refused) => return Err(refusal("Mailbox", refused)),
    };
    there.push(Folder {
        id: id.clone(),
        name: name.to_owned(),
        parent_id: parent.map(str::to_owned),
        role: role.map(str::to_owned),
        ..Folder::default()
    });
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn what_lies_below_the_inbox_goes_to_the_top() {
        assert_eq!(
            names(&path(&["INBOX", "Projects", "2024"])),
            ["Projects", "2024"]
        );
        assert_eq!(names(&path(&["Inbox"])), ["Inbox"]);
    }

    #[test]
    fn deep_folders_are_joined() {
        let deep: Vec<String> = (1..=13).map(|n| format!("f{n}")).collect();
        let names = names(&deep);
        assert_eq!(names.len(), DEEPEST);
        assert_eq!(names[9], "f10 - f11 - f12 - f13");
    }

    #[test]
    fn names_that_the_server_would_refuse_are_changed() {
        assert_eq!(name("a/b\u{7}"), "a\u{2215}b");
        assert_eq!(name(" \t"), "Folder");
        assert!(name(&"\u{e4}".repeat(200)).len() <= NAME_BYTES);
    }
}
