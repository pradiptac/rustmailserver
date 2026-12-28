//! After a restore an address can belong to somebody else than in the backup. Every mailbox is
//! found by its mark, never by the address it has today. Uses what `recovery.rs` has.

use resellermail_mail_engine::closed_name;

use super::*;

impl Lab {
    async fn rename(&self, id: &str, name: &str) {
        let body = json!({"address": format!("{name}@example.com")});
        self.send("POST", &format!("/mailboxes/{id}/address"), body)
            .await;
        self.w.provision().await;
    }
    async fn aliases(&self, id: &str, aliases: &[&str]) {
        let body = json!({"aliases": aliases});
        self.send("PUT", &format!("/mailboxes/{id}/aliases"), body)
            .await;
        // An old address of the mailbox is free after that.
        self.w.provision_and_rest().await;
    }
    async fn release(&self, id: &str) {
        let path = format!("/mailboxes/{id}?release_address=true");
        self.send("DELETE", &path, Value::Null).await;
        self.w.provision_and_rest().await;
    }
    /// With a new session: none outlives a restore.
    async fn again(&self, method: &str, path: &str, body: Value) -> Reply {
        let boss = platform(&self.w).await;
        let call = self.w.call(method, &format!("/api/v1{path}")).token(&boss);
        let call = if body.is_null() {
            call
        } else {
            call.json(body)
        };
        call.send().await
    }
    async fn shows(&self, id: &str) -> Value {
        self.again("GET", &format!("/mailboxes/{id}"), Value::Null)
            .await
            .expect(200)
            .data()
            .clone()
    }
    /// The account that has the mail of this mailbox, by its mark.
    fn holds(&self, id: &str) -> (String, Account) {
        let id: Uuid = id.parse().unwrap();
        let accounts = self.w.engine.accounts.lock().unwrap();
        let mut found = accounts.iter().filter(|(_, one)| one.mark == Some(id));
        let (address, account) = found.next().expect("an account with this mark");
        assert!(found.next().is_none(), "two accounts of {id}");
        (address.clone(), account.clone())
    }
    fn is_closed(&self, id: &str) {
        let (address, account) = self.holds(id);
        assert_eq!(
            address,
            format!("{}@example.com", closed_name(id.parse().unwrap()))
        );
        assert_eq!(account.settings.access, AccountAccess::Refused);
        assert!(account.settings.aliases.is_empty());
    }
    /// Each account that opens has only names that its own mailbox has here.
    async fn everybody_has_his_own(&self) {
        let own: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT m.id, a.local_part || '@' || d.name, m.engine_id FROM mail.addresses a
             JOIN mail.mailboxes m ON m.id = a.mailbox_id
             JOIN mail.domains d ON d.id = a.domain_id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        for (address, account) in self.w.engine.accounts.lock().unwrap().iter() {
            if account.settings.access == AccountAccess::Refused {
                continue;
            }
            let mark = account.mark.expect("a mark");
            // Until the worker gives it its address. Nobody else is in its way then.
            if *address == format!("{}@example.com", closed_name(mark)) {
                continue;
            }
            let aliases = account.settings.aliases.iter();
            let aliases = aliases.map(|alias| format!("{alias}@example.com"));
            for name in aliases.chain([address.clone()]) {
                let found = own.iter().find(|(id, own, _)| *id == mark && *own == name);
                let (.., number) = found.unwrap_or_else(|| panic!("{mark} has {name}"));
                assert_eq!(number.as_deref(), Some(account.id.as_str()), "{name}");
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn new_addresses_after_the_platform_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora", "eric"] {
        ids.insert(name, lab.create(name).await);
    }
    w.provision().await;
    let past = PlatformThen::of(w).await;
    let since = now(w).await;

    lab.rename(&ids["anna"], "anna.berg").await;
    // Somebody new has the old address of ben.
    lab.rename(&ids["ben"], "benjamin").await;
    lab.aliases(&ids["ben"], &[]).await;
    let new_ben = lab.create("ben").await;
    w.provision().await;
    // And of carl, who was deleted.
    lab.release(&ids["carl"]).await;
    assert_eq!(lab.shows(&ids["carl"]).await["address_released"], true);
    let new_carl = lab.create("carl").await;
    // Two change places.
    lab.rename(&ids["dora"], "between").await;
    lab.aliases(&ids["dora"], &[]).await;
    lab.rename(&ids["eric"], "dora").await;
    lab.aliases(&ids["eric"], &[]).await;
    lab.rename(&ids["dora"], "eric").await;
    lab.aliases(&ids["dora"], &[]).await;
    // Created and given away since the backup: the platform never heard of it.
    let fred = lab.create("fred").await;
    w.provision().await;
    lab.release(&fred).await;
    lab.everybody_has_his_own().await;
    let ids_there: Vec<String> = [&ids["anna"], &ids["ben"], &new_ben, &new_carl]
        .map(|id| lab.holds(id).1.id)
        .into();

    past.comes_back(w).await;
    platform_was_restored(w).await;
    let went = Went::back(w, since);
    let (before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!(lab.on_platform().await, before);
    assert_eq!(lab.on_server(), server);
    let told = went.finish(w).await;
    lab.everybody_has_his_own().await;
    lab.work().await;
    lab.everybody_has_his_own().await;

    let anna = lab.shows(&ids["anna"]).await;
    assert_eq!(anna["address"], "anna.berg@example.com");
    assert_eq!(anna["aliases"], json!(["anna@example.com"]));
    assert_eq!(
        told.about("anna@", "anna.berg@example.com"),
        NoteKind::Changed
    );
    assert_eq!(
        lab.shows(&ids["ben"]).await["address"],
        "benjamin@example.com"
    );
    assert_eq!(lab.shows(&new_ben).await["address"], "ben@example.com");
    assert_eq!(lab.shows(&ids["dora"]).await["address"], "eric@example.com");
    assert_eq!(lab.shows(&ids["eric"]).await["address"], "dora@example.com");
    told.about("carl@", "given away");
    let carl = lab.shows(&ids["carl"]).await;
    assert_eq!(carl["address_released"], true);
    assert!(!carl["purge_at"].is_null());
    lab.is_closed(&ids["carl"]);
    assert_eq!(lab.shows(&new_carl).await["address"], "carl@example.com");
    told.about(&closed_name(fred.parse().unwrap()), "given away");
    lab.is_closed(&fred);
    let after: Vec<String> = [&ids["anna"], &ids["ben"], &new_ben, &new_carl]
        .map(|id| lab.holds(id).1.id)
        .into();
    assert_eq!(after, ids_there, "nobody got another account");

    // Nobody knows what it was called, so somebody must say what it is called now.
    let path = format!("/mailboxes/{fred}/restore");
    let reply = lab.again("POST", &path, Value::Null).await;
    reply.expect_error(409, "ADDRESS_TAKEN");
    let body = json!({"address": "frederik@example.com"});
    lab.again("POST", &path, body).await.expect(200);
    lab.work().await;
    assert_eq!(lab.holds(&fred).0, "frederik@example.com");
    assert_eq!(lab.access("frederik"), Some(AccountAccess::Full));
    lab.everybody_has_his_own().await;
}

/// The deletion with its release was taken back after the backup.
#[tokio::test]
#[ignore = "needs services"]
async fn an_address_that_was_taken_back_stays() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let anna = lab.create("anna").await;
    w.provision().await;
    lab.release(&anna).await;
    let past = PlatformThen::of(w).await;
    let since = now(w).await;
    lab.lift(&anna).await;
    w.provision().await;
    assert_eq!(lab.access("anna"), Some(AccountAccess::Full));

    past.comes_back(w).await;
    platform_was_restored(w).await;
    Went::back(w, since).finish(w).await;
    lab.work().await;
    assert_eq!(lab.shows(&anna).await["address"], "anna@example.com");
    assert_eq!(lab.shows(&anna).await["address_released"], false);
    assert_eq!(lab.holds(&anna).0, "anna@example.com");
    lab.everybody_has_his_own().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn new_addresses_after_a_mail_server_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben", "carl", "dora", "eric", "hans"] {
        ids.insert(name, lab.create(name).await);
    }
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;

    lab.rename(&ids["anna"], "anna.berg").await;
    lab.rename(&ids["ben"], "benjamin").await;
    lab.aliases(&ids["ben"], &[]).await;
    let new_ben = lab.create("ben").await;
    lab.release(&ids["carl"]).await;
    let new_carl = lab.create("carl").await;
    lab.rename(&ids["dora"], "between").await;
    lab.aliases(&ids["dora"], &[]).await;
    lab.rename(&ids["eric"], "dora").await;
    lab.aliases(&ids["eric"], &[]).await;
    lab.rename(&ids["dora"], "eric").await;
    lab.aliases(&ids["dora"], &[]).await;
    lab.destroy(&ids["hans"]).await;
    w.provision().await;
    let new_hans = lab.create("hans").await;
    w.provision().await;

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let went = Went::back(w, since);
    let (before, server) = (lab.on_platform().await, lab.on_server());
    assert_eq!(went.run(w, false).await.0, Outcome::Looked);
    assert_eq!(lab.on_platform().await, before);
    assert_eq!(lab.on_server(), server);
    let told = went.finish(w).await;
    lab.everybody_has_his_own().await;
    lab.work().await;
    lab.work().await;
    lab.everybody_has_his_own().await;

    for (id, address) in [
        (&ids["anna"], "anna.berg"),
        (&ids["ben"], "benjamin"),
        (&ids["dora"], "eric"),
        (&ids["eric"], "dora"),
        // Created after the backup, so they begin again and empty.
        (&new_ben, "ben"),
        (&new_carl, "carl"),
        (&new_hans, "hans"),
    ] {
        assert_eq!(lab.holds(id).0, format!("{address}@example.com"));
    }
    told.about("ben@", "ITS MAIL IS LOST");
    lab.is_closed(&ids["carl"]);
    // Destroyed, and its address has somebody new: it comes back closed and without an address.
    told.about("hans@", "came back");
    lab.is_closed(&ids["hans"]);
    assert_eq!(lab.shows(&ids["hans"]).await["address_released"], true);
}

/// A backup from before there were marks. Whoever has the address today is not always who had it.
#[tokio::test]
#[ignore = "needs services"]
async fn without_a_mark_a_person_decides() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let mut ids = BTreeMap::new();
    for name in ["anna", "ben"] {
        ids.insert(name, lab.create(name).await);
    }
    w.provision().await;
    let mut backup = ServerThen::of(&w.engine);
    for account in backup.accounts.values_mut() {
        account.mark = None;
    }
    let since = now(w).await;
    lab.rename(&ids["anna"], "anna.berg").await;
    lab.rename(&ids["ben"], "benjamin").await;
    lab.aliases(&ids["ben"], &[]).await;
    let new_ben = lab.create("ben").await;
    w.provision().await;

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    Went::back(w, since).finish(w).await;
    lab.work().await;
    lab.work().await;
    // Same number, and a name that it had.
    assert_eq!(lab.holds(&ids["anna"]).0, "anna.berg@example.com");
    assert_eq!(lab.holds(&ids["ben"]).0, "benjamin@example.com");
    assert_eq!(lab.holds(&new_ben).0, "ben@example.com");
    lab.everybody_has_his_own().await;
}
