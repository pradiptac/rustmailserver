//! A company with everything beside mailboxes of persons: shared ones, lists, second domains
//! and a mailbox for unknown names. All of it moves as one, or stays.

use std::collections::{BTreeMap, BTreeSet};

use resellermail_mail_engine::{HiddenName, ListWriters};

use super::*;
use crate::domains::act;

const SUPPORT: &str = "support@example.com";
const TEAM: &str = "team@example.com";
const NEWS: &str = "news@example.com";
const SECOND: &str = "example.net";
const THIRD: &str = "third.test";
const OUTSIDE: &str = "someone@elsewhere.test";

/// Events from this number on need a company.
pub const EVENTS: usize = 1000;
const COMPANY_EVENTS: usize = 12;
/// Where not every point is tried: one after the other in each group of so many.
const STRIDE: usize = 3;

pub struct Company {
    second: String,
    /// Not a second domain yet.
    third: String,
    support: String,
    news: String,
    /// Nobody has changed or blocked anything: each letter arrives where it always did.
    undisturbed: AtomicBool,
}

impl Lab {
    async fn company() -> Self {
        let mut lab = Self::new().await;
        // So that both get the server of the main domain.
        let place =
            "UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node02'";
        lab.w.sql(place).await;
        let second = active(&lab.w, &lab.token, SECOND).await;
        let third = active(&lab.w, &lab.token, THIRD).await;
        lab.w
            .sql("UPDATE infrastructure.mail_nodes SET status = 'active'")
            .await;
        lab.w
            .sql(
                "UPDATE mail.domain_dns_records r SET value = CASE purpose
                     WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                     ELSE 'v=spf1 include:_spf.names.test ~all' END
                 FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf')",
            )
            .await;
        for id in [&second, &third] {
            let shown = read(&lab.w, &lab.token, id).await;
            for record in shown["records"].as_array().unwrap() {
                // The second domain cannot send yet, which the mail server has to know.
                let purpose = record["purpose"].as_str().unwrap();
                if *id == third || !purpose.starts_with("dkim") {
                    lab.w.internet.publish(record);
                }
            }
        }
        let made = async |path: &str, body: Value| {
            let made = lab.send("POST", path, body).await.expect(202);
            id_of(made.data())
        };
        let person = async |name: &str| -> Uuid {
            let sql = format!("SELECT id FROM mail.mailboxes WHERE local_part = '{name}'");
            lab.one(&sql).await
        };
        let (anna, ben) = (person("anna").await, person("ben").await);
        let body = json!({"address": SUPPORT, "kind": "shared", "members": [anna, ben]});
        let support = made("/mailboxes", body).await;
        made("/lists", json!({"address": TEAM, "everyone": true})).await;
        let body = json!({
            "address": NEWS, "members": [ben], "internal_only": false,
            "destinations": ["x@elsewhere.test"],
        });
        let news = made("/lists", body).await;
        lab.w.provision_later().await;
        let main = json!({"main": lab.domain});
        lab.send("PUT", &format!("/domains/{second}/main"), main)
            .await
            .expect(200);
        let path = format!("/domains/{}/catch-all", lab.domain);
        lab.send("PUT", &path, json!({"mailbox": support}))
            .await
            .expect(200);
        lab.w.provision_later().await;
        lab.w.provision_later().await;
        lab.expected
            .lock()
            .unwrap()
            .insert(SUPPORT.into(), Content::default());
        lab.company = Some(Company {
            second,
            third,
            support,
            news,
            undisturbed: AtomicBool::new(true),
        });
        lab.company_letters(SOURCE);
        let quiet = lab
            .servers
            .engine(SOURCE)
            .lookups
            .lock()
            .unwrap()
            .quiet
            .clone();
        assert_eq!(quiet, BTreeSet::from([SECOND.to_owned()]));
        lab.company_is_on(SOURCE).await;
        lab
    }

    /// Letters to every kind of address. At every moment of a move each has to arrive.
    pub(super) fn company_letters(&self, node: &str) {
        let Some(company) = &self.company else { return };
        let ways: [(&str, &str, &[&str]); 9] = [
            (OUTSIDE, "ben@example.net", &[BEN]),
            (OUTSIDE, "support@example.net", &[SUPPORT]),
            (ANNA, TEAM, &[ANNA, BEN]),
            (BEN, "team@example.net", &[ANNA, BEN]),
            (OUTSIDE, TEAM, &[]),
            (OUTSIDE, "team@example.net", &[]),
            (OUTSIDE, "news@example.net", &[BEN]),
            (OUTSIDE, "nobody@example.com", &[SUPPORT]),
            (OUTSIDE, "nobody@example.net", &[SUPPORT]),
        ];
        for (from, to, wanted) in ways {
            let got = self.letter_from(node, from, to);
            if company.undisturbed.load(Ordering::SeqCst) {
                assert_eq!(got, wanted, "{from} to {to}");
            }
        }
    }

    pub(super) fn company_disturbed(&self) {
        if let Some(company) = &self.company {
            company.undisturbed.store(false, Ordering::SeqCst);
        }
    }

    pub(super) async fn company_event(&self, number: usize, moving: bool) {
        let company = self.company.as_ref().unwrap();
        let main = &self.domain;
        let (method, path, body) = match number % COMPANY_EVENTS {
            0 => (
                "PUT",
                format!("/domains/{}/main", company.third),
                json!({"main": main}),
            ),
            1 => (
                "DELETE",
                format!("/domains/{}/main", company.second),
                Value::Null,
            ),
            2 => (
                "DELETE",
                format!("/domains/{}", company.second),
                Value::Null,
            ),
            3 => {
                let anna = self
                    .one::<Uuid>("SELECT id FROM mail.mailboxes WHERE local_part = 'anna'")
                    .await;
                let body = json!({"members": [anna], "internal_only": true});
                ("PATCH", format!("/lists/{}", company.news), body)
            }
            4 => (
                "DELETE",
                format!("/lists/{}?permanent=true", company.news),
                Value::Null,
            ),
            5 => {
                let body = json!({"address": "all@example.com", "everyone": true});
                ("POST", "/lists".into(), body)
            }
            6 => (
                "PUT",
                format!("/mailboxes/{}/members", company.support),
                json!({"members": []}),
            ),
            7 => ("DELETE", format!("/domains/{main}/catch-all"), Value::Null),
            8 => {
                let body = json!({"address": "boss@example.com", "kind": "shared"});
                ("POST", "/mailboxes".into(), body)
            }
            9 => {
                let body = json!({"internal_only": false, "everyone": true});
                ("PATCH", format!("/lists/{}", company.news), body)
            }
            10 => {
                // The one for unknown names cannot go before they have another one.
                let path = format!("/domains/{main}/catch-all");
                self.send("DELETE", &path, Value::Null).await;
                let path = format!("/mailboxes/{}?permanent=true", company.support);
                ("DELETE", path, Value::Null)
            }
            _ => {
                // Blocking is possible at any moment.
                act(&self.w, &self.admin, &company.second, "suspend")
                    .await
                    .expect(200);
                return;
            }
        };
        let reply = self.send(method, &path, body).await;
        if moving {
            reply.expect_error(409, "CONFLICT");
            return;
        }
        assert!(reply.status.is_success(), "{method} {path}: {}", reply.body);
        let mut expected = self.expected.lock().unwrap();
        match number % COMPANY_EVENTS {
            8 => {
                expected.insert("boss@example.com".into(), Content::default());
            }
            10 => {
                expected.remove(SUPPORT);
                *self.destroyed.lock().unwrap() = Some(SUPPORT);
            }
            _ => {}
        }
    }

    /// Everything beside the mail itself is on the server where the platform has it, as the
    /// platform wants it, and nowhere else.
    pub(super) async fn company_is_on(&self, node: &str) {
        if self.company.is_none() {
            return;
        }
        let rows: Vec<(String, String, bool, bool, Option<String>)> = sqlx::query_as(
            "SELECT d.name, n.name, d.suspension_reason IS NULL,
                    d.main_domain_id IS NOT NULL AND d.sending_since IS NULL,
                    mail.catch_all_address(d.id)
             FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
             WHERE d.status = 'active'",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        for (server, engine) in &self.servers.engines {
            let here = || rows.iter().filter(|row| row.1 == *server);
            let domains = engine.domains.lock().unwrap().clone();
            assert_eq!(
                domains.keys().collect::<Vec<_>>(),
                here()
                    .map(|row| &row.0)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>(),
                "domains on {server}"
            );
            let lookups = engine.lookups.lock().unwrap().clone();
            for row in here() {
                let domain = &domains[&row.0];
                // Of a blocked customer the mailboxes refuse the mail, not the domain.
                assert_eq!(domain.enabled, row.2, "{}", row.0);
                assert_eq!(domain.catch_all, row.4, "{}", row.0);
                assert_eq!(lookups.quiet.contains(&row.0), row.3, "{}", row.0);
                assert!(!self.servers.is_redirected(&row.0));
            }
            assert!(lookups.elsewhere.is_empty());
            if *server != node {
                assert!(lookups.quiet.is_empty(), "{lookups:?}");
                assert!(lookups.lists.is_empty(), "{lookups:?}");
                assert!(lookups.doors.is_empty(), "{lookups:?}");
                assert!(lookups.everyone.is_empty(), "{lookups:?}");
                assert!(engine.mirrored.lock().unwrap().is_empty());
            }
        }

        let engine = self.servers.engine(node);
        let domains = engine.domains.lock().unwrap().clone();
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (address, account) in engine.accounts.lock().unwrap().iter() {
            names.entry(address.clone()).or_default().extend(
                account
                    .settings
                    .mirrored
                    .iter()
                    .map(|name| spelled(&domains, name)),
            );
        }
        for (address, mirrored) in engine.mirrored.lock().unwrap().iter() {
            let all = mirrored.iter().map(|name| spelled(&domains, name));
            names.entry(address.clone()).or_default().extend(all);
        }
        let wanted: Vec<(String, Vec<String>)> = sqlx::query_as(
            "SELECT o.address, array_remove(array_agg(o.name), NULL) FROM (
                 SELECT v.address, a.local_part || '@' || d.name AS name
                 FROM mail.mailbox_details v
                 LEFT JOIN mail.addresses a ON a.mailbox_id = v.id AND a.mirrored
                 LEFT JOIN mail.domains d ON d.id = a.domain_id
                 UNION ALL
                 SELECT f.local_part || '@' || h.name, a.local_part || '@' || d.name
                 FROM mail.mail_forwarders f JOIN mail.domains h ON h.id = f.domain_id
                 LEFT JOIN mail.addresses a ON a.forwarder_id = f.id AND a.mirrored
                 LEFT JOIN mail.domains d ON d.id = a.domain_id
                 WHERE f.status = 'active' AND f.on_server) o
             GROUP BY 1",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
        let wanted: BTreeMap<String, BTreeSet<String>> = wanted
            .into_iter()
            .map(|(address, names)| (address, names.into_iter().collect()))
            .collect();
        assert_eq!(names, wanted);

        /// Address, whether it is a list, internal, recipients, own domains, whether it is there, hidden name.
        type List = (
            String,
            bool,
            bool,
            Vec<String>,
            Vec<String>,
            bool,
            Uuid,
            bool,
        );
        let lists: Vec<List> = sqlx::query_as(
            "SELECT f.local_part || '@' || d.name, f.kind = 'list', f.internal_only,
                    mail.recipients(f.id),
                    ARRAY(SELECT o.name FROM mail.domains o
                          WHERE o.customer_id = f.customer_id AND o.status = 'active'),
                    mail.recipients(f.id) <> '{}' AND mail.customer_forwards(
                        c.status, c.suspension_reason, c.sending_blocked_at, f.automatic),
                    f.hidden_name, f.everyone
             FROM mail.mail_forwarders f JOIN mail.domains d ON d.id = f.domain_id
             JOIN customer.customers c ON c.id = f.customer_id WHERE f.status = 'active'",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        let mut entries = BTreeMap::new();
        let (mut doors, mut of_everyone) = (BTreeMap::new(), BTreeSet::new());
        for (address, is_list, internal, recipients, own, exists, hidden, everyone) in lists {
            let there = engine.forwards(&address);
            assert_eq!(there, exists.then_some(recipients), "{address}");
            if is_list && exists {
                let writers = if internal {
                    ListWriters::Only(own.into_iter().collect())
                } else {
                    ListWriters::Everybody
                };
                for name in names[&address].iter().chain([&address]) {
                    entries.insert(name.clone(), writers.clone());
                    doors.insert(name.clone(), HiddenName::new(hidden));
                }
                if everyone {
                    of_everyone.insert(address);
                }
            }
        }
        let lookups = engine.lookups.lock().unwrap().clone();
        assert_eq!(lookups.lists, entries);
        assert_eq!(lookups.doors, doors);
        assert_eq!(lookups.everyone, of_everyone);

        let shared: Vec<(String, Vec<String>)> = sqlx::query_as(
            "SELECT v.address, ARRAY(
                 SELECT p.address FROM mail.mailbox_members s
                 JOIN mail.mailbox_details p ON p.id = s.member_id
                 WHERE s.mailbox_id = v.id AND p.state = 'active'
                   AND v.access IN ('full', 'no_sending') ORDER BY 1)
             FROM mail.mailbox_details v WHERE v.kind = 'shared'",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        for (address, members) in shared {
            assert_eq!(engine.members(&address), Some(members), "{address}");
        }
    }
}

/// Only with an ID that means the right domain on this server.
fn spelled(
    domains: &BTreeMap<String, resellermail_mail_engine::EngineDomain>,
    name: &resellermail_mail_engine::MirroredName,
) -> String {
    let found = domains.values().find(|domain| domain.id == name.domain.id);
    let found = found.unwrap_or_else(|| panic!("{name:?} is not in a domain of this server"));
    assert_eq!(found.owner_ref, Some(name.domain.owner_ref));
    format!("{}@{}", name.local_part, found.name)
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_company_moves_as_one() {
    for pace in [SMALL_STEPS, PATIENT] {
        let mut lab = Lab::company().await;
        lab.told().await;
        let id = lab.plan().await;
        let told = lab.told().await;
        assert!(told[0].1.contains(SECOND), "{}", told[0].1);
        let path = format!("/mail-moves/{id}");
        let shown = lab.send("GET", &path, Value::Null).await.expect(200);
        assert_eq!(shown.data()["second_domains"], json!([SECOND]));
        let worker = lab.w.move_worker(&lab.servers, pace);
        assert_eq!(lab.drive(&worker, None).await, "finished");
        lab.all_is_on(TARGET).await;
        lab.company_letters(TARGET);
        // The move itself brought them, not the worker that comes after it.
        let there = lab.servers.engine(TARGET).lookups.lock().unwrap().clone();
        let brought = lab.servers.rules.lock().unwrap().clone();
        assert_eq!(brought.lists, there.lists);
        assert_eq!(brought.doors, there.doors);
        assert_eq!(brought.everyone, there.everyone);
        assert!(brought.everyone.contains("team@example.com"), "{brought:?}");

        // On a slow machine the way takes longer than a sign-in lasts.
        lab.admin = platform(&lab.w).await;
        // One move for whoever looks at it, with everything that went along.
        let shown = lab.send("GET", &path, Value::Null).await.expect(200);
        let domains = shown.data()["domains"].as_array().unwrap();
        let domains: Vec<_> = domains
            .iter()
            .map(|domain| (&domain["name"], &domain["main"], &domain["status"]))
            .collect();
        let done = json!("finished");
        assert_eq!(
            domains,
            [
                (&json!("example.com"), &json!(true), &done),
                (&json!(SECOND), &json!(false), &done)
            ]
        );
        let items = shown.data()["items"].as_array().unwrap();
        let kinds: BTreeMap<_, _> = items
            .iter()
            .map(|item| {
                (
                    item["address"].as_str().unwrap(),
                    item["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(kinds[SUPPORT], "shared_mailbox");
        assert_eq!(kinds[TEAM], "list");
        assert_eq!(kinds[SALES], "forwarder");
        assert_eq!(kinds[ANNA], "mailbox");
        let found = async |query: &str| -> usize {
            let path = format!("/mail-moves?{query}");
            let shown = lab.send("GET", &path, Value::Null).await.expect(200);
            shown.data().as_array().unwrap().len()
        };
        let second = &lab.company.as_ref().unwrap().second;
        assert_eq!(found("ended=true").await, 1);
        assert_eq!(found(&format!("ended=true&domain={second}")).await, 1);
        assert_eq!(found("ended=true&search=example.net").await, 1);
        assert_eq!(found("ended=true&search=third").await, 0);
    }
}

/// Between the points where a worker can stop: also after closing or switching one of the two
/// domains, and before the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_worker_can_die_anywhere_with_a_company() {
    for_all(company_points().await, |point| async move {
        let lab = Lab::company().await;
        lab.plan().await;
        lab.servers.stop_at(Some(point));
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        let ended = lab.drive(&worker, Some(Then::Dies)).await;
        assert_eq!(ended, "finished", "point {point}");
        lab.all_is_on(TARGET).await;
    })
    .await;
}

async fn company_points() -> usize {
    let lab = Lab::company().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.drive(&worker, None).await;
    let points = lab.servers.points();
    assert!(points > 140, "{points}");
    points
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_company_can_be_taken_back_until_it_is_redirected() {
    let cancelled = Arc::new(AtomicUsize::default());
    let points = company_points().await;
    for_all(points / STRIDE, |number| {
        let point = number * STRIDE + number % STRIDE;
        let cancelled = Arc::clone(&cancelled);
        async move {
            let lab = Lab::company().await;
            lab.plan().await;
            lab.servers.stop_at(Some(point));
            let worker = lab.w.move_worker(&lab.servers, PATIENT);
            let ended = lab.drive(&worker, Some(Then::Cancel)).await;
            let node = if ended == "removed" {
                cancelled.fetch_add(1, Ordering::SeqCst);
                SOURCE
            } else {
                TARGET
            };
            lab.all_is_on(node).await;
            lab.company_letters(node);
        }
    })
    .await;
    let cancelled = cancelled.load(Ordering::SeqCst);
    let all = points / STRIDE;
    assert!(cancelled > 10 && cancelled < all, "{cancelled} of {all}");
}

/// Second domains, lists, members and rules come, change and go at every point.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn whatever_changes_in_a_company_counts_at_every_point() {
    let points = company_points().await;
    // Before the domains are closed changes work, so there each event has a chance of its own.
    let early = 2 * COMPANY_EVENTS;
    for_all(early + points / STRIDE, |number| async move {
        let (point, event) = match number.checked_sub(early) {
            // Those of a single domain as well: Ben, who is a member of everything, goes.
            Some(late) if late % 4 == 3 => (late * STRIDE, late / 4),
            Some(late) => (late * STRIDE + late % STRIDE, EVENTS + late),
            None => (3 + 9 * (number / COMPANY_EVENTS), EVENTS + number),
        };
        let lab = Lab::company().await;
        lab.plan().await;
        lab.servers.stop_at(Some(point));
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        let ended = lab.drive(&worker, Some(Then::Event(event))).await;
        assert_eq!(ended, "finished", "point {point}, event {event}");
        lab.all_is_on(TARGET).await;
    })
    .await;
}

/// Which domain is chosen, and what may change until it is closed.
#[tokio::test]
#[ignore = "needs services"]
async fn a_second_domain_goes_where_its_main_domain_goes() {
    let lab = Lab::company().await;
    let company = lab.company.as_ref().unwrap();
    let request = |domain: &str| {
        let mut body = lab.request(48);
        body["domain"] = json!(domain);
        body
    };
    let refused = async |body: Value, words: &str| {
        let reply = lab.send("POST", "/mail-moves", body).await;
        assert_eq!(reply.status, 409, "{}", reply.body);
        let text = reply.body["error"]["message"].as_str().unwrap().to_owned();
        assert!(text.contains(words), "{text}");
    };
    refused(
        request(&company.second),
        "second name of example.com and moves together with it. Choose example.com",
    )
    .await;
    // The reasons name the domain that they are about.
    lab.w
        .sql(
            "UPDATE mail.domain_dns_records SET value = '10 mx1.test'
             WHERE purpose = 'mx' AND domain_id = (SELECT id FROM mail.domains WHERE name = 'example.net')",
        )
        .await;
    refused(
        request(&lab.domain),
        "example.net moves along as a second name",
    )
    .await;
    lab.w
        .sql(
            "UPDATE mail.domain_dns_records r SET value = '10 ' || d.mail_code || '.names.test'
             FROM mail.domains d WHERE d.id = r.domain_id AND purpose = 'mx'",
        )
        .await;

    // One with a move of its own cannot become a second name: it would go two ways.
    let other = lab
        .send("POST", "/mail-moves", request(&company.third))
        .await;
    let other = id_of(other.expect(201).data());
    let become_second = format!("/domains/{}/main", company.third);
    let main = json!({"main": lab.domain});
    let reply = lab.send("PUT", &become_second, main.clone()).await;
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert!(reply.body.to_string().contains("about to be moved"));
    let cancel = format!("/mail-moves/{other}/cancel");
    lab.send("POST", &cancel, Value::Null).await.expect(200);

    // While its main domain has only been planned it can, and it goes along.
    let id = lab.plan().await;
    lab.send("PUT", &become_second, main).await.expect(200);
    lab.provision().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "copying").await;
    let path = format!("/mail-moves/{id}");
    let shown = lab.send("GET", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["second_domains"], json!([SECOND, THIRD]));

    // Closed is closed, for each of them.
    lab.until(&worker, "closing").await;
    let closed: i64 = lab
        .one("SELECT count(*) FROM mail.domains WHERE moving_since IS NOT NULL")
        .await;
    assert_eq!(closed, 3);
    for path in [
        become_second,
        format!("/domains/{}/catch-all", lab.domain),
        format!("/domains/{}", company.second),
    ] {
        let reply = lab.send("DELETE", &path, Value::Null).await;
        reply.expect_error(409, "CONFLICT");
    }
    company.undisturbed.store(false, Ordering::SeqCst);
    assert_eq!(lab.drive(&worker, None).await, "finished");
    lab.all_is_on(TARGET).await;
}

/// The program is not the only one that keeps them together.
#[tokio::test]
#[ignore = "needs services"]
async fn the_database_refuses_a_group_that_does_not_belong_together() {
    let lab = Lab::company().await;
    let id = lab.plan().await;
    let stranger = lab.w.customer(None).await;
    let third_server = Uuid::now_v7();
    lab.w
        .sql_with(format!(
            "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
             VALUES ('{third_server}', 'node03', 'mail3.test', 'active')"
        ))
        .await;
    let add = async |customer: &str, source: &str, target: &str| {
        let sql = format!(
            "INSERT INTO infrastructure.mail_moves
                 (id, main_move_id, domain_id, customer_id, source_node_id, target_node_id, status,
                  close_at, next_run_at)
             SELECT uuidv7(), l.id, d.id, {customer}, {source}, {target}, 'planned', l.close_at, now()
             FROM infrastructure.mail_moves l, mail.domains d
             WHERE l.id = '{id}' AND d.name = 'third.test'"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&lab.w.root)
            .await
    };
    let own = ["l.customer_id", "l.source_node_id", "l.target_node_id"];
    let other = format!("'{third_server}'::uuid");
    for (customer, source, target) in [
        (
            format!("'{stranger}'::uuid"),
            own[1].to_owned(),
            own[2].to_owned(),
        ),
        (own[0].to_owned(), other.clone(), own[2].to_owned()),
        (own[0].to_owned(), own[1].to_owned(), other.clone()),
    ] {
        let error = add(&customer, &source, &target).await.unwrap_err();
        assert!(error.to_string().contains("foreign key"), "{error}");
    }
    add(own[0], own[1], own[2]).await.unwrap();
    lab.w
        .sql("DELETE FROM infrastructure.mail_moves WHERE domain_id = (SELECT id FROM mail.domains WHERE name = 'third.test')")
        .await;

    // What a worker of the version before would do: it knows only single rows.
    for sql in [
        "UPDATE infrastructure.mail_moves SET status = 'closing' WHERE main_move_id IS NULL",
        "UPDATE infrastructure.mail_moves SET status = 'closing' WHERE main_move_id IS NOT NULL",
        "UPDATE infrastructure.mail_moves SET status = 'opened', opened_at = now() WHERE main_move_id IS NOT NULL",
    ] {
        let error = sqlx::query(sql).execute(&lab.w.root).await.unwrap_err();
        assert!(
            error.to_string().contains("second domain"),
            "{sql}: {error}"
        );
    }
}

/// A restore brings back an older state. Each domain waits until somebody has settled it, and
/// none goes on before the others.
#[tokio::test]
#[ignore = "needs services"]
async fn a_company_held_by_a_restore_waits_for_all_its_domains() {
    let lab = Lab::company().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "copying").await;
    let hold = "UPDATE infrastructure.mail_moves SET held_since = now()";
    lab.w.sql(hold).await;
    let calls = |lab: &Lab| lab.servers.calls.lock().unwrap().len();
    for free in ["main_move_id IS NULL", "main_move_id IS NOT NULL"] {
        lab.w.sql(hold).await;
        lab.w
            .sql_with(format!(
                "UPDATE infrastructure.mail_moves SET held_since = NULL WHERE {free}"
            ))
            .await;
        let before = calls(&lab);
        lab.turn(&worker).await;
        let new = lab.servers.calls.lock().unwrap()[before..].to_vec();
        assert!(new.iter().all(|call| call.starts_with("tidy")), "{new:?}");
        assert_eq!(lab.status().await, "copying", "{free}");
    }
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET held_since = NULL")
        .await;
    assert_eq!(lab.drive(&worker, None).await, "finished");
    lab.all_is_on(TARGET).await;
}

/// The mailboxes of a second domain are those of its main domain. Until all of them refuse mail,
/// neither domain of a blocked customer opens at the new server: a closed mailbox would take it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_blocked_company_opens_only_when_its_mailboxes_refuse() {
    let lab = Lab::company().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "redirecting").await;
    // The whole customer, for abuse.
    lab.event(1).await;
    lab.until(&worker, "opened").await;
    let there = || {
        let domains = lab.servers.engine(TARGET).domains.lock().unwrap().clone();
        ["example.com", SECOND].map(|name| domains[name].enabled)
    };
    assert_eq!(there(), [false, false]);
    lab.w
        .sql("UPDATE mail.domains SET next_run_at = now()")
        .await;
    let domains = lab.w.worker_on(TARGET, lab.servers.engine(TARGET));
    while domains.run_once().await.unwrap() {}
    assert_eq!(there(), [false, false], "before the mailboxes");
    assert_eq!(lab.drive(&worker, None).await, "finished");
    lab.all_is_on(TARGET).await;
    assert_eq!(there(), [true, true]);
}

/// Emptying a server plans one move for the whole company. The second domain is neither a move of
/// its own nor something that is left over.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_is_emptied_of_companies() {
    let lab = Lab::company().await;
    let source: Uuid = lab
        .one("SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01'")
        .await;
    lab.w
        .sql("UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node01'")
        .await;
    let path = format!("/mail-nodes/{source}/drain");
    let body = json!({"mail_nodes": [lab.target], "close_at": after(48), "per_day": 1});
    let drained = lab.send("POST", &path, body).await.expect(200);
    // The company and the third domain, one a day.
    assert_eq!(drained.data()["planned"], 2, "{}", drained.body);
    assert_eq!(drained.data()["left"], json!([]));
    let moves: Vec<(String, Option<String>, i32)> = sqlx::query_as(
        "SELECT d.name, main.name, dense_rank() OVER (ORDER BY m.close_at)::int
         FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
         LEFT JOIN infrastructure.mail_moves f ON f.id = m.main_move_id
         LEFT JOIN mail.domains main ON main.id = f.domain_id ORDER BY 1",
    )
    .fetch_all(&lab.w.root)
    .await
    .unwrap();
    let day = |name: &str| moves.iter().find(|one| one.0 == name).unwrap().2;
    assert_eq!(moves.len(), 3);
    assert_eq!(moves[1].1.as_deref(), Some("example.com"));
    assert_eq!(day("example.com"), day(SECOND));
    assert_ne!(day("example.com"), day(THIRD));
}
