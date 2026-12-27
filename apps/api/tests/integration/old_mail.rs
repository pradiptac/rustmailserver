//! An old mailbox at another provider and a new one here, in memory. The worker between them
//! can die at any point.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use resellermail_mail_engine::{
    ImportFolder, ImportMessage, ImportPlace, ImportRole, Importer, Importers, MailError, Room,
    Stamp, Taken,
};
use resellermail_mail_source::{
    Fetched, Flags, Folder, Label, Listed, Mailbox, MessageId, MessageProblem, Opened, Protocol,
    Role, Secret, Server, SignIn, SignInProblem, SourceError, Sources,
};
use secrecy::ExposeSecret;
use time::OffsetDateTime;
use tokio::sync::Notify;

#[derive(Clone, Debug)]
pub struct OldMail {
    pub id: u32,
    pub text: String,
    pub at: i64,
    pub flags: Flags,
    pub keywords: Vec<String>,
    pub labels: Vec<Label>,
    /// What the server says instead of the size.
    pub bytes: Option<u64>,
    pub problem: Option<MessageProblem>,
}

#[derive(Clone, Debug)]
pub struct OldFolder {
    pub folder: Folder,
    pub generation: u32,
    pub mails: Vec<OldMail>,
}

#[derive(Default)]
pub struct Old {
    pub folders: Vec<OldFolder>,
    pub password: String,
    pub fails: Option<SourceError>,
    /// Only for reading a message.
    pub fetch_fails: Option<SourceError>,
    /// Folders that are listed and cannot be opened. The program for IMAP says `FolderGone`
    /// for them, see `review_a_folder_that_is_refused_is_not_gone` in `resellermail-mail-source`.
    pub cannot_open: Vec<String>,
    /// All folders get new numbers with each sign-in.
    pub renumbers: bool,
    /// Only for reading several at once.
    pub together_fails: Option<SourceError>,
    /// Reading this one breaks the connection.
    pub breaks: Option<(u32, SourceError)>,
    pub sign_ins: usize,
    pub fetched: usize,
    /// Most messages in one answer.
    pub fetched_at_once: usize,
    next: u32,
}

impl Old {
    pub fn folder(&mut self, name: &str, role: Option<Role>) {
        let path = name.split('/').map(str::to_owned).collect();
        self.folders.push(OldFolder {
            folder: Folder {
                name: name.into(),
                path,
                role,
            },
            generation: 1,
            mails: Vec::new(),
        });
    }

    pub fn find(&mut self, name: &str) -> &mut OldFolder {
        let found = self.folders.iter_mut().find(|f| f.folder.name == name);
        found.unwrap()
    }

    /// Returns its number.
    pub fn mail(&mut self, folder: &str, text: &str, at: i64) -> u32 {
        self.next += 1;
        let mail = OldMail {
            id: self.next,
            text: text.into(),
            at,
            flags: Flags::default(),
            keywords: Vec::new(),
            labels: Vec::new(),
            bytes: None,
            problem: None,
        };
        self.find(folder).mails.push(mail);
        self.next
    }

    pub fn last(&mut self, folder: &str) -> &mut OldMail {
        self.find(folder).mails.last_mut().unwrap()
    }

    /// By its position.
    pub fn moves(&mut self, from: &str, index: usize, to: &str) {
        let mut mail = self.find(from).mails.remove(index);
        self.next += 1;
        mail.id = self.next;
        self.find(to).mails.push(mail);
    }

    /// The same messages with new numbers.
    pub fn made_anew(&mut self, name: &str) {
        let mut next = 100;
        let folder = self.find(name);
        folder.generation += 1;
        for mail in &mut folder.mails {
            next += 1;
            mail.id = next;
        }
        self.next = self.next.max(1000);
    }

    /// How often each text is there.
    pub fn texts(&self) -> BTreeMap<String, usize> {
        let mut texts = BTreeMap::new();
        for mail in self.folders.iter().flat_map(|folder| &folder.mails) {
            *texts.entry(mail.text.clone()).or_default() += 1;
        }
        texts
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMail {
    pub text: String,
    pub at: i64,
    pub folders: Vec<String>,
    pub keywords: Vec<String>,
}

#[derive(Default)]
pub struct New {
    pub mails: Vec<NewMail>,
    /// Other mail that is there and not of an import.
    pub used: u64,
    pub limit: Option<u64>,
    pub encrypts: bool,
    pub fails: Option<MailError>,
    /// Texts that the server refuses.
    pub refuses: Vec<String>,
    /// Addresses of the mailbox that the server has under this number.
    pub address: String,
    /// Server and number of the mailbox, if a move changes them.
    pub place: Option<(String, String)>,
}

/// Points before and after each effect, at which the process can die.
#[derive(Default)]
pub struct Points {
    count: AtomicUsize,
    stops_at: Mutex<Option<usize>>,
    pub stopped: Notify,
}

impl Points {
    pub fn die_after(&self, points: usize) {
        *self.stops_at.lock().unwrap() = Some(self.count.load(Ordering::SeqCst) + points);
    }

    pub fn live(&self) {
        *self.stops_at.lock().unwrap() = None;
    }

    async fn pass(&self) {
        let point = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        let stops = self.stops_at.lock().unwrap().is_some_and(|at| at <= point);
        if stops {
            self.stopped.notify_one();
            std::future::pending::<()>().await;
        }
    }
}

/// Both servers. Everything that the worker calls ends here.
#[derive(Default)]
pub struct Both {
    pub old: Mutex<Old>,
    pub new: Mutex<New>,
    pub points: Points,
    /// A call that somebody else follows, once: before the messages with this text are sent.
    pub on_send: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The next sign-in at the old server says that it began, and waits.
    pub slow_sign_in: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

pub struct OldServer(pub Arc<Both>);
pub struct NewServer(pub Arc<Both>);

struct Session {
    both: Arc<Both>,
    is_pop3: bool,
    open: Option<String>,
    /// POP3 shows what was there at the sign-in.
    seen: Vec<OldMail>,
}

#[async_trait::async_trait]
impl Sources for OldServer {
    async fn connect(
        &self,
        server: &Server,
        sign_in: &SignIn,
    ) -> Result<Box<dyn Mailbox>, SourceError> {
        self.0.points.pass().await;
        let slow = self.0.slow_sign_in.lock().unwrap().take();
        if let Some((began, goes_on)) = slow {
            began.notify_one();
            goes_on.notified().await;
        }
        let mut old = self.0.old.lock().unwrap();
        old.sign_ins += 1;
        if let Some(error) = &old.fails {
            return Err(error.clone());
        }
        let Secret::Password(password) = &sign_in.secret else {
            panic!("no token");
        };
        if password.expose_secret() != old.password {
            return Err(SourceError::SignIn(SignInProblem::Refused));
        }
        if old.renumbers {
            let names: Vec<String> = old.folders.iter().map(|f| f.folder.name.clone()).collect();
            names.iter().for_each(|name| old.made_anew(name));
        }
        Ok(Box::new(Session {
            both: self.0.clone(),
            is_pop3: server.protocol == Protocol::Pop3,
            open: None,
            seen: Vec::new(),
        }))
    }
}

impl Session {
    fn id(&self, mail: &OldMail) -> MessageId {
        if self.is_pop3 {
            MessageId::Uidl(format!("uidl-{}", mail.id).into())
        } else {
            MessageId::Uid(mail.id)
        }
    }

    fn mails(&self) -> Vec<OldMail> {
        if self.is_pop3 {
            return self.seen.clone();
        }
        let open = self.open.as_ref().unwrap();
        let old = self.both.old.lock().unwrap();
        let found = old.folders.iter().find(|f| f.folder.name == *open);
        found.map(|folder| folder.mails.clone()).unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl Mailbox for Session {
    async fn folders(&mut self) -> Result<Vec<Folder>, SourceError> {
        let old = self.both.old.lock().unwrap();
        Ok(old.folders.iter().map(|f| f.folder.clone()).collect())
    }

    async fn open(&mut self, folder: &Folder) -> Result<Opened, SourceError> {
        self.both.points.pass().await;
        let old = self.both.old.lock().unwrap();
        if old.cannot_open.contains(&folder.name) {
            return Err(SourceError::FolderGone);
        }
        let found = old.folders.iter().find(|f| f.folder.name == folder.name);
        let found = found.ok_or(SourceError::FolderGone)?;
        self.open = Some(folder.name.clone());
        self.seen.clone_from(&found.mails);
        Ok(Opened {
            generation: if self.is_pop3 { 0 } else { found.generation },
            messages: found.mails.len(),
        })
    }

    async fn list(
        &mut self,
        after: Option<&MessageId>,
        most: usize,
    ) -> Result<Vec<Listed>, SourceError> {
        let mails = self.mails();
        let first = match after {
            None => 0,
            Some(MessageId::Uid(after)) => {
                let first = mails.iter().position(|mail| mail.id > *after);
                first.unwrap_or(mails.len())
            }
            Some(after) => {
                let at = mails.iter().position(|mail| self.id(mail) == *after);
                at.map_or(0, |at| at + 1)
            }
        };
        let list = mails[first..].iter().take(most).map(|mail| Listed {
            id: self.id(mail),
            bytes: mail.bytes.unwrap_or(mail.text.len() as u64),
            date: (!self.is_pop3).then(|| OffsetDateTime::from_unix_timestamp(mail.at).unwrap()),
            flags: mail.flags,
            keywords: mail.keywords.clone(),
            labels: mail.labels.clone(),
        });
        Ok(list.collect())
    }

    async fn dates(
        &mut self,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<OffsetDateTime>)>, SourceError> {
        let mails = self.mails();
        let date = |id: &MessageId| {
            let mail = mails.iter().find(|mail| self.id(mail) == *id)?;
            // 0: without a sensible date.
            (mail.at > 0).then(|| OffsetDateTime::from_unix_timestamp(mail.at).unwrap())
        };
        Ok(ids.iter().map(|id| (id.clone(), date(id))).collect())
    }

    async fn fetch(&mut self, ids: &[MessageId]) -> Result<Vec<Fetched>, SourceError> {
        self.both.points.pass().await;
        let mails = self.mails();
        let mut old = self.both.old.lock().unwrap();
        old.fetched += ids.len();
        old.fetched_at_once = old.fetched_at_once.max(ids.len());
        if let Some(error) = &old.fetch_fails {
            return Err(error.clone());
        }
        if let Some(error) = old.together_fails.as_ref().filter(|_| ids.len() > 1) {
            return Err(error.clone());
        }
        if let Some((bad, error)) = &old.breaks
            && mails
                .iter()
                .any(|mail| mail.id == *bad && ids.contains(&self.id(mail)))
        {
            return Err(error.clone());
        }
        let one = |id: &MessageId| {
            let mail = mails.iter().find(|mail| self.id(mail) == *id);
            let content = match mail {
                None => Err(MessageProblem::Gone),
                Some(mail) => match mail.problem {
                    Some(problem) => Err(problem),
                    None => Ok(mail.text.clone().into_bytes()),
                },
            };
            Fetched {
                id: id.clone(),
                content,
            }
        };
        Ok(ids.iter().map(one).collect())
    }

    async fn close(self: Box<Self>) {}
}

struct Here(Arc<Both>);

#[async_trait::async_trait]
impl Importers for NewServer {
    async fn open(&self, place: &ImportPlace) -> Result<Box<dyn Importer>, MailError> {
        let new = self.0.new.lock().unwrap();
        if let Some(error) = &new.fails {
            return Err(error.clone());
        }
        if !place.addresses.contains(&new.address) {
            return Err(MailError::Conflict("another mailbox".into()));
        }
        if let Some((node, account)) = &new.place {
            assert_eq!((&place.node, &place.account), (node, account));
        }
        Ok(Box::new(Here(self.0.clone())))
    }
}

fn name(folder: &ImportFolder) -> String {
    match folder {
        ImportFolder::Role(ImportRole::Inbox) => "Inbox".into(),
        ImportFolder::Role(ImportRole::Sent) => "Sent".into(),
        ImportFolder::Role(ImportRole::Drafts) => "Drafts".into(),
        ImportFolder::Role(ImportRole::Archive) => "Archive".into(),
        ImportFolder::Path(path) => path.join("/"),
    }
}

#[async_trait::async_trait]
impl Importer for Here {
    async fn room(&self) -> Result<Room, MailError> {
        let new = self.0.new.lock().unwrap();
        let mails: usize = new.mails.iter().map(|mail| mail.text.len()).sum();
        Ok(Room {
            used: new.used + mails as u64,
            limit: new.limit,
        })
    }

    async fn encrypts(&self) -> Result<bool, MailError> {
        Ok(self.0.new.lock().unwrap().encrypts)
    }

    async fn folder(&self, folder: &ImportFolder) -> Result<String, MailError> {
        self.0.points.pass().await;
        Ok(name(folder))
    }

    async fn count(&self, stamps: &[Stamp]) -> Result<Vec<u32>, MailError> {
        self.0.points.pass().await;
        let new = self.0.new.lock().unwrap();
        let of = |stamp: &Stamp| {
            let same = new
                .mails
                .iter()
                .filter(|mail| mail.at == stamp.at && mail.text.len() as u64 == stamp.bytes);
            same.count() as u32
        };
        Ok(stamps.iter().map(of).collect())
    }

    async fn add(&self, messages: Vec<ImportMessage>) -> Result<Vec<Taken>, MailError> {
        if let Some(happens) = self.0.on_send.lock().unwrap().take() {
            happens();
        }
        self.0.points.pass().await;
        let mut taken = Vec::new();
        for message in messages {
            let used = self.room().await?.used;
            {
                let mut new = self.0.new.lock().unwrap();
                let text = String::from_utf8(message.content).unwrap();
                assert_eq!(text.len() as u64, message.stamp.bytes);
                if new.refuses.contains(&text) {
                    taken.push(Taken::Refused);
                    continue;
                }
                if new
                    .limit
                    .is_some_and(|limit| used + text.len() as u64 > limit)
                {
                    taken.push(Taken::Full);
                    continue;
                }
                new.mails.push(NewMail {
                    text,
                    at: message.stamp.at,
                    folders: message.folders,
                    keywords: message.keywords,
                });
                taken.push(Taken::Yes);
            }
            // The process may die while the server is in the middle of them.
            self.0.points.pass().await;
        }
        Ok(taken)
    }
}
