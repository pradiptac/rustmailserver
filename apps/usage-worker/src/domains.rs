//! Tells the gateway of the webmail which mail server holds a domain. One address
//! of the webmail serves the customers of all servers.

use std::{path::Path, time::Duration};

use resellermail_metrics::Job;

use crate::webmail::replace;

/// A domain that moved is signed in at its new server this soon.
const EVERY: Duration = Duration::from_secs(3);
const FILE: &str = "domains";

/// Always in the same order, so that the file changes only with its content.
fn list(mut domains: Vec<(String, String)>) -> String {
    domains.sort();
    let lines = domains
        .iter()
        .map(|(name, node)| format!("{name} {node}\n"));
    lines.collect()
}

/// Whether there was something new. The gateway sees the old list or the new one.
fn write(dir: &Path, domains: Vec<(String, String)>) -> std::io::Result<bool> {
    let path = dir.join(FILE);
    let new = list(domains);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == new) {
        return Ok(false);
    }
    replace(&path, &new)?;
    Ok(true)
}

/// Never ends.
pub async fn keep_written(
    dir: &Path,
    domains: impl AsyncFn() -> anyhow::Result<Vec<(String, String)>>,
) -> anyhow::Result<()> {
    let job = Job::new("domain_list", EVERY);
    loop {
        let step = async { anyhow::Ok(write(dir, domains().await?)?) };
        match step.await {
            Ok(new) => {
                job.succeeded();
                if new {
                    tracing::info!("list of domains written");
                }
            }
            Err(error) => {
                job.failed();
                tracing::error!(%error, "cannot update the list of domains");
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
        let read = || std::fs::read_to_string(dir.join(FILE)).unwrap();
        // The gateway waits for the file, also while there are no domains.
        assert!(write(&dir, Vec::new()).unwrap());
        assert_eq!(read(), "");
        assert!(!write(&dir, Vec::new()).unwrap());
        assert!(write(&dir, domains(&[("a.example", "node01")])).unwrap());
        assert!(!write(&dir, domains(&[("a.example", "node01")])).unwrap());
        assert!(write(&dir, domains(&[("a.example", "node02")])).unwrap());
        assert_eq!(read(), "a.example node02\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
