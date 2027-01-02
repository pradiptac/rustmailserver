//! Every regular job of the platform on a database with as many mailboxes as one machine
//! carries: how long a run takes, how much memory it needs, and that it finds what it
//! should. Needs the database of `scripts/test-load.sh`, which runs this.

#![allow(clippy::unwrap_used, clippy::print_stdout)] // it prints its table

use std::{
    cell::Cell,
    fs,
    future::Future,
    time::{Duration, Instant},
};

use resellermail_abuse::Detector;
use resellermail_auth::AccountEmails;
use resellermail_billing::{emails::Emails, work::Worker};
use resellermail_config::{AbuseSettings, EmailSettings, PortalSettings};
use resellermail_crypto::Sealer;
use resellermail_rbac::Db;
use serde_json::json;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const AT_MOST: Duration = Duration::from_secs(5);

/// A line of what the system knows about this process, in megabytes.
fn status(name: &str) -> u64 {
    let text = fs::read_to_string("/proc/self/status").unwrap();
    let line = text.lines().find(|line| line.starts_with(name)).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        / 1024
}

struct Report {
    /// `LOAD_JOBS=usage,abuse` runs only the jobs with these words in their name.
    only: Option<String>,
    late: Vec<String>,
}

impl Report {
    /// Runs a job as its worker does, again and again while there is more, at most
    /// `runs` times.
    async fn job<F, E>(&mut self, name: &str, runs: u32, mut run: impl FnMut() -> F)
    where
        F: Future<Output = Result<bool, E>>,
        E: std::fmt::Display,
    {
        if let Some(only) = &self.only
            && !only.split(',').any(|word| name.contains(word))
        {
            return;
        }
        fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = status("VmRSS");
        let (mut longest, mut done, begun) = (Duration::ZERO, 0, Instant::now());
        let mut problem = String::new();
        while done < runs {
            let start = Instant::now();
            let result = run().await;
            longest = longest.max(start.elapsed());
            done += 1;
            match result {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    problem = format!("FAILED: {error}");
                    break;
                }
            }
        }
        let load = fs::read_to_string("/proc/loadavg").unwrap();
        println!(
            "| {name} | {done} | {:.2} | {:.2} | {} | {} | {problem} |",
            longest.as_secs_f64(),
            begun.elapsed().as_secs_f64(),
            status("VmHWM").saturating_sub(before),
            load.split(' ').next().unwrap(),
        );
        if longest > AT_MOST || !problem.is_empty() {
            self.late.push(name.to_owned());
        }
    }
}

/// 400 reports of a mail server in one call: people who sign in and send.
fn events(call: u64) -> Vec<u8> {
    let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let events: Vec<_> = (0..400)
        .map(|n| {
            // Other mailboxes in each call.
            let account = 1001 + (call * 37 + n * 211) % 100_000;
            let id = OffsetDateTime::now_utc().unix_timestamp_nanos() as u64 + n;
            json!({"id": id.to_string(), "createdAt": now, "type": "auth.success", "data": {
                "accountId": account, "spanId": id, "listenerId": "imaps",
                "remoteIp": format!("192.0.2.{}", n % 250)}})
        })
        .collect();
    json!({ "events": events }).to_string().into_bytes()
}

#[tokio::test]
#[ignore = "needs the database of scripts/test-load.sh"]
async fn jobs_end_in_time() {
    let url = std::env::var("LOAD_DATABASE_URL").expect("scripts/test-load.sh sets it");
    // As the workers connect, with the same limit of time.
    let pool = resellermail_database::connect_lazy(&url.into(), 10).unwrap();
    let db = Db::new(pool);
    let sealer = || Sealer::new(&"t:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into()).unwrap();
    let portals = || {
        let portals = PortalSettings {
            admin_url: "https://admin.load.test".into(),
            reseller_url: "https://reseller.load.test".into(),
            customer_url: "https://portal.load.test".into(),
            brand_url: "https://{brand}.load.test".into(),
            webmail_url: "https://webmail.load.test".into(),
            brand_webmail_url: "https://{brand}-mail.load.test".into(),
        };
        portals.check(true).unwrap()
    };
    let detector = Detector::new(db.clone(), sealer(), portals(), AbuseSettings::default());
    let billing = Worker::new(db.clone(), Emails::new(sealer(), portals()));
    let keys = EmailSettings {
        encryption_keys: "t:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
        portal_url: None,
    };
    let emails = &AccountEmails::new(db.clone(), &keys, portals()).unwrap();
    let conditions = resellermail_monitoring_worker::conditions::all();
    let mut report = Report {
        only: std::env::var("LOAD_JOBS")
            .ok()
            .filter(|only| !only.is_empty()),
        late: Vec::new(),
    };
    let r = &mut report;

    println!("| job | runs | longest run, s | all runs, s | memory, MB | load | |");
    println!("| --- | ---: | ---: | ---: | ---: | ---: | --- |");
    // The first query of a connection reads the catalogue.
    r.job("warm_up", 1, async || {
        resellermail_nodes::routes(&db, true).await.map(|_| false)
    })
    .await;
    r.job("usage_history", 1, async || {
        resellermail_tenants::record_usage(&db)
            .await
            .map(|()| false)
    })
    .await;
    r.job("domain_list", 1, async || {
        resellermail_nodes::routes(&db, true).await.map(|_| false)
    })
    .await;
    r.job("webmail_settings", 1, async || {
        resellermail_brands::live(&db).await.map(|_| false)
    })
    .await;
    let call = Cell::new(0);
    r.job("mail_events", 20, async || {
        call.set(call.get() + 1);
        let taken = resellermail_abuse::take(&db, "node01", &events(call.get())).await?;
        assert_eq!(taken.repeated, 0);
        Ok::<_, resellermail_abuse::IngestError>(true)
    })
    .await;
    // The first run finds the stolen ones and blocks them, the second finds them again.
    r.job("abuse_detection", 1, async || {
        detector.run_once().await.map(|_| false)
    })
    .await;
    r.job("abuse_detection_again", 1, async || {
        detector.run_once().await.map(|_| false)
    })
    .await;
    for part in conditions {
        let part = [part];
        r.job(&format!("conditions_{}", part[0].part()), 1, async || {
            match resellermail_monitoring_worker::conditions::collect(&db, &part).await {
                true => Ok(false),
                false => Err("see the log"),
            }
        })
        .await;
    }
    r.job("contact_addresses", 20, async || {
        resellermail_mailboxes::provide_contacts(&db).await
    })
    .await;
    r.job("full_mailboxes", 20, async || {
        resellermail_mailboxes::warn_full(emails).await
    })
    .await;
    r.job("full_mailboxes_told", 20, async || {
        resellermail_mailboxes::tell_administrators_of_full(emails).await
    })
    .await;
    r.job("two_step_reminders", 700, async || {
        resellermail_mailboxes::remind_owners_of_two_step(emails).await
    })
    .await;
    r.job("two_step_told", 200, async || {
        resellermail_mailboxes::tell_administrators_of_two_step(emails).await
    })
    .await;
    r.job("portal_two_step_reminders", 20, async || {
        resellermail_users::remind_of_two_step(emails).await
    })
    .await;
    // Each run judges some and tells some.
    r.job("sign_in_warnings", 5, async || {
        resellermail_mailboxes::warn_about_sign_ins(emails)
            .await
            .map(|_| true)
    })
    .await;
    r.job("new_countries", 20, async || {
        resellermail_auth::tell_new_countries(emails).await
    })
    .await;
    r.job("renewals", 20, async || billing.renew_once().await)
        .await;
    r.job("billing_emails", 20, async || billing.summary_once().await)
        .await;
    r.job("old_orders", 1, async || {
        billing.forget_once().await.map(|_| false)
    })
    .await;
    r.job("monthly_invoices", 200, async || {
        billing.invoice_once().await
    })
    .await;
    // The invoices from before.
    let files = resellermail_billing_worker::Files::new(billing.clone());
    r.job("pdf_files", 200, async || files.write_once().await)
        .await;
    r.job("vouchers", 1, async || {
        billing.write_missing_vouchers().await.map(|()| false)
    })
    .await;
    r.job("wallet_ledger", 1, async || {
        let right = billing.compare_books().await?;
        assert!(right, "the books are right");
        Ok::<_, sqlx::Error>(false)
    })
    .await;
    r.job("erasure", 20, async || {
        resellermail_tenants::erase_customers(&db).await
    })
    .await;
    r.job("old_records", 1, async || {
        resellermail_tenants::forget_old(&db).await.map(|_| false)
    })
    .await;
    r.job("old_checks", 1, async || {
        resellermail_nodes::clean_up(&db).await.map(|_| false)
    })
    .await;
    r.job("clock", 1, async || {
        billing.look_at_clock().await.map(|_| false)
    })
    .await;
    r.job("old_alarms", 1, async || {
        resellermail_monitoring::clean_up(&db).await.map(|()| false)
    })
    .await;
    r.job("abuse_clean_up", 1, async || {
        resellermail_abuse::clean_up(&db).await.map(|_| false)
    })
    .await;
    assert!(
        report.late.is_empty(),
        "longer than {AT_MOST:?} or failed: {:?}",
        report.late
    );
}
