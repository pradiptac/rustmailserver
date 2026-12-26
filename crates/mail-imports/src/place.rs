//! Where an old message goes, and with which flags.

use resellermail_mail_engine::{ImportFolder, ImportRole};
use resellermail_mail_source::{Folder, Label, Listed, Role};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rules {
    pub junk: bool,
    pub trash: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    To(ImportFolder),
    /// Google: each message says itself where it belongs.
    ByLabel,
}

fn path(names: &[&str], below: &[String]) -> ImportFolder {
    let names = names.iter().map(|name| (*name).to_owned());
    ImportFolder::Path(names.chain(below.iter().cloned()).collect())
}

/// `None`: left out. Deleted mail and junk go to folders of their own if somebody wants them:
/// our server empties its trash, and learns from what is put into its junk folder.
pub(crate) fn place(folder: &Folder, all: &[Folder], rules: Rules) -> Option<Place> {
    let roles = [
        (Role::Trash, rules.trash, "Old deleted items"),
        (Role::Junk, rules.junk, "Old spam"),
    ];
    for (role, wanted, name) in roles {
        // Also the folders below it.
        let top = all.iter().filter(|other| other.role == Some(role));
        let below = top
            .filter_map(|top| folder.path.strip_prefix(top.path.as_slice()))
            .next();
        if let Some(below) = below {
            return wanted.then(|| Place::To(path(&[name], below)));
        }
    }
    let role = match folder.role {
        Some(Role::AllMail) => return Some(Place::ByLabel),
        Some(Role::Inbox) => ImportRole::Inbox,
        Some(Role::Sent) => ImportRole::Sent,
        Some(Role::Drafts) => ImportRole::Drafts,
        Some(Role::Archive) => ImportRole::Archive,
        Some(Role::Trash | Role::Junk) | None => {
            return Some(Place::To(ImportFolder::Path(folder.path.clone())));
        }
    };
    Some(Place::To(ImportFolder::Role(role)))
}

/// A message without a label is only in All Mail: there people keep what they archived.
pub(crate) fn by_label(labels: &[Label]) -> Vec<ImportFolder> {
    let mut folders = Vec::new();
    for label in labels {
        let folder = match label {
            Label::Role(Role::Inbox) => ImportFolder::Role(ImportRole::Inbox),
            Label::Role(Role::Sent) => ImportFolder::Role(ImportRole::Sent),
            Label::Role(Role::Drafts) => ImportFolder::Role(ImportRole::Drafts),
            Label::Own(path) if !path.is_empty() => ImportFolder::Path(path.to_vec()),
            _ => continue,
        };
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    if folders.is_empty() {
        folders.push(ImportFolder::Role(ImportRole::Archive));
    }
    // The mail server allows 100.
    folders.truncate(50);
    folders
}

/// `seen` for those of POP3, which says nothing about it.
pub(crate) fn keywords(message: &Listed, seen: bool) -> Vec<String> {
    let flags = message.flags;
    let starred = message.labels.contains(&Label::Starred);
    let draft = message.labels.contains(&Label::Role(Role::Drafts));
    [
        (flags.seen || seen, "$seen"),
        (flags.answered, "$answered"),
        (flags.flagged || starred, "$flagged"),
        (flags.draft || draft, "$draft"),
        (message.labels.contains(&Label::Important), "$important"),
    ]
    .into_iter()
    .filter(|(is_set, _)| *is_set)
    .map(|(_, word)| word.to_owned())
    .chain(message.keywords.iter().cloned())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, role: Option<Role>) -> Folder {
        Folder {
            name: name.into(),
            path: name.split('/').map(str::to_owned).collect(),
            role,
        }
    }

    #[test]
    fn trash_and_junk_only_on_request_and_in_normal_folders() {
        let all = [
            folder("INBOX", Some(Role::Inbox)),
            folder("Papierkorb", Some(Role::Trash)),
            folder("Papierkorb/2023", None),
            folder("Papierkorb alt", None),
            folder("Spam", Some(Role::Junk)),
        ];
        let places = |rules| -> Vec<_> { all.iter().map(|f| place(f, &all, rules)).collect() };
        let inbox = Some(Place::To(ImportFolder::Role(ImportRole::Inbox)));
        let other = Some(Place::To(path(&["Papierkorb alt"], &[])));
        let none = places(Rules::default());
        assert_eq!(none, [inbox.clone(), None, None, other.clone(), None]);
        let all_wanted = places(Rules {
            junk: true,
            trash: true,
        });
        let below = ["2023".to_owned()];
        assert_eq!(
            all_wanted,
            [
                inbox,
                Some(Place::To(path(&["Old deleted items"], &[]))),
                Some(Place::To(path(&["Old deleted items"], &below))),
                other,
                Some(Place::To(path(&["Old spam"], &[]))),
            ]
        );
    }

    #[test]
    fn labels_become_folders_and_flags() {
        let own = Label::Own(vec!["Work".to_owned(), "2024".to_owned()].into());
        let inbox = Label::Role(Role::Inbox);
        assert_eq!(
            by_label(&[inbox, Label::Starred, own]),
            [
                ImportFolder::Role(ImportRole::Inbox),
                path(&["Work", "2024"], &[])
            ]
        );
        let archive = [ImportFolder::Role(ImportRole::Archive)];
        assert_eq!(by_label(&[Label::Starred]), archive);
    }
}
