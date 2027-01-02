//! A restore can bring back more than a customer was given.

use super::*;

/// A mail server comes back with a mailbox that was destroyed since. All mail stays, and it is
/// said.
#[tokio::test]
#[ignore = "needs services"]
async fn a_restore_keeps_more_than_the_plan_allows_and_says_so() {
    let lab = Lab::new().await;
    let w = &lab.w;
    let plan = crate::charging::plan(w).await;
    w.sql_with(format!(
        "INSERT INTO billing.given_plans (customer_id, plan_id, mailboxes, storage_bytes)
         VALUES ('{}', '{plan}', 1, 1073741824)",
        lab.customer
    ))
    .await;
    let first = lab.create("anna").await;
    w.provision().await;
    let backup = ServerThen::of(&w.engine);
    let since = now(w).await;
    lab.destroy(&first).await;
    lab.create("ben").await;
    lab.work().await;

    backup.comes_back(&w.engine);
    node_reports(w, NODE, Some(since)).await;
    let told = Went::back(w, since).finish(w).await;
    let kind = told.about(&lab.customer.to_string(), "more than its plan allows");
    assert_eq!(kind, NoteKind::Check);
    told.about(
        "2 mailboxes instead of 1",
        "2 GB of storage instead of 1 GB",
    );
    for name in ["anna", "ben"] {
        assert!(!lab.row(name).await.contains("deleted"), "{name}");
    }
    // Until it fits again nothing can be added.
    let body = json!({"address": "carl@example.com", "password": PASSWORD});
    w.call("POST", "/api/v1/mailboxes")
        .token(&lab.boss)
        .json(body)
        .send()
        .await
        .expect_error(409, "LIMIT_REACHED");
}
