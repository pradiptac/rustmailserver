//! A server that went back no longer knows that a domain has moved away: it would refuse
//! the mail that still reaches it, or keep it in its old copy.

use super::*;
use crate::two_servers::{FakeMovers, Servers};

const DOMAIN: &str = "example.com";
const ANNA: &str = "anna@example.com";

/// example.com has moved, or is about to, from node01 to node02.
struct Moved {
    lab: Lab,
    went: Went,
    servers: Arc<Servers>,
    /// node01 before the move, and when that was.
    then: Option<ServerThen>,
    before: OffsetDateTime,
}

impl Moved {
    async fn new(status: &str) -> Self {
        let (lab, target, went) = on_two().await;
        let w = &lab.w;
        let then = ServerThen::of(&w.engine);
        let before = now(w).await;
        moving(&lab, status).await;
        w.sql("UPDATE infrastructure.mail_moves SET clean_at = now() + interval '7 days' WHERE clean_at IS NOT NULL").await;
        let servers = Servers::of(Arc::clone(&w.engine), target);
        let switch = |node: &str, enabled: bool| {
            let mut domains = servers.engine(node).domains.lock().unwrap();
            domains.get_mut(DOMAIN).unwrap().enabled = enabled;
        };
        match status {
            "opened" => {
                w.sql("UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02')").await;
                switch(NODE, false);
                servers.set_passed_on(NODE, DOMAIN, Some(TARGET));
            }
            "redirecting" => {
                w.sql("UPDATE mail.domains SET moving_since = now()").await;
                switch(NODE, false);
                servers.set_passed_on(NODE, DOMAIN, Some(TARGET));
            }
            _ => {
                if status == "closing" {
                    w.sql("UPDATE mail.domains SET moving_since = now()").await;
                }
                switch(TARGET, false);
            }
        }
        Self {
            lab,
            went,
            servers,
            then: Some(then),
            before,
        }
    }

    /// node01 has its copy again, takes mail, and passes nothing on.
    async fn source_goes_back(&mut self) {
        self.then
            .take()
            .unwrap()
            .comes_back(self.servers.engine(NODE));
        self.servers.set_passed_on(NODE, DOMAIN, None);
        node_reports(&self.lab.w, NODE, Some(self.before)).await;
    }

    fn all(&self) -> AfterRestore {
        let movers = Arc::new(FakeMovers(Arc::clone(&self.servers)));
        self.went.all(&self.lab.w).with_movers(movers)
    }

    /// As the script does it: the first run waits for other processes.
    async fn set_right(&mut self) -> Told {
        let w = &self.lab.w;
        for node in [NODE, TARGET] {
            let passed = self.servers.passes_on(node, DOMAIN);
            let domains = passed.iter().map(|_| DOMAIN.to_owned()).collect();
            self.went.redirected.insert(node.into(), domains);
        }
        let (outcome, shown) = self.went.run(w, false).await;
        assert_eq!(outcome, Outcome::Looked);
        let (outcome, told) = self.went.run(w, true).await;
        assert_eq!(shown.0, told.0, "it does not do what it has shown");
        if outcome != Outcome::Finished {
            let _ = store_payments(w.auth.db(), &[]).await.unwrap();
            self.all().pass_on().await.unwrap();
            assert_eq!(self.went.run(w, true).await.0, Outcome::Finished);
        }
        told
    }

    /// Where a letter ends that still comes to `node`. `None`: it is refused.
    fn letter_to(&self, node: &str, text: &str) -> Option<&'static str> {
        if !self.servers.deliver(node, ANNA, text) {
            return None;
        }
        let has = |node: &str| {
            let found = self.servers.mailbox(node, ANNA);
            found.is_some_and(|found| found.letters.iter().any(|letter| letter.text == text))
        };
        match (has(NODE), has(TARGET)) {
            (true, false) => Some(NODE),
            (false, true) => Some(TARGET),
            other => panic!("the letter is on {other:?}"),
        }
    }

    async fn one<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        self.lab.one(sql).await
    }

    async fn frozen(&self) -> bool {
        self.one("SELECT moving_since IS NOT NULL FROM mail.domains")
            .await
    }

    /// The move worker has its turn. Returns whether something failed.
    async fn move_goes_on(&self) -> bool {
        let pace = resellermail_mail_moves::Pace {
            slice: Duration::from_secs(60),
            heartbeat: Duration::from_secs(45),
            mailboxes: 1,
        };
        assert!(
            self.lab
                .w
                .move_worker(&self.servers, pace)
                .run_once()
                .await
                .unwrap()
        );
        self.one::<i32>("SELECT failures::int FROM infrastructure.mail_moves")
            .await
            == 0
    }
}

/// The old server is restored to before the move while it still passes mail on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_restored_server_passes_on_again() {
    let mut m = Moved::new("opened").await;
    assert_eq!(m.letter_to(NODE, "moved"), Some(TARGET));
    m.source_goes_back().await;
    let w = &m.lab.w;
    // Nothing is finished while the mail would go wrong: the server stays closed.
    let (outcome, told) = m.went.run(w, true).await;
    let Outcome::Waits(missing) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        missing.iter().any(|text| text.contains(DOMAIN)),
        "{missing:?}"
    );
    assert_eq!(
        told.about(DOMAIN, "passes its mail on again"),
        NoteKind::Changed
    );
    assert!(!told.0.iter().any(|note| note.text.contains("delete it")));
    // The old copy is closed before the server is reachable.
    assert_eq!(w.engine.has(DOMAIN), Some(false));
    assert!(!m.frozen().await, "the platform knows where it belongs");
    assert!(m.went.all(w).pass_on().await.is_err(), "without its keys");

    let told = Told(m.all().pass_on().await.unwrap());
    told.about(DOMAIN, "node01");
    assert_eq!(m.went.run(w, true).await.0, Outcome::Finished);
    assert_eq!(m.letter_to(NODE, "later"), Some(TARGET));
    assert_eq!(m.letter_to(TARGET, "direct"), Some(TARGET));
    assert!(m.all().pass_on().await.unwrap().is_empty(), "nothing waits");

    // And its move goes on.
    m.all().settle(DOMAIN, Place::GoOn).await.unwrap();
    assert!(m.move_goes_on().await);
    assert_eq!(m.letter_to(NODE, "at the end"), Some(TARGET));
}

/// Whoever writes at any moment of the repair, and wherever it is cut off: the mail is
/// never refused, never in the old copy, and nothing goes round in circles.
#[tokio::test]
#[ignore = "needs services"]
async fn cut_off_while_it_passes_on_again() {
    for cut in 0..6 {
        let mut m = Moved::new("opened").await;
        m.source_goes_back().await;
        let _ = m.went.run(&m.lab.w, true).await;
        // From a move the other way that nobody remembers.
        m.servers.set_passed_on(TARGET, DOMAIN, Some(NODE));
        m.servers.stop_at(Some(m.servers.points() + cut));
        let all = m.all();
        let cut_off = tokio::select! {
            done = all.pass_on() => { done.unwrap(); false }
            () = m.servers.stopped.notified() => true,
        };
        assert!(cut_off || cut == 5, "{cut}");
        // The restored server is still closed, so mail comes to the other one only.
        if cut >= 2 {
            assert_eq!(m.letter_to(TARGET, "meanwhile"), Some(TARGET), "{cut}");
        }
        if cut_off {
            assert!(
                matches!(m.went.run(&m.lab.w, true).await.0, Outcome::Waits(_)),
                "{cut}"
            );
            m.all().pass_on().await.unwrap();
        }
        assert_eq!(m.went.run(&m.lab.w, true).await.0, Outcome::Finished);
        for node in [NODE, TARGET] {
            assert_eq!(m.letter_to(node, node), Some(TARGET), "{cut}");
        }
    }
}

/// A suspended domain gets no mail, also not by the repair.
#[tokio::test]
#[ignore = "needs services"]
async fn a_suspended_domain_stays_closed_behind_the_old_server() {
    let mut m = Moved::new("opened").await;
    m.lab
        .w
        .sql("UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 100")
        .await;
    m.source_goes_back().await;
    m.set_right().await;
    assert_eq!(m.servers.engine(TARGET).has(DOMAIN), Some(false));
    assert_eq!(m.letter_to(NODE, "to a suspended domain"), None);
}

/// Both went back. What the platform still knows decides.
#[tokio::test]
#[ignore = "needs services"]
async fn both_went_back_and_the_old_server_further() {
    // The platform knows of the move.
    let mut m = Moved::new("opened").await;
    m.source_goes_back().await;
    platform_was_restored(&m.lab.w).await;
    m.went.since = now(&m.lab.w).await;
    m.set_right().await;
    assert!(!m.frozen().await);
    assert_eq!(m.letter_to(NODE, "later"), Some(TARGET));

    // The platform has forgotten it: only a person can say which copy is the right one.
    let mut m = Moved::new("opened").await;
    let w = &m.lab.w;
    let home = "UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01')";
    w.sql(home).await;
    w.sql("DELETE FROM infrastructure.mail_moves").await;
    m.source_goes_back().await;
    platform_was_restored(&m.lab.w).await;
    m.went.since = m.before;
    let told = m.set_right().await;
    assert_eq!(told.about(DOMAIN, "settle"), NoteKind::Decide);
    assert_eq!(
        m.servers.passes_on(NODE, DOMAIN),
        None,
        "nobody has said it"
    );
    m.all().settle(DOMAIN, Place::On(TARGET)).await.unwrap();
    assert_eq!(m.letter_to(NODE, "decided"), Some(TARGET));
}

/// Only the platform went back. The servers are as they were, and nothing is passed on
/// that was not.
#[tokio::test]
#[ignore = "needs services"]
async fn only_the_platform_went_back_and_nothing_is_passed_on_anew() {
    for knows in [true, false] {
        let mut m = Moved::new("opened").await;
        let w = &m.lab.w;
        if !knows {
            w.sql("UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01');
                   DELETE FROM infrastructure.mail_moves").await;
        }
        platform_was_restored(w).await;
        m.went.since = m.before;
        m.set_right().await;
        assert_eq!(m.servers.count("pass_on"), 0);
        assert_eq!(m.letter_to(NODE, "later"), Some(TARGET));
        assert_eq!(m.frozen().await, !knows);
    }
    // Before the move, or while it copies, the old server takes the mail itself.
    for status in ["planned", "copying"] {
        let mut m = Moved::new("copying").await;
        if status == "planned" {
            m.lab
                .w
                .sql("UPDATE infrastructure.mail_moves SET status = 'planned'")
                .await;
        }
        m.source_goes_back().await;
        m.set_right().await;
        assert_eq!(m.servers.count("pass_on"), 0, "{status}");
        assert_eq!(m.letter_to(NODE, "later"), Some(NODE), "{status}");
    }
}

/// The new server went back to before the move, so what came after it is lost there. A
/// person decides, and until then nothing changes the way of the mail.
#[tokio::test]
#[ignore = "needs services"]
async fn the_new_server_went_back() {
    let mut m = Moved::new("opened").await;
    node_reports(&m.lab.w, TARGET, Some(m.before)).await;
    let told = m.set_right().await;
    told.about(DOMAIN, "settle example.com --on");
    assert!(
        !told.0.iter().any(|note| note.text.contains("--go-on")),
        "{told:#?}"
    );
    assert_eq!(m.servers.count("pass_on"), 0);
    let error = m.all().settle(DOMAIN, Place::GoOn).await.unwrap_err();
    assert!(error.to_string().contains("--on"), "{error}");
    // Back to where it came from: that server takes its mail again, and the other one
    // passes on what still comes to it.
    m.all().settle(DOMAIN, Place::On(NODE)).await.unwrap();
    assert_eq!(m.letter_to(NODE, "home"), Some(NODE));
    assert_eq!(m.letter_to(TARGET, "stray"), Some(NODE));
}

/// It goes back in the short time in which the domain is closed for the last copy.
#[tokio::test]
#[ignore = "needs services"]
async fn the_old_server_went_back_while_the_domain_was_closed() {
    let mut m = Moved::new("redirecting").await;
    m.source_goes_back().await;
    let told = m.set_right().await;
    told.about(DOMAIN, "settle example.com --on");
    // The new server has the newest mail and keeps it.
    assert_eq!(m.letter_to(NODE, "later"), Some(TARGET));
    // The last copy would make the new one like the older one.
    let error = m.all().settle(DOMAIN, Place::GoOn).await.unwrap_err();
    assert!(error.to_string().contains("--on"), "{error}");
    m.all().settle(DOMAIN, Place::On(TARGET)).await.unwrap();
    assert_eq!(m.letter_to(NODE, "decided"), Some(TARGET));
    assert_eq!(
        m.one::<String>("SELECT status FROM infrastructure.mail_moves")
            .await,
        "finished"
    );
}

/// A decision of a person counts for the restore after it, too.
#[tokio::test]
#[ignore = "needs services"]
async fn a_settled_domain_is_passed_on_after_the_next_restore() {
    let mut m = Moved::new("opened").await;
    platform_was_restored(&m.lab.w).await;
    m.set_right().await;
    m.all().settle(DOMAIN, Place::On(TARGET)).await.unwrap();
    m.source_goes_back().await;
    m.set_right().await;
    assert_eq!(m.letter_to(NODE, "later"), Some(TARGET));
}

/// `--go-on` only where the move can work.
#[tokio::test]
#[ignore = "needs services"]
async fn a_move_goes_on_only_if_it_can() {
    for (status, restored, can) in [
        ("planned", NODE, false),
        ("copying", NODE, false),
        ("copying", TARGET, false),
        ("closing", NODE, false),
        ("redirecting", TARGET, false),
        ("opened", NODE, true),
    ] {
        let start = if status == "planned" {
            "copying"
        } else {
            status
        };
        let mut m = Moved::new(start).await;
        if status == "planned" {
            m.lab
                .w
                .sql("UPDATE infrastructure.mail_moves SET status = 'planned'")
                .await;
            // Nothing is copied yet.
            ServerThen::of(&FakeEngine::default()).comes_back(m.servers.engine(TARGET));
        }
        if restored == NODE {
            m.source_goes_back().await;
        } else {
            node_reports(&m.lab.w, TARGET, Some(m.before)).await;
        }
        let told = m.set_right().await;
        let offered = told.0.iter().any(|note| note.text.contains("--go-on"));
        assert_eq!(offered, can, "{status} {restored}: {told:#?}");
        let result = m.all().settle(DOMAIN, Place::GoOn).await;
        assert_eq!(result.is_ok(), can, "{status} {restored}: {result:?}");
        if let Err(error) = result {
            assert!(error.to_string().contains("--on"), "{status}: {error}");
        }
    }
}
