//! The storage of a whole company: every way to a new, larger or older mailbox.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    charging::futures_join,
    mailboxes::call,
    matrix::active_domain,
    selling_totals::Sale,
    world::{PASSWORD, Reply},
};

const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;

/// A company with its share and a domain.
struct Company {
    s: Sale,
    domain: String,
}

impl Company {
    async fn new(mailboxes: i64, gib: i64) -> Self {
        let s = Sale::new().await;
        let node = s.w.check_node().await;
        let id = active_domain(&s.w, s.t.customer, node).await;
        let domain = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
            .bind(id)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
        // So that the size of one mailbox is not what stops it.
        s.w.sql("UPDATE billing.plans SET storage_bytes = 50 * 1073741824::bigint")
            .await;
        s.total(&s.boss, s.t.reseller, 1000, 1000).await.expect(200);
        let company = Self { s, domain };
        company.share(mailboxes, gib).await.expect(200);
        company
    }

    async fn share(&self, mailboxes: i64, gib: i64) -> Reply {
        let s = &self.s;
        s.share(&s.reseller, s.t.customer, mailboxes, gib).await
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.s.w, &self.s.customer, method, path, body).await
    }

    async fn create(&self, name: &str, megabytes: Option<i64>) -> Reply {
        let mut body = json!({"address": format!("{name}@{}", self.domain), "password": PASSWORD});
        if let Some(size) = megabytes {
            body["quota_bytes"] = json!(size * MIB);
        }
        self.send("POST", "/mailboxes", body).await
    }

    /// Without the work of a password.
    async fn shared(&self, name: &str, bytes: i64) -> Reply {
        let body = json!({"address": format!("{name}@{}", self.domain), "kind": "shared",
                          "members": [], "quota_bytes": bytes});
        call(&self.s.w, &self.s.boss, "POST", "/mailboxes", body).await
    }

    async fn booked(&self) -> i64 {
        self.s
            .w
            .count(
                "SELECT coalesce(sum(quota_bytes), 0)::bigint FROM mail.mailboxes
                 WHERE customer_id = $1 AND status <> 'deleted'",
                self.s.t.customer,
            )
            .await
    }
}

fn id(reply: &Reply) -> Uuid {
    reply.data()["id"].as_str().unwrap().parse().unwrap()
}

#[track_caller]
fn full(reply: Reply) -> String {
    let reply = reply.expect_error(409, "LIMIT_REACHED");
    let fields = &reply.body["error"]["fields"];
    assert_eq!(fields.as_object().unwrap().len(), 1, "{fields}");
    fields["storage"].as_str().unwrap().to_owned()
}

#[tokio::test]
#[ignore = "needs services"]
async fn no_way_to_a_mailbox_goes_beyond_the_storage_of_the_company() {
    let c = Company::new(50, 3).await;
    let anna = id(&c.create("anna", Some(1024)).await.expect(202));
    let text = full(c.create("ben", Some(2049)).await);
    assert_eq!(
        text,
        "Asked for: 2 GB, left: 2 GB. All mailboxes together may have 3 GB."
    );
    let ben = id(&c.create("ben", Some(1536)).await.expect(202));
    // Nobody asks for a size: as much as is left.
    let carl = c.create("carl", None).await.expect(202);
    assert_eq!(carl.data()["quota_bytes"], 512 * MIB);
    full(c.create("dora", None).await);

    // Larger, alone and with many.
    let path = format!("/mailboxes/{anna}");
    full(
        c.send("PATCH", &path, json!({"quota_bytes": 1025 * MIB}))
            .await,
    );
    c.send("PATCH", &path, json!({"quota_bytes": 924 * MIB}))
        .await
        .expect(200);
    full(
        c.send("PATCH", &path, json!({"quota_bytes": 1025 * MIB}))
            .await,
    );

    // A file: the wishes first, the rest is divided. All or nothing.
    let file = async |lines: &str| {
        let csv = format!(
            "address;quota_mb\n{}",
            lines.replace('@', &format!("@{}", c.domain))
        );
        c.send("POST", "/mailboxes/import", json!({"csv": csv}))
            .await
    };
    full(file("e@;91\nf@;\n").await);
    full(file("e@;60\nf@;41\n").await);
    assert_eq!(c.booked().await, 2972 * MIB);
    file("e@;60\nf@;\ng@;\n").await.expect(202);
    assert_eq!(c.booked().await, 3072 * MIB);

    // A deleted one counts until it is destroyed, so it can always come back.
    c.send("DELETE", &format!("/mailboxes/{ben}"), Value::Null)
        .await
        .expect(202);
    full(c.create("dora", Some(10)).await);
    c.send("POST", &format!("/mailboxes/{ben}/restore"), Value::Null)
        .await
        .expect(200);
    c.share(50, 2).await.expect_error(409, "DOES_NOT_FIT");
    assert_eq!(c.booked().await, 3 * GIB);
    c.s.nobody_has_too_much().await;
}

/// The person keeps the old mailbox until it is destroyed, so the shared one needs room as well.
#[tokio::test]
#[ignore = "needs services"]
async fn a_hand_over_takes_what_is_left() {
    let c = Company::new(50, 2).await;
    let anna = id(&c.create("anna", Some(1024)).await.expect(202));
    let ben = id(&c.create("ben", Some(700)).await.expect(202));
    let carl = id(&c.create("carl", Some(324)).await.expect(202));
    c.s.w
        .sql("UPDATE mail.mailboxes SET status = 'active', engine_id = local_part")
        .await;
    let path = format!("/mailboxes/{anna}/handover");
    let body = json!({"members": [ben], "old_mail": false});
    full(c.send("POST", &path, body.clone()).await);
    let smaller = json!({"quota_bytes": 24 * MIB});
    c.send("PATCH", &format!("/mailboxes/{carl}"), smaller)
        .await
        .expect(200);
    c.send("POST", &path, body).await.expect(202);
    assert_eq!(c.booked().await, 2 * GIB);
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_hundred_at_once_for_the_last_of_it() {
    let c = Company::new(10, 100).await;
    c.s.w
        .sql("UPDATE billing.plans SET shared_mailboxes = 0")
        .await;
    // Ten mailboxes, and room for more.
    let all = futures_join((0..200).map(|n| {
        let c = &c;
        async move { c.shared(&format!("m{n}"), GIB).await }
    }))
    .await;
    let made = all.iter().filter(|r| r.status == 202).count();
    assert_eq!(made, 10);
    for reply in all.into_iter().filter(|r| r.status != 202) {
        let reply = reply.expect_error(409, "LIMIT_REACHED");
        assert!(reply.body["error"]["fields"]["mailboxes"].is_string());
    }
    // Ninety GB more, and mailboxes enough.
    c.share(900, 15).await.expect(200);
    c.s.w.reset_limits(c.s.boss_id).await;
    let all = futures_join((200..400).map(|n| {
        let c = &c;
        async move { c.shared(&format!("m{n}"), GIB).await }
    }))
    .await;
    assert_eq!(all.iter().filter(|r| r.status == 202).count(), 5);
    for reply in all.into_iter().filter(|r| r.status != 202) {
        full(reply);
    }
    assert_eq!(c.booked().await, 15 * GIB);
    c.s.nobody_has_too_much().await;
}

/// Less for the company while its people create and enlarge mailboxes.
#[tokio::test]
#[ignore = "needs services"]
async fn a_share_becomes_smaller_while_mailboxes_are_made() {
    let c = Company::new(100, 20).await;
    let first = id(&c.shared("first", 10 * MIB).await.expect(202));
    let work = futures_join((0..60_i64).map(|n| {
        let c = &c;
        async move {
            if n % 3 == 0 {
                let size = json!({"quota_bytes": (n + 1) * 100 * MIB});
                let path = format!("/mailboxes/{first}");
                call(&c.s.w, &c.s.boss, "PATCH", &path, size).await
            } else {
                c.shared(&format!("m{n}"), GIB).await
            }
        }
    }));
    let less = async {
        let mut replies = Vec::new();
        for gib in (4..20).rev() {
            replies.push(c.share(100, gib).await);
        }
        replies
    };
    let (work, less) = tokio::join!(work, less);
    for reply in work.iter().chain(&less) {
        assert!(
            matches!(reply.status.as_u16(), 200 | 202 | 409),
            "{}",
            reply.body
        );
    }
    assert!(less.iter().any(|r| r.status == 200));
    c.s.nobody_has_too_much().await;
}
