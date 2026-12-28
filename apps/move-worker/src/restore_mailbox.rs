//! Brings back the lost mail of one mailbox. `scripts/restore-mailbox.sh` calls it, twice:
//! `check` says which mail server has to be copied, `bring` adds the mail. Here and not in
//! another worker, because only this process has keys that open mailboxes.
#![expect(clippy::print_stdout, reason = "commands that a person runs")]

use std::collections::BTreeMap;

use anyhow::{Context, bail};
use resellermail_mail_engine::{LostMailbox, MoveNode, StalwartLostMailbox};
use resellermail_rbac::Db;
use resellermail_recovery::{LostMail, MailboxPlace, Request};
use resellermail_runtime::Settings;
use secrecy::SecretString;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// The keys of the copy come through the input, as lines that the script for new mail
/// servers prints: `RM__MOVE_NODES__NODE01__API_KEY=…`.
const USAGE: &str = "restore-mailbox check|bring ADDRESS --by ADMINISTRATOR --reason TEXT
              [--to 2026-05-01T12:00:00Z] [--copy URL]";

#[derive(Debug)]
pub struct Command {
    request: Request,
    /// Address of the copy. Only looks without one.
    copy: Option<String>,
}

impl Command {
    pub fn parse(mut arguments: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let bring = match arguments.next().as_deref() {
            Some("check") => false,
            Some("bring") => true,
            _ => bail!("{USAGE}"),
        };
        let address = arguments.next().context(USAGE)?;
        let mut given: BTreeMap<String, String> = BTreeMap::new();
        while let Some(name) = arguments.next() {
            let value = arguments
                .next()
                .with_context(|| format!("{name} needs a value"))?;
            if !["--by", "--reason", "--to", "--copy"].contains(&name.as_str())
                || given.insert(name, value).is_some()
            {
                bail!("{USAGE}");
            }
        }
        let moment = given
            .get("--to")
            .map(|time| OffsetDateTime::parse(time, &Rfc3339))
            .transpose()
            .context("--to needs a time like 2026-05-01T12:00:00Z")?;
        let copy = given.remove("--copy");
        if bring != copy.is_some() {
            bail!("{USAGE}");
        }
        Ok(Self {
            request: Request {
                address,
                moment,
                reason: given.remove("--reason").context(USAGE)?,
                by: given.remove("--by").context(USAGE)?,
            },
            copy,
        })
    }

    pub async fn run(self, settings: &Settings, db: Db) -> anyhow::Result<()> {
        let lost_mail = LostMail::new(db);
        let place = lost_mail.check(&self.request).await?;
        let live = live(settings, &place)?;
        let Some(url) = self.copy else {
            println!("{}", place.then);
            return Ok(());
        };
        let copy = copy(
            url,
            &place.then,
            &std::io::read_to_string(std::io::stdin())?,
        )?;
        let mailbox =
            StalwartLostMailbox::open(copy, live, place.domain, place.mailbox, place.mailbox_then)
                .await
                .context("the mail server or its copy does not accept the keys")?;
        let done = lost_mail
            .bring_back(&self.request, &mailbox, cut_off())
            .await;
        // The keys end by themselves in an hour.
        if let Err(error) = mailbox.end().await {
            tracing::warn!(%error, "cannot destroy the short-lived keys");
        }
        let brought = match done {
            Ok(brought) => brought,
            Err(error) => bail!("{error}\n{} messages were added.", mailbox.brought()),
        };
        println!("{} {}", brought.messages, brought.refused);
        Ok(())
    }
}

/// `docker stop`, and Ctrl-C in the terminal of the script.
async fn cut_off() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Err(_) => std::future::pending().await,
    }
}

fn live(settings: &Settings, place: &MailboxPlace) -> anyhow::Result<MoveNode> {
    let name = &place.now;
    let node = settings.move_nodes.get(name).with_context(|| {
        format!("no keys for the mail server {name}; scripts/deploy.sh mail makes new ones")
    })?;
    Ok(MoveNode {
        name: name.clone(),
        base_url: node.base_url.clone(),
        move_key: node.api_key.clone(),
        provisioning_key: node.provisioning_key.clone(),
        ca_certificate: resellermail_runtime::ca(node.ca_certificate_path.as_deref())?,
    })
}

fn copy(base_url: String, node: &str, keys: &str) -> anyhow::Result<MoveNode> {
    let key = |name: &str| {
        let start = format!("RM__MOVE_NODES__{}__{name}=", node.to_uppercase());
        let found = keys.lines().find_map(|line| line.strip_prefix(&start));
        found
            .map(|key| SecretString::from(key.trim()))
            .with_context(|| format!("the input lacks the {name} of the copy"))
    };
    Ok(MoveNode {
        name: "copy".into(),
        base_url,
        move_key: key("API_KEY")?,
        provisioning_key: key("PROVISIONING_KEY")?,
        ca_certificate: None,
    })
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    fn read(arguments: &str) -> anyhow::Result<Command> {
        Command::parse(arguments.split(' ').map(str::to_owned))
    }

    #[test]
    fn arguments_are_read() {
        let found = read("check a@b.test --by c@d.test --reason why").unwrap();
        assert_eq!(found.request.address, "a@b.test");
        assert!(found.request.moment.is_none() && found.copy.is_none());
        let found = read(
            "bring a@b.test --by c@d.test --reason why --copy http://x --to 2026-05-01T12:00:00Z",
        )
        .unwrap();
        assert!(found.request.moment.is_some() && found.copy.is_some());
        for wrong in [
            "look a@b.test --by c --reason why",
            "check a@b.test --by c",
            "check a@b.test --by c --reason why --copy http://x",
            "bring a@b.test --by c --reason why",
            "check a@b.test --by c --by d --reason why",
            "check a@b.test --by c --reason why --to yesterday",
            "check a@b.test --by c --reason why --force yes",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn keys_of_the_copy_are_read() {
        let keys =
            "RM__MOVE_NODES__NODE01__API_KEY=one\nRM__MOVE_NODES__NODE01__PROVISIONING_KEY=two\n";
        let node = copy("http://x".into(), "node01", keys).unwrap();
        assert_eq!(node.move_key.expose_secret(), "one");
        assert_eq!(node.provisioning_key.expose_secret(), "two");
        assert!(copy("http://x".into(), "node02", keys).is_err());
    }
}
