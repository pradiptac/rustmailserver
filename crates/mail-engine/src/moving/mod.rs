//! [`Mover`] for two Stalwart servers.
//!
//! What this relies on was tried on running servers of version 1.3.2 and is in
//! `docs/08-stalwart-integration.md`, "Moving a domain".

mod domain;
mod items;
mod keys;
mod lost;
mod mail;
mod old_mail;
mod rest;
pub(crate) mod secrets;

/// Also for bringing old mail along.
pub(crate) use items::changes_what_is_added;
pub(crate) use mail::{DEEPEST, Folder, Side, created_id, refusal};

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use secrecy::SecretString;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    Comparison, CopyStep, EngineDomainId, MailEngine as _, MailError, MoveDomain, MoveItem,
    MoveJob, Mover, Movers, PassOn, Progress, StalwartEngine, client::JmapClient,
    stalwart::normalize_domain,
};
use keys::ShortKeys;
pub use lost::StalwartLostMailbox;

/// Access to one server.
pub struct MoveNode {
    /// As in the settings of the platform, and as the other servers call their
    /// route to it.
    pub name: String,
    pub base_url: String,
    /// Can open every mailbox. Used only to create and destroy short-lived keys.
    pub move_key: SecretString,
    /// The normal key of the platform for this server.
    pub provisioning_key: SecretString,
    /// An extra trusted CA in PEM format.
    pub ca_certificate: Option<Vec<u8>>,
}

struct Node {
    name: String,
    base_url: String,
    ca_certificate: Option<Vec<u8>>,
    /// With the permanent key.
    permanent: JmapClient,
    engine: StalwartEngine,
    /// Held while the server reveals secrets, so that nobody ends it for another.
    revealing: Arc<Mutex<()>>,
}

impl Node {
    fn new(node: MoveNode) -> Result<Self, MailError> {
        let ca = node.ca_certificate.as_deref();
        Ok(Self {
            permanent: JmapClient::for_content(&node.base_url, node.move_key, ca)?,
            engine: StalwartEngine::new(&node.base_url, node.provisioning_key, ca)?,
            name: node.name,
            base_url: node.base_url,
            ca_certificate: node.ca_certificate,
            revealing: Arc::default(),
        })
    }
}

/// Pairs of messages, one on each server, whose content was found equal. A
/// message never changes, so this stays true, and large mailboxes need not be
/// read as a whole each time.
type Verified = Arc<Mutex<HashMap<Uuid, HashSet<u128>>>>;

pub struct StalwartMovers {
    nodes: BTreeMap<String, Arc<Node>>,
    verified: Verified,
}

impl StalwartMovers {
    pub fn new(nodes: Vec<MoveNode>) -> Result<Self, MailError> {
        let nodes = nodes
            .into_iter()
            .map(|node| Ok((node.name.clone(), Arc::new(Node::new(node)?))))
            .collect::<Result<_, MailError>>()?;
        Ok(Self {
            nodes,
            verified: Verified::default(),
        })
    }

    fn node(&self, name: &str) -> Result<Arc<Node>, MailError> {
        let missing = || MailError::Conflict(format!("no settings for the mail server {name}"));
        self.nodes.get(name).cloned().ok_or_else(missing)
    }
}

#[async_trait::async_trait]
impl Movers for StalwartMovers {
    async fn tidy(&self) -> Result<(), MailError> {
        // All servers get their turn, also if one is away.
        let mut result = Ok(());
        for node in self.nodes.values() {
            if let Err(error) = node.tidy().await {
                tracing::error!(node = node.name, %error, "cannot take back what an earlier move left");
                result = Err(error);
            }
        }
        result
    }

    async fn open(&self, job: &MoveJob) -> Result<Box<dyn Mover>, MailError> {
        let mut job = job.clone();
        for domain in &mut job.domains {
            domain.name = normalize_domain(&domain.name)?;
        }
        let mover = StalwartMover {
            source: self.node(&job.source)?,
            target: self.node(&job.target)?,
            job,
            keys: ShortKeys::new(),
            verified: self.verified.clone(),
        };
        if let Err(error) = mover.check_servers_differ().await {
            // The keys end by themselves if this fails.
            let _ = mover.end().await;
            return Err(error);
        }
        Ok(Box::new(mover))
    }

    async fn pass_on(&self, way: &PassOn) -> Result<(), MailError> {
        self.pass_on_(way).await
    }
}

struct StalwartMover {
    job: MoveJob,
    source: Arc<Node>,
    target: Arc<Node>,
    keys: ShortKeys,
    verified: Verified,
}

impl StalwartMover {
    fn domain(&self, id: Uuid) -> Result<&MoveDomain, MailError> {
        let found = self.job.domains.iter().find(|domain| domain.id == id);
        found.ok_or_else(|| MailError::Conflict("the domain is not part of this move".into()))
    }
}

#[async_trait::async_trait]
impl Mover for StalwartMover {
    async fn prepare_domain(&self, domain: Uuid) -> Result<EngineDomainId, MailError> {
        self.prepare_domain_(self.domain(domain)?).await
    }
    async fn prepare_rules(&self) -> Result<(), MailError> {
        self.prepare_rules_().await
    }
    async fn switch_target(&self, domain: Uuid, enabled: bool) -> Result<(), MailError> {
        self.switch_target_(self.domain(domain)?, enabled).await
    }
    async fn refresh(&self) -> Result<(), MailError> {
        self.source.engine.refresh().await?;
        self.target.engine.refresh().await
    }
    async fn check_item(&self, item: &MoveItem) -> Result<Option<&'static str>, MailError> {
        self.check_item_(item).await
    }
    async fn prepare_item(&self, item: &MoveItem) -> Result<String, MailError> {
        self.prepare_item_(item).await
    }
    async fn drop_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.verified.lock().await.remove(&item.id);
        self.drop_item_(item).await
    }
    async fn copy(&self, item: &MoveItem, _: &Progress) -> Result<CopyStep, MailError> {
        self.copy_mail(item).await
    }
    async fn copy_rest(&self, item: &MoveItem) -> Result<(), MailError> {
        self.copy_others(item).await
    }
    async fn compare(&self, item: &MoveItem) -> Result<Comparison, MailError> {
        self.compare_(item).await
    }
    async fn finish_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.verified.lock().await.remove(&item.id);
        self.finish_item_(item).await
    }
    async fn silence(&self, item: &MoveItem, silent: bool) -> Result<(), MailError> {
        self.silence_(item, silent).await
    }
    async fn redirect(&self, domain: Uuid, refused: bool) -> Result<(), MailError> {
        self.redirect_(self.domain(domain)?, refused).await
    }
    async fn leave_source(&self) -> Result<(), MailError> {
        self.leave_source_().await
    }
    async fn settled(&self) -> Result<bool, MailError> {
        self.settled_().await
    }
    async fn count_source(&self, item: &MoveItem) -> Result<u64, MailError> {
        self.count_source_(item).await
    }
    async fn drained(&self) -> Result<bool, MailError> {
        self.drained_().await
    }
    async fn clean_item(&self, item: &MoveItem) -> Result<(), MailError> {
        self.clean_item_(item).await
    }
    async fn clean_source(&self) -> Result<(), MailError> {
        self.clean_source_().await
    }
    async fn drop_target(&self) -> Result<(), MailError> {
        self.drop_target_().await
    }
    async fn end(&self) -> Result<(), MailError> {
        self.end_keys().await
    }
}
