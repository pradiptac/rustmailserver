//! Domains whose MX is not ours yet, second names of a domain, and mail to unknown names.

use resellermail_mail_engine::{ListWriters, MailError};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{act, active, add, admin_of, platform, read, world},
    mailboxes::{call, publish},
    world::{Home, PASSWORD, Reply, World},
};

const MX: &str = "10 mx.old-provider.test";

async fn mx(w: &World, name: &str, value: &str) {
    let record = json!({"type": "MX", "name": name, "value": value});
    w.internet.publish_instead(&[0, 1], &record);
    w.provision_later().await;
}

fn sent_elsewhere(w: &World, name: &str) -> bool {
    w.engine.lookups.lock().unwrap().elsewhere.contains(name)
}

fn quiet(w: &World, name: &str) -> bool {
    w.engine.lookups.lock().unwrap().quiet.contains(name)
}

fn catch_all(w: &World, name: &str) -> Option<String> {
    w.engine.domains.lock().unwrap()[name].catch_all.clone()
}

/// The names of an account or a forwarding address in second domains on the server.
fn mirrored(w: &World, address: &str) -> Vec<String> {
    let accounts = w.engine.accounts.lock().unwrap();
    let names = accounts.get(address).map(|a| a.settings.mirrored.clone());
    let names = names
        .or_else(|| w.engine.mirrored.lock().unwrap().get(address).cloned())
        .unwrap_or_else(|| panic!("{address} is not on the server"));
    let domains = w.engine.domains.lock().unwrap();
    let mut names: Vec<String> = names
        .into_iter()
        .map(|name| {
            let of = domains.values().find(|d| d.id == name.domain.id).unwrap();
            assert_eq!(of.owner_ref, Some(name.domain.owner_ref));
            format!("{}@{}", name.local_part, of.name)
        })
        .collect();
    names.sort();
    names
}

async fn mailbox(w: &World, token: &str, address: &str) -> String {
    let body = json!({"address": address, "password": PASSWORD});
    let made = call(w, token, "POST", "/mailboxes", body).await.expect(202);
    w.provision().await;
    made.data()["id"].as_str().unwrap().to_owned()
}

async fn set_main(w: &World, token: &str, id: &str, main: &str) -> Reply {
    let path = format!("/domains/{id}/main");
    call(w, token, "PUT", &path, json!({"main": main})).await
}

async fn end_main(w: &World, token: &str, id: &str) -> Reply {
    call(
        w,
        token,
        "DELETE",
        &format!("/domains/{id}/main"),
        Value::Null,
    )
    .await
}

async fn set_catch_all(w: &World, token: &str, id: &str, mailbox: &str) -> Reply {
    let path = format!("/domains/{id}/catch-all");
    call(w, token, "PUT", &path, json!({"mailbox": mailbox})).await
}

/// company.test with Anna, and company.example beside it.
struct Two {
    w: World,
    token: String,
    main: String,
    second: String,
    anna: String,
}

async fn two() -> Two {
    let (w, _, token) = world().await;
    let main = active(&w, &token, "company.example").await;
    publish(&w, &token, &main).await;
    let second = active(&w, &token, "company.test").await;
    let anna = mailbox(&w, &token, "anna@company.example").await;
    Two {
        w,
        token,
        main,
        second,
        anna,
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_between_customers_follows_the_public_mx() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    let arrives = async || read(&w, &token, &id).await["mail_arrives"].clone();
    // Without any MX nobody else takes the mail.
    assert_eq!(arrives().await, "here");
    assert!(!sent_elsewhere(&w, "example.com"));
    // It was the other way until that was known.
    let calls = w.engine.calls.lock().unwrap().clone();
    let of = |call: &str| calls.iter().position(|c| c == call).unwrap();
    assert!(of("elsewhere example.com true") < of("elsewhere example.com false"));

    mx(&w, "example.com", MX).await;
    assert_eq!(arrives().await, "elsewhere");
    assert!(sent_elsewhere(&w, "example.com"));
    // Neither a failed lookup nor one where the resolvers differ changes anything.
    w.internet.down([true, true]);
    w.provision_later().await;
    assert_eq!(arrives().await, "elsewhere");
    w.internet.down([false, false]);
    let records = read(&w, &token, &id).await["records"].clone();
    w.internet.publish_instead(&[0], &records[0]);
    w.provision_later().await;
    assert_eq!(arrives().await, "elsewhere");
    w.internet.publish_instead(&[0, 1], &records[0]);
    w.provision_later().await;
    assert_eq!(arrives().await, "here");
    assert!(!sent_elsewhere(&w, "example.com"));
    // Nothing is said twice.
    let before = w.engine.calls.lock().unwrap().len();
    w.provision_later().await;
    let calls = w.engine.calls.lock().unwrap().clone();
    assert!(
        !calls[before..]
            .iter()
            .any(|call| call.contains("elsewhere")),
        "{calls:?}"
    );
    // Back to the old provider.
    mx(&w, "example.com", MX).await;
    assert!(sent_elsewhere(&w, "example.com"));
    // One of our servers, by another name than expected.
    let host: String = sqlx::query_scalar("SELECT hostname FROM infrastructure.mail_nodes LIMIT 1")
        .fetch_one(&w.root)
        .await
        .unwrap();
    w.sql("UPDATE mail.domain_dns_records SET value = '10 new-name.test' WHERE purpose = 'mx'")
        .await;
    mx(&w, "example.com", &format!("10 {host}")).await;
    assert_eq!(arrives().await, "here");
    // A deleted domain leaves nothing behind.
    mx(&w, "example.com", MX).await;
    assert!(sent_elsewhere(&w, "example.com"));
    call(&w, &token, "DELETE", &format!("/domains/{id}"), Value::Null)
        .await
        .expect(204);
    w.provision_later().await;
    assert!(!sent_elsewhere(&w, "example.com"));
}

/// During an upgrade the platform is newer than the setup of the mail server.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_with_the_old_rules_is_not_asked_for_more() {
    let (w, _, token) = world().await;
    *w.engine.old_rules.lock().unwrap() = true;
    let id = active(&w, &token, "example.com").await;
    mx(&w, "example.com", MX).await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(
        (&shown["status"], &shown["mail_arrives"]),
        (&json!("active"), &json!("split"))
    );
    let anna = mailbox(&w, &token, "anna@example.com").await;
    let second = active(&w, &token, "example.org").await;
    set_catch_all(&w, &token, &id, &anna)
        .await
        .expect_error(409, "CONFLICT");
    set_main(&w, &token, &second, &id)
        .await
        .expect_error(409, "CONFLICT");
    let boss = platform(&w).await;
    assert_eq!(read(&w, &boss, &id).await["last_error"], Value::Null);

    *w.engine.old_rules.lock().unwrap() = false;
    // Wakes the domain by itself.
    w.provision().await;
    assert_eq!(read(&w, &token, &id).await["mail_arrives"], "elsewhere");
    set_catch_all(&w, &token, &id, &anna).await.expect(200);
    set_main(&w, &token, &second, &id).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_address_exists_in_the_second_domain_as_well() {
    let Two {
        w,
        token,
        main,
        second,
        anna,
    } = two().await;
    let aliases = json!({"aliases": ["info"]});
    let path = format!("/mailboxes/{anna}/aliases");
    call(&w, &token, "PUT", &path, aliases).await.expect(200);
    // This name is in use there already.
    mailbox(&w, &token, "info@company.test").await;
    let linked = set_main(&w, &token, &second, &main).await.expect(200);
    assert_eq!(
        linked.data()["main_domain"],
        json!({"id": main, "name": "company.example"})
    );
    let of_main = read(&w, &token, &main).await;
    assert_eq!(
        of_main["second_domains"],
        json!([{"id": second, "name": "company.test"}])
    );
    set_main(&w, &token, &second, &main).await.expect(200);
    w.provision().await;
    assert_eq!(mirrored(&w, "anna@company.example"), ["anna@company.test"]);
    // Later ones, too, in the same step.
    mailbox(&w, &token, "ben@company.example").await;
    assert_eq!(mirrored(&w, "ben@company.example"), ["ben@company.test"]);
    let body = json!({"address": "sales@company.example", "destinations": ["x@outside.test"]});
    let sales = call(&w, &token, "POST", "/forwarders", body)
        .await
        .expect(202);
    w.provision().await;
    assert_eq!(
        mirrored(&w, "sales@company.example"),
        ["sales@company.test"]
    );
    // Not in a chain either, by whatever name.
    let onward = json!({"address": "more@company.example", "destinations": ["sales@company.test"]});
    let refused = call(&w, &token, "POST", "/forwarders", onward).await;
    refused.expect_error(422, "VALIDATION_FAILED");
    let to_new = json!({"address": "team@company.example", "destinations": ["later@company.test"]});
    call(&w, &token, "POST", "/forwarders", to_new)
        .await
        .expect(202);
    let later = json!({"address": "later@company.example", "destinations": ["x@outside.test"]});
    call(&w, &token, "POST", "/forwarders", later)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let aliases = json!({"aliases": ["info", "hello"]});
    call(&w, &token, "PUT", &path, aliases).await.expect(200);
    w.provision().await;
    let both = ["anna@company.test", "hello@company.test"];
    assert_eq!(mirrored(&w, "anna@company.example"), both);
    // They are no aliases: nobody sees or counts them.
    let shown = call(
        &w,
        &token,
        "GET",
        &format!("/mailboxes/{anna}"),
        Value::Null,
    )
    .await;
    assert_eq!(shown.data()["address"], "anna@company.example");
    assert_eq!(
        shown.data()["aliases"],
        json!(["hello@company.example", "info@company.example"])
    );
    call(&w, &token, "PUT", &path, json!({"aliases": ["info"]}))
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(mirrored(&w, "anna@company.example"), ["anna@company.test"]);

    // Nothing new only there.
    for (path, body) in [
        (
            "/mailboxes",
            json!({"address": "new@company.test", "password": PASSWORD}),
        ),
        (
            "/forwarders",
            json!({"address": "new@company.test", "destinations": ["x@outside.test"]}),
        ),
    ] {
        call(&w, &token, "POST", path, body)
            .await
            .expect_error(409, "CONFLICT");
    }
    // The name of a mailbox that is gone falls to the main domain.
    w.sql(
        "UPDATE mail.mailboxes SET purge_at = now() - interval '1 day', destroy_at_once = true
           WHERE local_part = 'info'",
    )
    .await;
    w.provision_later().await;
    w.provision_and_rest().await;
    let both = ["anna@company.test", "info@company.test"];
    assert_eq!(mirrored(&w, "anna@company.example"), both);
    // A deleted list frees both.
    let path = format!("/forwarders/{}", sales.data()["id"].as_str().unwrap());
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mail.addresses WHERE local_part = 'sales'")
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(left, 0);

    // Contacts of the main domain are not taken for wrong ones.
    while resellermail_mailboxes::provide_contacts(w.auth.db())
        .await
        .unwrap()
    {}
    w.provision().await;
    assert_eq!(
        mirrored(&w, "postmaster@company.example"),
        ["postmaster@company.test"]
    );
    assert!(
        !resellermail_mailboxes::provide_contacts(w.auth.db())
            .await
            .unwrap()
    );

    let ended = end_main(&w, &token, &second).await.expect(200);
    assert_eq!(ended.data()["main_domain"], Value::Null);
    end_main(&w, &token, &second).await.expect(200);
    w.provision().await;
    assert!(mirrored(&w, "anna@company.example").is_empty());
    assert_eq!(mirrored_rows(&w).await, 0);
    mailbox(&w, &token, "new@company.test").await;
    let id: Uuid = second.parse().unwrap();
    assert!(w.audited("domain.main_changed", id).await);
}

async fn mirrored_rows(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM mail.addresses WHERE mirrored")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_domain_sends_once_its_records_are_right() {
    let Two {
        w,
        token,
        main,
        second,
        ..
    } = two().await;
    set_main(&w, &token, &second, &main).await.expect(200);
    w.provision().await;
    assert!(quiet(&w, "company.test") && !quiet(&w, "company.example"));
    publish(&w, &token, &second).await;
    assert!(read(&w, &token, &second).await["sending_since"].is_string());
    assert!(!quiet(&w, "company.test"));
    // An older server has to learn all of it again.
    *w.engine.lookups.lock().unwrap() = resellermail_mail_engine::Lookups::default();
    w.sql("UPDATE mail.domains SET sending_since = NULL WHERE name = 'company.test';")
        .await;
    w.sql("UPDATE mail.domains SET sent_elsewhere = NULL, applied_settings = 0")
        .await;
    w.internet.down([true, true]);
    w.provision_later().await;
    assert!(quiet(&w, "company.test"));
    // An independent domain is held back by its own mailboxes instead.
    end_main(&w, &token, &second).await.expect(200);
    w.provision().await;
    assert!(!quiet(&w, "company.test"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_domain_shares_the_suspension_of_its_main_one() {
    let Two {
        w,
        token,
        main,
        second,
        ..
    } = two().await;
    set_main(&w, &token, &second, &main).await.expect(200);
    let boss = platform(&w).await;
    act(&w, &boss, &main, "suspend").await.expect(200);
    w.provision().await;
    let of = async |id: &str| read(&w, &boss, id).await["status"].clone();
    assert_eq!(
        (of(&main).await, of(&second).await),
        (json!("suspended"), json!("suspended"))
    );
    assert_eq!(w.engine.has("company.test"), Some(false));
    // Neither on its own, nor by leaving.
    act(&w, &boss, &second, "restore")
        .await
        .expect_error(409, "CONFLICT");
    act(&w, &boss, &main, "restore").await.expect(200);
    w.provision().await;
    assert_eq!(of(&second).await, "active");
    assert_eq!(w.engine.has("company.test"), Some(true));
    // One that is suspended for itself stays so.
    act(&w, &boss, &second, "suspend").await.expect(200);
    act(&w, &boss, &main, "suspend").await.expect(200);
    act(&w, &boss, &main, "restore").await.expect(200);
    assert_eq!(of(&second).await, "suspended");
    act(&w, &boss, &second, "restore").await.expect(200);
    act(&w, &boss, &main, "suspend").await.expect(200);
    end_main(&w, &token, &second).await.expect(200);
    act(&w, &boss, &main, "restore").await.expect(200);
    assert_eq!(of(&second).await, "suspended");
    act(&w, &token, &second, "restore")
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn either_of_two_domains_can_be_deleted_in_order() {
    let Two {
        w,
        token,
        main,
        second,
        ..
    } = two().await;
    set_main(&w, &token, &second, &main).await.expect(200);
    w.provision().await;
    let delete =
        async |id: &str| call(&w, &token, "DELETE", &format!("/domains/{id}"), Value::Null).await;
    delete(&main).await.expect_error(409, "CONFLICT");
    delete(&second).await.expect(204);
    // A new name does not go there any more.
    mailbox(&w, &token, "late@company.example").await;
    w.provision_later().await;
    assert_eq!(w.engine.has("company.test"), None);
    assert!(mirrored(&w, "anna@company.example").is_empty());
    assert!(mirrored(&w, "late@company.example").is_empty());
    let shown = read(&w, &token, &main).await;
    assert_eq!(shown["second_domains"], json!([]));
    // The name can come back as a domain of its own.
    let again = active(&w, &token, "company.test").await;
    assert!(!quiet(&w, "company.test"));
    set_main(&w, &token, &again, &main).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_fitting_domains_of_one_customer_belong_together() {
    let Two {
        w,
        token,
        main,
        second,
        anna,
    } = two().await;
    let third = active(&w, &token, "company.org").await;
    let other = w.customer(None).await;
    let theirs = admin_of(&w, other).await;
    let foreign = active(&w, &theirs, "foreign.test").await;
    let claim = add(&w, &token, "claim.test").await.expect(201);
    let claim = claim.data()["id"].as_str().unwrap().to_owned();
    for (id, main, status) in [
        (&second, &second, 422),
        (&second, &foreign, 422),
        (&second, &Uuid::now_v7().to_string(), 422),
        (&second, &claim, 409),
        (&claim, &main, 409),
        (&foreign, &main, 404),
    ] {
        set_main(&w, &token, id, main).await.expect(status);
    }
    // Not even somebody who sees both.
    let boss = platform(&w).await;
    set_main(&w, &boss, &foreign, &main)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    set_catch_all(&w, &boss, &foreign, &anna)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    set_catch_all(&w, &theirs, &main, &anna).await.expect(404);
    end_main(&w, &theirs, &second).await.expect(404);

    set_main(&w, &token, &second, &main).await.expect(200);
    // One step only, and no second main domain.
    set_main(&w, &token, &third, &second)
        .await
        .expect_error(409, "CONFLICT");
    set_main(&w, &token, &main, &third)
        .await
        .expect_error(409, "CONFLICT");
    set_main(&w, &token, &second, &third)
        .await
        .expect_error(409, "CONFLICT");
    // The database holds that as well.
    let forced = sqlx::query("UPDATE mail.domains SET main_domain_id = $1 WHERE id = $2")
        .bind(second.parse::<Uuid>().unwrap())
        .bind(third.parse::<Uuid>().unwrap())
        .execute(&w.root)
        .await;
    assert!(forced.is_err());
    // Staff who only read change nothing.
    let user = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = w.sign_in(&user).await;
    end_main(&w, &support, &second).await.expect(403);
    // On another server.
    w.sql("INSERT INTO infrastructure.mail_nodes (id, name, hostname, rules_version)
           VALUES (gen_random_uuid(), 'nodeb', 'b.test', 2);
           UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'nodeb')
           WHERE name = 'company.org'").await;
    set_main(&w, &token, &third, &main)
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn unknown_names_reach_one_mailbox_as_long_as_it_works() {
    let Two {
        w,
        token,
        main,
        second,
        anna,
    } = two().await;
    let stranger = mailbox(&w, &token, "x@company.test").await;
    set_catch_all(&w, &token, &main, &stranger)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let set = set_catch_all(&w, &token, &main, &anna).await.expect(200);
    let shown =
        |works: bool| json!({"mailbox": anna, "address": "anna@company.example", "works": works});
    assert_eq!(set.data()["catch_all"], shown(true));
    w.provision().await;
    let there = Some("anna@company.example".to_owned());
    assert_eq!(catch_all(&w, "company.example"), there);
    // The second domain follows. It has no choice of its own.
    set_main(&w, &token, &second, &main).await.expect(200);
    w.provision().await;
    assert_eq!(
        catch_all(&w, "company.test").as_deref(),
        Some("anna@company.test")
    );
    set_catch_all(&w, &token, &second, &stranger)
        .await
        .expect_error(409, "CONFLICT");

    let path = |action: &str| format!("/mailboxes/{anna}/{action}");
    let boss = platform(&w).await;
    call(
        &w,
        &boss,
        "POST",
        &path("suspend"),
        json!({"reason": "admin"}),
    )
    .await
    .expect(200);
    w.provision().await;
    assert_eq!(read(&w, &token, &main).await["catch_all"], shown(false));
    assert_eq!(
        (
            catch_all(&w, "company.example"),
            catch_all(&w, "company.test")
        ),
        (None, None)
    );
    call(&w, &boss, "POST", &path("restore"), json!({}))
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(catch_all(&w, "company.example"), there);
    // Deleted, but it can come back.
    call(
        &w,
        &token,
        "DELETE",
        &format!("/mailboxes/{anna}"),
        Value::Null,
    )
    .await
    .expect(202);
    w.provision().await;
    assert_eq!(catch_all(&w, "company.example"), None);
    assert_eq!(read(&w, &token, &main).await["catch_all"], shown(false));
    w.sql(
        "UPDATE mail.mailboxes SET purge_at = now() - interval '1 day', destroy_at_once = true
           WHERE purge_at IS NOT NULL",
    )
    .await;
    w.provision_later().await;
    assert_eq!(read(&w, &token, &main).await["catch_all"], Value::Null);

    let ben = mailbox(&w, &token, "ben@company.example").await;
    set_catch_all(&w, &token, &main, &ben).await.expect(200);
    w.provision().await;
    assert_eq!(
        catch_all(&w, "company.test").as_deref(),
        Some("ben@company.test")
    );
    let path = format!("/domains/{main}/catch-all");
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(200);
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(
        (
            catch_all(&w, "company.example"),
            catch_all(&w, "company.test")
        ),
        (None, None)
    );
    assert!(
        w.audited("domain.catch_all_changed", main.parse().unwrap())
            .await
    );
}

/// A call without an answer leaves the state open, and the next attempt asks for it again.
#[tokio::test]
#[ignore = "needs services"]
async fn a_lost_answer_about_the_way_of_mail_is_repeated() {
    let (w, _, token) = world().await;
    active(&w, &token, "example.com").await;
    let record = json!({"type": "MX", "name": "example.com", "value": MX});
    w.internet.publish_instead(&[0, 1], &record);
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    *w.engine.hangs.lock().unwrap() = true;
    let worker = w.worker();
    let cut = tokio::time::timeout(std::time::Duration::from_millis(500), worker.run_once()).await;
    assert!(cut.is_err());
    *w.engine.hangs.lock().unwrap() = false;
    let known: Option<bool> = sqlx::query_scalar("SELECT sent_elsewhere FROM mail.domains")
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(known, None);
    w.engine.lookups.lock().unwrap().elsewhere.clear();
    w.provision_later().await;
    assert!(sent_elsewhere(&w, "example.com"));
    // So does a refusal.
    w.internet.publish_instead(
        &[0, 1],
        &json!({"type": "MX", "name": "example.com", "value": "10 mx.platform.test"}),
    );
    *w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("away".into()));
    w.provision_later().await;
    *w.engine.fails.lock().unwrap() = None;
    w.provision_later().await;
    assert!(!sent_elsewhere(&w, "example.com"));
}

/// Lists and shared mailboxes have their names in both domains, and only one set of members.
#[tokio::test]
#[ignore = "needs services"]
async fn lists_and_shared_mailboxes_have_a_second_name_as_well() {
    let two = two().await;
    let (w, token) = (&two.w, two.token.as_str());
    let ben = mailbox(w, token, "ben@company.example").await;
    let body = json!({"address": "support@company.example", "kind": "shared",
                      "members": [two.anna, ben]});
    let made = call(w, token, "POST", "/mailboxes", body).await.expect(202);
    let support = made.data()["id"].as_str().unwrap().to_owned();
    let body = json!({"address": "all@company.example", "everyone": true});
    let made = call(w, token, "POST", "/lists", body).await.expect(202);
    let all = made.data()["id"].as_str().unwrap().to_owned();
    w.provision().await;
    set_main(w, token, &two.second, &two.main).await.expect(200);
    let named = json!({"address": "staff@company.example", "members": [two.anna, support],
                       "internal_only": true});
    call(w, token, "POST", "/lists", named).await.expect(202);
    w.provision_later().await;

    assert_eq!(
        mirrored(w, "support@company.example"),
        ["support@company.test"]
    );
    assert_eq!(mirrored(w, "all@company.example"), ["all@company.test"]);
    assert_eq!(mirrored(w, "staff@company.example"), ["staff@company.test"]);
    // Nobody writes to the second name of a list who may not write to the first.
    let own = ["company.example", "company.test"];
    let own = ListWriters::Only(own.map(str::to_owned).into());
    let writers = || w.engine.lookups.lock().unwrap().lists.clone();
    for name in ["all", "staff"] {
        for domain in ["company.example", "company.test"] {
            let address = format!("{name}@{domain}");
            assert_eq!(writers().get(&address), Some(&own), "{address}");
        }
    }
    // Neither a new list in the second domain nor one that leads to another by its second name.
    let body = json!({"address": "more@company.test", "members": [two.anna]});
    let refused = call(w, token, "POST", "/lists", body).await;
    refused.expect_error(409, "CONFLICT");
    for to in ["all@company.test", "staff+x@company.test"] {
        let body = json!({"address": "more@company.example", "destinations": [to]});
        let refused = call(w, token, "POST", "/lists", body).await;
        assert!(!refused.status.is_success(), "{to}: {}", refused.body);
    }

    // Mail to unknown names of both goes to the shared mailbox.
    set_catch_all(w, token, &two.main, &support)
        .await
        .expect(200);
    w.provision().await;
    let to = |domain: &str| catch_all(w, domain);
    assert_eq!(
        to("company.example").as_deref(),
        Some("support@company.example")
    );
    assert_eq!(to("company.test").as_deref(), Some("support@company.test"));
    let path = format!("/mailboxes/{support}/memberships");
    let shown = call(w, token, "GET", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["catch_all"], "company.example");

    // Ben leaves, and only he.
    let members = || {
        let mut members = w.engine.members("support@company.example").unwrap();
        members.sort();
        members
    };
    assert_eq!(members(), ["anna@company.example", "ben@company.example"]);
    let path = format!("/mailboxes/{support}/members");
    let body = json!({"members": [two.anna]});
    call(w, token, "PUT", &path, body).await.expect(200);
    w.provision().await;
    assert_eq!(members(), ["anna@company.example"]);
    assert_eq!(
        mirrored(w, "support@company.example"),
        ["support@company.test"]
    );
    assert!(to("company.example").is_some());

    // A suspended one takes no mail for others either, and its members are out.
    let path = format!("/mailboxes/{support}/suspend");
    let body = json!({"reason": "admin"});
    call(w, token, "POST", &path, body).await.expect(200);
    w.provision().await;
    assert_eq!((to("company.example"), to("company.test")), (None, None));
    assert!(members().is_empty());
    let path = format!("/mailboxes/{support}/restore");
    call(w, token, "POST", &path, Value::Null).await.expect(200);
    w.provision().await;
    assert_eq!(members(), ["anna@company.example"]);
    assert_eq!(to("company.test").as_deref(), Some("support@company.test"));

    // A deleted list leaves none of its names behind.
    let path = format!("/lists/{all}");
    call(w, token, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    w.provision().await;
    let left: Vec<String> = writers().into_keys().collect();
    assert_eq!(left, ["staff@company.example", "staff@company.test"]);
    // Nor does the end of the second name: somebody else may get that address there, and
    // everybody has to be able to write to it.
    end_main(w, token, &two.second).await.expect(200);
    w.provision_later().await;
    let left: Vec<String> = writers().into_keys().collect();
    assert_eq!(left, ["staff@company.example"]);
    assert!(mirrored(w, "staff@company.example").is_empty());
    assert!(mirrored(w, "support@company.example").is_empty());

    // And neither does a second domain that is deleted without being ended first.
    set_main(w, token, &two.second, &two.main).await.expect(200);
    w.provision_later().await;
    assert!(writers().contains_key("staff@company.test"));
    let path = format!("/domains/{}", two.second);
    let gone = call(w, token, "DELETE", &path, Value::Null).await;
    assert!(gone.status.is_success(), "{}", gone.body);
    w.provision_later().await;
    w.provision_later().await;
    let left: Vec<String> = writers().into_keys().collect();
    assert_eq!(left, ["staff@company.example"]);
}
