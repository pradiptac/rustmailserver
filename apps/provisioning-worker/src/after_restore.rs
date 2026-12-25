//! The commands for a person after a database was restored. `scripts/after-restore.sh`
//! calls them.
#![expect(clippy::print_stdout, reason = "commands that a person runs")]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Context, bail};
use resellermail_mail_engine::MailEngine;
use resellermail_rbac::Db;
use resellermail_recovery::{
    AfterRestore, Contents, Gone, Identity, Note, Options, Outcome, Place, Upgrades, confirm_clock,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Left out in every series of documents.
const SERIES_JUMP: i32 = 1000;

pub const USAGE: &str =
    "after-restore [--apply] [--since SERVER=TIME] [--redirected SERVER=DOMAIN,DOMAIN]
              [--imap-renewed SERVER] [--series-jump NUMBER] [--gone-customers]
              With --gone-customers it reads the list of infrastructure/backup/scripts/gone.sh
settle-domain NAME --on SERVER | --go-on
adopt-domain NAME --on SERVER --customer ID
database-upgrade announce|count|accept|cancel|lost SERVER --system NUMBER --timeline NUMBER
              [--restore-id ID] [--reason TEXT]
confirm-clock --reason TEXT";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    AfterRestore,
    Settle,
    Adopt,
    Upgrade,
    Clock,
}

impl Command {
    pub fn parse(name: &str) -> anyhow::Result<Self> {
        Ok(match name {
            "after-restore" => Self::AfterRestore,
            "settle-domain" => Self::Settle,
            "adopt-domain" => Self::Adopt,
            "database-upgrade" => Self::Upgrade,
            "confirm-clock" => Self::Clock,
            other => bail!("unknown command `{other}`; expected nothing or:\n{USAGE}"),
        })
    }

    pub async fn run(
        self,
        db: Db,
        engines: BTreeMap<String, Arc<dyn MailEngine>>,
        arguments: impl Iterator<Item = String>,
    ) -> anyhow::Result<()> {
        let all = &AfterRestore::new(db.clone(), engines);
        match self {
            Self::AfterRestore => {
                let read = || std::io::read_to_string(std::io::stdin());
                after_restore(all, &options(arguments, read)?).await
            }
            Self::Settle => settle(all, arguments).await,
            Self::Adopt => adopt(all, arguments).await,
            Self::Upgrade => upgrade(&Upgrades::new(db), arguments).await,
            Self::Clock => clock(&db, arguments).await,
        }
    }
}

/// `list`: where the one of the gone customers comes from.
fn options(
    mut arguments: impl Iterator<Item = String>,
    list: impl Fn() -> std::io::Result<String>,
) -> anyhow::Result<Options> {
    let mut options = Options {
        apply: false,
        since: BTreeMap::new(),
        redirected: None,
        renumbered: BTreeSet::new(),
        gone: None,
        series_jump: SERIES_JUMP,
    };
    while let Some(argument) = arguments.next() {
        if argument == "--apply" {
            options.apply = true;
            continue;
        }
        if argument == "--gone-customers" {
            options.gone = Some(list()?.parse::<Gone>()?);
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

/// `scripts/accept-database.sh` asks the database who it is and counts what it holds: this
/// process has no key of the databases of the mail servers.
async fn upgrade(
    upgrades: &Upgrades,
    mut arguments: impl Iterator<Item = String>,
) -> anyhow::Result<()> {
    let (Some(what), Some(server)) = (arguments.next(), arguments.next()) else {
        bail!("expected:\n{USAGE}");
    };
    let (mut system, mut timeline, mut restore_id, mut reason) = (None, None, None, None);
    while let Some(argument) = arguments.next() {
        let value = arguments
            .next()
            .with_context(|| format!("{argument} needs a value"))?;
        match argument.as_str() {
            "--system" => system = Some(value),
            "--timeline" => timeline = Some(value),
            "--restore-id" => restore_id = Some(value.parse().context("--restore-id")?),
            "--reason" => reason = Some(value),
            other => bail!("unknown argument `{other}`; expected:\n{USAGE}"),
        }
    }
    if what == "lost" {
        upgrades.lost(&server).await?;
        println!("{server} counts as restored now.");
        return Ok(());
    }
    let now = Identity {
        system: system.context("--system is missing")?,
        timeline: timeline.context("--timeline is missing")?,
        restore_id,
    };
    match what.as_str() {
        "announce" => {
            let reason = reason.context("--reason is missing")?;
            upgrades.announce(&server, &now, &reason).await?;
            println!("The upgrade of {server} is announced. The platform is locked.");
        }
        "count" => {
            let contents = contents(&std::io::read_to_string(std::io::stdin())?)?;
            upgrades.count(&server, &now, &contents).await?;
            println!("Counted: {} tables.", contents.0.len());
        }
        "accept" => {
            let contents = contents(&std::io::read_to_string(std::io::stdin())?)?;
            upgrades.accept(&server, &now, &contents).await?;
            println!(
                "{server} holds the same as before, in {} tables.",
                contents.0.len()
            );
        }
        "cancel" => {
            upgrades.cancel(&server, &now).await?;
            println!("The announcement for {server} is gone.");
        }
        other => bail!("unknown command `{other}`; expected:\n{USAGE}"),
    }
    Ok(())
}

/// Shows the time that it confirms, so that a wrong one is still noticed.
async fn clock(db: &Db, arguments: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let arguments: Vec<String> = arguments.collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let ["--reason", reason] = arguments.as_slice() else {
        bail!("expected: confirm-clock --reason TEXT");
    };
    let done = confirm_clock(db, reason).await?;
    println!("The clock says {}.", done.now.format(&Rfc3339)?);
    println!(
        "{}",
        match done.waited_until {
            Some(_) => "It counts as right now. Bills that are due and what is old enough go on.",
            None => "Nothing waits for it.",
        }
    );
    Ok(())
}

/// One table in each line: `number of rows|number made of them|database.schema.table`. The
/// last line is `complete`, because a list that was cut off must not count.
fn contents(text: &str) -> anyhow::Result<Contents> {
    let mut lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    if lines.pop() != Some("complete") {
        bail!("the list of what the database holds is not complete");
    }
    let mut contents = Contents::default();
    for line in lines {
        let mut parts = line.splitn(3, '|');
        let (Some(rows), Some(sum), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
            bail!("not a line of the list: {line}");
        };
        let rows = rows
            .parse()
            .with_context(|| format!("not a number: {line}"))?;
        if contents
            .0
            .insert(name.to_owned(), (rows, sum.to_owned()))
            .is_some()
        {
            bail!("twice in the list: {name}");
        }
    }
    Ok(contents)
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
        read_with(arguments, "")
    }
    fn read_with(arguments: &[&str], list: &str) -> anyhow::Result<Options> {
        let arguments = arguments.iter().map(|text| (*text).to_owned());
        options(arguments, || Ok(list.to_owned()))
    }

    #[test]
    fn a_list_that_was_cut_off_does_not_count() {
        let all = contents("3|77|a.b.c\n0|0|a.b.d|e\ncomplete\n").unwrap();
        assert_eq!(all.0["a.b.c"], (3, "77".into()));
        assert_eq!(all.0["a.b.d|e"], (0, "0".into()));
        for text in [
            "",
            "3|77|a.b.c\n",
            "3|a.b.c\ncomplete\n",
            "x|1|a\ncomplete",
            "1|1|a\n1|1|a\ncomplete",
        ] {
            assert!(contents(text).is_err(), "{text:?}");
        }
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
    fn a_list_of_gone_customers_that_cannot_be_read_stops_everything() {
        let list = "customers 1 2026-12-25T10:00:00Z\nend 0\n";
        assert!(read(&["--apply"]).unwrap().gone.is_none());
        let found = read_with(&["--gone-customers", "--apply"], list).unwrap();
        assert!(found.apply && found.gone.is_some());
        for broken in ["", "customers 1 2026-12-25T10:00:00Z\n"] {
            assert!(read_with(&["--gone-customers"], broken).is_err());
        }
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
