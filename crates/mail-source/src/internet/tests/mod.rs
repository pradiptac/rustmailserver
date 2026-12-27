//! Against servers that behave well and badly, over real connections with encryption.

mod fake;
mod real;

use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicUsize, Ordering},
};

use rustls::pki_types::pem::PemObject;
use time::macros::datetime;

use self::fake::{Kind, Message, PASSWORD, Shared, State, TOKEN, Trouble, start};
use super::*;
use crate::{Folder, Label, Limit, MessageId, MessageProblem, Role, Secret, SignInProblem};

const HOST: &str = "mail.old.example";

/// Gives one answer after the other, and the last one from then on.
struct Answers {
    answers: Vec<Vec<SocketAddr>>,
    asked: Arc<AtomicUsize>,
}

#[async_trait]
impl LooksUp for Answers {
    async fn look_up(&self, _: &str, _: u16) -> std::io::Result<Vec<SocketAddr>> {
        let at = self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(self.answers[at.min(self.answers.len() - 1)].clone())
    }
}

fn settings() -> Settings {
    let ca = include_bytes!("certificate/ca.crt");
    Settings {
        limits: Limits::default(),
        allowed_networks: vec!["127.0.0.0/8".parse().unwrap()],
        authorities: vec![CertificateDer::from_pem_slice(ca).unwrap()],
    }
}

fn internet(settings: Settings, answers: Vec<Vec<SocketAddr>>) -> (Internet, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let resolver = Answers {
        answers,
        asked: Arc::clone(&asked),
    };
    let internet = Internet::with_resolver(settings, Box::new(resolver)).unwrap();
    (internet, asked)
}

fn sign_in(secret: Secret) -> SignIn {
    SignIn {
        user: "anna@old.example".into(),
        secret,
    }
}

fn password() -> SignIn {
    sign_in(Secret::Password(PASSWORD.into()))
}

fn sasl() -> String {
    crate::imap::xoauth2("anna@old.example", TOKEN).unwrap()
}

fn server(kind: Kind, at_once: bool, host: &str) -> Server {
    let protocol = match kind {
        Kind::Imap => Protocol::Imap,
        Kind::Pop3 => Protocol::Pop3,
    };
    let [(encrypted, _), (plain, _)] = protocol.ports();
    Server {
        protocol,
        host: host.into(),
        port: if at_once { encrypted } else { plain },
    }
}

struct Case {
    kind: Kind,
    at_once: bool,
    limits: Limits,
    state: State,
    sign_in: SignIn,
}

impl Case {
    fn new(kind: Kind, trouble: Trouble) -> Self {
        Self {
            kind,
            at_once: true,
            limits: Limits::default(),
            state: State {
                trouble,
                ..State::default()
            },
            sign_in: password(),
        }
    }

    async fn connect(self) -> (Result<Box<dyn Mailbox>, SourceError>, Shared) {
        let (address, shared) = start(self.kind, self.at_once, self.state).await;
        let settings = Settings {
            limits: self.limits,
            ..settings()
        };
        let (internet, _) = internet(settings, vec![vec![address]]);
        let server = server(self.kind, self.at_once, HOST);
        (internet.connect(&server, &self.sign_in).await, shared)
    }

    async fn open(self) -> (Box<dyn Mailbox>, Folder, Shared) {
        let (mailbox, shared) = self.connect().await;
        let mut mailbox = mailbox.unwrap();
        let folder = mailbox.folders().await.unwrap().remove(0);
        mailbox.open(&folder).await.unwrap();
        (mailbox, folder, shared)
    }

    /// The error of reading everything.
    async fn fails(self) -> SourceError {
        let (mailbox, _) = self.connect().await;
        let mut mailbox = mailbox.unwrap();
        let work = async {
            let folder = mailbox.folders().await?.remove(0);
            mailbox.open(&folder).await?;
            let ids = ids(&mailbox.list(None, 100).await?);
            mailbox.fetch(&ids).await
        };
        work.await.unwrap_err()
    }
}

fn ids(listed: &[crate::Listed]) -> Vec<MessageId> {
    listed.iter().map(|message| message.id.clone()).collect()
}

const BOTH: [Kind; 2] = [Kind::Imap, Kind::Pop3];

async fn reads_all(kind: Kind, at_once: bool, secret: Secret) {
    let case = Case {
        at_once,
        sign_in: sign_in(secret),
        ..Case::new(kind, Trouble::None)
    };
    let messages = case.state.messages.clone();
    let (mut mailbox, _, shared) = case.open().await;
    let first = mailbox.list(None, 2).await.unwrap();
    assert_eq!(first.len(), 2);
    let second = mailbox.list(Some(&first[1].id), 2).await.unwrap();
    assert_eq!(second.len(), 1);
    let rest = mailbox.list(Some(&second[0].id), 2).await.unwrap();
    assert!(rest.is_empty());
    let all = ids(&[first, second].concat());
    let (wanted, date) = match kind {
        Kind::Pop3 => (
            ["id-10", "id-20", "id-20 2"].map(|id| MessageId::Uidl(id.into())),
            datetime!(2003-07-01 10:52:33 UTC),
        ),
        Kind::Imap => (
            [10, 20, 30].map(MessageId::Uid),
            datetime!(2003-07-01 10:52:37 +2),
        ),
    };
    assert_eq!(all, wanted);
    let dates = mailbox.dates(&all).await.unwrap();
    assert_eq!(dates[2].1, Some(date));
    let fetched = mailbox.fetch(&all).await.unwrap();
    for (message, wanted) in fetched.iter().zip(&messages) {
        assert_eq!(message.content.as_ref().unwrap(), &wanted.content);
    }
    mailbox.close().await;
    // The fake may still be writing it down.
    let mut commands = String::new();
    for _ in 0..100 {
        commands = shared.lock().unwrap().commands.join("\n");
        if commands.ends_with("LOGOUT") || commands.ends_with("QUIT") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(commands.ends_with("LOGOUT") || commands.ends_with("QUIT"));
    for word in ["STORE", "DELE", "EXPUNGE", "SELECT", "BODY[]"] {
        assert!(!commands.contains(word), "{commands}");
    }
}

#[tokio::test]
async fn a_mailbox_is_read_and_nothing_changed() {
    for kind in BOTH {
        for at_once in [true, false] {
            reads_all(kind, at_once, Secret::Password(PASSWORD.into())).await;
            reads_all(kind, at_once, Secret::Token(TOKEN.into())).await;
        }
    }
}

#[tokio::test]
async fn an_empty_mailbox_is_empty() {
    for kind in BOTH {
        let mut case = Case::new(kind, Trouble::None);
        case.state.messages.clear();
        let (mut mailbox, folder, _) = case.open().await;
        assert_eq!(mailbox.open(&folder).await.unwrap().messages, 0);
        assert!(mailbox.list(None, 5).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn trouble_is_never_an_empty_mailbox() {
    let line = SourceError::TooMuch(Limit::Line);
    for (kind, trouble, error) in [
        (Kind::Imap, Trouble::EndlessLine, line.clone()),
        (Kind::Pop3, Trouble::EndlessLine, line),
        (
            Kind::Imap,
            Trouble::EndlessAnswers,
            SourceError::TooMuch(Limit::Folders),
        ),
        (
            Kind::Pop3,
            Trouble::EndlessAnswers,
            SourceError::TooMuch(Limit::Bytes),
        ),
        (Kind::Imap, Trouble::Throttles, SourceError::Throttled),
        (Kind::Pop3, Trouble::Throttles, SourceError::Throttled),
        (Kind::Imap, Trouble::SaysGoodbye, SourceError::Throttled),
        (Kind::Imap, Trouble::Cuts, SourceError::Lost),
        (Kind::Pop3, Trouble::Cuts, SourceError::Lost),
        (Kind::Imap, Trouble::LeavesOneOut, SourceError::Protocol),
        (Kind::Pop3, Trouble::LeavesOneOut, SourceError::Protocol),
        (Kind::Imap, Trouble::SaysNothing, SourceError::Protocol),
    ] {
        let found = Case::new(kind, trouble).fails().await;
        assert_eq!(found, error, "{kind:?} {trouble:?}");
    }
}

#[tokio::test]
async fn one_broken_message_does_not_stop_the_others() {
    for kind in BOTH {
        let (mut mailbox, _, _) = Case::new(kind, Trouble::SecondIsBroken).open().await;
        let all = ids(&mailbox.list(None, 5).await.unwrap());
        let fetched = mailbox.fetch(&all).await.unwrap();
        assert!(fetched[0].content.is_ok() && fetched[2].content.is_ok());
        assert_eq!(fetched[1].content, Err(MessageProblem::Unreadable));

        // But if none can be read, it is the server.
        let mut case = Case::new(kind, Trouble::AllAreBroken);
        let message = case.state.messages[0].clone();
        case.state.messages = (1..=9)
            .map(|uid| Message {
                uid,
                ..message.clone()
            })
            .collect();
        assert_eq!(case.fails().await, SourceError::Protocol);
    }
}

#[tokio::test]
async fn deleted_messages_are_gone_and_big_ones_stay_there() {
    let (mut mailbox, _, shared) = Case::new(Kind::Imap, Trouble::None).open().await;
    let all = ids(&mailbox.list(None, 5).await.unwrap());
    shared.lock().unwrap().messages.remove(1);
    let fetched = mailbox.fetch(&all).await.unwrap();
    assert_eq!(fetched[1].content, Err(MessageProblem::Gone));
    assert!(fetched[2].content.is_ok());

    for kind in BOTH {
        for trouble in [Trouble::None, Trouble::WrongSize] {
            let mut case = Case::new(kind, trouble);
            case.limits.message_bytes = 1000;
            case.state.messages[1].content =
                format!("a: b\r\n\r\n{}\r\n", "x".repeat(2000)).into_bytes();
            let (mut mailbox, _, _) = case.open().await;
            let all = ids(&mailbox.list(None, 5).await.unwrap());
            let fetched = mailbox.fetch(&all).await.unwrap();
            assert_eq!(fetched[1].content, Err(MessageProblem::TooBig));
            assert!(fetched[2].content.is_ok(), "{kind:?} {trouble:?}");
        }
    }
}

#[tokio::test]
async fn numbers_can_begin_anew() {
    let (mut mailbox, folder, shared) = Case::new(Kind::Imap, Trouble::None).open().await;
    assert_eq!(mailbox.open(&folder).await.unwrap().generation, 7);
    shared.lock().unwrap().generation = 8;
    assert_eq!(mailbox.open(&folder).await.unwrap().generation, 8);
    let gone = Folder {
        name: "gone".into(),
        ..folder
    };
    let error = mailbox.open(&gone).await.unwrap_err();
    assert_eq!(error, SourceError::FolderGone);
}

/// Review for loss of mail in phase 12, fails: only a folder that is not there is gone.
#[tokio::test]
async fn review_a_folder_that_is_refused_is_not_gone() {
    let mut wrong = Vec::new();
    for name in ["damaged", "refused", "noperm"] {
        let (mut mailbox, folder, _) = Case::new(Kind::Imap, Trouble::None).open().await;
        let folder = Folder {
            name: name.into(),
            ..folder
        };
        if mailbox.open(&folder).await.unwrap_err() == SourceError::FolderGone {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "taken for gone: {wrong:?}");
}

#[tokio::test]
async fn too_many_messages_are_refused() {
    for kind in BOTH {
        let mut case = Case::new(kind, Trouble::None);
        case.limits.messages = 2;
        let error = case.fails().await;
        assert_eq!(error, SourceError::TooMuch(Limit::Messages));
    }
}

#[tokio::test]
async fn google_gives_each_message_once() {
    let mut case = Case::new(Kind::Imap, Trouble::None);
    case.state.capabilities = "IMAP4rev1 X-GM-EXT-1 SPECIAL-USE";
    case.state.list = vec![
        "(\\HasNoChildren) \"/\" \"INBOX\"",
        "(\\HasChildren \\Noselect) \"/\" \"[Gmail]\"",
        "(\\HasNoChildren \\Trash) \"/\" \"[Gmail]/Papierkorb\"",
        "(\\All \\HasNoChildren) \"/\" \"[Gmail]/Alle Nachrichten\"",
        "(\\HasNoChildren) \"/\" \"Projects/2024\"",
        "(\\HasNoChildren \\Junk) \"/\" \"[Gmail]/Spam\"",
    ];
    case.state.messages[0].labels =
        "\"\\\\Inbox\" \"\\\\Important\" \"Projects/2024\" {5}\r\na\"b\\c";
    case.state.messages[1].labels = "\"\\\\Sent\" \"\\\\Starred\" &AOk-t&AOk-";
    let mut hidden = Case::new(Kind::Imap, Trouble::None);
    hidden.state = State {
        list: case.state.list[..3].to_vec(),
        ..case.state.clone()
    };

    let mut mailbox = case.connect().await.0.unwrap();
    let folders = mailbox.folders().await.unwrap();
    let roles: Vec<_> = folders.iter().filter_map(|folder| folder.role).collect();
    assert_eq!(roles, [Role::AllMail, Role::Junk, Role::Trash]);
    mailbox.open(&folders[0]).await.unwrap();
    let listed = mailbox.list(None, 5).await.unwrap();
    let own = |path: &[&str]| Label::Own(path.iter().map(|part| (*part).to_owned()).collect());
    assert_eq!(
        listed[0].labels,
        [
            Label::Role(Role::Inbox),
            Label::Important,
            own(&["Projects", "2024"]),
            own(&["a\"b\\c"])
        ]
    );
    assert_eq!(
        listed[1].labels,
        [
            Label::Role(Role::Sent),
            Label::Starred,
            own(&["\u{e9}t\u{e9}"])
        ]
    );
    assert!(listed[2].labels.is_empty());

    let mut mailbox = hidden.connect().await.0.unwrap();
    let error = mailbox.folders().await.unwrap_err();
    assert_eq!(error, SourceError::AllMailHidden);
}

async fn folders_of(list: Vec<&'static str>) -> Vec<(String, Option<Role>)> {
    let mut case = Case::new(Kind::Imap, Trouble::None);
    case.state.list = list;
    let mut mailbox = case.connect().await.0.unwrap();
    let found = mailbox.folders().await.unwrap();
    let found = found
        .iter()
        .map(|folder| (folder.path.join("/"), folder.role));
    found.collect()
}

fn wanted(folders: &[(&str, Option<Role>)]) -> Vec<(String, Option<Role>)> {
    let folders = folders
        .iter()
        .map(|(path, role)| ((*path).to_owned(), *role));
    folders.collect()
}

#[tokio::test]
async fn folders_of_other_servers() {
    // Dovecot with roles.
    let found = folders_of(vec![
        "(\\HasNoChildren \\Sent) \"/\" \"Sent Messages\"",
        "(\\HasNoChildren) \"/\" Sent",
        "(\\HasChildren) \"/\" Work",
        "(\\HasNoChildren) \"/\" \"Work/&AOk-t&AOk-\"",
        "(\\HasNoChildren) \"/\" INBOX",
    ])
    .await;
    assert_eq!(
        found,
        wanted(&[
            ("INBOX", Some(Role::Inbox)),
            ("Sent Messages", Some(Role::Sent)),
            ("Sent", None),
            ("Work", None),
            ("Work/\u{e9}t\u{e9}", None),
        ])
    );
    // Courier: everything below the inbox.
    let found = folders_of(vec![
        "(\\HasChildren) \".\" \"INBOX\"",
        "(\\HasNoChildren) \".\" \"INBOX.Trash\"",
        "(\\HasNoChildren) \".\" \"INBOX.Projects.2024\"",
    ])
    .await;
    assert_eq!(
        found,
        wanted(&[
            ("INBOX", Some(Role::Inbox)),
            ("Trash", Some(Role::Trash)),
            ("Projects/2024", None),
        ])
    );
    // A name in UTF-8, one as a literal, one of somebody else, and no inbox.
    let found = folders_of(vec![
        "(\\Noselect) \"/\" Top",
        "() \"/\" \"Entw\u{fc}rfe\"",
        "() NIL {4}\r\na/\"b",
        "() \"/\" \"Shared Folders/Bob\"",
    ])
    .await;
    assert_eq!(
        found,
        wanted(&[
            ("INBOX", Some(Role::Inbox)),
            ("Entw\u{fc}rfe", Some(Role::Drafts)),
            ("a/\"b", None),
        ])
    );
}

#[tokio::test]
async fn exchange_shows_more_than_mail() {
    let state = State {
        list: vec![
            "(\\HasNoChildren) \"/\" Calendar",
            "() \"/\" INBOX",
            "() \"/\" \"Sent Items\"",
        ],
        ..State::default()
    };
    let (address, _) = start(Kind::Imap, true, state).await;
    // The certificate has another name than Exchange, so by hand.
    let (internet, _) = internet(settings(), vec![vec![address]]);
    let stream = internet.reach(HOST, 993).await.unwrap();
    let stream = internet.encrypt(HOST, stream).await.unwrap();
    let imap = Imap::greet(stream, Limits::default(), true).await.unwrap();
    let mut imap = imap.sign_in(&password()).await.unwrap();
    let folders = imap.folders().await.unwrap();
    let roles: Vec<_> = folders.iter().map(|folder| folder.role).collect();
    assert_eq!(roles, [Some(Role::Inbox), Some(Role::Sent)]);
}

#[tokio::test]
async fn refused_sign_ins() {
    use SignInProblem::{AppPasswordNeeded, NoWay, NotPermitted, Refused, SwitchedOff};
    for (kind, text, error) in [
        (
            Kind::Imap,
            "NO [ALERT] Application-specific password required",
            SourceError::SignIn(AppPasswordNeeded),
        ),
        (
            Kind::Imap,
            "NO IMAP access is disabled",
            SourceError::SignIn(SwitchedOff),
        ),
        (
            Kind::Imap,
            "NO [UNAVAILABLE] try again",
            SourceError::Throttled,
        ),
        (Kind::Imap, "BAD no", SourceError::SignIn(Refused)),
        (Kind::Pop3, "[IN-USE] locked", SourceError::Throttled),
        (Kind::Pop3, "[AUTH] wrong", SourceError::SignIn(Refused)),
    ] {
        let (mailbox, _) = Case::new(kind, Trouble::RefusesSignIn(text))
            .connect()
            .await;
        assert_eq!(mailbox.err(), Some(error), "{text}");
    }
    for kind in BOTH {
        for (secret, error) in [
            (Secret::Password("wrong".into()), Refused),
            // Would be a second command.
            (Secret::Password("a\r\nDELE 1".into()), Refused),
            (Secret::Token("wrong".into()), NotPermitted),
        ] {
            let case = Case {
                sign_in: sign_in(secret),
                ..Case::new(kind, Trouble::None)
            };
            let found = case.connect().await.0.err();
            assert_eq!(found, Some(SourceError::SignIn(error)));
        }
    }
    let mut case = Case::new(Kind::Imap, Trouble::None);
    case.state.capabilities = "IMAP4rev1 LOGINDISABLED";
    let found = case.connect().await.0.err();
    assert_eq!(found, Some(SourceError::SignIn(NoWay)));
}

#[tokio::test]
async fn nothing_is_said_without_encryption() {
    for kind in BOTH {
        for (trouble, error) in [
            (Trouble::NoEncryption, SourceError::NoEncryption),
            (Trouble::Injects, SourceError::Protocol),
        ] {
            let case = Case {
                at_once: false,
                ..Case::new(kind, trouble)
            };
            let (mailbox, shared) = case.connect().await;
            assert_eq!(mailbox.err(), Some(error));
            assert_eq!(shared.lock().unwrap().commands.len(), 1);
        }
        // Speaks plainly on the port that is encrypted from the first byte.
        let (address, shared) = start(kind, false, State::default()).await;
        let (internet, _) = internet(settings(), vec![vec![address]]);
        let encrypted = server(kind, true, HOST);
        let found = internet.connect(&encrypted, &password()).await.err();
        assert_eq!(found, Some(SourceError::NoEncryption));
        let said = shared.lock().unwrap().commands.join("\n");
        assert!(!said.contains("LOGIN") && !said.contains("USER"));
    }
}

#[tokio::test]
async fn a_wrong_certificate_says_whose_it_is() {
    let (address, _) = start(Kind::Imap, true, State::default()).await;
    let (known, _) = internet(settings(), vec![vec![address]]);
    let other = server(Kind::Imap, true, "mail.other.example");
    let names = vec![HOST.to_owned(), "*.hosting.example".to_owned()];
    let found = known.connect(&other, &password()).await.err();
    assert_eq!(found, Some(SourceError::Certificate { names }));

    let nobody = Settings {
        authorities: Vec::new(),
        ..settings()
    };
    let (unknown, _) = internet(nobody, vec![vec![address]]);
    let right = server(Kind::Imap, true, HOST);
    let found = unknown.connect(&right, &password()).await.err();
    assert_eq!(found, Some(SourceError::Certificate { names: Vec::new() }));
}

#[tokio::test]
async fn a_second_answer_of_dns_is_never_used() {
    let (address, _) = start(Kind::Imap, true, State::default()).await;
    let elsewhere = SocketAddr::from(([10, 0, 0, 1], 993));
    let wanted = server(Kind::Imap, true, HOST);
    let refused = Some(SourceError::Address(AddressProblem::Internal));

    // One connection asks once, and each further one is checked anew.
    let (changes, asked) = internet(settings(), vec![vec![address], vec![elsewhere]]);
    assert!(changes.connect(&wanted, &password()).await.is_ok());
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(changes.connect(&wanted, &password()).await.err(), refused);

    // One wrong address among good ones.
    let (mixed, _) = internet(settings(), vec![vec![address, elsewhere]]);
    assert_eq!(mixed.connect(&wanted, &password()).await.err(), refused);

    // A real platform allows no network.
    let strict = Settings {
        allowed_networks: Vec::new(),
        ..settings()
    };
    let (strict, _) = internet(strict, vec![vec![address]]);
    assert_eq!(strict.connect(&wanted, &password()).await.err(), refused);
}

#[tokio::test]
async fn our_own_servers_are_refused() {
    let (address, shared) = start(Kind::Imap, true, State::default()).await;
    let (internet, _) = internet(settings(), vec![vec![address]]);
    internet.set_own_addresses(vec![Ipv4Addr::LOCALHOST.to_ipv6_mapped().into()]);
    let wanted = server(Kind::Imap, true, HOST);
    let found = internet.connect(&wanted, &password()).await.err();
    assert_eq!(found, Some(SourceError::Address(AddressProblem::Own)));
    assert!(shared.lock().unwrap().commands.is_empty());
}

#[tokio::test]
async fn other_ports_and_names_are_refused_before_dns() {
    let (internet, asked) = internet(settings(), vec![Vec::new()]);
    for (protocol, host, port) in [
        (Protocol::Imap, HOST, 25),
        (Protocol::Imap, HOST, 995),
        (Protocol::Pop3, HOST, 993),
        (Protocol::Imap, "127.0.0.1", 993),
        (Protocol::Imap, "[::1]", 993),
        (Protocol::Imap, "localhost", 993),
    ] {
        let server = Server {
            protocol,
            host: host.into(),
            port,
        };
        let found = internet.connect(&server, &password()).await.err();
        let invalid = SourceError::Address(AddressProblem::Invalid);
        assert_eq!(found, Some(invalid), "{host}:{port}");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    let wanted = server(Kind::Imap, true, HOST);
    let found = internet.connect(&wanted, &password()).await.err();
    assert_eq!(found, Some(SourceError::Address(AddressProblem::Unknown)));
}

/// Found in the security review of phase 12. Whoever calls `fetch` chooses by the sizes that the
/// server says, and the worker has 1 GB for all its mailboxes.
#[tokio::test]
async fn a_server_that_lies_about_sizes_does_not_fill_the_memory() {
    const MESSAGE: usize = 900_000;
    for kind in BOTH {
        let mut case = Case::new(kind, Trouble::WrongSize);
        case.limits.message_bytes = 1_000_000;
        let content = format!("a: b\r\n\r\n{}\r\n", "x".repeat(998) + "\r\n").into_bytes();
        let content = [&content[..], &b"y\r\n".repeat(MESSAGE / 3)].concat();
        case.state.messages = (1..=12)
            .map(|uid| Message {
                uid,
                content: content.clone(),
                flags: "",
                labels: "",
            })
            .collect();
        let (mut mailbox, _, _) = case.open().await;
        let listed = mailbox.list(None, 50).await.unwrap();
        assert!(listed.iter().all(|message| message.bytes == 1));
        // An error is fine, and so is a part of them.
        let fetched = mailbox.fetch(&ids(&listed)).await.unwrap_or_default();
        let bytes: usize = fetched
            .iter()
            .filter_map(|one| one.content.as_ref().ok().map(Vec::len))
            .sum();
        assert!(
            bytes <= 3_000_000,
            "{kind:?}: {bytes} bytes in memory at once"
        );
    }
}
