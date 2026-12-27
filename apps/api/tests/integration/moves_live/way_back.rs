//! What the version before does with everything that this version has added, after
//! `scripts/deploy.sh rollback`. With its real programs: scripts/test-way-back.sh.

use super::*;

/// The settings of a mail server as this version of our scripts makes them, and its new key.
async fn set_up(scripts: &str) -> SecretString {
    let network = std::env::var("MOVE_NETWORK").unwrap();
    let other = network.replace(".0/24", ".12");
    let done = Command::new("python3")
        .arg(format!("{scripts}/move_engine_servers.py"))
        .args(["setup", "source", &other])
        .env("STALWART_URL", env("source", "URL"))
        .env(
            "STALWART_RECOVERY_PASSWORD",
            std::env::var("MOVE_ADMIN_PASSWORD").unwrap(),
        )
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let restarted = Command::new("docker")
        .args(["restart", &env("source", "CONTAINER")])
        .output();
    assert!(restarted.unwrap().status.success());
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for _ in 0..120 {
        let live = http.get(format!("{}/healthz/live", env("source", "URL")));
        if live
            .send()
            .await
            .is_ok_and(|reply| reply.status().is_success())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let keys = String::from_utf8(done.stdout).unwrap();
    let mut keys = keys.lines();
    let key = keys.find_map(|line| line.strip_prefix("MOVE_SOURCE_PROVISIONING_KEY="));
    key.unwrap().into()
}

/// Everything is due, also the daily comparison. Its own pace, for as long as it needs.
async fn version_before_works(live: &Live, key: &SecretString) {
    live.w
        .sql(
            "UPDATE mail.domains SET next_run_at = now(), leased_until = NULL,
                 mailboxes_compared_at = NULL;
             UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL;
             UPDATE mail.mail_forwarders SET next_run_at = now(), leased_until = NULL",
        )
        .await;
    let database = live.text("SELECT current_database()::text").await.unwrap();
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let (server, _) = url.rsplit_once('/').unwrap();
    let log = std::fs::File::create(std::env::temp_dir().join("way-back-worker.log")).unwrap();
    let mut worker = Command::new(std::env::var("VERSION_BEFORE_WORKER").unwrap())
        .env("RM__ENVIRONMENT", "development")
        .env("RM__HTTP__BIND", "127.0.0.1:0")
        .env("RM__DATABASE__URL", format!("{server}/{database}"))
        .env("RM__REDIS__URL", std::env::var("TEST_REDIS_URL").unwrap())
        .env("NO_PROXY", "127.0.0.1")
        // It must not ask the real DNS.
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("RM__PORTALS__ADMIN_URL", "https://admin.test")
        .env("RM__PORTALS__RESELLER_URL", "https://reseller.test")
        .env("RM__PORTALS__CUSTOMER_URL", "https://portal.test")
        .env("RM__PORTALS__BRAND_URL", "https://{brand}.brands.test")
        .env("RM__PORTALS__WEBMAIL_URL", "https://webmail.test")
        .env(
            "RM__PORTALS__BRAND_WEBMAIL_URL",
            "https://{brand}-mail.brands.test",
        )
        .env("RM__MAIL_NODES__SOURCE__BASE_URL", env("source", "URL"))
        .env("RM__MAIL_NODES__SOURCE__API_KEY", key.expose_secret())
        .stdout(log)
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(40)).await;
    assert!(worker.try_wait().unwrap().is_none(), "it does not run");
    worker.kill().unwrap();
    worker.wait().unwrap();
}

impl Company {
    /// Who gets a letter from outside to each address, `refused`, or `returned` to the sender
    /// after the server had taken it.
    async fn who_gets(&mut self, case: &str) -> BTreeMap<String, String> {
        let mut sent = Vec::new();
        for (label, domain) in [
            ("main", self.live.name.clone()),
            ("second", self.second.clone()),
        ] {
            for name in ["ben", "support", "news", "partners", "team", "nobody"] {
                let subject = format!("{case} {name} {label}");
                let taken = deliver("source", &format!("{name}@{domain}"), &subject);
                sent.push((format!("{name} {label}"), subject, taken));
            }
        }
        tokio::time::sleep(Duration::from_secs(8)).await;
        let mut boxes = Vec::new();
        for person in PEOPLE {
            let account = self.account(person).await;
            let reader = if person == "support" { "anna" } else { person };
            let reader = format!("{reader}@{}", self.live.name);
            let found = subjects("source", &reader, &account).await;
            boxes.push((person, found));
        }
        let url = std::env::var("MOVE_MAILPIT_URL").unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = async |path: String| {
            let reply = http.get(format!("{url}/api/v1/{path}")).send().await;
            reply.unwrap().text().await.unwrap()
        };
        let outside = get("messages?limit=200".into()).await;
        let mut returned = String::new();
        let all: Value = serde_json::from_str(&outside).unwrap();
        for message in all["messages"].as_array().unwrap() {
            if message["Subject"] == "Failed to deliver message" {
                let id = message["ID"].as_str().unwrap();
                returned += &get(format!("message/{id}/raw")).await;
            }
        }
        for (person, found) in &boxes {
            if found.is_none() {
                eprintln!("{case}: nobody can open {person}");
            }
        }
        let told = |(address, subject, taken): (String, String, bool)| {
            if !taken {
                return (address, "refused".to_owned());
            }
            let mut who: Vec<&str> = boxes
                .iter()
                .filter(|(_, found)| found.as_ref().is_some_and(|all| all.contains(&subject)))
                .map(|(person, _)| *person)
                .collect();
            if outside.contains(&format!("\"{subject}\"")) {
                who.push("outside");
            }
            if returned.contains(&format!("Subject: {subject}\r\n")) {
                who.push("returned");
            }
            (address, who.join(" "))
        };
        sent.into_iter().map(told).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn the_version_before_and_then_this_one_again() {
    let Ok(before) = std::env::var("VERSION_BEFORE") else {
        eprintln!("no version before: scripts/test-way-back.sh builds it");
        return;
    };
    let mut company = Company::new().await;
    let ben = company
        .live
        .text("SELECT id::text FROM mail.mailboxes WHERE local_part = 'ben'")
        .await;
    let body = json!({"address": format!("partners@{}", company.live.name), "members": [ben],
        "destinations": ["x@outside.test"], "internal_only": false});
    company.live.send("POST", "/lists", body).await.expect(202);
    company.live.provision().await;
    let first = company.who_gets("first").await;

    let counted = "SELECT string_agg(what || ' ' || how_many, ', ')
        FROM infrastructure.unknown_before()";
    let counted = company.live.text(counted).await;
    assert_eq!(
        counted.unwrap(),
        "second domains 1, lists 3, shared mailboxes 1"
    );

    // The way back: other programs, and the mail server as it was.
    let key = env("source", "PROVISIONING_KEY").into();
    version_before_works(&company.live, &key).await;
    let back = company.who_gets("back").await;
    // What `unknown_to` in scripts/deploy.sh and docs/10 say. The sender is told of what goes
    // back, but nobody knows that Ben is missing in the list with an address elsewhere.
    let mut expected = first.clone();
    for name in ["ben", "support", "nobody"] {
        expected.insert(format!("{name} second"), "returned".into());
    }
    for domain in ["main", "second"] {
        expected.insert(format!("partners {domain}"), "outside".into());
    }
    assert_eq!(back, expected);
    company.up_again().await;
    let again = company.who_gets("again").await;
    assert_eq!(again, first);

    // The way back, and then `scripts/deploy.sh mail` of that version.
    let key = set_up(&format!("{before}/scripts")).await;
    version_before_works(&company.live, &key).await;
    let old_rules = company.who_gets("old rules").await;
    // Its rules know no lists: their mail goes where that to unknown names goes.
    for list in ["news", "partners", "team"] {
        expected.insert(format!("{list} main"), "support".into());
        expected.insert(format!("{list} second"), "returned".into());
    }
    assert_eq!(old_rules, expected);
    let own = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts");
    let key = set_up(own).await;
    let engine = StalwartEngine::new(&env("source", "URL"), key, None).unwrap();
    company.live.engines[0].1 = Arc::new(engine);
    company.up_again().await;
    let at_last = company.who_gets("at last").await;
    assert_eq!(at_last, first);
}

impl Company {
    /// This version works again, and `scripts/deploy.sh` has asked for what it alone knows.
    async fn up_again(&self) {
        let live = &self.live;
        live.w
            .sql(
                "UPDATE mail.domains SET leased_until = NULL;
                 UPDATE mail.mailboxes SET leased_until = NULL;
                 UPDATE mail.mail_forwarders SET leased_until = NULL;
                 SELECT infrastructure.write_groups_again()",
            )
            .await;
        for (name, engine) in &live.engines {
            live.w.provision_on(name, engine).await;
        }
    }
}
