//! Tells the gateway of the webmail which mail server holds a domain, and which addresses
//! belong to one mailbox. One address of the webmail serves the customers of all servers.

use std::{path::Path, time::Duration};

use resellermail_metrics::Job;
use resellermail_nodes::Routes;

use crate::webmail::replace;

/// A domain that moved is signed in at its new server this soon.
const EVERY: Duration = Duration::from_secs(3);
/// As in `domains.lua` of the gateway.
const DOMAINS: &str = "domains";
const NAMES: &str = "names";
const PHONES: &str = "phones";

/// Always in the same order, so that the file changes only with its content.
fn list(mut lines: Vec<(String, String)>) -> String {
    lines.sort();
    let lines = lines
        .iter()
        .map(|(first, second)| format!("{first} {second}\n"));
    lines.collect()
}

/// Whether there was something new. The gateway sees the old list or the new one.
fn write(dir: &Path, file: &str, lines: Vec<(String, String)>) -> std::io::Result<bool> {
    let path = dir.join(file);
    let new = list(lines);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == new) {
        return Ok(false);
    }
    replace(&path, &new)?;
    Ok(true)
}

/// The addresses first: whoever has just got a domain is asked for his own.
fn write_all(dir: &Path, routes: Routes) -> std::io::Result<bool> {
    let names = write(dir, NAMES, routes.names)?;
    let phones = routes
        .phones
        .into_iter()
        .map(|address| (address, "on".to_owned()));
    let phones = write(dir, PHONES, phones.collect())?;
    Ok(write(dir, DOMAINS, routes.domains)? || names || phones)
}

/// Never ends.
pub async fn keep_written(
    dir: &Path,
    routes: impl AsyncFn() -> anyhow::Result<Routes>,
) -> anyhow::Result<()> {
    let job = Job::new("domain_list", EVERY);
    loop {
        let step = async { anyhow::Ok(write_all(dir, routes().await?)?) };
        match step.await {
            Ok(new) => {
                job.succeeded();
                if new {
                    tracing::info!("lists for the gateway written");
                }
            }
            Err(error) => {
                job.failed();
                tracing::error!(%error, "cannot update the lists for the gateway");
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn domains(of: &[(&str, &str)]) -> Vec<(String, String)> {
        of.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
    }

    #[test]
    fn one_line_for_each_domain_in_order() {
        let some = [("b.example", "node02"), ("a.example", "node01")];
        assert_eq!(list(domains(&some)), "a.example node01\nb.example node02\n");
        assert_eq!(list(Vec::new()), "");
    }

    #[test]
    fn written_only_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("p8-domains-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = || std::fs::read_to_string(dir.join(DOMAINS)).unwrap();
        // The gateway waits for the file, also while there are no domains.
        assert!(write(&dir, DOMAINS, Vec::new()).unwrap());
        assert_eq!(read(), "");
        assert!(!write(&dir, DOMAINS, Vec::new()).unwrap());
        assert!(write(&dir, DOMAINS, domains(&[("a.example", "node01")])).unwrap());
        assert!(!write(&dir, DOMAINS, domains(&[("a.example", "node01")])).unwrap());
        assert!(write(&dir, DOMAINS, domains(&[("a.example", "node02")])).unwrap());
        assert_eq!(read(), "a.example node02\n");
        let routes = Routes {
            domains: domains(&[("a.example", "node02")]),
            names: domains(&[("ann@a.example", "anna@a.example")]),
            phones: vec!["anna@a.example".into()],
        };
        assert!(write_all(&dir, routes.clone()).unwrap());
        assert!(!write_all(&dir, routes).unwrap());
        let names = std::fs::read_to_string(dir.join(NAMES)).unwrap();
        assert_eq!(names, "ann@a.example anna@a.example\n");
        let phones = std::fs::read_to_string(dir.join(PHONES)).unwrap();
        assert_eq!(phones, "anna@a.example on\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
