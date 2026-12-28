//! Customers whose data had to be erased, or who were closed, come back with a restore. A
//! list outside of the platform's database knows them. Uses what `recovery.rs` has.

use resellermail_tenants::erase_customers;

use super::*;

/// What `infrastructure/backup/scripts/gone.sh` has written so far.
pub(super) async fn list(w: &World) -> Gone {
    let lines: Vec<String> = sqlx::query_scalar("SELECT infrastructure.gone_customers()")
        .fetch_all(&w.root)
        .await
        .unwrap();
    let text = format!("{}\nend {}\n", lines.join("\n"), lines.len() - 1);
    text.parse().unwrap()
}

impl Lab {
    /// The customer with a mailbox, a forwarding address and a domain that is not proven.
    pub(super) async fn with_mail() -> Self {
        let lab = Self::new().await;
        lab.w
            .sql("UPDATE customer.customers SET name = 'Quillon Traders'")
            .await;
        lab.create("anna").await;
        lab.forward("sales", "zorbax@example.org").await;
        let token = admin_of(&lab.w, lab.customer).await;
        add(&lab.w, &token, "claimed.example.net").await.expect(201);
        lab.w.provision().await;
        while resellermail_mailboxes::provide_contacts(lab.w.auth.db())
            .await
            .unwrap()
        {}
        lab.w.provision().await;
        lab
    }

    /// What the customer has is destroyed, and the customer closed, in the portal.
    pub(super) async fn close(&self) {
        let ids = async |table: &str| -> Vec<Uuid> {
            let sql = format!(
                "SELECT id FROM mail.{table} WHERE status <> 'deleted' AND customer_id = $1 {}",
                if table == "mail_forwarders" {
                    "AND NOT automatic"
                } else {
                    ""
                }
            );
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(self.customer)
                .fetch_all(&self.w.root)
                .await
                .unwrap()
        };
        for id in ids("mailboxes").await {
            self.destroy(&id.to_string()).await;
        }
        for id in ids("mail_forwarders").await {
            let sql = format!("SELECT kind FROM mail.mail_forwarders WHERE id = '{id}'");
            let kind: String = self.one(&sql).await;
            let path = if kind == "list" {
                "lists"
            } else {
                "forwarders"
            };
            self.send("DELETE", &format!("/{path}/{id}"), Value::Null)
                .await;
        }
        // The contact addresses go when nobody is left to read them, and then the names rest.
        while resellermail_mailboxes::provide_contacts(self.w.auth.db())
            .await
            .unwrap()
        {}
        self.w.provision_and_rest().await;
        for id in ids("domains").await {
            self.send("DELETE", &format!("/domains/{id}"), Value::Null)
                .await;
        }
        self.w.provision_later().await;
        self.w.provision_later().await;
        let path = format!("/customers/{}/close", self.customer);
        self.send("POST", &path, Value::Null).await;
    }

    pub(super) async fn ask_to_erase(&self) {
        let path = format!("/customers/{}/erase", self.customer);
        let body = json!({"name": "Quillon Traders", "reason": "The customer asked for it"});
        self.send("POST", &path, body).await;
    }

    async fn erase(&self) {
        while erase_customers(self.w.auth.db()).await.unwrap() {}
    }

    /// Everything that names the customer or its mail. The report of a restore is kept for a
    /// year, and what is outside is not the platform.
    async fn names_left(&self) -> Vec<String> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables
             WHERE schemaname NOT IN ('pg_catalog', 'information_schema', 'past')
               AND tablename <> 'recovery_steps'",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        let mut left = Vec::new();
        for table in tables {
            let sql = format!(
                "SELECT '{table} ' || t::text FROM {table} t WHERE t::text ~* $1 AND t::text !~ $2"
            );
            let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind("quillon|zorbax|example.com|claimed.example|customer_admin@")
                .bind("mail1.example.com")
                .fetch_all(&self.w.root)
                .await
                .unwrap();
            left.extend(rows);
        }
        left
    }

    async fn customer(&self) -> String {
        self.one(&format!(
            "SELECT concat_ws(' ', status, status_rank, CASE WHEN erase_requested_at IS NOT NULL
                 THEN 'asked' END, CASE WHEN erased_at IS NOT NULL THEN 'erased' END)
             FROM customer.customers WHERE id = '{}'",
            self.customer
        ))
        .await
    }

    /// The seven days after a restore are over, and the workers do their work.
    pub(super) async fn a_week_later(&self) {
        self.w
            .sql("UPDATE mail.mailboxes SET purge_at = now() WHERE purge_at IS NOT NULL")
            .await;
        for _ in 0..3 {
            self.w.provision_later().await;
            self.w.provision_and_rest().await;
        }
    }

    /// Nothing of the customer is left, neither here nor on the mail server.
    pub(super) async fn is_erased(&self) {
        self.erase().await;
        let waits: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws(' ', kind, status, waits, last_error) FROM (
                 SELECT 'domain' AS kind, status, last_error, next_run_at - now() AS waits
                 FROM mail.domains
                 UNION ALL SELECT 'mailbox', status, last_error, next_run_at - now()
                 FROM mail.mailboxes
                 UNION ALL SELECT 'forwarder', status, last_error, next_run_at - now()
                 FROM mail.mail_forwarders) x WHERE status <> 'deleted'",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        assert_eq!(
            self.customer().await,
            "closed 100 asked erased",
            "{waits:?}"
        );
        let left = self.names_left().await;
        assert!(left.is_empty(), "{left:#?}");
        let there = self.on_server();
        assert!(!there.contains("example.com"), "{there}");
    }
}

impl Went {
    pub(super) fn with(mut self, gone: Gone) -> Self {
        self.gone = Some(gone);
        self
    }
}

impl Told {
    #[track_caller]
    fn nothing_about(&self, words: &str) {
        let found = self.0.iter().find(|note| note.text.contains(words));
        assert!(found.is_none(), "{found:#?}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_who_was_erased_is_erased_again() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    assert!(lab.names_left().await.len() > 5);
    let then = PlatformThen::of(w).await;
    let since = now(w).await;
    lab.close().await;
    lab.ask_to_erase().await;
    let gone = list(w).await;
    let at = gone.erased[&lab.customer];
    lab.is_erased().await;

    // Twice: once it is erased again, the platform goes back to the same moment once more.
    for _ in 0..2 {
        then.comes_back(w).await;
        platform_was_restored(w).await;
        assert_eq!(lab.customer().await, "active");
        let went = Went::back(w, since).with(gone.clone());
        let before = lab.on_platform().await;
        let (outcome, looked) = went.run(w, false).await;
        assert_eq!(outcome, Outcome::Looked);
        assert_eq!(lab.on_platform().await, before);
        let told = went.finish(w).await;
        let id = lab.customer.to_string();
        for told in [&looked, &told] {
            assert_eq!(told.about(&id, "had to be erased"), NoteKind::Changed);
            told.about("anna@example.com", "is gone from node01");
            // It does not send anybody to look for what had to go.
            told.nothing_about("Only the platform deletes there");
            told.nothing_about("its mail is lost");
        }
        assert_eq!(lab.customer().await, "closed 100 asked");
        assert_eq!(list(w).await.erased[&lab.customer], at);
        // Nothing needs a week here: the mail server has none of it.
        w.provision().await;
        let waits: f64 = lab
            .one(
                "SELECT coalesce(max(extract(epoch FROM next_run_at - now())), 0)::float8
                 FROM mail.domains WHERE status <> 'deleted'",
            )
            .await;
        assert!(waits < 60.0, "{waits}");
        w.provision_and_rest().await;
        w.provision_later().await;
        lab.is_erased().await;
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_of_an_erased_customer_that_came_back_goes_too() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    let then = PlatformThen::of(w).await;
    let since = now(w).await;
    // Only the mail server knows these two.
    lab.create("fred").await;
    let token = admin_of(w, lab.customer).await;
    let claimed = lab
        .one::<String>("SELECT id::text FROM mail.domains WHERE status = 'pending'")
        .await;
    w.internet
        .publish(&read(w, &token, &claimed).await["records"][0]);
    w.provision_later().await;
    w.provision().await;
    let server_then = ServerThen::of(&w.engine);
    let server_time = now(w).await;
    lab.close().await;
    lab.ask_to_erase().await;
    let gone = list(w).await;
    lab.is_erased().await;

    then.comes_back(w).await;
    platform_was_restored(w).await;
    server_then.comes_back(&w.engine);
    node_reports(w, NODE, Some(server_time)).await;
    assert_eq!(lab.access("anna"), Some(AccountAccess::Full));
    let went = Went::back(w, since).with(gone);
    let (_, looked) = went.run(w, false).await;
    looked.about("anna@example.com", "it is to be deleted");
    let told = went.finish(w).await;
    told.about("example.com", "to be deleted from node01");
    told.about("anna@example.com", "it is to be deleted");
    // Nobody gets in, and nothing is destroyed yet.
    assert_eq!(lab.access("anna"), Some(AccountAccess::Refused));
    lab.work().await;
    assert_eq!(lab.access("fred"), Some(AccountAccess::Refused));
    for name in ["anna", "fred"] {
        assert_eq!(lab.row(name).await, "active 7");
    }
    assert!(!lab.w.engine.domains.lock().unwrap()["example.com"].enabled);
    lab.erase().await;
    assert_eq!(lab.customer().await, "closed 100 asked", "it has mail");

    lab.a_week_later().await;
    lab.is_erased().await;
}

/// The platform knows that the customer is erased, but it no longer has the names, with
/// which its workers delete the mail once more.
#[tokio::test]
#[ignore = "needs services"]
async fn only_the_mail_server_went_back_and_has_erased_mail() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    for asked_only in [false, true] {
        let server_then = ServerThen::of(&w.engine);
        let since = now(w).await;
        let then = PlatformThen::of(w).await;
        lab.close().await;
        lab.ask_to_erase().await;
        if asked_only {
            erase_customers(w.auth.db()).await.unwrap();
        } else {
            lab.is_erased().await;
        }
        let server_again = server_then.clone();
        server_then.comes_back(&w.engine);
        node_reports(w, NODE, Some(since)).await;
        let told = Went::back(w, since).finish(w).await;
        told.about("anna@example.com", "destroyed again in 7 days");
        told.about("example.com on node01", "deleted again in 7 days");
        assert!(!told.0.iter().any(|note| note.kind == NoteKind::Decide));
        lab.work().await;
        assert_eq!(lab.access("anna"), Some(AccountAccess::Refused));
        lab.erase().await;
        assert_eq!(lab.customer().await, "closed 100 asked");
        lab.a_week_later().await;
        lab.is_erased().await;
        // As before, for the second round.
        then.comes_back(w).await;
        server_again.comes_back(&w.engine);
    }
}

/// The name of the domain belongs to somebody else by now. So a person has to look.
#[tokio::test]
#[ignore = "needs services"]
async fn the_name_of_an_erased_customer_has_a_new_owner() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    let server_then = ServerThen::of(&w.engine);
    let since = now(w).await;
    lab.close().await;
    lab.ask_to_erase().await;
    lab.is_erased().await;
    let next = w.customer(None).await;
    let token = admin_of(w, next).await;
    active(w, &token, "example.com").await;
    server_then.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    let kind = told.about("example.com on node01", "is in use again");
    assert_eq!(kind, NoteKind::Decide);
    assert_eq!(lab.customer().await, "closed 100 asked erased");
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_the_platform_knows_itself_needs_no_list() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    lab.close().await;
    lab.ask_to_erase().await;
    let gone = list(w).await;
    // Asked for, but not done; then done.
    for _ in 0..2 {
        let then = PlatformThen::of(w).await;
        let since = now(w).await;
        lab.is_erased().await;
        then.comes_back(w).await;
        platform_was_restored(w).await;
        let told = Went::back(w, since).with(gone.clone()).finish(w).await;
        told.nothing_about(&lab.customer.to_string());
        lab.is_erased().await;
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_who_was_only_closed_is_told() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    let (still, before) = (w.customer(None).await, w.customer(None).await);
    let close = async |id: Uuid| {
        let path = format!("/customers/{id}/close");
        lab.send("POST", &path, Value::Null).await;
    };
    close(still).await;
    // Closed before the moment, and opened again before it.
    close(before).await;
    let old = list(w).await;
    lab.send("POST", &format!("/customers/{before}/restore"), Value::Null)
        .await;
    let then = PlatformThen::of(w).await;
    let since = now(w).await;
    close(lab.customer).await;
    let mut gone = list(w).await;
    gone.closed.insert(before, old.closed[&before]);
    then.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).with(gone).finish(w).await;
    let id = lab.customer.to_string();
    assert_eq!(told.about(&id, "Quillon Traders"), NoteKind::Check);
    for other in [still, before] {
        told.nothing_about(&other.to_string());
    }
    assert_eq!(lab.customer().await, "active", "nobody is closed by itself");
    lab.work().await;
    assert_eq!(lab.access("anna"), Some(AccountAccess::Full));
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_does_not_fit_the_list_is_for_a_person() {
    let lab = Lab::with_mail().await;
    let w = &lab.w;
    let since = now(w).await;
    platform_was_restored(w).await;
    let unknown = Uuid::now_v7();
    let hour = time::Duration::hours(1);
    let gone = Gone {
        until: since + hour,
        erased: [(unknown, since), (lab.customer, since - hour)].into(),
        closed: BTreeMap::new(),
    };
    let told = Went::back(w, since).with(gone).finish(w).await;
    let kind = told.about(&unknown.to_string(), "unknown to the platform");
    assert_eq!(kind, NoteKind::Check);
    let kind = told.about(&lab.customer.to_string(), "created later");
    assert_eq!(kind, NoteKind::Check);
    assert_eq!(lab.customer().await, "active");
    let asks = told.about("ends there", "were erased or closed after");
    assert_eq!(asks, NoteKind::Check);
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_a_list_the_report_asks() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let since = now(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    let kind = told.about("Which customers were erased after", "no list");
    assert_eq!(kind, NoteKind::Check);
    // The platform knows everything of its own when only a mail server went back.
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    told.nothing_about("Which customers were erased");
}
