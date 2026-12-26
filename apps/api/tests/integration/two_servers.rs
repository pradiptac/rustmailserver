//! Two mail servers in memory, and a mover between them that can die at any point.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use resellermail_mail_engine::{
    AccountAccess, Comparison, CopyStep, EngineDomain, EngineDomainId, MailError, MoveItem,
    MoveJob, MoveWhat, Mover, Movers, PassOn, Progress,
};
use serde_json::json;
use tokio::sync::Notify;

use crate::internet::{Account, FakeEngine};

pub const SOURCE: &str = "node01";
pub const TARGET: &str = "node02";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    pub number: u64,
    pub text: String,
    pub read: bool,
    /// Number at the source, until the marks are removed.
    pub mark: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Box_ {
    pub letters: Vec<Letter>,
    pub contacts: Vec<String>,
    pub silent: bool,
}

/// By node and account ID. Both servers use the same IDs for different accounts.
type Boxes = BTreeMap<(String, String), Box_>;

pub struct Servers {
    pub engines: BTreeMap<String, Arc<FakeEngine>>,
    boxes: Mutex<Boxes>,
    /// What each server passes on: server and domain, and the server that gets it.
    redirected: Mutex<BTreeMap<(String, String), String>>,
    /// Accepted by the source, but in no mailbox yet.
    queue: Mutex<Vec<(String, String)>>,
    next: AtomicUsize,
    pub calls: Mutex<Vec<String>>,
    /// Points before and after each effect.
    points: AtomicUsize,
    /// The process stops when it reaches this point, until `goes_on`.
    stops_at: Mutex<Option<usize>>,
    pub stopped: Notify,
    pub goes_on: Notify,
    /// Answer of one method from now on.
    pub fails: Mutex<BTreeMap<&'static str, MailError>>,
    /// Addresses that cannot move.
    pub cannot_move: Mutex<BTreeSet<String>>,
    /// Makes every comparison find a difference.
    pub differs: Mutex<bool>,
    pub undrained: Mutex<bool>,
}

impl Servers {
    pub fn new(source: Arc<FakeEngine>) -> Arc<Self> {
        Self::of(source, Arc::default())
    }

    pub fn of(source: Arc<FakeEngine>, target: Arc<FakeEngine>) -> Arc<Self> {
        Arc::new(Self {
            engines: [(SOURCE.to_owned(), source), (TARGET.to_owned(), target)].into(),
            boxes: Mutex::default(),
            redirected: Mutex::default(),
            queue: Mutex::default(),
            next: AtomicUsize::new(1),
            calls: Mutex::default(),
            points: AtomicUsize::default(),
            stops_at: Mutex::default(),
            stopped: Notify::new(),
            goes_on: Notify::new(),
            fails: Mutex::default(),
            cannot_move: Mutex::default(),
            differs: Mutex::default(),
            undrained: Mutex::default(),
        })
    }

    pub fn engine(&self, node: &str) -> &Arc<FakeEngine> {
        &self.engines[node]
    }

    pub fn stop_at(&self, point: Option<usize>) {
        *self.stops_at.lock().unwrap() = point;
    }

    pub fn points(&self) -> usize {
        self.points.load(Ordering::SeqCst)
    }

    async fn point(&self) {
        let point = self.points.fetch_add(1, Ordering::SeqCst);
        if self
            .stops_at
            .lock()
            .unwrap()
            .take_if(|at| *at == point)
            .is_some()
        {
            self.stopped.notify_one();
            self.goes_on.notified().await;
        }
    }

    /// After a change of the server: stored, but it does not act on it yet. If the
    /// worker dies there, it never does.
    async fn changed(&self, engine: &FakeEngine) {
        let before = std::mem::replace(&mut *engine.stale.lock().unwrap(), true);
        self.point().await;
        *engine.stale.lock().unwrap() = before;
    }

    /// Before the effect of a method.
    async fn enter(&self, method: &'static str, what: &str) -> Result<(), MailError> {
        self.calls.lock().unwrap().push(format!("{method} {what}"));
        self.point().await;
        self.fails
            .lock()
            .unwrap()
            .get(method)
            .cloned()
            .map_or(Ok(()), Err)
    }

    fn account(&self, node: &str, address: &str) -> Option<Account> {
        self.engine(node).account(address)
    }

    fn with<T>(&self, node: &str, id: &str, change: impl FnOnce(&mut Box_) -> T) -> T {
        let mut boxes = self.boxes.lock().unwrap();
        change(boxes.entry((node.to_owned(), id.to_owned())).or_default())
    }

    pub fn mailbox(&self, node: &str, address: &str) -> Option<Box_> {
        let id = self.account(node, address)?.id;
        Some(self.with(node, &id, |found| found.clone()))
    }

    /// What people do. `None` if they cannot sign in there.
    pub fn people(&self, node: &str, address: &str, change: impl FnOnce(&mut Box_)) -> Option<()> {
        let domain = address.rsplit_once('@').unwrap().1;
        let account = self.account(node, address)?;
        let open = matches!(
            account.settings.access,
            AccountAccess::Full | AccountAccess::NoSending
        );
        if !open || self.engine(node).has(domain) != Some(true) {
            return None;
        }
        // It still keeps the domain closed, whatever it has stored.
        if node == TARGET && *self.engine(node).stale.lock().unwrap() {
            return None;
        }
        self.with(node, &account.id, change);
        Some(())
    }

    /// Without asking whether it may.
    pub fn store(&self, node: &str, id: &str, text: &str) {
        let number = self.next.fetch_add(1, Ordering::SeqCst) as u64;
        self.with(node, id, |found| {
            found.letters.push(Letter {
                number,
                text: text.into(),
                read: false,
                mark: None,
            });
        });
    }

    /// Somebody writes, and the letter goes to the server `node`. `false`: refused,
    /// so the sender knows.
    pub fn deliver(&self, node: &str, address: &str, text: &str) -> bool {
        let domain = address.rsplit_once('@').unwrap().1;
        let first = self.passes_on(node, domain);
        let node = first.as_deref().unwrap_or(node);
        // Passed on once more it would come back.
        if first.is_some() && self.passes_on(node, domain).is_some() {
            return false;
        }
        let takes = self.engine(node).has(domain) == Some(true);
        match self.account(node, address) {
            Some(account) if takes && account.settings.access != AccountAccess::Refused => {
                self.store(node, &account.id, text);
                true
            }
            _ => false,
        }
    }

    /// Accepted by the source, and stored in the mailbox some time later.
    pub fn accept(&self, address: &str, text: &str) {
        let mut queue = self.queue.lock().unwrap();
        queue.push((address.into(), text.into()));
    }

    /// Gives an account another ID, as if the server had counted that way.
    pub fn renumber(&self, address: &str, id: &str) {
        let mut accounts = self.engine(SOURCE).accounts.lock().unwrap();
        accounts.get_mut(address).unwrap().id = id.into();
    }

    pub fn is_redirected(&self, domain: &str) -> bool {
        self.passes_on(SOURCE, domain).is_some()
    }

    /// The server to which `node` passes the domain on.
    pub fn passes_on(&self, node: &str, domain: &str) -> Option<String> {
        let all = self.redirected.lock().unwrap();
        all.get(&(node.to_owned(), domain.to_owned())).cloned()
    }

    pub fn set_passed_on(&self, node: &str, domain: &str, to: Option<&str>) {
        let mut all = self.redirected.lock().unwrap();
        let key = (node.to_owned(), domain.to_owned());
        match to {
            Some(to) => all.insert(key, to.to_owned()),
            None => all.remove(&key),
        };
    }

    pub fn count(&self, start: &str) -> usize {
        let calls = self.calls.lock().unwrap();
        calls.iter().filter(|call| call.starts_with(start)).count()
    }
}

pub struct FakeMovers(pub Arc<Servers>);

#[async_trait::async_trait]
impl Movers for FakeMovers {
    async fn tidy(&self) -> Result<(), MailError> {
        self.0.enter("tidy", "").await
    }
    async fn open(&self, job: &MoveJob) -> Result<Box<dyn Mover>, MailError> {
        self.0.enter("open", &job.domain).await?;
        Ok(Box::new(FakeMover {
            servers: Arc::clone(&self.0),
            job: job.clone(),
        }))
    }
    /// Each step is seen by whoever writes at that moment, as on the real servers.
    async fn pass_on(&self, way: &PassOn) -> Result<(), MailError> {
        self.0.enter("pass_on", &way.domain).await?;
        let copy = |node: &str| {
            let domains = self.0.engine(node).domains.lock().unwrap();
            domains
                .get(&way.domain)
                .map(|domain| domain.owner_ref == Some(way.domain_id))
        };
        match copy(&way.to) {
            None => return Err(MailError::NotFound),
            Some(false) => return Err(conflict()),
            Some(true) => {}
        }
        if way.from.iter().any(|node| copy(node) == Some(false)) {
            return Err(conflict());
        }
        let others = self.0.engines.keys().filter(|node| {
            **node != way.to
                && (way.from.contains(*node) || (way.copies && copy(node) == Some(true)))
        });
        let switch = |node: &str, enabled: bool| {
            let mut domains = self.0.engine(node).domains.lock().unwrap();
            if let Some(domain) = domains.get_mut(&way.domain) {
                domain.enabled = enabled;
            }
        };
        switch(&way.to, way.accepts);
        self.0.point().await;
        self.0.set_passed_on(&way.to, &way.domain, None);
        self.0.point().await;
        for node in others {
            self.0.set_passed_on(node, &way.domain, Some(&way.to));
            self.0.point().await;
            switch(node, false);
            self.0.point().await;
        }
        Ok(())
    }
}

struct FakeMover {
    servers: Arc<Servers>,
    job: MoveJob,
}

fn conflict() -> MailError {
    MailError::Conflict("belongs to somebody else".into())
}

impl FakeMover {
    fn source(&self) -> &FakeEngine {
        self.servers.engine(&self.job.source)
    }
    fn target(&self) -> &FakeEngine {
        self.servers.engine(&self.job.target)
    }

    /// Only with the right address: the same ID means something else elsewhere.
    fn checked(&self, node: &str, item: &MoveItem, id: &str) -> Result<(), MailError> {
        let account = self.servers.account(node, &item.address);
        match account {
            Some(account) if account.id == id => Ok(()),
            Some(_) => Err(conflict()),
            None => Err(MailError::NotFound),
        }
    }

    fn both(&self, item: &MoveItem) -> Result<(Box_, Box_), MailError> {
        let target = item.target_id.as_deref().expect("no ID at the target");
        self.checked(&self.job.source, item, &item.source_id)?;
        self.checked(&self.job.target, item, target)?;
        let get = |node: &str, id: &str| self.servers.with(node, id, |found| found.clone());
        Ok((
            get(&self.job.source, &item.source_id),
            get(&self.job.target, target),
        ))
    }

    /// As the real one: only while the source passes on to a target that accepts.
    fn check_replaced(&self) -> Result<(), MailError> {
        let accepted = self
            .target()
            .has(&self.job.domain)
            .unwrap_or(self.job.deleted);
        let redirected = self.servers.is_redirected(&self.job.domain);
        if self.source().has(&self.job.domain).is_none() || (accepted && redirected) {
            Ok(())
        } else {
            Err(conflict())
        }
    }

    fn change(&self, item: &MoveItem, change: impl FnOnce(&mut Box_)) {
        let id = item.target_id.as_deref().unwrap();
        self.servers.with(&self.job.target, id, change);
    }

    fn remove(&self, engine: &FakeEngine, node: &str, item: &MoveItem, id: Option<&str>) {
        if let MoveWhat::Forwarder(_) = item.what {
            let mut forwarders = engine.forwarders.lock().unwrap();
            if forwarders
                .get(&item.address)
                .is_some_and(|(owner, _)| *owner == item.id)
            {
                forwarders.remove(&item.address);
            }
            return;
        }
        let mut accounts = engine.accounts.lock().unwrap();
        let found = accounts.get(&item.address).map(|found| found.id.clone());
        if let Some(found) = found
            && id.is_none_or(|id| id == found)
        {
            accounts.remove(&item.address);
            let mut boxes = self.servers.boxes.lock().unwrap();
            boxes.remove(&(node.to_owned(), found));
        }
    }
}

#[async_trait::async_trait]
impl Mover for FakeMover {
    async fn prepare_domain(&self) -> Result<EngineDomainId, MailError> {
        self.servers
            .enter("prepare_domain", &self.job.domain)
            .await?;
        let id = {
            let mut domains = self.target().domains.lock().unwrap();
            let domain = domains
                .entry(self.job.domain.clone())
                .or_insert_with(|| EngineDomain {
                    // As if it were the same number as at the source.
                    id: self.job.source_domain.clone(),
                    name: self.job.domain.clone(),
                    enabled: false,
                    owner_ref: Some(self.job.domain_id),
                    catch_all: None,
                });
            if domain.owner_ref != Some(self.job.domain_id) {
                return Err(conflict());
            }
            domain.id.clone()
        };
        self.servers.point().await;
        Ok(id)
    }

    async fn switch_target(&self, enabled: bool) -> Result<(), MailError> {
        self.servers
            .enter("switch_target", &enabled.to_string())
            .await?;
        self.target()
            .domains
            .lock()
            .unwrap()
            .get_mut(&self.job.domain)
            .ok_or(MailError::NotFound)?
            .enabled = enabled;
        self.servers.changed(self.target()).await;
        Ok(())
    }

    async fn refresh(&self) -> Result<(), MailError> {
        self.servers.enter("refresh", "").await?;
        for engine in [self.source(), self.target()] {
            *engine.stale.lock().unwrap() = false;
        }
        self.servers.point().await;
        Ok(())
    }

    async fn check_item(&self, item: &MoveItem) -> Result<Option<&'static str>, MailError> {
        self.servers.enter("check_item", &item.address).await?;
        let cannot = self.servers.cannot_move.lock().unwrap();
        Ok(cannot
            .contains(&item.address)
            .then_some("encrypted_mailbox"))
    }

    async fn prepare_item(&self, item: &MoveItem) -> Result<String, MailError> {
        self.servers.enter("prepare_item", &item.address).await?;
        let id = match &item.what {
            MoveWhat::Forwarder(destinations) => {
                let mut forwarders = self.target().forwarders.lock().unwrap();
                forwarders.insert(item.address.clone(), (item.id, destinations.clone()));
                item.address.clone()
            }
            MoveWhat::Mailbox(settings) => {
                assert!(
                    matches!(
                        settings.access,
                        AccountAccess::Blocked | AccountAccess::Refused
                    ),
                    "the mover may not open anything"
                );
                let source = self.servers.account(&self.job.source, &item.address);
                let source = source.ok_or(MailError::NotFound)?;
                if source.id != item.source_id {
                    return Err(conflict());
                }
                let mut accounts = self.target().accounts.lock().unwrap();
                let count = accounts.len() + 1;
                let account = accounts.entry(item.address.clone()).or_insert_with(|| {
                    let mut account = source.clone();
                    account.id = count.to_string();
                    account.new_for = Some(item.id);
                    account.credentials.clear();
                    account
                });
                assert_eq!(account.new_for, Some(item.id));
                account.settings = settings.clone();
                account.settings.quota_bytes = 0;
                account.password = source.password;
                account.two_step = source.two_step;
                account.id.clone()
            }
        };
        self.servers.point().await;
        Ok(id)
    }

    async fn drop_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.servers.enter("drop_item", &item.address).await?;
        self.remove(
            self.target(),
            &self.job.target,
            item,
            item.target_id.as_deref(),
        );
        self.servers.point().await;
        Ok(())
    }

    /// One message at a time.
    async fn copy(&self, item: &MoveItem, _: &Progress) -> Result<CopyStep, MailError> {
        self.servers.enter("copy", &item.address).await?;
        let (source, target) = self.both(item)?;
        let marked = |letter: &Letter| {
            let mut copies = target
                .letters
                .iter()
                .filter(|copy| copy.mark == Some(letter.number));
            copies.next().cloned()
        };
        let gone = target.letters.iter().find(|copy| {
            copy.mark
                .is_some_and(|mark| !source.letters.iter().any(|letter| letter.number == mark))
        });
        let changed = source
            .letters
            .iter()
            .find(|letter| marked(letter).is_none_or(|copy| copy.read != letter.read));
        let done = gone.is_none() && changed.is_none();
        if let Some(gone) = gone {
            self.change(item, |found| {
                found.letters.retain(|copy| copy.number != gone.number)
            });
        } else if let Some(letter) = changed {
            let number = self.servers.next.fetch_add(1, Ordering::SeqCst) as u64;
            self.change(item, |found| {
                found
                    .letters
                    .retain(|copy| copy.mark != Some(letter.number));
                found.letters.push(Letter {
                    number,
                    mark: Some(letter.number),
                    ..letter.clone()
                });
            });
        }
        self.servers.point().await;
        let copied = source
            .letters
            .iter()
            .filter(|letter| marked(letter).is_some());
        Ok(CopyStep {
            progress: Progress(json!({"seen": source.letters.len()})),
            done,
            found: source.letters.len() as u64,
            copied: copied.count() as u64 + u64::from(!done),
        })
    }

    async fn copy_rest(&self, item: &MoveItem) -> Result<(), MailError> {
        self.servers.enter("copy_rest", &item.address).await?;
        let (source, _) = self.both(item)?;
        self.change(item, |found| found.contacts = source.contacts);
        self.servers.point().await;
        Ok(())
    }

    async fn compare(&self, item: &MoveItem) -> Result<Comparison, MailError> {
        self.servers.enter("compare", &item.address).await?;
        let (source, target) = self.both(item)?;
        let copies = |number| {
            let of = target
                .letters
                .iter()
                .filter(move |copy| copy.mark == Some(number));
            of.cloned().collect::<Vec<_>>()
        };
        let mut result = Comparison {
            messages: source.letters.len() as u64,
            folders: 1,
            others: source.contacts.len() as u64,
            ..Comparison::default()
        };
        for letter in &source.letters {
            match copies(letter.number).as_slice() {
                [] => result.missing += 1,
                [copy] if copy.text == letter.text && copy.read == letter.read => {}
                [_] => result.different += 1,
                [_, more @ ..] => result.extra += more.len() as u64,
            }
        }
        result.different += u64::from(source.contacts != target.contacts);
        result.extra += target
            .letters
            .iter()
            .filter(|copy| {
                copy.mark
                    .is_some_and(|mark| !source.letters.iter().any(|letter| letter.number == mark))
            })
            .count() as u64;
        result.missing += u64::from(*self.servers.differs.lock().unwrap());
        Ok(result)
    }

    async fn finish_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.servers.enter("finish_item", &item.address).await?;
        // Dies in the middle as well.
        for half in [true, false] {
            self.change(item, |found| {
                let count = if half { 1 } else { found.letters.len() };
                for letter in found.letters.iter_mut().take(count) {
                    letter.mark = None;
                }
            });
            self.servers.point().await;
        }
        Ok(())
    }

    async fn silence(&self, item: &MoveItem, silent: bool) -> Result<(), MailError> {
        self.servers
            .enter("silence", &format!("{silent} {}", item.address))
            .await?;
        self.checked(&self.job.source, item, &item.source_id)?;
        let node = &self.job.source;
        self.servers
            .with(node, &item.source_id, |found| found.silent = silent);
        self.servers.point().await;
        Ok(())
    }

    async fn redirect(&self, refused: bool) -> Result<(), MailError> {
        self.servers.enter("redirect", &self.job.domain).await?;
        if self.target().has(&self.job.domain) != Some(true) && !refused {
            return Err(conflict());
        }
        let domain = self.job.domain.clone();
        self.servers
            .set_passed_on(&self.job.source, &domain, Some(&self.job.target));
        self.servers.point().await;
        Ok(())
    }

    async fn leave_source(&self) -> Result<(), MailError> {
        self.servers.enter("leave_source", &self.job.domain).await?;
        if !self.servers.is_redirected(&self.job.domain) {
            return Err(conflict());
        }
        if let Some(domain) = self
            .source()
            .domains
            .lock()
            .unwrap()
            .get_mut(&self.job.domain)
        {
            domain.enabled = false;
        }
        self.servers.changed(self.source()).await;
        Ok(())
    }

    async fn settled(&self) -> Result<bool, MailError> {
        self.servers.enter("settled", "").await?;
        let waiting = std::mem::take(&mut *self.servers.queue.lock().unwrap());
        for (address, text) in &waiting {
            if let Some(account) = self.servers.account(&self.job.source, address) {
                self.servers.store(&self.job.source, &account.id, text);
            }
        }
        Ok(waiting.is_empty())
    }

    async fn count_source(&self, item: &MoveItem) -> Result<u64, MailError> {
        self.servers.enter("count_source", &item.address).await?;
        self.checked(&self.job.source, item, &item.source_id)?;
        let node = &self.job.source;
        let count = |found: &mut Box_| found.letters.len() as u64;
        Ok(self.servers.with(node, &item.source_id, count))
    }

    async fn drained(&self) -> Result<bool, MailError> {
        self.servers.enter("drained", "").await?;
        Ok(!*self.servers.undrained.lock().unwrap())
    }

    async fn clean_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.servers.enter("clean_item", &item.address).await?;
        self.check_replaced()?;
        self.remove(self.source(), &self.job.source, item, Some(&item.source_id));
        self.servers.point().await;
        Ok(())
    }

    async fn clean_source(&self) -> Result<(), MailError> {
        self.servers.enter("clean_source", &self.job.domain).await?;
        if self.source().has(&self.job.domain).is_some() {
            self.check_replaced()?;
            remove_domain(self.source(), &self.job)?;
        }
        self.servers.point().await;
        self.servers
            .set_passed_on(&self.job.source, &self.job.domain, None);
        self.servers.point().await;
        Ok(())
    }

    async fn drop_target(&self) -> Result<(), MailError> {
        self.servers.enter("drop_target", &self.job.domain).await?;
        assert!(
            !self.servers.is_redirected(&self.job.domain),
            "mail would be lost"
        );
        let end = format!("@{}", self.job.domain);
        let engine = self.target();
        engine.accounts.lock().unwrap().retain(|address, account| {
            let ours = address.ends_with(&end);
            if ours {
                let key = (self.job.target.clone(), account.id.clone());
                self.servers.boxes.lock().unwrap().remove(&key);
            }
            !ours
        });
        engine
            .forwarders
            .lock()
            .unwrap()
            .retain(|address, _| !address.ends_with(&end));
        self.servers.point().await;
        remove_domain(engine, &self.job)?;
        self.servers.point().await;
        Ok(())
    }

    async fn end(&self) -> Result<(), MailError> {
        self.servers.enter("end", "").await
    }
}

/// Refused while something is in it, as on the real server.
fn remove_domain(engine: &FakeEngine, job: &MoveJob) -> Result<(), MailError> {
    let end = format!("@{}", job.domain);
    let used = engine
        .accounts
        .lock()
        .unwrap()
        .keys()
        .any(|address| address.ends_with(&end))
        || engine
            .forwarders
            .lock()
            .unwrap()
            .keys()
            .any(|address| address.ends_with(&end));
    if used {
        return Err(MailError::InUse);
    }
    let mut domains = engine.domains.lock().unwrap();
    if domains
        .get(&job.domain)
        .is_some_and(|found| found.owner_ref == Some(job.domain_id))
    {
        domains.remove(&job.domain);
    }
    Ok(())
}
