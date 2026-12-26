//! Names of folders: how IMAP writes other letters, and what a folder is for.

use base64::{Engine, alphabet, engine::GeneralPurpose, engine::general_purpose::NO_PAD};

use crate::Role;

const LETTERS: GeneralPurpose = GeneralPurpose::new(&alphabet::IMAP_MUTF7, NO_PAD);

/// Modified UTF-7 (RFC 3501, 5.1.3). What is not valid stays as it is: some servers send
/// UTF-8.
pub(crate) fn decode(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, behind)) = rest.split_once('&') {
        plain.push_str(before);
        let Some((coded, after)) = behind.split_once('-') else {
            plain.push('&');
            plain.push_str(behind);
            return plain;
        };
        match (coded, letters(coded)) {
            ("", _) => plain.push('&'),
            (_, Some(letters)) => plain.push_str(&letters),
            (_, None) => {
                plain.push('&');
                plain.push_str(coded);
                plain.push('-');
            }
        }
        rest = after;
    }
    plain.push_str(rest);
    plain
}

fn letters(coded: &str) -> Option<String> {
    let bytes = LETTERS.decode(coded).ok()?;
    let (pairs, []) = bytes.as_chunks::<2>() else {
        return None;
    };
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).ok()
}

/// For people: the parts of a name, without anything that cannot be seen.
pub(crate) fn path(name: &str, delimiter: Option<char>) -> Vec<String> {
    let clean = |part: &str| -> String {
        let shown = part.chars().map(|c| if c.is_control() { ' ' } else { c });
        shown.collect::<String>().trim().to_owned()
    };
    // Before decoding: a decoded letter is never the delimiter.
    let parts: Vec<&str> = match delimiter {
        Some(delimiter) => name.split(delimiter).collect(),
        None => vec![name],
    };
    parts
        .into_iter()
        .map(|part| clean(&decode(part)))
        .filter(|part| !part.is_empty())
        .collect()
}

/// By RFC 6154.
pub(crate) fn special_use(attribute: &str) -> Option<Role> {
    Some(match attribute.to_ascii_lowercase().as_str() {
        "\\all" => Role::AllMail,
        "\\archive" => Role::Archive,
        "\\drafts" => Role::Drafts,
        "\\junk" | "\\spam" => Role::Junk,
        "\\sent" => Role::Sent,
        "\\trash" => Role::Trash,
        _ => return None,
    })
}

/// What providers and mail programs call these folders, in small letters.
const KNOWN: [(Role, &[&str]); 5] = [
    (
        Role::Sent,
        &[
            "sent",
            "sent items",
            "sent messages",
            "sent mail",
            "sent-mail",
            "gesendet",
            "gesendete objekte",
            "gesendete elemente",
            "éléments envoyés",
            "messages envoyés",
            "envoyés",
            "enviados",
            "elementos enviados",
            "mensajes enviados",
            "itens enviados",
            "e-mails enviados",
            "posta inviata",
            "inviati",
            "verzonden",
            "verzonden items",
            "verzonden berichten",
            "skickat",
            "skickade objekt",
            "sendt",
            "sendte elementer",
            "sendt post",
            "lähetetyt",
            "wysłane",
            "elementy wysłane",
            "odeslaná",
            "odeslaná pošta",
            "отправленные",
            "gönderilmiş öğeler",
            "gönderilenler",
            "भेजे गए",
            "送信済み",
            "送信済みアイテム",
            "已发送",
            "已发送邮件",
        ],
    ),
    (
        Role::Drafts,
        &[
            "drafts",
            "draft",
            "entwürfe",
            "brouillons",
            "borradores",
            "rascunhos",
            "bozze",
            "concepten",
            "utkast",
            "kladder",
            "luonnokset",
            "szkice",
            "kopie robocze",
            "wersje robocze",
            "koncepty",
            "черновики",
            "taslaklar",
            "ड्राफ़्ट",
            "下書き",
            "草稿",
            "草稿箱",
        ],
    ),
    (
        Role::Junk,
        &[
            "junk",
            "junk email",
            "junk e-mail",
            "junk mail",
            "spam",
            "bulk",
            "bulk mail",
            "spamverdacht",
            "junk-e-mail",
            "courrier indésirable",
            "indésirables",
            "correo no deseado",
            "lixo eletrônico",
            "lixo eletrónico",
            "posta indesiderata",
            "ongewenste e-mail",
            "skräppost",
            "søppelpost",
            "uønsket e-mail",
            "roskaposti",
            "wiadomości-śmieci",
            "nevyžádaná pošta",
            "спам",
            "нежелательная почта",
            "önemsiz e-posta",
            "स्पैम",
            "迷惑メール",
            "垃圾邮件",
        ],
    ),
    (
        Role::Trash,
        &[
            "trash",
            "deleted",
            "deleted items",
            "deleted messages",
            "bin",
            "papierkorb",
            "gelöscht",
            "gelöschte objekte",
            "gelöschte elemente",
            "corbeille",
            "éléments supprimés",
            "papelera",
            "elementos eliminados",
            "eliminados",
            "lixeira",
            "itens excluídos",
            "itens eliminados",
            "cestino",
            "posta eliminata",
            "elementi eliminati",
            "prullenbak",
            "verwijderde items",
            "papperskorgen",
            "borttagna objekt",
            "slettede elementer",
            "slettet post",
            "papirkurv",
            "poistetut",
            "roskakori",
            "kosz",
            "elementy usunięte",
            "koš",
            "odstraněná pošta",
            "удаленные",
            "удалённые",
            "корзина",
            "çöp kutusu",
            "silinmiş öğeler",
            "ट्रैश",
            "ゴミ箱",
            "削除済みアイテム",
            "已删除",
            "已删除邮件",
        ],
    ),
    (
        Role::Archive,
        &[
            "archive",
            "archives",
            "archiv",
            "archivo",
            "arquivo",
            "archivio",
            "archief",
            "arkiv",
            "arkisto",
            "archiwum",
            "архив",
            "arşiv",
            "アーカイブ",
            "归档",
            "存档",
        ],
    ),
];

pub(crate) fn known_name(name: &str) -> Option<Role> {
    let name = name.to_lowercase();
    KNOWN
        .iter()
        .find(|(_, names)| names.contains(&name.as_str()))
        .map(|(role, _)| *role)
}

/// Folders of Exchange that hold appointments, people and tasks as if they were messages.
const NO_MAIL: [&str; 32] = [
    "calendar",
    "contacts",
    "tasks",
    "journal",
    "outbox",
    "sync issues",
    "conversation history",
    "suggested contacts",
    "kalender",
    "kontakte",
    "aufgaben",
    "postausgang",
    "calendrier",
    "tâches",
    "boîte d'envoi",
    "calendario",
    "contactos",
    "tareas",
    "bandeja de salida",
    "calendário",
    "contatos",
    "tarefas",
    "caixa de saída",
    "contatti",
    "attività",
    "posta in uscita",
    "agenda",
    "contactpersonen",
    "taken",
    "postvak uit",
    "rss feeds",
    "yammer root",
];

pub(crate) fn holds_no_mail(name: &str) -> bool {
    NO_MAIL.contains(&name.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn letters_of_other_scripts() {
        for (coded, plain) in [
            ("INBOX", "INBOX"),
            ("Entw&APw-rfe", "Entwürfe"),
            ("~peter/mail/&U,BTFw-/&ZeVnLIqe-", "~peter/mail/台北/日本語"),
            ("A&-B", "A&B"),
            ("&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-", "Отправленные"),
            // Not valid: stays.
            ("A&B", "A&B"),
            ("&AP-x", "&AP-x"),
            ("Entwürfe", "Entwürfe"),
        ] {
            assert_eq!(decode(coded), plain, "{coded}");
        }
        assert_eq!(
            path("Work/&AOk-t&AOk-//a\tb", Some('/')),
            ["Work", "été", "a b"]
        );
        assert_eq!(path("a/b", None), ["a/b"]);
    }

    #[test]
    fn what_folders_are_for() {
        for (name, role) in [
            ("Sent Items", Some(Role::Sent)),
            ("Gesendete Objekte", Some(Role::Sent)),
            ("Отправленные", Some(Role::Sent)),
            ("Deleted Messages", Some(Role::Trash)),
            ("Spam", Some(Role::Junk)),
            ("Éléments envoyés", Some(Role::Sent)),
            ("Sent to print", None),
        ] {
            assert_eq!(known_name(name), role, "{name}");
        }
        for (_, names) in KNOWN {
            for name in names {
                assert_eq!(name.to_lowercase(), *name);
            }
        }
    }

    proptest! {
        #[test]
        fn nothing_breaks_it(text in "[&,+A-Za-z0-9/-]{0,40}", any in "\\PC{0,40}") {
            let _ = path(&text, Some('/'));
            prop_assert!(path(&any, Some('.')).iter().all(|part| !part.chars().any(char::is_control)));
        }
    }
}
