//! Against a real mail server, for which there is no place in the usual tests. It must have
//! a mailbox that somebody else has read as well, so that both can be compared:
//!
//! - `REAL_MAIL_ADDRESS`: its address, `REAL_MAIL_CA`: PEM file of its authority. It must
//!   have a certificate for `mail.old.example`.
//! - `REAL_MAIL_EXPECTED`: a folder with `list.json`: `user`, `password`, and in `folders` for
//!   each path (`A/B`) the messages as `{"uid", "size", "seen", "flagged", "at", "file"}`, and
//!   in `pop3` the files of the inbox. Each file has the content of a message.

use std::{collections::BTreeMap, env, fs, path::PathBuf};

use serde_json::Value;

use super::*;

struct Expected {
    folder: PathBuf,
    list: Value,
}

impl Expected {
    fn load() -> Self {
        let folder = PathBuf::from(env::var("REAL_MAIL_EXPECTED").unwrap());
        let list = fs::read(folder.join("list.json")).unwrap();
        let list = serde_json::from_slice(&list).unwrap();
        Self { folder, list }
    }
    fn content(&self, name: &Value) -> Vec<u8> {
        fs::read(self.folder.join(name.as_str().unwrap())).unwrap()
    }
    fn sign_in(&self, password: &str) -> SignIn {
        SignIn {
            user: self.list["user"].as_str().unwrap().into(),
            secret: Secret::Password(password.into()),
        }
    }
    fn password(&self) -> SignIn {
        self.sign_in(self.list["password"].as_str().unwrap())
    }
}

fn real(protocol: Protocol, at_once: bool) -> (Internet, Server) {
    let address: IpAddr = env::var("REAL_MAIL_ADDRESS").unwrap().parse().unwrap();
    let ca = fs::read(env::var("REAL_MAIL_CA").unwrap()).unwrap();
    let settings = Settings {
        limits: Limits::default(),
        allowed_networks: vec![address.into()],
        authorities: vec![CertificateDer::from_pem_slice(&ca).unwrap()],
    };
    let kind = match protocol {
        Protocol::Imap => Kind::Imap,
        Protocol::Pop3 => Kind::Pop3,
    };
    let server = server(kind, at_once, HOST);
    let to = SocketAddr::new(address, server.port);
    (internet(settings, vec![vec![to]]).0, server)
}

/// Everything in the open folder, few at a time.
async fn read_all(mailbox: &mut dyn Mailbox) -> Vec<(crate::Listed, Vec<u8>)> {
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let listed = mailbox.list(after.as_ref(), 70).await.unwrap();
        let Some(last) = listed.last() else {
            return all;
        };
        after = Some(last.id.clone());
        let ids: Vec<MessageId> = listed.iter().map(|one| one.id.clone()).collect();
        let fetched = mailbox.fetch(&ids).await.unwrap();
        assert_eq!(fetched.len(), ids.len());
        for (one, fetched) in listed.into_iter().zip(fetched) {
            assert_eq!(one.id, fetched.id);
            all.push((one, fetched.content.unwrap()));
        }
    }
}

#[tokio::test]
#[ignore = "needs a mail server"]
async fn imap_brings_what_another_program_sees() {
    let expected = Expected::load();
    for at_once in [true, false] {
        let (internet, server) = real(Protocol::Imap, at_once);
        let mut mailbox = internet
            .connect(&server, &expected.password())
            .await
            .unwrap();
        let mut seen = BTreeMap::new();
        for folder in mailbox.folders().await.unwrap() {
            let opened = mailbox.open(&folder).await.unwrap();
            let messages = read_all(mailbox.as_mut()).await;
            assert_eq!(opened.messages, messages.len());
            println!(
                "{at_once} {:?} {:?} {}",
                folder.path,
                folder.role,
                messages.len()
            );
            seen.insert(folder.path.join("/"), messages);
        }
        let wanted = expected.list["folders"].as_object().unwrap();
        assert_eq!(
            seen.keys().collect::<Vec<_>>(),
            wanted.keys().collect::<Vec<_>>()
        );
        for (path, messages) in seen {
            let wanted = wanted[&path].as_array().unwrap();
            assert_eq!(messages.len(), wanted.len(), "{path}");
            for ((listed, content), wanted) in messages.iter().zip(wanted) {
                let uid = u32::try_from(wanted["uid"].as_u64().unwrap()).unwrap();
                assert_eq!(listed.id, MessageId::Uid(uid), "{path}");
                assert_eq!(listed.bytes, wanted["size"].as_u64().unwrap());
                assert_eq!(listed.flags.seen, wanted["seen"].as_bool().unwrap());
                assert_eq!(listed.flags.flagged, wanted["flagged"].as_bool().unwrap());
                let at = listed.date.unwrap().unix_timestamp();
                assert_eq!(at, wanted["at"].as_i64().unwrap(), "{path} {uid}");
                assert!(
                    *content == expected.content(&wanted["file"]),
                    "{path} {uid}"
                );
            }
        }
        mailbox.close().await;
    }
}

#[tokio::test]
#[ignore = "needs a mail server"]
async fn pop3_brings_the_inbox() {
    let expected = Expected::load();
    for at_once in [true, false] {
        let (internet, server) = real(Protocol::Pop3, at_once);
        let mut mailbox = internet
            .connect(&server, &expected.password())
            .await
            .unwrap();
        let folders = mailbox.folders().await.unwrap();
        assert_eq!(folders.len(), 1);
        mailbox.open(&folders[0]).await.unwrap();
        let messages = read_all(mailbox.as_mut()).await;
        let wanted = expected.list["pop3"].as_array().unwrap();
        println!("{at_once} {}", messages.len());
        assert_eq!(messages.len(), wanted.len());
        for ((listed, content), wanted) in messages.iter().zip(wanted) {
            assert!(*content == expected.content(wanted), "{:?}", listed.id);
        }
        let ids: Vec<MessageId> = messages.iter().map(|one| one.0.id.clone()).collect();
        let dates = mailbox.dates(&ids[..5]).await.unwrap();
        assert!(dates.iter().all(|(_, date)| date.is_some()), "{dates:?}");
        mailbox.close().await;
    }
}

#[tokio::test]
#[ignore = "needs a mail server"]
async fn a_wrong_password_is_refused() {
    let expected = Expected::load();
    for protocol in [Protocol::Imap, Protocol::Pop3] {
        let (internet, server) = real(protocol, true);
        let wrong = expected.sign_in("not-the-password");
        let error = internet.connect(&server, &wrong).await.err().unwrap();
        println!("{protocol:?} {error:?}");
        assert!(matches!(error, SourceError::SignIn(SignInProblem::Refused)));
    }
}
