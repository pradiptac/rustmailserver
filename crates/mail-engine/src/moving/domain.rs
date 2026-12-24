//! The domain on both servers, and the way of its mail.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use super::{
    StalwartMover, StalwartMovers,
    keys::Purpose,
    secrets::{MASK, act},
};
use crate::{
    DomainRef, EngineDomainId, MailEngine, MailError,
    client::{JmapClient, ignore_missing},
    stalwart::{RawDomain, owner_marker},
};

/// The list of domains that a server passes on: domain, and name of the route.
/// The setup of the servers has the rules that use it.
const MOVED: &str = "moved";

const DOMAIN: [&str; 3] = ["name", "enable", "description"];

/// What makes a signing key, besides its domain.
const SIGNING_KEY: [&str; 11] = [
    "@type",
    "auid",
    "canonicalization",
    "expire",
    "headers",
    "privateKey",
    "report",
    "selector",
    "stage",
    "thirdParty",
    "thirdPartyHash",
];

#[derive(Deserialize)]
struct Lookup {
    id: String,
    key: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    return_path: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    next_retry: Option<OffsetDateTime>,
    recipients: BTreeMap<String, Value>,
}

fn conflict(text: &str) -> MailError {
    MailError::Conflict(text.to_owned())
}

/// The refusal could repeat what was sent.
pub(super) fn without_text(error: MailError) -> MailError {
    match error {
        MailError::InvalidInput { properties, .. } => MailError::InvalidInput {
            message: "refused".into(),
            properties,
        },
        other => other,
    }
}

/// Everything that the server passes on.
async fn all_moved(client: &JmapClient) -> Result<Vec<Lookup>, MailError> {
    let filter = json!({"namespace": MOVED});
    let ids = client
        .query_all("MemoryLookupKeyValue", filter, 500)
        .await?;
    let mut all = Vec::with_capacity(ids.len());
    for ids in ids.chunks(500) {
        let found: Vec<Lookup> = client
            .get_many("MemoryLookupKeyValue", ids, &["key", "value"])
            .await?;
        all.extend(found);
    }
    Ok(all)
}

impl StalwartMovers {
    /// The domains that each server passes on to another one.
    pub async fn redirections(&self) -> Result<BTreeMap<String, Vec<String>>, MailError> {
        let mut all = BTreeMap::new();
        for (name, node) in &self.nodes {
            let key = node.create_key("look", Purpose::Route).await?;
            let found = all_moved(&key.client).await;
            node.destroy_key(&key.description).await?;
            all.insert(name.clone(), found?.into_iter().map(|e| e.key).collect());
        }
        Ok(all)
    }
}

impl StalwartMover {
    fn is_ours(&self, domain: &RawDomain) -> bool {
        domain.name == self.job.domain
            && domain.description.as_deref() == Some(&owner_marker(self.job.domain_id))
    }

    pub(super) fn owned(&self, domain: &RawDomain) -> DomainRef {
        DomainRef {
            id: EngineDomainId(domain.id.clone()),
            owner_ref: self.job.domain_id,
        }
    }

    async fn domain_by_id(
        &self,
        client: &JmapClient,
        id: &EngineDomainId,
    ) -> Result<Option<RawDomain>, MailError> {
        match client.get::<RawDomain>("Domain", &id.0, &DOMAIN).await {
            Ok(found) if self.is_ours(&found) => Ok(Some(found)),
            // The server has given the number to another domain.
            Ok(_) => Err(conflict("the domain belongs to another owner")),
            Err(MailError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn source_domain(&self) -> Result<Option<RawDomain>, MailError> {
        self.domain_by_id(&self.source.engine.client, &self.job.source_domain)
            .await
    }

    pub(super) async fn target_domain(&self) -> Result<Option<RawDomain>, MailError> {
        if let Some(id) = &self.job.target_domain {
            return self.domain_by_id(&self.target.engine.client, id).await;
        }
        match self.target.engine.lookup_domain(&self.job.domain).await? {
            Some(found) if self.is_ours(&found) => Ok(Some(found)),
            Some(_) => Err(conflict("the domain belongs to another owner")),
            None => Ok(None),
        }
    }

    /// The name of the server to which `client` passes the domain on.
    async fn moved_to(&self, client: &JmapClient) -> Result<Option<Lookup>, MailError> {
        let all = all_moved(client).await?;
        Ok(all.into_iter().find(|entry| entry.key == self.job.domain))
    }

    pub(super) async fn redirected(&self) -> Result<bool, MailError> {
        let route = self.client(&self.source, Purpose::Route).await?;
        match self.moved_to(&route).await? {
            Some(entry) if entry.value == self.target.name => Ok(true),
            Some(_) => Err(conflict(
                "the source passes the domain on to another server",
            )),
            None => Ok(false),
        }
    }

    /// Finds out at the beginning what would fail behind the point of no return.
    async fn check_routes(&self) -> Result<(), MailError> {
        #[derive(Deserialize)]
        struct Route {
            #[serde(rename = "@type")]
            kind: String,
            name: String,
        }
        let source = self.client(&self.source, Purpose::Route).await?;
        let routes: Vec<Route> = source
            .call::<Listed<Route>>("x:MtaRoute/get", json!({"ids": null}))
            .await?
            .list;
        if !routes
            .iter()
            .any(|route| route.kind == "Relay" && route.name == self.target.name)
        {
            return Err(conflict("the source has no route to the target"));
        }
        let rules = [
            ("MtaOutboundStrategy", "route"),
            ("MtaStageRcpt", "allowRelaying"),
        ];
        for (object, property) in rules {
            let rule: Value = source.get(object, "singleton", &[property]).await?;
            let mentions = |value: &Value| {
                let text = value["if"].as_str().unwrap_or_default();
                text.contains(&format!("key_exists('{MOVED}'"))
            };
            // The first rule that applies counts.
            if !mentions(&rule[property]["match"]["0"]) {
                return Err(conflict("the source has no rules for moved domains"));
            }
        }
        self.redirected().await?;
        let target = self.client(&self.target, Purpose::Route).await?;
        if self.moved_to(&target).await?.is_some() {
            return Err(conflict("the target still passes the domain on"));
        }
        Ok(())
    }

    pub(super) async fn prepare_domain_(&self) -> Result<EngineDomainId, MailError> {
        if self.source_domain().await?.is_none() {
            return Err(MailError::NotFound);
        }
        self.check_routes().await?;
        let id = match self.target_domain().await? {
            // From a move that does not know it, it can only be switched off.
            Some(found) if found.enable && self.job.target_domain.is_none() => {
                return Err(conflict("the target already uses the domain"));
            }
            Some(found) => found.id,
            None => {
                let value = json!({
                    "name": self.job.domain,
                    "description": owner_marker(self.job.domain_id),
                    "enable": false,
                    "certificateManagement": {"@type": "Manual"},
                    "dnsManagement": {"@type": "Manual"},
                    // The server would make keys that are not in the DNS.
                    "dkimManagement": {"@type": "Manual"},
                });
                self.target.engine.client.create("Domain", value).await?
            }
        };
        self.copy_signing_keys(&id).await?;
        Ok(EngineDomainId(id))
    }

    async fn copy_signing_keys(&self, target: &str) -> Result<(), MailError> {
        let provisioning = &self.target.engine.client;
        let source = signing_keys(&self.source.engine.client, &self.job.source_domain.0).await?;
        let mut same = 0;
        for key in signing_keys(provisioning, target).await? {
            let id = key["id"].as_str().unwrap_or_default();
            let is_same = |other: &Value| {
                ["@type", "selector", "publicKey", "stage"]
                    .iter()
                    .all(|property| other[*property] == key[*property])
            };
            if source.iter().any(is_same) {
                same += 1;
            } else {
                ignore_missing(provisioning.destroy("DkimSignature", id).await)?;
            }
        }
        if same == source.len() {
            return Ok(());
        }
        let known: Vec<Value> = signing_keys(provisioning, target).await?;
        let domain = self.job.source_domain.0.clone();
        let revealed = self
            .source
            .reveal(&self.keys.tag, move |client| async move {
                signing_keys(&client, &domain).await
            })
            .await?;
        for key in revealed {
            let there = |other: &Value| {
                other["@type"] == key["@type"] && other["selector"] == key["selector"]
            };
            if known.iter().any(there) {
                continue;
            }
            let secret = key["privateKey"]["secret"].as_str();
            if secret.is_none_or(|secret| secret == MASK) {
                return Err(MailError::Unavailable("signing keys are masked".into()));
            }
            let mut value: Map<String, Value> = SIGNING_KEY
                .iter()
                .map(|property| ((*property).to_owned(), key[*property].clone()))
                .collect();
            value.insert("domainId".into(), target.into());
            provisioning
                .create("DkimSignature", Value::Object(value))
                .await
                .map_err(without_text)?;
        }
        let public = |keys: &[Value]| {
            let mut keys: Vec<String> = keys
                .iter()
                .map(|key| format!("{} {}", key["selector"], key["publicKey"]))
                .collect();
            keys.sort();
            keys
        };
        if public(&source) == public(&signing_keys(provisioning, target).await?) {
            Ok(())
        } else {
            Err(MailError::Protocol("the signing keys differ".into()))
        }
    }

    pub(super) async fn switch_target_(&self, enabled: bool) -> Result<(), MailError> {
        let domain = self.target_domain().await?.ok_or(MailError::NotFound)?;
        if domain.enable == enabled {
            return Ok(());
        }
        self.target
            .engine
            .set_domain_enabled(&self.owned(&domain), enabled)
            .await
    }

    pub(super) async fn redirect_(&self, refused: bool) -> Result<(), MailError> {
        let target = self.target_domain().await?.ok_or(MailError::NotFound)?;
        if !target.enable && !refused {
            return Err(conflict("the target does not accept the domain yet"));
        }
        self.check_routes().await?;
        let route = self.client(&self.source, Purpose::Route).await?;
        if !self.redirected().await? {
            let entry = json!({
                "namespace": MOVED,
                "key": self.job.domain,
                "value": self.target.name,
                "isGlobPattern": false,
            });
            route.create("MemoryLookupKeyValue", entry).await?;
        }
        // Also if the entry was there: perhaps it never took effect.
        act(&route, "ReloadLookupStores").await
    }

    pub(super) async fn leave_source_(&self) -> Result<(), MailError> {
        // Without the redirection the source would refuse all mail.
        if !self.redirected().await? {
            return Err(conflict("the domain is not redirected"));
        }
        match self.source_domain().await? {
            Some(domain) if domain.enable => {
                let own = self.owned(&domain);
                self.source.engine.set_domain_enabled(&own, false).await
            }
            _ => Ok(()),
        }
    }

    /// Messages in the queue of the source from or to the domain.
    async fn waiting(&self) -> Result<Vec<Waiting>, MailError> {
        let route = self.client(&self.source, Purpose::Route).await?;
        let filter = json!({"text": format!("@{}", self.job.domain)});
        let ids = route.query_all("QueuedMessage", filter, 500).await?;
        let mut waiting = Vec::new();
        for ids in ids.chunks(500) {
            let properties = ["returnPath", "nextRetry", "recipients"];
            waiting.extend(
                route
                    .get_many::<Waiting>("QueuedMessage", ids, &properties)
                    .await?,
            );
        }
        // The server finds parts of names too.
        waiting.retain(|message| {
            self.is_in_domain(&message.return_path)
                || message.recipients.keys().any(|to| self.is_in_domain(to))
        });
        Ok(waiting)
    }

    fn is_in_domain(&self, address: &str) -> bool {
        address
            .rsplit_once('@')
            .is_some_and(|(_, domain)| domain.eq_ignore_ascii_case(&self.job.domain))
    }

    pub(super) async fn settled_(&self) -> Result<bool, MailError> {
        if !self.redirected().await? {
            return Err(conflict("the domain is not redirected"));
        }
        // The server decides at each attempt where a message goes. So only those
        // whose attempt is under way or due can still end up in a mailbox here.
        let soon = OffsetDateTime::now_utc() + time::Duration::seconds(5);
        let waiting = self.waiting().await?;
        Ok(waiting.iter().all(|message| {
            message.next_retry.is_some_and(|next| next > soon)
                || !message.recipients.keys().any(|to| self.is_in_domain(to))
        }))
    }

    pub(super) async fn drained_(&self) -> Result<bool, MailError> {
        self.waiting().await.map(|waiting| waiting.is_empty())
    }

    /// Whatever is deleted at the source: only while it passes everything on to a
    /// target that accepts it.
    pub(super) async fn check_replaced(&self) -> Result<(), MailError> {
        let accepted = self
            .target_domain()
            .await?
            .map_or(self.job.deleted, |domain| domain.enable);
        if accepted && self.redirected().await? {
            Ok(())
        } else {
            Err(conflict("the target has not replaced the source"))
        }
    }

    pub(super) async fn clean_source_(&self) -> Result<(), MailError> {
        if self.source_domain().await?.is_some() {
            self.check_replaced().await?;
            if !self.drained_().await? {
                return Err(MailError::Busy);
            }
            self.source
                .engine
                .delete_domain(&self.job.source_domain)
                .await?;
        }
        // Last, so that no mail is refused or kept here in between.
        let route = self.client(&self.source, Purpose::Route).await?;
        if self.redirected().await?
            && let Some(entry) = self.moved_to(&route).await?
        {
            ignore_missing(route.destroy("MemoryLookupKeyValue", &entry.id).await)?;
        }
        // Also if the entry was gone: with one that only the server remembers,
        // mail would go round in circles after a move back.
        act(&route, "ReloadLookupStores").await
    }

    pub(super) async fn drop_target_(&self) -> Result<(), MailError> {
        if self.redirected().await? {
            return Err(conflict("the source already passes mail on to the target"));
        }
        let Some(domain) = self.target_domain().await? else {
            return Ok(());
        };
        let engine = &self.target.engine;
        if domain.enable {
            engine
                .set_domain_enabled(&self.owned(&domain), false)
                .await?;
        }
        let id = EngineDomainId(domain.id);
        // The refusal names what is left in the domain, perhaps not everything.
        loop {
            let refused = match engine.client.try_destroy("Domain", &id.0).await? {
                Ok(()) => return Ok(()),
                Err(refused) if refused.kind == "objectIsLinked" => refused,
                Err(refused) => return ignore_missing(Err((*refused).into())),
            };
            let mut others = refused.linked_objects;
            others.retain(|linked| linked.object != "DkimSignature");
            if others.is_empty() {
                return engine.delete_domain(&id).await;
            }
            let mut progress = false;
            for linked in others {
                if !matches!(linked.object.as_str(), "Account" | "MailingList") {
                    return Err(MailError::InUse);
                }
                match engine.client.destroy(&linked.object, &linked.id).await {
                    Ok(()) => progress = true,
                    Err(MailError::NotFound) => {}
                    Err(error) => return Err(error),
                }
            }
            if !progress {
                return Err(MailError::Busy);
            }
        }
    }
}

#[derive(Deserialize)]
struct Listed<T> {
    list: Vec<T>,
}

async fn signing_keys(client: &JmapClient, domain: &str) -> Result<Vec<Value>, MailError> {
    let filter = json!({"domainId": domain});
    let ids = client.query_all("DkimSignature", filter, 100).await?;
    let mut properties = SIGNING_KEY.to_vec();
    properties.extend(["id", "domainId", "publicKey"]);
    let mut keys: Vec<Value> = client.get_many("DkimSignature", &ids, &properties).await?;
    keys.retain(|key| key["domainId"] == domain);
    Ok(keys)
}
