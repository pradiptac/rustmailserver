//! Networks that keep people out before a company saves them, programs that try from a wrong one
//! again and again, and sign-ins from a new country.

use std::{collections::HashMap, net::IpAddr};

use resellermail_auth::tell_new_countries;
use resellermail_mail_log::{learn, take, turn_days};
use resellermail_mailboxes::warn_about_sign_ins;
use resellermail_notifications::Message;
use resellermail_rbac::Db;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    domains::{admin_of, id_of},
    mailboxes::{call, create, ready},
    world::{Home, NODE, PASSWORD, Reply, User, World, countries},
};

const ANNA: &str = "anna@example.com";
/// See `countries`.
const GERMANY: &str = "198.51.100.7";
const INDIA: &str = "192.0.2.7";
const FRANCE: &str = "198.51.100.200";
const BRAZIL: &str = "203.0.113.200";
/// A sign-in that nobody can take back any more.
const NOW: Duration = Duration::minutes(3);

struct Office {
    w: World,
    db: Db,
    customer: Uuid,
    admin: User,
    token: String,
    ids: HashMap<String, Uuid>,
}

impl Office {
    async fn new() -> Self {
        Self::with(&["anna"]).await
    }

    async fn with(names: &[&str]) -> Self {
        let (w, customer, token, _) = ready().await;
        let mut ids = HashMap::new();
        for name in names {
            let reply = create(&w, &token, &format!("{name}@example.com")).await;
            let id = id_of(reply.expect(202).data()).parse().unwrap();
            ids.insert((*name).to_owned(), id);
        }
        w.provision().await;
        for (number, name) in names.iter().enumerate() {
            let engine = resellermail_mail_engine::id_text(100 + number as u64);
            sqlx::query("UPDATE mail.mailboxes SET engine_id = $2 WHERE id = $1")
                .bind(ids[*name])
                .bind(engine)
                .execute(&w.root)
                .await
                .unwrap();
        }
        w.sql("UPDATE identity.users SET status = 'blocked' WHERE customer_id IS NOT NULL")
            .await;
        let admin = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
        let token = w.sign_in(&admin).await;
        let office = Self {
            db: Db::new(w.app.clone()),
            w,
            customer,
            admin,
            token,
            ids,
        };
        office.learn().await;
        office.w.deliver().await;
        office
    }

    async fn learn(&self) {
        assert!(!learn(&self.db, &countries()).await.unwrap());
    }

    fn number(&self, name: &str) -> u64 {
        let mut names: Vec<_> = self.ids.iter().collect();
        // In the order in which they were made.
        names.sort_by_key(|(_, id)| **id);
        100 + names.iter().position(|(one, _)| *one == name).unwrap() as u64
    }

    fn event(&self, kind: &str, name: &str, address: &str, at: OffsetDateTime) -> Value {
        json!({"id": Uuid::now_v7().to_string(), "type": kind,
               "createdAt": at.format(&Rfc3339).unwrap(),
               "data": {"accountId": self.number(name), "listenerId": "imaptls",
                        "remoteIp": address, "spanId": 7}})
    }

    async fn take(&self, events: &[Value]) {
        let body = json!({"events": events}).to_string().into_bytes();
        take(&self.db, &countries(), NODE, &body).await.unwrap();
    }

    async fn signs_in(&self, name: &str, address: &str, ago: Duration) {
        let at = OffsetDateTime::now_utc() - ago;
        self.take(&[self.event("auth.success", name, address, at)])
            .await;
    }

    async fn refused(&self, name: &str, address: &str, times: usize) {
        self.turned_away("security.ip-unauthorized", name, address, times)
            .await;
    }

    /// `kind` is what the mail server calls the refusal.
    async fn turned_away(&self, kind: &str, name: &str, address: &str, times: usize) {
        let at = last_minute();
        let one = |_| self.event(kind, name, address, at);
        self.take(&(0..times).map(one).collect::<Vec<_>>()).await;
    }

    async fn next_hour(&self) {
        self.w
            .sql("UPDATE trace.refused_addresses SET hour = hour - interval '1 hour', last_at = last_at - interval '1 hour'")
            .await;
    }

    /// Has used this mailbox from there for so long.
    async fn knows(&self, name: &str, country: &str, first: i32, last: i32) {
        sqlx::query(
            "INSERT INTO trace.sign_in_countries
                 (mailbox_id, customer_id, country, first_at, last_at, new_at, way, judged)
             VALUES ($1, $2, $3, now() - make_interval(days => $4), now() - make_interval(days => $5),
                     now() - make_interval(days => $4), 'imap', true)",
        )
        .bind(self.ids[name])
        .bind(self.customer)
        .bind(country)
        .bind(first)
        .bind(last)
        .execute(&self.w.root)
        .await
        .unwrap();
    }

    /// What the notification worker does each minute.
    async fn warned(&self) -> Vec<Message> {
        assert!(!warn_about_sign_ins(self.w.auth.emails()).await.unwrap());
        self.w.deliver().await
    }

    /// Who got an email, in order.
    async fn told(&self) -> Vec<String> {
        let mut to: Vec<String> = self.warned().await.into_iter().map(|one| one.to).collect();
        to.sort();
        to
    }

    fn both(&self) -> Vec<String> {
        let mut to = vec![ANNA.to_owned(), self.admin.email.clone()];
        to.sort();
        to
    }

    async fn send(&self, token: &str, method: &str, path: &str, body: Value) -> Reply {
        let path = format!("/customers/{}/sign-in-rules/{path}", self.customer);
        call(&self.w, token, method, &path, body).await
    }

    /// Entries that the company finds in its audit log.
    async fn noted(&self, action: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM audit.audit_logs WHERE action = $1 AND customer_id = $2",
        )
        .bind(action)
        .bind(self.customer)
        .fetch_one(&self.w.root)
        .await
        .unwrap()
    }

    async fn limit(&self, networks: &str) {
        self.w
            .sql_with(format!(
                "INSERT INTO customer.sign_in_rules (customer_id, mailbox_networks)
                 VALUES ('{}', '{networks}')
                 ON CONFLICT (customer_id) DO UPDATE SET mailbox_networks = excluded.mailbox_networks",
                self.customer
            ))
            .await;
    }

    async fn next_day(&self) {
        self.w
            .sql(
                "UPDATE customer.customers SET countries_told_at = countries_told_at - interval '1 day',
                     networks_told_at = networks_told_at - interval '1 day'",
            )
            .await;
        self.w
            .sql("UPDATE mail.mailboxes SET countries_told_at = countries_told_at - interval '1 day'")
            .await;
        self.w
            .sql("UPDATE trace.wrong_networks SET told_at = told_at - interval '1 day'")
            .await;
    }
}

const NOBODY: [&str; 0] = [];

/// A minute ago, or now if that was in the hour before: a test must not reach into two.
fn last_minute() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now - if now.minute() == 0 {
        Duration::ZERO
    } else {
        Duration::minutes(1)
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_country_is_told_once_a_day() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    o.signs_in("anna", GERMANY, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    o.signs_in("anna", INDIA, NOW).await;
    let sent = o.warned().await;
    assert_eq!(sent.len(), 2);
    for message in &sent {
        assert!(message.text.contains("India") && message.text.contains("IMAP"));
        // The addresses are for those with the right to the mail log.
        assert!(!message.text.contains(INDIA), "{}", message.text);
    }
    let owner = sent.iter().find(|one| one.to == ANNA).unwrap();
    assert!(!owner.text.contains("http"), "{}", owner.text);
    // Whatever the worker does, and whoever starts again.
    assert_eq!(o.told().await, NOBODY);
    // The same country is known now, another one waits for tomorrow.
    o.signs_in("anna", INDIA, NOW - Duration::seconds(30)).await;
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    o.next_day().await;
    let sent = o.warned().await;
    assert_eq!(sent.len(), 2);
    assert!(sent[0].text.contains("Brazil") && !sent[0].text.contains("India"));
    o.next_day().await;
    assert_eq!(o.told().await, NOBODY);
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_workers_send_one_email() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    o.signs_in("anna", INDIA, NOW).await;
    let emails = o.w.auth.emails();
    let (one, two) = tokio::join!(warn_about_sign_ins(emails), warn_about_sign_ins(emails));
    one.unwrap();
    two.unwrap();
    // The second one may have found the row in use.
    let mut to = o.told().await;
    to.sort();
    assert_eq!(to, o.both());
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_beginning_is_silent() {
    let o = Office::with(&["anna", "ben"]).await;
    // A mailbox that nobody has used yet, and one that is known for 13 days.
    o.signs_in("anna", INDIA, NOW).await;
    o.knows("ben", "DE", 13, 0).await;
    o.signs_in("ben", INDIA, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    // They stay known afterwards.
    o.w.sql("UPDATE trace.sign_in_countries SET first_at = first_at - interval '30 days'")
        .await;
    o.signs_in("ben", INDIA, NOW - Duration::seconds(5)).await;
    assert_eq!(o.told().await, NOBODY);
    o.signs_in("ben", FRANCE, NOW).await;
    assert_eq!(o.told().await.len(), 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_log_from_before_teaches_the_countries() {
    let o = Office::with(&["anna", "ben"]).await;
    turn_days(&o.db, 30).await.unwrap();
    // As it was before the upgrade.
    o.w.sql("UPDATE customer.customers SET countries_since = NULL")
        .await;
    for (hours, address) in [(6, GERMANY), (5, INDIA)] {
        o.signs_in("anna", address, Duration::hours(hours)).await;
    }
    o.w.sql("DELETE FROM trace.sign_in_countries").await;
    o.signs_in("ben", FRANCE, NOW).await;
    // Nobody is warned as long as the log has not been read.
    assert_eq!(o.told().await, NOBODY);
    o.learn().await;
    let known: Vec<(String, bool)> =
        sqlx::query_as("SELECT country, judged FROM trace.sign_in_countries ORDER BY country")
            .fetch_all(&o.w.root)
            .await
            .unwrap();
    assert_eq!(known, ["DE", "FR", "IN"].map(|one| (one.to_owned(), true)));
    assert_eq!(o.told().await, NOBODY);
}

#[tokio::test]
#[ignore = "needs services"]
async fn colleagues_who_work_there_make_a_country_known() {
    let o = Office::with(&["anna", "ben", "carla", "dora"]).await;
    for name in ["anna", "ben", "carla", "dora"] {
        o.knows(name, "DE", 60, 1).await;
    }
    // Four passwords stolen at once: everybody is told, and none makes it normal for the others.
    for name in ["anna", "ben", "carla", "dora"] {
        o.signs_in(name, INDIA, NOW).await;
    }
    let told = o.told().await;
    assert_eq!(told.len(), 5, "{told:?}");
    // The company really works in Brazil.
    for name in ["ben", "carla", "dora"] {
        o.knows(name, "BR", 20, 2).await;
    }
    o.next_day().await;
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    // Two colleagues are not enough, nor is one who was there long ago.
    for name in ["ben", "carla"] {
        o.knows(name, "FR", 20, 2).await;
    }
    o.knows("dora", "FR", 300, 200).await;
    o.signs_in("anna", FRANCE, NOW).await;
    assert_eq!(o.told().await, o.both());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_country_is_forgotten_after_half_a_year() {
    let o = Office::new().await;
    o.knows("anna", "DE", 300, 1).await;
    o.knows("anna", "IN", 300, 170).await;
    o.knows("anna", "BR", 300, 190).await;
    o.signs_in("anna", INDIA, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, o.both());
    // After a year the row goes, unless nobody knows what time it is.
    o.w.sql("UPDATE trace.sign_in_countries SET last_at = now() - interval '366 days', first_at = now() - interval '400 days' WHERE country = 'IN'")
        .await;
    let left = "SELECT count(*) FROM trace.sign_in_countries";
    let count = async || -> i64 { sqlx::query_scalar(left).fetch_one(&o.w.root).await.unwrap() };
    o.w.clock_jumps().await;
    assert!(!o.w.look_at_clock().await);
    turn_days(&o.db, 30).await.unwrap();
    assert_eq!(count().await, 3);
    o.w.waiting_is_over().await;
    turn_days(&o.db, 30).await.unwrap();
    assert_eq!(count().await, 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_is_no_news_is_no_email() {
    let o = Office::new().await;
    turn_days(&o.db, 30).await.unwrap();
    o.knows("anna", "DE", 60, 1).await;
    // Nobody knows the country of a private address, or of one that is not in the list.
    o.signs_in("anna", "10.0.0.7", NOW).await;
    o.signs_in("anna", "2001:db8:ffff::1", NOW).await;
    // A wrong password from abroad is no sign-in.
    let at = OffsetDateTime::now_utc() - NOW;
    o.take(&[o.event("auth.failed", "anna", INDIA, at)]).await;
    assert_eq!(o.told().await, NOBODY);
    // Nobody has decided for eight days, because the worker was away.
    o.signs_in("anna", FRANCE, NOW).await;
    o.w.sql(
        "UPDATE trace.sign_in_countries SET new_at = new_at - interval '8 days' WHERE NOT judged",
    )
    .await;
    assert_eq!(o.told().await, NOBODY);
    // Only most of a day: the email says when it was.
    o.signs_in("anna", BRAZIL, Duration::hours(20)).await;
    assert_eq!(o.told().await, o.both());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_phone_with_ipv6_is_in_its_country() {
    let o = Office::new().await;
    o.knows("anna", "IN", 60, 1).await;
    // Another address each time, as mobile networks do it.
    for address in ["2001:db8:1:7::1", "2001:db8:1:9::2", "::ffff:192.0.2.9"] {
        o.signs_in("anna", address, NOW).await;
    }
    assert_eq!(o.told().await, NOBODY);
    o.signs_in("anna", "2001:db8:2::1", NOW).await;
    let sent = o.warned().await;
    assert!(sent.iter().all(|one| one.text.contains("Japan")));
    assert_eq!(sent.len(), 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_success_that_was_taken_back_is_none() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    let at = OffsetDateTime::now_utc() - Duration::minutes(1);
    let later = at + Duration::milliseconds(900);
    let mut good = o.event("auth.success", "anna", INDIA, at);
    good["data"]["id"] = json!(1);
    // In two batches, as the mail server sends them now and then.
    o.take(&[good]).await;
    // Too early to decide.
    assert_eq!(o.told().await, NOBODY);
    let bad = o.event("security.ip-unauthorized", "anna", INDIA, later);
    o.take(&[bad]).await;
    o.w.sql("UPDATE trace.sign_in_countries SET new_at = new_at - interval '5 minutes' WHERE NOT judged")
        .await;
    assert_eq!(o.told().await, NOBODY);
    let path = format!("/mailboxes/{}/sign-ins", o.ids["anna"]);
    let reply = call(&o.w, &o.token, "GET", &path, Value::Null).await;
    let data = reply.expect(200).data().clone();
    let rows = data["sign_ins"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{data}");
    assert_eq!(rows[0]["result"], "wrong_network");
    assert_eq!(rows[0]["country"], "IN");
    assert_eq!(data["last"], json!([]));
    assert_eq!(data["countries"].as_array().unwrap().len(), 1);
    assert_eq!(data["countries"][0]["country"], "DE");
    assert_eq!(data["country_source"]["url"], "https://db-ip.com");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_company_switches_the_emails_off() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    let shown = o.send(&o.token, "GET", "countries", Value::Null).await;
    assert_eq!(shown.expect(200).data()["warnings"], true);
    o.signs_in("anna", INDIA, NOW).await;
    // The administrators had one today already, so this one waits.
    o.w.sql("UPDATE customer.customers SET countries_told_at = now()")
        .await;
    assert_eq!(o.told().await, [ANNA]);
    let off = json!({"warnings": false});
    let reply = o.send(&o.token, "PUT", "countries", off.clone()).await;
    assert_eq!(reply.expect(200).data()["warnings"], false);
    assert_eq!(o.noted("sign_in_rules.countries_changed").await, 1);
    // Their own change is no news for them.
    assert_eq!(o.told().await, NOBODY);
    o.next_day().await;
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, NOBODY);
    // Nothing is made up for later.
    let on = json!({"warnings": true});
    let staff = o.w.user(Home::Platform, "SUPER_ADMIN").await;
    let staff = o.w.sign_in(&staff).await;
    o.w.deliver().await;
    o.send(&staff, "PUT", "countries", on.clone())
        .await
        .expect(200);
    // Somebody from above did it.
    let sent = o.warned().await;
    let sent: Vec<_> = sent.iter().map(|one| (&one.to, &*one.subject)).collect();
    assert_eq!(
        sent,
        [(&o.admin.email, "Warnings about new countries are on")]
    );
    // The same again changes nothing.
    o.send(&staff, "PUT", "countries", on).await.expect(200);
    assert_eq!(o.told().await, NOBODY);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_clock_waits() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    o.signs_in("anna", INDIA, NOW).await;
    o.w.clock_jumps().await;
    assert_eq!(o.told().await, NOBODY);
    assert!(!o.w.look_at_clock().await);
    assert_eq!(o.told().await, NOBODY);
    o.w.waiting_is_over().await;
    assert_eq!(o.told().await, o.both());
    // A clock that was ahead does not silence the next ones for years.
    o.w.sql("UPDATE mail.mailboxes SET countries_told_at = now() + interval '1 year'")
        .await;
    o.w.sql("UPDATE customer.customers SET countries_told_at = now() + interval '1 year'")
        .await;
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, o.both());
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_private_address_hears_of_it_too() {
    let o = Office::new().await;
    o.knows("anna", "DE", 60, 1).await;
    let private = async |confirmed: &str, usable: &str| {
        o.w.sql("DELETE FROM mail.mailbox_recovery").await;
        o.w.sql_with(format!(
            "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, confirmed_at, usable_from)
             VALUES ('{}', '{}', 'anna@home.example', {confirmed}, {usable})",
            o.ids["anna"], o.customer
        ))
        .await;
    };
    let old = "now() - interval '30 days'";
    // Somebody who got in has just entered an address.
    private("now()", "now() + interval '7 days'").await;
    o.signs_in("anna", BRAZIL, NOW).await;
    assert_eq!(o.told().await, o.both());
    o.next_day().await;
    private(old, old).await;
    o.signs_in("anna", FRANCE, NOW).await;
    assert!(o.told().await.contains(&"anna@home.example".to_owned()));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_stubborn_program_is_told_once_a_day() {
    let o = Office::new().await;
    o.limit("{198.51.100.0/25}").await;
    o.refused("anna", INDIA, 19).await;
    assert_eq!(o.told().await, NOBODY);
    o.refused("anna", INDIA, 1).await;
    let sent = o.warned().await;
    let mut to: Vec<String> = sent.iter().map(|one| one.to.clone()).collect();
    to.sort();
    assert_eq!(to, o.both());
    assert!(sent.iter().all(|one| !one.text.contains(INDIA)));
    // It goes on all day. Only when the address is near its ban the administrator hears of that.
    o.refused("anna", INDIA, 29).await;
    assert_eq!(o.told().await, NOBODY);
    o.refused("anna", INDIA, 11).await;
    assert_eq!(o.told().await, [o.admin.email.as_str()]);
    o.next_day().await;
    assert_eq!(o.told().await, o.both());
    // It has stopped.
    o.next_day().await;
    assert_eq!(o.told().await, NOBODY);
    // The company allows everything again, or this mailbox.
    o.refused("anna", INDIA, 30).await;
    o.limit("{}").await;
    assert_eq!(o.told().await, NOBODY);
}

#[tokio::test]
#[ignore = "needs services"]
async fn refusals_over_a_day_are_no_stubborn_program() {
    let o = Office::new().await;
    o.limit("{198.51.100.0/25}").await;
    for _ in 0..4 {
        o.refused("anna", INDIA, 10).await;
        o.w.sql("UPDATE trace.wrong_networks SET since = since - interval '61 minutes', last_at = last_at - interval '61 minutes'")
            .await;
        assert_eq!(o.told().await, NOBODY);
    }
}

/// Six phones that nobody would notice one by one.
#[tokio::test]
#[ignore = "needs services"]
async fn an_office_hears_of_it_before_it_is_banned() {
    let names = ["anna", "ben", "carla", "dora", "emil", "fritz"];
    let o = Office::with(&names).await;
    o.limit("{198.51.100.0/25}").await;
    for name in names {
        o.refused(name, INDIA, 8).await;
    }
    assert_eq!(o.told().await, NOBODY);
    o.turned_away("security.ip-unauthorized", "anna", INDIA, 1)
        .await;
    o.turned_away("auth.failed", "ben", INDIA, 1).await;
    let sent = o.warned().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, o.admin.email);
    for part in [
        INDIA,
        "50 times",
        "anna@example.com",
        "fritz@example.com",
        "for an hour",
        "does not end when you correct this",
        "Sign-in rules",
        "wrong password",
    ] {
        assert!(sent[0].text.contains(part), "{part}: {}", sent[0].text);
    }
    // Once in this hour, however long it goes on, and again in the next one.
    o.turned_away("auth.failed", "ben", INDIA, 40).await;
    assert_eq!(o.told().await, NOBODY);
    o.next_hour().await;
    o.turned_away("auth.failed", "ben", INDIA, 50).await;
    assert_eq!(o.told().await, [o.admin.email.as_str()]);
    // Hours are not added up: the mail server begins each one at nothing.
    o.w.sql("DELETE FROM trace.refused_addresses").await;
    o.turned_away("auth.failed", "ben", INDIA, 30).await;
    o.next_hour().await;
    o.turned_away("auth.failed", "ben", INDIA, 30).await;
    assert_eq!(o.told().await, NOBODY);
}

/// Or everybody who guesses could write to all administrators.
#[tokio::test]
#[ignore = "needs services"]
async fn a_guesser_warns_nobody_and_a_neighbour_is_not_named() {
    let o = Office::new().await;
    turn_days(&o.db, 30).await.unwrap();
    o.turned_away("auth.failed", "anna", BRAZIL, 60).await;
    assert_eq!(o.told().await, NOBODY);
    // Somebody of the company works there. Now it matters, and the whole /64 counts.
    for (address, times) in [("2001:db8:1:7::1", 20), ("2001:db8:1:7:aaaa::2", 20)] {
        o.turned_away("auth.failed", "anna", address, times).await;
    }
    o.signs_in("anna", "2001:db8:1:7::9", Duration::hours(20))
        .await;
    assert_eq!(o.told().await, NOBODY);
    // Another company at the same address makes it full.
    let other = o.w.customer(None).await;
    let neighbour = admin_of(&o.w, other).await;
    assert!(!neighbour.is_empty());
    o.w.deliver().await;
    o.w.sql_with(format!(
        "INSERT INTO trace.refused_addresses (hour, address, customer_id, count, networks, last_at)
         SELECT hour, address, '{other}', 23, 0, last_at FROM trace.refused_addresses
         WHERE family(address) = 6"
    ))
    .await;
    let sent = o.warned().await;
    assert_eq!(sent.len(), 1, "the neighbour has nobody there");
    assert_eq!(sent[0].to, o.admin.email);
    let text = &sent[0].text;
    assert!(
        text.contains("2001:db8:1:7::/64") && text.contains("40 times"),
        "{text}"
    );
    assert!(!text.contains("63") && !text.contains("23 times"), "{text}");
    assert!(!text.contains("Sign-in rules"), "{text}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_preview_shows_who_is_refused_already_and_the_other_kind_of_address() {
    let o = Office::with(&["anna", "ben"]).await;
    turn_days(&o.db, 30).await.unwrap();
    // The list is in force. Only refusals tell of those outside.
    o.limit("{198.51.100.0/25}").await;
    o.signs_in("anna", GERMANY, NOW).await;
    o.refused("anna", "2001:db8:1:7::1", 3).await;
    o.signs_in("ben", INDIA, Duration::hours(1)).await;
    let list = json!({"networks": ["198.51.100.0/25"]});
    let reply = o.send(&o.token, "POST", "mailboxes/preview", list).await;
    let data = reply.expect(200).data().clone();
    assert_eq!(
        (&data["mailboxes_outside"], &data["total"]),
        (&json!(2), &json!(2))
    );
    let (anna, ben) = (&data["sign_ins"][0], &data["sign_ins"][1]);
    assert_eq!(
        (&anna["address"], &anna["refused"]),
        (&json!(ANNA), &json!(true))
    );
    assert_eq!(anna["network"], "2001:db8:1::/48");
    assert_eq!(anna["also_at"], GERMANY);
    assert_eq!(
        (&ben["refused"], &ben["also_at"]),
        (&json!(false), &Value::Null)
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_preview_names_who_would_be_kept_out() {
    let o = Office::with(&["anna", "ben", "carla"]).await;
    turn_days(&o.db, 30).await.unwrap();
    o.signs_in("anna", GERMANY, NOW).await;
    o.signs_in("anna", INDIA, Duration::hours(3)).await;
    o.signs_in("anna", "192.0.2.99", Duration::hours(2)).await;
    o.signs_in("anna", "2001:db8:1:7::1", Duration::hours(4))
        .await;
    o.signs_in("ben", BRAZIL, Duration::hours(1)).await;
    // Neither a wrong password nor one who is exempt.
    o.turned_away("auth.failed", "carla", INDIA, 1).await;
    o.w.sql("UPDATE mail.mailboxes SET networks_exempt = true WHERE local_part = 'ben'")
        .await;
    // Another customer signs in from the same place.
    let other = o.w.customer(None).await;
    let list = json!({"networks": ["198.51.100.7/25"]});
    let path = "mailboxes/preview";
    let reply = o.send(&o.token, "POST", path, list.clone()).await;
    let data = reply.expect(200).data().clone();
    assert_eq!(data["networks"], json!(["198.51.100.0/25"]));
    assert_eq!(data["covers_you"], false);
    assert!(
        data["your_address"]
            .as_str()
            .unwrap()
            .parse::<IpAddr>()
            .is_ok()
    );
    let numbers = |key: &str| data[key].as_i64().unwrap();
    assert_eq!(numbers("days"), 30);
    assert_eq!(numbers("mailboxes_limited"), 2);
    assert_eq!(numbers("mailboxes_outside"), 1);
    assert_eq!(numbers("total"), 2);
    let rows = data["sign_ins"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{data}");
    assert_eq!(rows[0]["address"], ANNA);
    assert_eq!(rows[0]["network"], "192.0.2.0/24");
    assert_eq!(rows[0]["last_address"], "192.0.2.99");
    assert_eq!(
        (&rows[0]["country"], &rows[0]["way"]),
        (&json!("IN"), &json!("imap"))
    );
    assert_eq!(rows[1]["network"], "2001:db8:1::/48");
    assert_eq!(o.noted("mail_log.sign_ins_viewed").await, 1);

    // Without the right to the mail log there are only numbers, and no entry about a look.
    let boss = o.w.user(Home::Platform, "SUPER_ADMIN").await;
    o.w.sign_in(&boss).await;
    let key = o.w.api_key(boss.id, &["mailboxes:manage"]).await;
    let reply = o.send(&key, "POST", path, list.clone()).await;
    let data = reply.expect(200).data().clone();
    assert_eq!(
        (&data["sign_ins"], &data["total"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(data["mailboxes_outside"], 1);
    assert_eq!(o.noted("mail_log.sign_ins_viewed").await, 1);

    // Everybody may come in: nobody is kept out.
    let reply = o
        .send(&o.token, "POST", path, json!({"networks": []}))
        .await;
    let data = reply.expect(200).data().clone();
    assert_eq!(
        (&data["covers_you"], &data["total"]),
        (&json!(true), &json!(0))
    );
    let reply = o
        .send(
            &o.token,
            "POST",
            path,
            json!({"networks": ["192.168.1.0/24"]}),
        )
        .await;
    let reply = reply.expect(422);
    assert!(
        reply.body["error"]["fields"]["networks"].is_string()
            || reply.body.to_string().contains("networks")
    );

    // The other customer sees nothing of it, whichever way it asks.
    let stranger = admin_of(&o.w, other).await;
    for (method, path, body) in [
        ("POST", path, list.clone()),
        ("GET", "countries", Value::Null),
        ("PUT", "countries", json!({"warnings": false})),
    ] {
        o.send(&stranger, method, path, body.clone())
            .await
            .expect(404);
        let own = format!("/customers/{other}/sign-in-rules/{path}");
        let reply = call(&o.w, &stranger, method, &own, body).await.expect(200);
        assert!(!reply.body.to_string().contains("anna"));
    }
    let shown = o.send(&o.token, "GET", "countries", Value::Null).await;
    assert_eq!(shown.expect(200).data()["warnings"], true);
}

#[tokio::test]
#[ignore = "needs services"]
async fn people_in_the_portal_hear_of_a_new_country() {
    let o = Office::new().await;
    let from = async |address: &str| {
        let body = json!({"email": o.admin.email, "password": PASSWORD});
        let call = o.w.post("/api/v1/auth/login", body);
        let reply = call.from(address.parse().unwrap()).send().await.expect(200);
        o.w.deliver().await;
        reply.token()
    };
    let told = async || {
        assert!(!tell_new_countries(o.w.auth.emails()).await.unwrap());
        o.w.deliver().await
    };
    let earlier = async |by: &str| {
        o.w.sql_with(format!(
            "UPDATE identity.login_history SET created_at = created_at - interval '{by}'"
        ))
        .await;
    };
    // The first two weeks.
    from(GERMANY).await;
    from(FRANCE).await;
    earlier("2 minutes").await;
    assert!(told().await.is_empty());
    earlier("15 days").await;
    from(GERMANY).await;
    let token = from(INDIA).await;
    earlier("2 minutes").await;
    let sent = told().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, o.admin.email);
    assert!(sent[0].text.contains("India") && !sent[0].text.contains(INDIA));
    assert!(told().await.is_empty());
    // Another one on the same day waits.
    from(BRAZIL).await;
    assert!(told().await.is_empty());
    let later = "1 day 2 minutes";
    earlier(later).await;
    o.w.sql_with(format!(
        "UPDATE identity.users SET countries_told_at = countries_told_at - interval '{later}'"
    ))
    .await;
    let sent = told().await;
    assert_eq!(sent.len(), 1);
    assert!(sent[0].text.contains("Brazil") && !sent[0].text.contains("India"));

    for path in ["/me/sessions", "/me/login-history"] {
        let reply = call(&o.w, &token, "GET", path, Value::Null)
            .await
            .expect(200);
        assert_eq!(
            reply.body["country_source"]["url"], "https://db-ip.com",
            "{path}"
        );
        let rows = reply.data().as_array().unwrap();
        assert!(rows.iter().any(|row| row["country"] == "IN"), "{path}");
    }
    // The switch of the company holds for its people as well.
    o.w.set_confirmed(&token, "now()").await;
    o.send(&token, "PUT", "countries", json!({"warnings": false}))
        .await
        .expect(200);
    o.w.sql("UPDATE identity.users SET countries_told_at = countries_told_at - interval '1 day'")
        .await;
    from("2001:db8:2::1").await;
    earlier("2 minutes").await;
    assert!(told().await.is_empty());
}
