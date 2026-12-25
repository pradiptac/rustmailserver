//! Restores in an order that nobody planned: one after another, and with servers that are
//! gone or changed since. Uses what `recovery.rs` has.

use super::*;

/// The platform went back and took over a mailbox. Later the mail server goes back too, to
/// a moment when that mailbox was there already: it is the same one, with its mail.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_was_taken_over_is_not_somebody_elses() {
    let lab = Lab::new().await;
    let w = &lab.w;
    lab.create("anna").await;
    w.provision().await;
    let platform_then = PlatformThen::of(w).await;
    let since = now(w).await;
    lab.create("fred").await;
    w.provision().await;
    let server_then = ServerThen::of(&w.engine);
    let server_time = now(w).await;

    platform_then.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    told.about("fred@", "Taken over");
    lab.work().await;

    server_then.comes_back(&w.engine);
    node_reports(w, NODE, Some(server_time)).await;
    let told = Went::back(w, server_time).finish(w).await;
    assert!(
        !told.0.iter().any(|note| note.text.contains("fred@")),
        "{told:#?}"
    );
    lab.work().await;
    assert_eq!(lab.access("fred"), Some(AccountAccess::Full));
    assert_eq!(lab.row("fred").await, "active");
}

/// A mail server that was taken away reports nothing any more. That must not keep the
/// platform locked for ever.
#[tokio::test]
#[ignore = "needs services"]
async fn a_removed_mail_server_does_not_keep_everything_locked() {
    let (lab, _, mut went) = on_two().await;
    let w = &lab.w;
    went.engines.remove(TARGET);
    w.sql("UPDATE infrastructure.mail_nodes SET status = 'removed', removed_at = now() WHERE name = 'node02'")
        .await;
    w.sql(
        "UPDATE infrastructure.backup_servers SET reported_at = now() - interval '9 days'
         WHERE server = 'node02'",
    )
    .await;
    node_reports(w, NODE, Some(went.since)).await;
    went.finish(w).await;
}

/// It moved to the server after the moment to which that one went back, and the old copy is
/// gone. Its mail is not lost: the backup of the former server has it.
#[tokio::test]
#[ignore = "needs services"]
async fn mail_of_a_moved_domain_is_in_the_backup_of_its_former_server() {
    let (lab, target, went) = on_two().await;
    let w = &lab.w;
    let before = now(w).await;
    moving(&lab, "opened").await;
    w.sql(
        "UPDATE infrastructure.mail_moves SET status = 'finished', ended_at = now();
         UPDATE mail.domains SET mail_node_id =
             (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02')",
    )
    .await;
    ServerThen::of(&FakeEngine::default()).comes_back(&w.engine);
    ServerThen::of(&FakeEngine::default()).comes_back(&target);
    node_reports(w, TARGET, Some(before)).await;
    let told = went.finish(w).await;
    told.about(
        "anna@example.com",
        "scripts/restore-mailbox.sh anna@example.com --to",
    );
}

/// People change their own password on the mail server, and the platform never hears of it.
/// So it cannot name them, but it must not look as if there were none.
#[tokio::test]
#[ignore = "needs services"]
async fn passwords_that_people_changed_themselves_are_not_forgotten() {
    let lab = Lab::new().await;
    let w = &lab.w;
    lab.create("anna").await;
    w.provision().await;
    let since = now(w).await;
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    assert_eq!(told.about(NODE, "the own password"), NoteKind::Check);
    let portal = |told: &Told| told.0.iter().any(|note| note.text.contains("in a portal"));
    assert!(!portal(&told), "the platform knows those: {told:#?}");

    platform_was_restored(w).await;
    let told = Went::back(w, since).finish(w).await;
    assert!(
        !told
            .0
            .iter()
            .any(|note| note.text.contains("the own password")),
        "only the platform went back: {told:#?}"
    );
}

/// Both went back: a password that was set in a portal after that is forgotten on both
/// sides, and the old one opens the mailbox again.
#[tokio::test]
#[ignore = "needs services"]
async fn passwords_from_a_portal_are_not_forgotten_if_both_went_back() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let anna = lab.create("anna").await;
    w.provision().await;
    let before = lab.secret("anna");
    let platform_then = PlatformThen::of(w).await;
    let server_then = ServerThen::of(&w.engine);
    let since = now(w).await;
    lab.password(&anna, "a password that only one knows 8")
        .await;
    w.provision().await;
    assert_ne!(lab.secret("anna"), before);

    platform_then.comes_back(w).await;
    platform_was_restored(w).await;
    server_then.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    assert_eq!(told.about(NODE, "in a portal after"), NoteKind::Check);
    lab.work().await;
    assert_eq!(
        lab.secret("anna"),
        before,
        "which is why somebody has to know"
    );
}

/// The time decides which side is right, so a wrong one is refused and changes nothing.
#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_time_is_refused() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let since = now(w).await;
    node_reports(w, NODE, Some(since)).await;
    platform_was_restored(w).await;
    let went = Went::back(w, since);
    let day = time::Duration::days(1);
    for (server, time, words) in [
        (NODE, since + day, "says itself"),
        ("platform", since + day, "not come yet"),
    ] {
        let mut options = went.options(true);
        options.since.insert(server.into(), time);
        let before = lab.on_platform().await;
        let error = went.all(w).run(&options, &mut |_| ()).await.unwrap_err();
        assert!(error.to_string().contains(words), "{error}");
        assert_eq!(lab.on_platform().await, before);
    }
}
