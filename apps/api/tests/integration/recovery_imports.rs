//! Old mail that was coming from another provider when the platform or the mail server went
//! back: nothing may be missing afterwards, and nothing twice.

use super::*;
use crate::imports_work::{Lab, mail};

const DAY: i64 = 86_400;

/// Many of the same second and size, so that only a careful look finds out what is here.
fn letters(lab: &Lab, numbers: std::ops::Range<usize>) {
    lab.old(|old| {
        for n in numbers {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + (n / 20) as i64);
        }
    });
}

async fn started() -> Lab {
    let lab = Lab::new().await;
    node_reports(&lab.w, NODE, None).await;
    letters(&lab, 0..70);
    lab.all().await;
    lab.assert_same();
    // Long before the restore.
    lab.w
        .sql("UPDATE imports.batches SET done_at = done_at - interval '2 hours'")
        .await;
    lab
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_restored_mail_server_gets_the_old_mail_once_more() {
    let lab = started().await;
    let w = &lab.w;
    let then = lab.both.new.lock().unwrap().mails.clone();
    let before = now(w).await;
    letters(&lab, 70..130);
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("copied_messages").await, 130);

    lab.both.new.lock().unwrap().mails = then;
    node_reports(w, NODE, Some(before)).await;
    let told = Went::back(w, before).finish(w).await;
    told.about("anna@example.com", "is copied once more");
    // What came long before is not counted again.
    assert_eq!(lab.number("copied_messages").await, 70);
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("copied_messages").await, 130);
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_a_finished_import_lost_is_named() {
    let lab = started().await;
    let w = &lab.w;
    let before = now(w).await;
    letters(&lab, 70..80);
    lab.later().await;
    w.sql(
        "UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL;
         UPDATE imports.jobs SET state = 'stopped', ended_at = now()",
    )
    .await;
    node_reports(w, NODE, Some(before)).await;
    let told = Went::back(w, before).finish(w).await;
    told.about("anna@example.com", "import this mailbox once more");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_restored_platform_brings_nothing_twice() {
    let lab = started().await;
    let w = &lab.w;
    let then = PlatformThen::of(w).await;
    let before = now(w).await;
    letters(&lab, 70..130);
    lab.later().await;
    lab.assert_same();

    then.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, before).finish(w).await;
    told.about("anna@example.com", "nothing comes twice");
    assert_eq!(lab.number("careful::int").await, 1);
    letters(&lab, 130..135);
    // It waits for the password, and nothing came yet.
    lab.later().await;
    assert_eq!(lab.texts().len(), 130);
    lab.password_again().await;
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("careful::int").await, 0);

    // Whoever starts an import now that was forgotten gets nothing twice either.
    w.sql("DELETE FROM imports.jobs").await;
    let mut lab = lab;
    lab.import("imap", "running").await;
    lab.all().await;
    lab.assert_same();
}

/// Somebody stopped the import after the backup, and we said that the password is deleted.
/// The platform has forgotten that, so it keeps none.
#[tokio::test]
#[ignore = "needs services"]
async fn deleted_passwords_do_not_come_back() {
    let lab = started().await;
    let w = &lab.w;
    // Its end is near in the backup: that must not come before the customer can answer.
    w.sql(
        "UPDATE imports.jobs SET state = 'finishing', finish_requested_at = now(),
             switched_at = now() - interval '20 days'",
    )
    .await;
    let then = PlatformThen::of(w).await;
    let before = now(w).await;
    w.sql(
        "UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL;
         UPDATE imports.jobs SET state = 'stopped', ended_at = now()",
    )
    .await;
    letters(&lab, 70..75);
    let sign_ins = lab.old(|old| old.sign_ins);

    then.comes_back(w).await;
    platform_was_restored(w).await;
    let went = Went::back(w, before);
    let looked = went.run(w, false).await;
    assert_eq!(lab.number("(password_sealed IS NULL)::int").await, 0);
    let told = went.finish(w).await;
    for told in [&looked.1, &told] {
        let kind = told.about("anna@example.com", "passwords for these imports");
        assert_eq!(kind, NoteKind::Check);
    }
    // Before any worker looks.
    assert_eq!(lab.number("(password_sealed IS NULL)::int").await, 1);
    lab.later().await;
    lab.is("running", Some("password_gone")).await;
    assert_eq!(lab.old(|old| old.sign_ins), sign_ins);
    let emails = lab.emails().await;
    assert!(
        emails.last().unwrap().contains("needs your help"),
        "{emails:?}"
    );
    assert_eq!(lab.texts().len(), 70);

    lab.password_again().await;
    lab.later().await;
    lab.assert_same();
}

/// With Microsoft there is no password, so nobody has to do anything.
#[tokio::test]
#[ignore = "needs services"]
async fn an_import_without_passwords_goes_on() {
    let lab = started().await;
    let w = &lab.w;
    w.sql(
        "INSERT INTO imports.microsoft_tenants (customer_id, tenant)
             SELECT customer_id, gen_random_uuid() FROM imports.jobs;
         UPDATE imports.jobs j SET microsoft_tenant = t.tenant FROM imports.microsoft_tenants t;
         UPDATE imports.mailboxes SET password_sealed = NULL",
    )
    .await;
    let then = PlatformThen::of(w).await;
    let before = now(w).await;
    then.comes_back(w).await;
    platform_was_restored(w).await;
    let told = Went::back(w, before).finish(w).await;
    told.about("anna@example.com", "stop it once more");
    lab.is("running", None).await;
}
