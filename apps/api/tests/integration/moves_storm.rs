//! A move between two running mail servers on a bad day: people work and write the
//! whole time, while the servers, the worker and the database connections break.
//! `scripts/test-moves.sh` runs it. MOVE_STORM is the number of the bad day.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{BufRead, BufReader, Write as _},
    net::TcpStream,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use resellermail_mail_engine::MailEngine;
use serde_json::{Value, json};

use crate::{
    moves_live::{Cut, Live, env, live, start},
    world::PASSWORD,
};

/// Always the same numbers for one bad day.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % sides
    }
}

/// What must be in a mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    body: String,
    folder: String,
    flagged: bool,
    /// Something broke in between, so nobody knows whether the last change counted.
    unsure: bool,
    /// The same for deleting and for accepting: none or one.
    may_be_missing: bool,
}

/// By address and subject.
type Mails = Arc<Mutex<BTreeMap<(String, String), Wanted>>>;

fn body(subject: &str, dice: &mut Dice) -> String {
    let mut body = format!("Begin {subject}");
    for _ in 0..dice.roll(400) {
        let _ = write!(
            body,
            "\r\n{:x} {:x}",
            dice.roll(1 << 30),
            dice.roll(1 << 30)
        );
    }
    body
}

fn wanted(body: String, unsure: bool) -> Wanted {
    Wanted {
        body,
        folder: "Inbox".into(),
        flagged: false,
        unsure: false,
        may_be_missing: unsure,
    }
}

/// `Some(true)`: accepted. `None`: the connection broke at a moment when the server
/// may have accepted it.
fn smtp(server: &str, to: &str, subject: &str, body: &str) -> Option<bool> {
    let port: u16 = env(server, "SMTP").parse().unwrap();
    let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return Some(false);
    };
    let limit = Some(Duration::from_secs(20));
    stream.set_read_timeout(limit).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut answer = move || loop {
        let mut line = String::new();
        if !matches!(reader.read_line(&mut line), Ok(1..)) {
            return None;
        }
        if line.get(3..4) != Some("-") {
            return Some(line.starts_with(['2', '3']));
        }
    };
    if answer() != Some(true) {
        return Some(false);
    }
    for command in [
        "EHLO sender.test".to_owned(),
        "MAIL FROM:<x@outside.test>".into(),
        format!("RCPT TO:<{to}>"),
        "DATA".into(),
    ] {
        if write!(writer, "{command}\r\n").is_err() || answer() != Some(true) {
            return Some(false);
        }
    }
    let text =
        format!("From: x@outside.test\r\nTo: {to}\r\nSubject: {subject}\r\n\r\n{body}\r\n.\r\n");
    writer.write_all(text.as_bytes()).ok()?;
    answer()
}

/// One person at one server.
struct Session {
    http: reqwest::Client,
    server: &'static str,
    address: String,
    account: String,
    /// Name to ID.
    folders: BTreeMap<String, String>,
}

/// Why something did not work.
#[derive(Debug, PartialEq, Eq)]
enum Fault {
    /// Nobody can sign in: certainly nothing was changed.
    Closed,
    Broken,
}

impl Session {
    async fn open(server: &'static str, address: &str) -> Result<Self, Fault> {
        let mut session = Self {
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            server,
            address: address.into(),
            account: String::new(),
            folders: BTreeMap::new(),
        };
        let found = session
            .read(session.http.get(session.url("/jmap/session")))
            .await?;
        session.account = found["primaryAccounts"]["urn:ietf:params:jmap:mail"]
            .as_str()
            .ok_or(Fault::Broken)?
            .into();
        let found = session.call("Mailbox/get", json!({"ids": null})).await?;
        for folder in found["list"].as_array().ok_or(Fault::Broken)? {
            let text = |name: &str| folder[name].as_str().unwrap().to_owned();
            session.folders.insert(text("name"), text("id"));
        }
        Ok(session)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", env(self.server, "URL"))
    }

    async fn read(&self, call: reqwest::RequestBuilder) -> Result<Value, Fault> {
        let call = call.basic_auth(&self.address, Some(PASSWORD));
        let reply = call.send().await.map_err(|_| Fault::Broken)?;
        match reply.status().as_u16() {
            401 | 403 => return Err(Fault::Closed),
            200 => {}
            _ => return Err(Fault::Broken),
        }
        let text = reply.text().await.map_err(|_| Fault::Broken)?;
        serde_json::from_str(&text).map_err(|_| Fault::Broken)
    }

    async fn call(&self, method: &str, mut arguments: Value) -> Result<Value, Fault> {
        arguments["accountId"] = json!(self.account);
        let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
            "methodCalls": [[method, arguments, "0"]]});
        let call = self
            .http
            .post(self.url("/jmap/"))
            .header("content-type", "application/json")
            .body(body.to_string());
        let mut reply = self.read(call).await?;
        if reply["methodResponses"][0][0] != method {
            return Err(Fault::Broken);
        }
        Ok(reply["methodResponses"][0][1].take())
    }

    /// Address and subject, and what is there. Several with the same subject stay
    /// several.
    async fn mails(&self) -> Result<Vec<(String, Value)>, Fault> {
        let ids = self.call("Email/query", json!({"limit": 5000})).await?;
        let mut mails = Vec::new();
        for ids in ids["ids"].as_array().ok_or(Fault::Broken)?.chunks(200) {
            let wanted = json!({"ids": ids, "fetchTextBodyValues": true, "properties":
                ["id", "subject", "mailboxIds", "keywords", "bodyValues"]});
            let mut found = self.call("Email/get", wanted).await?;
            let list = found["list"].as_array_mut().ok_or(Fault::Broken)?;
            let list = list.iter_mut().map(Value::take);
            mails.extend(list.map(|mail| (mail["subject"].as_str().unwrap().to_owned(), mail)));
        }
        Ok(mails)
    }

    fn folder(&self, mail: &Value) -> String {
        let ids = mail["mailboxIds"].as_object().unwrap();
        let names = self.folders.iter().filter(|(_, id)| ids.contains_key(*id));
        names
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join("+")
    }

    /// Changes one message that is there.
    async fn work(&self, mails: &Mails, dice: &mut Dice) -> Result<(), Fault> {
        let all = self.mails().await?;
        if all.is_empty() {
            return Ok(());
        }
        let number = usize::try_from(dice.roll(all.len() as u64)).unwrap();
        let (subject, mail) = &all[number];
        let id = mail["id"].as_str().unwrap();
        let key = (self.address.clone(), subject.clone());
        let what = dice.roll(40);
        let (change, folder) = match what {
            0 => (json!({"destroy": [id]}), None),
            1..14 => (json!({"update": {id: {"keywords/$flagged": true}}}), None),
            _ => {
                let name = ["Inbox", "Work"][usize::try_from(dice.roll(2)).unwrap()];
                let to = json!({"update": {id: {"mailboxIds": {&self.folders[name]: true}}}});
                (to, Some(name))
            }
        };
        let result = self.call("Email/set", change).await;
        let mut mails = mails.lock().unwrap();
        // The answer to the sender may still be on its way.
        let Some(wanted) = mails.get_mut(&key) else {
            return Ok(());
        };
        match &result {
            Ok(done) if done["destroyed"][0] == *id => {
                mails.remove(&key);
            }
            Ok(done) if done["updated"].get(id).is_some() => match folder {
                Some(name) => wanted.folder = name.into(),
                None => wanted.flagged = true,
            },
            Ok(done) => panic!("{done}"),
            Err(Fault::Closed) => {}
            Err(Fault::Broken) => {
                wanted.unsure = true;
                wanted.may_be_missing |= what == 0;
            }
        }
        result.map(drop)
    }
}

/// Everything exactly once, in its folder, with its flags and its content.
async fn check(live: &Live, server: &'static str, people: &[String], mails: &Mails) {
    let mut found = BTreeMap::<(String, String), Vec<Wanted>>::new();
    for address in people {
        let session = Session::open(server, address).await.unwrap();
        for (subject, mail) in session.mails().await.unwrap() {
            let bodies = mail["bodyValues"].as_object().unwrap();
            let text = bodies.values().next().unwrap()["value"].as_str().unwrap();
            let one = Wanted {
                body: text.trim_end().replace("\r\n", "\n"),
                folder: session.folder(&mail),
                flagged: mail["keywords"].get("$flagged").is_some(),
                unsure: false,
                may_be_missing: false,
            };
            assert!(!mail["keywords"].to_string().contains("rmv-"), "{mail}");
            found
                .entry((address.clone(), subject))
                .or_default()
                .push(one);
        }
    }
    let mut faults = Vec::new();
    let mut wanted = mails.lock().unwrap().clone();
    // Everything for the forwarder has left. A server that is killed while it passes
    // mail on may do so again.
    let outside = std::env::var("MOVE_MAILPIT_URL").unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut forwarded = Vec::new();
    wanted.retain(|(address, subject), wanted| {
        if people.contains(address) {
            return true;
        }
        if !wanted.may_be_missing {
            forwarded.push((address.clone(), subject.clone()));
        }
        false
    });
    for (key, wanted) in &wanted {
        let copies = found.remove(key).unwrap_or_default();
        match &copies[..] {
            [] if wanted.may_be_missing => {}
            [one] => {
                let same = one.body == wanted.body.replace("\r\n", "\n");
                let place =
                    wanted.unsure || (&one.folder, one.flagged) == (&wanted.folder, wanted.flagged);
                if !same || !place {
                    faults.push(format!(
                        "{key:?}: {} {} instead of {} {}, same content: {same}",
                        one.folder, one.flagged, wanted.folder, wanted.flagged
                    ));
                }
            }
            more => faults.push(format!("{key:?}: {} times, {}", more.len(), wanted.unsure)),
        }
    }
    for (address, subject) in &forwarded {
        let query = format!("subject:%22{}%22+to:{address}", subject.replace(' ', "+"));
        let call = http.get(format!("{outside}/api/v1/search?query={query}"));
        let reply = call.send().await.unwrap();
        let reply: Value = serde_json::from_str(&reply.text().await.unwrap()).unwrap();
        let list = reply["messages"].as_array().unwrap().iter();
        match list.filter(|mail| mail["Subject"] == **subject).count() {
            0 => faults.push(format!("{subject}: was not passed on")),
            1 => {}
            more => eprintln!("{subject}: passed on {more} times"),
        }
    }
    eprintln!("{} messages were passed on", forwarded.len());
    faults.extend(found.keys().map(|key| format!("{key:?}: nobody wrote it")));
    assert!(faults.is_empty(), "{} {faults:#?}", live.name);
    eprintln!("{} messages are as they should be", wanted.len());
}

fn docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

/// Until the server answers.
async fn answers(server: &str) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for _ in 0..120 {
        let url = format!("{}/healthz/live", env(server, "URL"));
        let call = http.get(url).timeout(Duration::from_secs(2)).send();
        if call.await.is_ok_and(|reply| reply.status().is_success()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("{server} does not come back");
}

async fn text(live: &Live, sql: &'static str) -> Option<String> {
    sqlx::query_scalar(sql)
        .fetch_one(&live.w.root)
        .await
        .unwrap()
}

const STATUS: &str = "SELECT status FROM infrastructure.mail_moves ORDER BY id DESC LIMIT 1";

/// Moves the domain, and breaks something every few seconds until it is there.
async fn storm(live: &Live, from: &'static str, to: &'static str, dice: &mut Dice) {
    let node = "SELECT id::text FROM infrastructure.mail_nodes WHERE name = ";
    let node = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!("{node}'{to}'")))
        .fetch_one(&live.w.root)
        .await
        .unwrap();
    let close_at = (time::OffsetDateTime::now_utc() + time::Duration::hours(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let body = json!({"domain": live.domain, "mail_node": node, "close_at": close_at});
    live.send("POST", "/mail-moves", body).await.expect(201);
    let cut = Arc::new(Cut::default());
    let urls = ["source", "target"].map(|name| cut.before(&env(name, "URL")));
    let begun = Instant::now();
    let mut broken = BTreeMap::<String, usize>::new();
    start(live, &cut, &urls, 40, true).await;
    let mut next = Instant::now() + Duration::from_secs(3);
    loop {
        let status = text(live, STATUS).await.unwrap();
        if status == "opened" {
            break;
        }
        assert_ne!(status, "cancelled");
        let error = "SELECT last_error FROM infrastructure.mail_moves ORDER BY id DESC LIMIT 1";
        assert!(
            begun.elapsed() < Duration::from_secs(900),
            "{status} {:?} {broken:?}",
            text(live, error).await
        );
        if cut.has_ended() {
            // One batch of messages can take 500 requests, and must end some time.
            let killed = broken.entry(format!("{status}: worker")).or_default();
            *killed += 1;
            let most = 400 * (1 + *killed as u64 / 4);
            let requests = 30 + i64::try_from(dice.roll(most)).unwrap();
            start(live, &cut, &urls, requests, dice.roll(2) == 0).await;
        }
        live.provision().await;
        live.w
            .sql(
                "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                 WHERE status = 'copying' AND copied_at IS NOT NULL;
                 UPDATE infrastructure.mail_moves SET next_run_at = now()
                 WHERE leased_until IS NULL AND next_run_at > now() AND ended_at IS NULL",
            )
            .await;
        let counted = broken.iter().filter(|(what, _)| what.starts_with(&status));
        if Instant::now() > next && counted.map(|(_, count)| count).sum::<usize>() < 12 {
            let server = [from, to][usize::try_from(dice.roll(2)).unwrap()];
            let container = env(server, "CONTAINER");
            let what = match dice.roll(3) {
                0 => {
                    docker(&["kill", "-s", "KILL", &container]);
                    tokio::time::sleep(Duration::from_secs(dice.roll(4))).await;
                    docker(&["start", &container]);
                    answers(server).await;
                    "killed"
                }
                1 => {
                    docker(&["pause", &container]);
                    tokio::time::sleep(Duration::from_secs(2 + dice.roll(20))).await;
                    docker(&["unpause", &container]);
                    "hung"
                }
                _ => {
                    live.w
                        .sql(
                            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                             WHERE datname = current_database() AND pid <> pg_backend_pid()",
                        )
                        .await;
                    "without database"
                }
            };
            *broken
                .entry(format!("{status}: {server} {what}"))
                .or_default() += 1;
            next = Instant::now() + Duration::from_secs(1 + dice.roll(5));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    cut.kill();
    eprintln!("{from} to {to} in {:?}: {broken:#?}", begun.elapsed());
}

/// The domain goes there and back again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn nothing_is_lost_on_a_bad_day() {
    if std::env::var("MOVE_SOURCE_URL").is_err() {
        eprintln!("no mail servers: scripts/test-moves.sh starts them");
        return;
    }
    let seed = std::env::var("MOVE_STORM").map_or(1, |seed| seed.parse().unwrap());
    let mut dice = Dice(seed * 7919);
    let live = live().await;
    let people = ["anna", "ben"].map(|name| format!("{name}@{}", live.name));
    let new = json!({"address": people[1], "password": PASSWORD});
    live.send("POST", "/mailboxes", new).await.expect(202);
    live.provision().await;
    for address in &people {
        let session = Session::open("source", address).await.unwrap();
        let new = json!({"create": {"n": {"name": "Work"}}});
        session.call("Mailbox/set", new).await.unwrap();
    }
    let mails = Mails::default();
    // Where the DNS leads. Two servers: some senders still know the old address.
    let leads = Arc::new(Mutex::new(("source", "source")));
    let stop = Arc::new(AtomicBool::new(false));
    let sender = {
        let (mails, leads, stop) = (mails.clone(), leads.clone(), stop.clone());
        let mut to = people.to_vec();
        to.push(format!("sales@{}", live.name));
        std::thread::spawn(move || {
            let mut dice = Dice(seed + 99);
            for number in 0.. {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let leads = *leads.lock().unwrap();
                let server = if dice.roll(2) == 0 { leads.0 } else { leads.1 };
                let to = &to[usize::try_from(dice.roll(5)).unwrap() / 2];
                let subject = format!("letter {number}");
                let body = body(&subject, &mut dice);
                let accepted = smtp(server, to, &subject, &body);
                if accepted != Some(false) {
                    let wanted = wanted(body, accepted.is_none());
                    mails.lock().unwrap().insert((to.clone(), subject), wanted);
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        })
    };
    let workers: Vec<_> = people
        .iter()
        .enumerate()
        .map(|(number, address)| {
            let (mails, stop, address) = (mails.clone(), stop.clone(), address.clone());
            tokio::spawn(async move {
                let mut dice = Dice(seed + number as u64);
                let mut changes = 0;
                while !stop.load(Ordering::SeqCst) {
                    for server in ["source", "target"] {
                        while let Ok(session) = Session::open(server, &address).await {
                            if session.work(&mails, &mut dice).await.is_err()
                                || stop.load(Ordering::SeqCst)
                            {
                                break;
                            }
                            changes += 1;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                changes
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(10)).await;

    for (from, to) in [("source", "target"), ("target", "source")] {
        storm(&live, from, to, &mut dice).await;
        // Some still have the old address in their cache.
        *leads.lock().unwrap() = (from, to);
        live.provision().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        *leads.lock().unwrap() = (to, to);
        for address in &people {
            assert_eq!(
                Session::open(from, address).await.err(),
                Some(Fault::Closed)
            );
            Session::open(to, address).await.unwrap();
        }
        // The week is over.
        let address = if to == "target" {
            "192.0.2.2"
        } else {
            "192.0.2.1"
        };
        sqlx::query(
            "INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state)
             SELECT mail_code || '.names.test', 'A', id, $1, 'verified' FROM mail.domains
             ON CONFLICT (name, type) DO UPDATE SET value = $1, state = 'verified'",
        )
        .bind(address)
        .execute(&live.w.root)
        .await
        .unwrap();
        let cut = Arc::new(Cut::default());
        let urls = ["source", "target"].map(|name| cut.before(&env(name, "URL")));
        start(&live, &cut, &urls, 1_000_000, false).await;
        for turn in 0.. {
            if text(&live, STATUS).await.unwrap() == "finished" {
                break;
            }
            let error = "SELECT last_error FROM infrastructure.mail_moves
                         ORDER BY id DESC LIMIT 1";
            // Mail that waits there for a server that was down comes first, and
            // is tried again after two minutes and more.
            assert!(turn < 2400, "{:?}", text(&live, error).await);
            live.w
                .sql(
                    "UPDATE infrastructure.mail_moves SET clean_at = now(), next_run_at = now()
                     WHERE status = 'opened' AND leased_until IS NULL",
                )
                .await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        cut.kill();
    }
    stop.store(true, Ordering::SeqCst);
    sender.join().unwrap();
    let mut changes = 0;
    for worker in workers {
        changes += worker.await.unwrap();
    }
    eprintln!("{changes} changes by the owners");
    tokio::time::sleep(Duration::from_secs(5)).await;
    check(&live, "source", &people, &mails).await;
    let left = live.engine("target").find_domain(&live.name).await;
    assert_eq!(left.unwrap(), None);
}
