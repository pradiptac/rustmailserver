//! A restore after or during a hand-over: the closed mailbox never opens, and the old mail is
//! there once. Uses what `recovery.rs` has.

use super::*;

const MAIL: i64 = 12;

struct Left {
    lab: Lab,
    anna: String,
    ben: String,
}

/// Anna has old mail, and Ben is a colleague.
async fn left() -> Left {
    let lab = Lab::new().await;
    let anna = lab.create("anna").await;
    let ben = lab.create("ben").await;
    lab.w.provision().await;
    let left = Left { lab, anna, ben };
    let mail = (0..MAIL).map(|at| (at, format!("letter {at}"), "Inbox".to_owned()));
    let mut letters = left.lab.w.engine.letters.lock().unwrap();
    letters.mail.insert(left.number(&left.anna), mail.collect());
    drop(letters);
    left
}

impl Left {
    /// Of the account with the mark of this mailbox.
    fn number(&self, id: &str) -> String {
        let accounts = self.lab.w.engine.accounts.lock().unwrap();
        let id = id.parse().ok();
        let mut all = accounts.values();
        all.find(|one| one.mark == id).expect("marked").id.clone()
    }
    async fn hand_over(&self) -> String {
        let body = json!({"members": [self.ben], "old_mail": true, "reason": "Orders"});
        let path = format!("/mailboxes/{}/handover", self.anna);
        let reply = self.lab.send("POST", &path, body).await;
        let shared = &reply.data()["handed_over"]["to"];
        shared.as_str().unwrap().to_owned()
    }
    /// From the database, because a restore of the platform ends every session.
    async fn anna(&self) -> Value {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('handed_over', mail.handed_over(m.id),
                 'address', m.local_part || '@' || d.name,
                 'address_released', m.address_free_at IS NOT NULL)
             FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
             WHERE m.id = $1::uuid",
        )
        .bind(&self.anna)
        .fetch_one(&self.lab.w.root)
        .await
        .unwrap()
    }
    fn fails(&self, error: Option<MailError>) {
        let mut letters = self.lab.w.engine.letters.lock().unwrap();
        (letters.works_for, letters.fails) = (Some(4), error);
    }
    async fn works(&self) {
        for _ in 0..3 {
            self.lab.w.provision_later().await;
        }
    }
    /// Each old message once, and only the colleagues can read them.
    async fn all_is_well(&self, shared: &str) {
        let letters = self.lab.w.engine.letters.lock().unwrap();
        assert!(letters.open.is_empty(), "{:?}", letters.open);
        let mut copies = letters.mail[&self.number(shared)].clone();
        drop(letters);
        copies.sort();
        copies.dedup();
        assert_eq!(copies.len() as i64, MAIL);
        let letters = self.lab.w.engine.letters.lock().unwrap();
        assert_eq!(letters.mail[&self.number(shared)].len() as i64, MAIL);
        drop(letters);
        let accounts = self.lab.w.engine.accounts.lock().unwrap().clone();
        for (address, account) in accounts {
            let refused = account.settings.access == AccountAccess::Refused;
            let hers = account.mark == self.anna.parse().ok();
            assert_eq!(refused, hers, "{address}");
        }
        assert_eq!(
            self.lab.w.engine.members("anna@example.com").unwrap(),
            ["ben@example.com"]
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mail_server_goes_back_to_before_the_copy() {
    let l = left().await;
    let w = &l.lab.w;
    let shared = l.hand_over().await;
    // The address is given over, and only a part is copied.
    l.fails(Some(MailError::Unavailable("no answer".into())));
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;
    l.fails(None);
    l.works().await;
    l.all_is_well(&shared).await;
    assert_eq!(l.anna().await["handed_over"]["old_mail"], "done");

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("anna@", "once more");
    assert_eq!(l.anna().await["handed_over"]["old_mail"], "waiting");
    l.works().await;
    l.all_is_well(&shared).await;
    assert_eq!(l.anna().await["handed_over"]["copied"], MAIL);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mail_server_goes_back_to_the_moment_when_the_mailbox_was_open() {
    let l = left().await;
    let w = &l.lab.w;
    let shared = l.hand_over().await;
    l.fails(Some(MailError::Unavailable("no answer".into())));
    *w.engine.cannot_shut.lock().unwrap() = true;
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    assert_eq!(backup.open.len(), 1);
    let since = now(w).await;
    l.fails(None);
    *w.engine.cannot_shut.lock().unwrap() = false;
    l.works().await;
    // Taken back since, so the platform no longer knows of any copy.
    let path = format!("/mailboxes/{}/handover", l.anna);
    let body = json!({"address_for_shared": "team@example.com"});
    l.lab.send("DELETE", &path, body).await;
    l.works().await;

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    Went::back(w, since).finish(w).await;
    let open = w.engine.letters.lock().unwrap().open.clone();
    assert!(
        open.is_empty(),
        "closed before anything else works: {open:?}"
    );
    l.works().await;
    assert_eq!(
        l.lab.w.engine.access("anna@example.com"),
        Some(AccountAccess::Full)
    );
    assert_eq!(
        l.number(&shared),
        w.engine.account("team@example.com").unwrap().id
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_platform_goes_back_to_before_during_and_after() {
    // How far the hand-over was at the time of the backup.
    for moment in ["before", "asked", "copying", "copied"] {
        let l = left().await;
        let w = &l.lab.w;
        let mut platform = PlatformThen::of(w).await;
        let mut since = now(w).await;
        let shared = l.hand_over().await;
        if moment != "before" {
            if moment != "asked" {
                l.fails((moment == "copying").then(|| MailError::Unavailable("x".into())));
                w.provision().await;
            }
            platform = PlatformThen::of(w).await;
            since = now(w).await;
        }
        l.fails(None);
        l.works().await;
        l.all_is_well(&shared).await;

        platform.comes_back(w).await;
        platform_was_restored(w).await;
        Went::back(w, since).finish(w).await;
        l.works().await;
        l.all_is_well(&shared).await;
        let anna = l.anna().await;
        assert_eq!(anna["address_released"], true, "{moment}");
        if moment != "before" {
            assert_eq!(anna["handed_over"]["old_mail"], "done", "{moment}");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_platform_goes_back_to_before_it_was_taken_back() {
    let l = left().await;
    let w = &l.lab.w;
    let shared = l.hand_over().await;
    l.works().await;
    let platform = PlatformThen::of(w).await;
    let since = now(w).await;
    let path = format!("/mailboxes/{}/handover", l.anna);
    let body = json!({"address_for_shared": "team@example.com"});
    l.lab.send("DELETE", &path, body).await;
    l.works().await;

    platform.comes_back(w).await;
    platform_was_restored(w).await;
    Went::back(w, since).finish(w).await;
    l.works().await;
    let anna = l.anna().await;
    assert_eq!(anna["handed_over"], Value::Null);
    assert_eq!(
        (&anna["address"], &anna["address_released"]),
        (&json!("anna@example.com"), &json!(false))
    );
    assert_eq!(
        l.number(&shared),
        w.engine.account("team@example.com").unwrap().id
    );
}
