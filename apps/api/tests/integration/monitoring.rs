//! History of alarms as the Alertmanager reports them, and the figures of Prometheus.

use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use resellermail_monitoring::{Monitoring, Prometheus, clean_up};
use resellermail_monitoring_worker::hooks::alerts::{Inbox, router};
use resellermail_rbac::Db;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;

use crate::world::{Home, World};

const SECRET: &str = "secret of the alertmanager";
const PATH: &str = "/api/v1/service-alerts";
const FIGURES: &str = "/api/v1/monitoring/figures?range=24h";

/// As the Alertmanager writes it.
fn alarm(name: &str, severity: &str, start: &str, end: Option<&str>) -> Value {
    json!({
        "status": if end.is_some() { "resolved" } else { "firing" },
        "labels": {"alertname": name, "severity": severity, "node": "node01",
                   "hidden_by": "database", "causes": "mail_server"},
        "annotations": {"summary": format!("{name} is wrong."), "action": "Look."},
        "startsAt": start, "endsAt": end.unwrap_or("0001-01-01T00:00:00Z"),
        "generatorURL": "http://prometheus:9090/graph?g0.expr=x",
        "fingerprint": format!("f-{name}"),
    })
}

fn message(alerts: &[Value]) -> String {
    json!({"version": "4", "groupKey": "{}:{}", "truncatedAlerts": 0, "status": "firing",
        "receiver": "history", "groupLabels": {}, "commonLabels": {}, "commonAnnotations": {},
        "externalURL": "http://alertmanager:9093", "alerts": alerts})
    .to_string()
}

async fn send(inbox: &Inbox, body: String) -> StatusCode {
    let request = Request::post("/hooks/alerts")
        .header("authorization", format!("Bearer {SECRET}"))
        .body(Body::from(body))
        .unwrap();
    let router = router(inbox.clone(), SECRET.into());
    router.oneshot(request).await.unwrap().status()
}

fn inbox(w: &World) -> Inbox {
    Inbox::new(Db::new(w.app.clone()))
}

async fn support(w: &World) -> String {
    let user = w.user(Home::Platform, "SUPPORT_AGENT").await;
    w.sign_in(&user).await
}

async fn listed(w: &World, token: &str, query: &str) -> Vec<Value> {
    let reply = w.get(&format!("{PATH}{query}")).token(token).send().await;
    reply.expect(200).data().as_array().unwrap().clone()
}

fn names(alerts: &[Value]) -> Vec<&str> {
    alerts.iter().map(|a| a["name"].as_str().unwrap()).collect()
}

const START: &str = "2026-12-24T10:00:00.123456789Z";
const END: &str = "2026-12-24T10:20:00Z";

#[tokio::test]
#[ignore = "needs services"]
async fn an_alarm_has_one_row_however_often_it_is_reported() {
    let w = World::new().await;
    let token = support(&w).await;
    let inbox = inbox(&w);
    let on = message(&[alarm("RedisDown", "urgent", START, None)]);
    let over = message(&[alarm("RedisDown", "urgent", START, Some(END))]);
    for _ in 0..3 {
        assert_eq!(send(&inbox, on.clone()).await, StatusCode::NO_CONTENT);
    }
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["name"], "RedisDown");
    assert_eq!(shown[0]["severity"], "urgent");
    assert_eq!(shown[0]["summary"], "RedisDown is wrong.");
    assert_eq!(shown[0]["action"], "Look.");
    // Only what it is about.
    assert_eq!(shown[0]["labels"], json!({"node": "node01"}));
    assert_eq!(shown[0]["started_at"], "2026-12-24T10:00:00.123456Z");
    assert_eq!(shown[0]["resolved_at"], Value::Null);

    // A late report that it is on does not open it again.
    for body in [&over, &over, &on] {
        assert_eq!(send(&inbox, body.clone()).await, StatusCode::NO_CONTENT);
    }
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["resolved_at"], END);
    assert_eq!(shown[0]["end_unknown"], false);

    // The next time is another one, and what is old does not end it.
    let next = alarm("RedisDown", "urgent", "2026-12-24T11:00:00Z", None);
    send(&inbox, message(&[next])).await;
    send(&inbox, over).await;
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0]["started_at"], "2026-12-24T11:00:00Z");
    assert_eq!(shown[0]["resolved_at"], Value::Null);
    // After a restart of the monitoring the same alarm has a later start.
    let again = alarm("RedisDown", "urgent", "2026-12-24T12:00:00Z", None);
    send(&inbox, message(&[again])).await;
    assert_eq!(listed(&w, &token, "").await, shown);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_alarm_that_nobody_ends_does_not_stay_open() {
    let w = World::new().await;
    let token = support(&w).await;
    let inbox = inbox(&w);
    let on = message(&[alarm("ApiDown", "urgent", START, None)]);
    send(&inbox, on.clone()).await;
    let db = Db::new(w.app.clone());
    clean_up(&db).await.unwrap();
    assert_eq!(listed(&w, &token, "?state=open").await.len(), 1);
    w.sql("UPDATE monitoring.service_alerts SET seen_at = now() - interval '4 hours'")
        .await;
    clean_up(&db).await.unwrap();
    let shown = listed(&w, &token, "?state=over").await;
    assert_eq!(shown[0]["end_unknown"], true);
    // It was on all the time, only nobody heard of it.
    send(&inbox, on).await;
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["resolved_at"], Value::Null);
    assert_eq!(shown[0]["end_unknown"], false);
    let over = alarm("ApiDown", "urgent", START, Some(END));
    send(&inbox, message(&[over])).await;

    w.sql("UPDATE monitoring.service_alerts SET seen_at = now() - interval '364 days'")
        .await;
    clean_up(&db).await.unwrap();
    assert_eq!(listed(&w, &token, "").await.len(), 1);
    w.sql("UPDATE monitoring.service_alerts SET seen_at = now() - interval '366 days'")
        .await;
    clean_up(&db).await.unwrap();
    assert_eq!(listed(&w, &token, "").await.len(), 0);
}

/// The outage of the database is itself an alarm, and it is over before anything can be
/// stored again.
#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_lost_while_the_database_is_away() {
    let w = World::new().await;
    let token = support(&w).await;
    let inbox = inbox(&w);
    w.sql("ALTER TABLE monitoring.service_alerts RENAME TO away")
        .await;
    let on = message(&[alarm("DatabaseDown", "urgent", START, None)]);
    let over = message(&[alarm("DatabaseDown", "urgent", START, Some(END))]);
    for body in [&on, &on, &over] {
        // The Alertmanager tries again as well.
        assert_eq!(
            send(&inbox, body.clone()).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    assert!(inbox.store().await.is_err());
    w.sql("ALTER TABLE monitoring.away RENAME TO service_alerts")
        .await;
    inbox.store().await.unwrap();
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["resolved_at"], END);
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_the_alertmanager_is_believed() {
    let w = World::new().await;
    let inbox = inbox(&w);
    let on = message(&[alarm("ApiDown", "urgent", START, None)]);
    for header in [None, Some("Bearer wrong"), Some("Bearer ")] {
        let mut request = Request::post("/hooks/alerts");
        if let Some(header) = header {
            request = request.header("authorization", header);
        }
        let request = request.body(Body::from(on.clone())).unwrap();
        let router = router(inbox.clone(), SECRET.into());
        let status = router.oneshot(request).await.unwrap().status();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // Trying again would not help, so the Alertmanager must not.
    for body in ["", "{}", "[1]", "{\"alerts\": [{\"status\": 1}]}"] {
        assert_eq!(send(&inbox, body.into()).await, StatusCode::BAD_REQUEST);
    }
    let huge = message(&[alarm(&"x".repeat(2_000_000), "urgent", START, None)]);
    assert_eq!(send(&inbox, huge).await, StatusCode::PAYLOAD_TOO_LARGE);
    let token = support(&w).await;
    assert_eq!(listed(&w, &token, "").await.len(), 0);
    // One that cannot be stored as it is does not keep the others out.
    let long = alarm(&"ä".repeat(5000), "urgent", START, None);
    let odd = alarm("With\u{0}zero", "important", START, None);
    let none = alarm("Watchdog", "none", START, None);
    let body = message(&[long, odd, none]);
    assert_eq!(send(&inbox, body).await, StatusCode::NO_CONTENT);
    let shown = listed(&w, &token, "").await;
    assert_eq!(shown.len(), 2);
    assert_eq!(names(&shown), ["Withzero", &"ä".repeat(100)]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn open_alarms_come_first_on_every_page() {
    let w = World::new().await;
    let token = support(&w).await;
    let inbox = inbox(&w);
    let start = |minute: u8| format!("2026-12-24T10:{minute:02}:00Z");
    for minute in 0..12 {
        let severity = if minute % 2 == 0 {
            "urgent"
        } else {
            "important"
        };
        let end = (minute % 3 != 0).then_some(END);
        let one = alarm(&format!("A{minute}"), severity, &start(minute), end);
        send(&inbox, message(&[one])).await;
    }
    let expected = [
        "A9", "A6", "A3", "A0", "A11", "A10", "A8", "A7", "A5", "A4", "A2", "A1",
    ];
    assert_eq!(names(&listed(&w, &token, "").await), expected);
    for size in [1, 3, 4, 5] {
        let (mut found, mut cursor) = (Vec::new(), String::new());
        loop {
            let path = format!("{PATH}?limit={size}{cursor}");
            let reply = w.get(&path).token(&token).send().await.expect(200);
            found.extend(
                names(reply.data().as_array().unwrap())
                    .into_iter()
                    .map(str::to_owned),
            );
            match reply.body["page"]["next_cursor"].as_str() {
                Some(next) => cursor = format!("&cursor={next}"),
                None => break,
            }
        }
        assert_eq!(found, expected, "{size}");
    }
    let open = listed(&w, &token, "?state=open&severity=important").await;
    assert_eq!(names(&open), ["A9", "A3"]);
    let over = listed(&w, &token, "?state=over&severity=urgent").await;
    assert_eq!(names(&over), ["A10", "A8", "A4", "A2"]);
    assert_eq!(names(&listed(&w, &token, "?name=A7").await), ["A7"]);
    for wrong in ["state=x", "severity=none", "limit=0", "cursor=x"] {
        let reply = w.get(&format!("{PATH}?{wrong}")).token(&token).send().await;
        reply.expect(422);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_platform_staff_see_alarms_and_figures() {
    let w = World::new().await;
    let tree = w.tree().await;
    for user in tree.users() {
        let token = w.sign_in(user).await;
        for path in [PATH, FIGURES] {
            let reply = w.get(path).token(&token).send().await;
            reply.expect_error(403, "FORBIDDEN");
        }
    }
    for role in ["SUPER_ADMIN", "SUPPORT_AGENT"] {
        let user = w.user(Home::Platform, role).await;
        let token = w.sign_in(&user).await;
        for path in [PATH, FIGURES] {
            w.get(path).token(&token).send().await.expect(200);
        }
    }
    // The database agrees, whatever the queries say.
    for scope in ["", &format!("reseller:{}", tree.master)] {
        for table in ["service_alerts", "findings"] {
            w.sql("INSERT INTO monitoring.findings VALUES ('wallets_differ', 0) ON CONFLICT DO NOTHING")
                .await;
            let mut tx = w.app.begin().await.unwrap();
            sqlx::query("SELECT set_config('app.scope', $1, true)")
                .bind(scope)
                .execute(&mut *tx)
                .await
                .unwrap();
            let sql = format!("SELECT count(*) FROM monitoring.{table}");
            let seen: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(seen, 0, "{scope} {table}");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn figures_come_from_prometheus_or_are_not_available() {
    let mut w = World::new().await;
    let token = support(&w).await;
    let reply = w.get(FIGURES).token(&token).send().await.expect(200);
    assert_eq!(reply.data()["available"], false);
    assert_eq!(reply.data()["figures"], json!([]));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = json!({"status": "success", "data": {"resultType": "matrix",
        "result": [{"metric": {"node": "node01"}, "values": [[1, "2"]]}]}});
    let fake = Router::new().route(
        "/api/v1/query_range",
        get(async move || Json(answer.clone())),
    );
    tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
    let db = Db::new(w.app.clone());
    w.set_monitoring(Monitoring::new(
        db.clone(),
        Some(Prometheus::new(&url).unwrap()),
    ));
    for (range, values) in [("24h", 96), ("7d", 84), ("30d", 90)] {
        let path = format!("/api/v1/monitoring/figures?range={range}");
        let reply = w.get(&path).token(&token).send().await.expect(200);
        let data = reply.data();
        assert_eq!(
            (&data["available"], &data["range"]),
            (&json!(true), &json!(range))
        );
        let first = &data["figures"][0];
        assert_eq!(
            (&first["name"], &first["unit"]),
            (&json!("mail_queue"), &json!("messages"))
        );
        assert_eq!(first["lines"][0]["name"], "node01");
        assert_eq!(
            first["lines"][0]["values"].as_array().unwrap().len(),
            values
        );
    }
    for wrong in ["?range=1h", "?range="] {
        let path = format!("/api/v1/monitoring/figures{wrong}");
        w.get(&path).token(&token).send().await.expect(422);
    }
    let gone = Prometheus::new("http://127.0.0.1:1").unwrap();
    w.set_monitoring(Monitoring::new(db, Some(gone)));
    let reply = w.get(FIGURES).token(&token).send().await.expect(200);
    assert_eq!(reply.data()["available"], false);
}
