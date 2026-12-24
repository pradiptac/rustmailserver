//! The commands for a person after a database was restored. `scripts/after-restore.sh`
//! calls them.
#![expect(clippy::print_stdout, reason = "commands that a person runs")]

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, bail};
use resellermail_recovery::{AfterRestore, Note, Options, Outcome, Place};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Left out in every series of documents.
const SERIES_JUMP: i32 = 1000;

pub const USAGE: &str =
    "after-restore [--apply] [--since SERVER=TIME] [--redirected SERVER=DOMAIN,DOMAIN]
              [--imap-renewed SERVER] [--series-jump NUMBER]
settle-domain NAME --on SERVER | --go-on
adopt-domain NAME --on SERVER --customer ID";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    AfterRestore,
    Settle,
    Adopt,
}

impl Command {
    pub fn parse(name: &str) -> anyhow::Result<Self> {
        Ok(match name {
            "after-restore" => Self::AfterRestore,
            "settle-domain" => Self::Settle,
            "adopt-domain" => Self::Adopt,
            other => bail!("unknown command `{other}`; expected nothing or:\n{USAGE}"),
        })
    }

    pub async fn run(
        self,
        all: &AfterRestore,
        arguments: impl Iterator<Item = String>,
    ) -> anyhow::Result<()> {
        match self {
            Self::AfterRestore => after_restore(all, &options(arguments)?).await,
            Self::Settle => settle(all, arguments).await,
            Self::Adopt => adopt(all, arguments).await,
        }
    }
}

fn options(mut arguments: impl Iterator<Item = String>) -> anyhow::Result<Options> {
    let mut options = Options {
        apply: false,
        since: BTreeMap::new(),
        redirected: None,
        renumbered: BTreeSet::new(),
        series_jump: SERIES_JUMP,
    };
    while let Some(argument) = arguments.next() {
        if argument == "--apply" {
            options.apply = true;
            continue;
        }
        let value = arguments
            .next()
            .with_context(|| format!("{argument} needs a value"))?;
        let pair = || {
            let pair = value.split_once('=');
            pair.with_context(|| format!("{argument} needs SERVER=…"))
        };
        match argument.as_str() {
            "--since" => {
                let (server, time) = pair()?;
                let time = OffsetDateTime::parse(time, &Rfc3339)
                    .with_context(|| format!("{time} is no time like 2026-05-01T12:00:00Z"))?;
                options.since.insert(server.to_owned(), time);
            }
            "--redirected" => {
                let (server, domains) = pair()?;
                let domains = domains.split(',').filter(|name| !name.is_empty());
                let all = options.redirected.get_or_insert_default();
                all.insert(server.to_owned(), domains.map(str::to_owned).collect());
            }
            "--imap-renewed" => {
                options.renumbered.insert(value);
            }
            "--series-jump" => {
                let number: i32 = value.parse().context("--series-jump needs a number")?;
                // Half of what a series can hold.
                if !(1..=500_000).contains(&number) {
                    bail!("--series-jump needs a number from 1 to 500000");
                }
                options.series_jump = number;
            }
            other => bail!("unknown argument `{other}`; expected:\n{USAGE}"),
        }
    }
    Ok(options)
}

fn show(notes: &[Note]) {
    for note in notes {
        println!("{note}");
    }
}

async fn after_restore(all: &AfterRestore, options: &Options) -> anyhow::Result<()> {
    match all.run(options, &mut |report| show(&report.notes)).await? {
        Outcome::Nothing => println!("No database was restored. Nothing to do."),
        Outcome::Looked => println!("\nNothing was changed. The same with --apply does it."),
        Outcome::Waits(missing) => bail!(
            "not finished, so everything stays locked. Still missing: {}",
            missing.join("; ")
        ),
        Outcome::Finished => println!("\nFinished. The platform works again."),
    }
    Ok(())
}

async fn settle(
    all: &AfterRestore,
    mut arguments: impl Iterator<Item = String>,
) -> anyhow::Result<()> {
    let name = arguments.next().context(USAGE)?;
    let (how, server) = (arguments.next(), arguments.next());
    let place = match (how.as_deref(), server.as_deref()) {
        (Some("--go-on"), None) => Place::GoOn,
        (Some("--on"), Some(server)) => Place::On(server),
        _ => bail!("{USAGE}"),
    };
    let notes = all.settle(&name, place).await?;
    println!("{name} is no longer held.");
    show(&notes);
    Ok(())
}

async fn adopt(all: &AfterRestore, arguments: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let arguments: Vec<String> = arguments.collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let [name, "--on", server, "--customer", customer] = arguments.as_slice() else {
        bail!("{USAGE}");
    };
    let customer = customer.parse().context("--customer needs an ID")?;
    let adopted = all.adopt_domain(name, server, customer).await?;
    println!(
        "{name} belongs to the customer now, with {} mailboxes and {} forwarding addresses.",
        adopted.mailboxes, adopted.forwarders
    );
    show(&adopted.notes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(arguments: &[&str]) -> anyhow::Result<Options> {
        options(arguments.iter().map(|text| (*text).to_owned()))
    }

    #[test]
    fn arguments_are_read() {
        let found = read(&[
            "--apply",
            "--since",
            "node01=2026-05-01T12:00:00Z",
            "--redirected",
            "node01=a.test,b.test",
            "--redirected",
            "node02=",
            "--series-jump",
            "50",
        ])
        .unwrap();
        assert!(found.apply);
        assert_eq!(found.series_jump, 50);
        let redirected = found.redirected.unwrap();
        assert_eq!(redirected["node01"].len(), 2);
        assert!(redirected["node02"].is_empty());
        assert!(found.since.contains_key("node01"));
    }

    #[test]
    fn a_wrong_argument_does_nothing() {
        for wrong in [
            &["--aply"][..],
            &["--since", "yesterday"],
            &["--series-jump", "0"],
            &["--since"],
        ] {
            assert!(read(wrong).is_err(), "{wrong:?}");
        }
        assert!(read(&[]).unwrap().redirected.is_none());
    }
}
