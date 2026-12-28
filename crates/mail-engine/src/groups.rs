//! Shared mailboxes. The server calls them groups: accounts without a sign-in, and each
//! person lists the ones that it can open.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::{
    AccountAccess, AccountRef, AccountUses, CreateGroupRequest, MailError, Provisioned,
    StalwartEngine,
    client::SetResponse,
    stalwart::{
        ACCOUNT_PROPERTIES, PAGE, Permissions, RawAccount, adopt_account, alias_list, check_quota,
        may_exist, normalize_local_part, owner_marker,
    },
};

impl StalwartEngine {
    pub(crate) async fn provide_group(
        &self,
        request: CreateGroupRequest,
    ) -> Result<Provisioned<AccountRef>, MailError> {
        let local_part = normalize_local_part(&request.local_part)?;
        let quota = check_quota(request.quota_bytes)?;
        let marker = owner_marker(request.owner_ref);
        self.own_domain(&request.domain).await?;
        let domain_id = request.domain.id.0.as_str();
        if let Some(existing) = self.lookup_account(domain_id, &local_part).await? {
            return adopt_group(existing, &marker);
        }
        let value = json!({
            "@type": "Group",
            "name": local_part,
            "domainId": domain_id,
            "description": marker,
            "permissions": Permissions::Inherit
                .with_access(AccountAccess::Refused, AccountUses::ALL),
            "quotas": {"maxDiskQuota": quota},
            "aliases": alias_list(&BTreeSet::new(), Some(request.owner_ref), domain_id),
        });
        match self.client.create("Account", value).await {
            Ok(id) => Ok(Provisioned {
                value: self.raw_account(&id).await?.into(),
                created: true,
            }),
            Err(error) if may_exist(&error) => {
                match self.lookup_account(domain_id, &local_part).await {
                    Ok(Some(existing)) => {
                        let adopted = adopt_group(existing, &marker)?;
                        self.after(&error).await?;
                        Ok(adopted)
                    }
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn replace_members(
        &self,
        group: &AccountRef,
        members: &[AccountRef],
    ) -> Result<bool, MailError> {
        let own = self.own_account(group).await?;
        if !own.is_group() {
            return Err(MailError::Conflict(format!(
                "account {} is not a shared mailbox",
                group.address
            )));
        }
        let present = self.members_of(&group.id).await?;
        let gone: Vec<&String> = present
            .iter()
            .filter(|id| !members.iter().any(|member| member.id == **id))
            .collect();
        self.set_membership(&group.id, &gone, false).await?;

        let mut missing = Vec::new();
        let mut new = Vec::new();
        let ids: Vec<String> = members.iter().map(|member| member.id.clone()).collect();
        for (members, ids) in members.chunks(PAGE).zip(ids.chunks(PAGE)) {
            // The numbers of deleted accounts go to others, so the ID alone is not enough.
            let found: Vec<RawAccount> = self
                .client
                .get_many("Account", ids, &ACCOUNT_PROPERTIES)
                .await?;
            for member in members {
                let right = found.iter().any(|account| {
                    account.id == member.id
                        && account.is(member)
                        && account.domain_id == own.domain_id
                        && !account.is_group()
                });
                if !right {
                    missing.push(member);
                } else if !present.contains(&member.id) {
                    new.push(&member.id);
                }
            }
        }
        // A number in the list that now belongs to somebody else.
        let strangers: Vec<&String> = missing
            .iter()
            .map(|member| &member.id)
            .filter(|id| present.contains(id))
            .collect();
        self.set_membership(&group.id, &strangers, false).await?;
        self.set_membership(&group.id, &new, true).await?;

        let changed = !(gone.is_empty() && strangers.is_empty() && new.is_empty());
        if changed {
            let count = self.members_of(&group.id).await?.len();
            if count != members.len() - missing.len() {
                return Err(MailError::Protocol(
                    "the shared mailbox has other members than were set".into(),
                ));
            }
        }
        match missing.first() {
            None => Ok(changed),
            Some(member) => Err(MailError::Conflict(format!(
                "member {} is not on the mail server",
                member.address
            ))),
        }
    }

    async fn members_of(&self, group: &str) -> Result<Vec<String>, MailError> {
        let filter = json!({"memberGroupIds": group});
        self.client.query_all("Account", filter, PAGE).await
    }

    async fn set_membership(
        &self,
        group: &str,
        accounts: &[&String],
        member: bool,
    ) -> Result<(), MailError> {
        let value = if member {
            Value::Bool(true)
        } else {
            Value::Null
        };
        for accounts in accounts.chunks(PAGE) {
            let patches: BTreeMap<&str, Value> = accounts
                .iter()
                .map(|id| {
                    let patch = json!({format!("memberGroupIds/{group}"): value});
                    (id.as_str(), patch)
                })
                .collect();
            let mut response: SetResponse = self
                .client
                .call("x:Account/set", json!({"update": patches}))
                .await?;
            for id in accounts {
                match response.not_updated.remove(*id).map(MailError::from) {
                    // Whoever is gone can open nothing.
                    Some(MailError::NotFound) if !member => {}
                    Some(error) => return Err(error),
                    None if response.updated.contains_key(*id) => {}
                    None => {
                        return Err(MailError::Protocol(
                            "a member was neither changed nor refused".into(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

fn adopt_group(existing: RawAccount, marker: &str) -> Result<Provisioned<AccountRef>, MailError> {
    if !existing.is_group() {
        return Err(MailError::Conflict(format!(
            "account {} is not a shared mailbox",
            existing.email_address
        )));
    }
    adopt_account(existing, marker)
}
