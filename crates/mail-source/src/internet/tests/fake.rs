//! An IMAP and a POP3 server that behave as they are told to.

use std::{
    collections::BTreeSet,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

use crate::wire::Stream;

pub const PASSWORD: &str = "pass\"wo\\rd \u{e9}";
pub const TOKEN: &str = "token-of-microsoft";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trouble {
    #[default]
    None,
    /// A line that never ends, as the answer to a list.
    EndlessLine,
    /// Untagged answers without end.
    EndlessAnswers,
    /// NO to every message, with "try again".
    Throttles,
    /// The same as a farewell.
    SaysGoodbye,
    /// In the middle of a message.
    Cuts,
    /// OK, but one message less than there are.
    LeavesOneOut,
    /// OK, but nothing in front of it.
    SaysNothing,
    /// NO if several messages are asked for, or the second one.
    SecondIsBroken,
    /// NO to each message.
    AllAreBroken,
    /// The content is longer than it was said to be.
    WrongSize,
    /// No encryption on the port for it.
    NoEncryption,
    /// Goes on talking behind the go-ahead for encryption.
    Injects,
    RefusesSignIn(&'static str),
}

#[derive(Clone, Debug)]
pub struct Message {
    pub uid: u32,
    pub content: Vec<u8>,
    pub flags: &'static str,
    pub labels: &'static str,
}

#[derive(Clone, Debug)]
pub struct State {
    pub trouble: Trouble,
    pub capabilities: &'static str,
    pub list: Vec<&'static str>,
    pub generation: u32,
    pub messages: Vec<Message>,
    /// What was said to the server, but not the secrets.
    pub commands: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            trouble: Trouble::None,
            capabilities: "IMAP4rev1 LITERAL+ AUTH=XOAUTH2",
            list: vec!["(\\HasNoChildren) \"/\" INBOX"],
            generation: 7,
            messages: (1..=3)
                .map(|number| Message {
                    uid: number * 10,
                    content: format!(
                        "Received: by x; Tue, 1 Jul 2003 10:52:3{number} +0000\r\nSubject: {number}\r\n\r\n.\r\n..two\r\n"
                    )
                    .into_bytes(),
                    flags: "\\Seen",
                    labels: "",
                })
                .collect(),
            commands: Vec::new(),
        }
    }
}

pub type Shared = Arc<Mutex<State>>;

fn acceptor() -> TlsAcceptor {
    let certificate = include_bytes!("certificate/server.crt");
    let key = include_bytes!("certificate/server.key");
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(certificate).unwrap()],
            PrivateKeyDer::from_pem_slice(key).unwrap(),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Imap,
    Pop3,
}

/// Runs until the test ends. Without `at_once` the encryption begins when asked for.
pub async fn start(kind: Kind, at_once: bool, state: State) -> (SocketAddr, Shared) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = Arc::new(Mutex::new(state));
    let shared = Arc::clone(&state);
    let acceptor = acceptor();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (acceptor, state) = (acceptor.clone(), Arc::clone(&state));
            tokio::spawn(async move {
                let stream: Box<dyn Stream> = if at_once {
                    match acceptor.accept(stream).await {
                        Ok(stream) => Box::new(stream),
                        Err(_) => return,
                    }
                } else {
                    Box::new(stream)
                };
                let session = Session {
                    stream: BufReader::new(stream),
                    encrypted: at_once,
                    state,
                };
                // Ends when the other side goes.
                let _ = match kind {
                    Kind::Imap => session.imap(acceptor).await,
                    Kind::Pop3 => session.pop3(acceptor).await,
                };
            });
        }
    });
    (address, shared)
}

struct Session {
    stream: BufReader<Box<dyn Stream>>,
    encrypted: bool,
    state: Shared,
}

impl Session {
    async fn say(&mut self, text: impl AsRef<[u8]>) -> std::io::Result<()> {
        self.stream.write_all(text.as_ref()).await?;
        self.stream.flush().await
    }

    async fn hear(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        if self.stream.read_line(&mut line).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        assert!(line.ends_with("\r\n"), "{line:?}");
        line.truncate(line.len() - 2);
        Ok(line)
    }

    fn note(&self, text: &str) {
        self.state.lock().unwrap().commands.push(text.to_owned());
    }

    fn now(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    async fn encrypt(mut self, acceptor: &TlsAcceptor) -> std::io::Result<Self> {
        self.stream = BufReader::new(Box::new(acceptor.accept(self.stream.into_inner()).await?));
        self.encrypted = true;
        Ok(self)
    }

    async fn endless(&mut self, text: &[u8]) -> std::io::Result<()> {
        loop {
            self.stream.write_all(&text.repeat(1000)).await?;
        }
    }

    /// The arguments of a LOGIN: in quotes or as literals.
    async fn arguments(&mut self, mut line: String) -> std::io::Result<Vec<String>> {
        let mut found = Vec::new();
        loop {
            let mut rest = line.trim_start().to_owned();
            if let Some(size) = rest.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                self.say("+ go on\r\n").await?;
                let mut text = vec![0; size.parse().unwrap()];
                self.stream.read_exact(&mut text).await?;
                found.push(String::from_utf8(text).unwrap());
                line = self.hear().await?;
            } else if rest.starts_with('"') {
                rest.remove(0);
                let mut text = String::new();
                loop {
                    match rest.remove(0) {
                        '"' => break,
                        '\\' => text.push(rest.remove(0)),
                        letter => text.push(letter),
                    }
                }
                found.push(text);
                line = rest;
            } else {
                assert!(rest.is_empty(), "{rest}");
                return Ok(found);
            }
        }
    }

    async fn imap(mut self, acceptor: TlsAcceptor) -> std::io::Result<()> {
        self.say("* OK hello {5}\r\n").await?;
        loop {
            let line = self.hear().await?;
            let state = self.now();
            let (tag, command) = line.split_once(' ').unwrap();
            let word = command.split(' ').next().unwrap();
            let secret = ["LOGIN", "AUTHENTICATE"].contains(&word);
            self.note(if secret { word } else { command });
            let mut end = "OK done";
            match word {
                "STARTTLS" if state.trouble == Trouble::NoEncryption => end = "NO never",
                "STARTTLS" if state.trouble == Trouble::Injects => {
                    let text = format!("{tag} OK go\r\n* OK [CAPABILITY] trust me\r\n");
                    self.say(text).await?;
                    return Ok(());
                }
                "STARTTLS" => {
                    self.say(format!("{tag} OK go\r\n")).await?;
                    self = self.encrypt(&acceptor).await?;
                    continue;
                }
                _ if !self.encrypted => end = "BAD encrypt first",
                "CAPABILITY" => {
                    let text = format!("* CAPABILITY {}\r\n", state.capabilities);
                    self.say(text).await?;
                }
                "LOGIN" => {
                    let rest = command.split_once(' ').unwrap().1.to_owned();
                    let given = self.arguments(rest).await?;
                    if let Trouble::RefusesSignIn(why) = state.trouble {
                        end = why;
                    } else if given != ["anna@old.example", PASSWORD] {
                        end = "NO [AUTHENTICATIONFAILED] Invalid credentials";
                    }
                }
                "AUTHENTICATE" => {
                    self.say("+ \r\n").await?;
                    let given = self.hear().await?;
                    if given != super::sasl() {
                        self.say("+ eyJzdGF0dXMiOiI0MDEifQ==\r\n").await?;
                        assert_eq!(self.hear().await?, "");
                        end = "NO AUTHENTICATE failed.";
                    }
                }
                "LIST" => match state.trouble {
                    Trouble::EndlessLine => self.endless(b"* LIST () \"").await?,
                    Trouble::EndlessAnswers => self.endless(b"* LIST () \"/\" a\r\n").await?,
                    Trouble::SaysNothing => {}
                    _ => {
                        for folder in &state.list {
                            self.say(format!("* LIST {folder}\r\n")).await?;
                        }
                    }
                },
                "EXAMINE" if command.contains("gone") => end = "NO [NONEXISTENT] no such folder",
                // As Dovecot says it after an error of the disk, and Cyrus about a damaged folder.
                "EXAMINE" if command.contains("damaged") => {
                    end = "NO [SERVERBUG] Internal error occurred. Refer to server log";
                }
                "EXAMINE" if command.contains("refused") => end = "NO System I/O error",
                "EXAMINE" if command.contains("noperm") => end = "NO [NOPERM] Permission denied",
                "EXAMINE" => {
                    self.say(format!(
                        "* FLAGS (\\Seen)\r\n* {} EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY {}] x\r\n",
                        state.messages.len(),
                        state.generation
                    ))
                    .await?;
                }
                "FETCH" | "UID" => match self.fetch(&state, command).await? {
                    Some(other) => end = other,
                    None => return Ok(()),
                },
                "LOGOUT" => {
                    self.say(format!("* BYE bye\r\n{tag} OK done\r\n")).await?;
                    return Ok(());
                }
                _ => end = "BAD what?",
            }
            self.say(format!("{tag} {end}\r\n")).await?;
        }
    }

    /// `None`: cut.
    async fn fetch(
        &mut self,
        state: &State,
        command: &str,
    ) -> std::io::Result<Option<&'static str>> {
        let by_uid = command.starts_with("UID ");
        let command = command.trim_start_matches("UID ");
        let command = command.trim_start_matches("FETCH ");
        let (set, items) = command.split_once(' ').unwrap();
        let wanted: BTreeSet<u32> = set
            .split(',')
            .flat_map(|part| {
                let (from, to) = part.split_once(':').unwrap_or((part, part));
                from.parse::<u32>().unwrap()..=to.parse().unwrap()
            })
            .collect();
        let bodies = items.contains("BODY.PEEK[]");
        let mut found: Vec<(usize, &Message)> = state
            .messages
            .iter()
            .enumerate()
            .filter(|(index, message)| {
                let number = u32::try_from(index + 1).unwrap();
                wanted.contains(if by_uid { &message.uid } else { &number })
            })
            .collect();
        match state.trouble {
            Trouble::Throttles => return Ok(Some("NO [THROTTLED] try again later")),
            Trouble::SaysGoodbye if bodies => {
                self.say("* BYE Too many connections\r\n").await?;
                return Ok(None);
            }
            Trouble::AllAreBroken if bodies => return Ok(Some("NO broken")),
            Trouble::SecondIsBroken if bodies && found.iter().any(|(index, _)| *index == 1) => {
                return Ok(Some("NO [UNKNOWN-CTE] cannot read it"));
            }
            Trouble::LeavesOneOut => drop(found.pop()),
            Trouble::SaysNothing => found.clear(),
            _ => {}
        }
        for (index, message) in found {
            let number = index + 1;
            // Somebody else reads one meanwhile.
            self.say(format!(
                "* {number} FETCH (FLAGS (\\Seen))\r\n* 3 EXISTS\r\n"
            ))
            .await?;
            let mut text = format!("* {number} FETCH (UID {}", message.uid);
            if items.contains("RFC822.SIZE") {
                let size = match state.trouble {
                    Trouble::WrongSize => 1,
                    _ => message.content.len(),
                };
                text += &format!(
                    " FLAGS ({}) INTERNALDATE \" 1-Jul-2003 10:52:37 +0200\" RFC822.SIZE {size}",
                    message.flags
                );
            }
            if items.contains("X-GM-LABELS") {
                text += &format!(" X-GM-LABELS ({})", message.labels);
            }
            if bodies {
                self.say(format!("{text} BODY[] {{{}}}\r\n", message.content.len()))
                    .await?;
                if state.trouble == Trouble::Cuts {
                    self.say(&message.content[..5]).await?;
                    return Ok(None);
                }
                self.say(&message.content).await?;
                text.clear();
            }
            self.say(text + ")\r\n").await?;
        }
        Ok(Some("OK done"))
    }

    async fn pop3(mut self, acceptor: TlsAcceptor) -> std::io::Result<()> {
        self.say("+OK hello\r\n").await?;
        loop {
            let line = self.hear().await?;
            let state = self.now();
            let mut words = line.split(' ');
            let word = words.next().unwrap();
            let secret = ["PASS", "AUTH"].contains(&word);
            self.note(if secret { word } else { &line });
            let number = words.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            let ok = "+OK\r\n".to_owned();
            let answer = match (word, state.trouble) {
                ("STLS", Trouble::NoEncryption) => "-ERR never\r\n".to_owned(),
                ("STLS", Trouble::Injects) => "+OK\r\n+OK trust me\r\n".to_owned(),
                ("STLS", _) => {
                    self.say(ok).await?;
                    self = self.encrypt(&acceptor).await?;
                    continue;
                }
                _ if !self.encrypted => "-ERR encrypt first\r\n".to_owned(),
                ("CAPA", _) => "+OK\r\nTOP\r\nUIDL\r\nSASL PLAIN XOAUTH2\r\n.\r\n".to_owned(),
                ("PASS", Trouble::RefusesSignIn(why)) => format!("-ERR {why}\r\n"),
                ("PASS", _) if line != format!("PASS {PASSWORD}") => "-ERR wrong\r\n".to_owned(),
                ("AUTH", _) => {
                    self.say("+ \r\n").await?;
                    if self.hear().await? == super::sasl() {
                        ok
                    } else {
                        "-ERR no\r\n".to_owned()
                    }
                }
                ("STAT", _) => format!("+OK {} 100\r\n", state.messages.len()),
                ("LIST" | "UIDL", Trouble::EndlessLine) => return self.endless(b"+OK x").await,
                ("LIST" | "UIDL", Trouble::EndlessAnswers) => {
                    self.say("+OK\r\n").await?;
                    return self.endless(b"1 1\r\n").await;
                }
                ("LIST" | "UIDL", trouble) => table(&state, word, trouble),
                ("RETR", Trouble::Throttles) => "-ERR [SYS/TEMP] later\r\n".to_owned(),
                ("RETR", Trouble::AllAreBroken) => "-ERR broken\r\n".to_owned(),
                ("RETR", Trouble::SecondIsBroken) if number == 2 => "-ERR broken\r\n".to_owned(),
                ("RETR" | "TOP", trouble) => {
                    let text = with_dots(&state.messages[number - 1].content, word == "TOP");
                    self.say(text).await?;
                    if trouble == Trouble::Cuts {
                        return Ok(());
                    }
                    ".\r\n".to_owned()
                }
                ("USER" | "PASS" | "QUIT", _) => ok,
                _ => "-ERR what?\r\n".to_owned(),
            };
            self.say(answer).await?;
        }
    }
}

fn table(state: &State, word: &str, trouble: Trouble) -> String {
    let mut text = "+OK\r\n".to_owned();
    let left_out = usize::from(trouble == Trouble::LeavesOneOut);
    for (index, message) in state.messages.iter().skip(left_out).enumerate() {
        let value = match word {
            // Two have the same.
            "UIDL" => format!("id-{}", message.uid.min(20)),
            _ if trouble == Trouble::WrongSize => "1".to_owned(),
            _ => message.content.len().to_string(),
        };
        text += &format!("{} {value}\r\n", index + 1);
    }
    text + ".\r\n"
}

fn with_dots(content: &[u8], only_head: bool) -> String {
    let mut content = std::str::from_utf8(content).unwrap();
    if only_head {
        content = &content[..content.find("\r\n\r\n").unwrap() + 4];
    }
    let mut text = "+OK\r\n".to_owned();
    for line in content.split_terminator("\r\n") {
        let dot = if line.starts_with('.') { "." } else { "" };
        text += &format!("{dot}{line}\r\n");
    }
    text
}
