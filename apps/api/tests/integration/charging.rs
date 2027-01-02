//! Taking money from the wallets of a chain of resellers.

use resellermail_billing::{
    charge::{Buyer, ChargeKind, Charged, Line, chain, charge},
    money::Tax,
    wallet::{Entry, EntryKind, Posted, post},
};
use resellermail_rbac::Db;
use time::{Date, Month};
use uuid::Uuid;

use crate::world::{Tree, World};

/// The smallest plan.
pub async fn plan(w: &World) -> Uuid {
    let plan = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders,
             aliases, api_access) VALUES ($1, $1::text, 5, 1073741824, 2, 3, 4, false)",
    )
    .bind(plan)
    .execute(&w.root)
    .await
    .unwrap();
    plan
}

/// A subscription of the customer at the bottom of the tree.
pub async fn subscription(w: &World, customer: Uuid) -> Uuid {
    let (plan, id) = (plan(w).await, Uuid::now_v7());
    sqlx::query(
        "INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day)
         VALUES ($1, $2, $3, 'month', 'active', '2027-01-01', '2027-02-01', 1)",
    )
    .bind(id)
    .bind(customer)
    .bind(plan)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

fn line(seller: Option<Uuid>, buyer: Uuid, reference: &str, net: i64) -> Line {
    let tax = if seller.is_none() {
        Tax::on(net, 1800, true).unwrap()
    } else {
        Tax::default()
    };
    Line {
        seller,
        buyer: Buyer::Reseller(buyer),
        kind: ChargeKind::Renewal,
        reference: reference.into(),
        description: "Plan".into(),
        period_start: Date::from_calendar_date(2027, Month::February, 1).unwrap(),
        period_end: Date::from_calendar_date(2027, Month::March, 1).unwrap(),
        net,
        tax,
        sac: None,
        seller_state: None,
        buyer_state: None,
    }
}

/// The reseller pays the master 1000, and the master pays the platform 590.
fn both(t: &Tree, reference: &str) -> Vec<Line> {
    // From the top down, although locks go from the bottom up.
    vec![
        line(None, t.master, reference, 500),
        line(Some(t.master), t.reseller, reference, 1000),
    ]
}

async fn book(w: &World, reseller: Uuid, kind: EntryKind, amount: i64, reference: &str) -> Posted {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let entry = Entry {
        kind,
        amount,
        reference,
        description: "Test",
        actor: None,
    };
    let posted = post(tx.conn(), reseller, &entry).await.unwrap();
    tx.commit().await.unwrap();
    posted
}

async fn charge_once(w: &World, subscription: Uuid, lines: &[Line]) -> Charged {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let result = charge(tx.conn(), subscription, lines, None).await.unwrap();
    if result == Charged::Done {
        tx.commit().await.unwrap();
    }
    result
}

pub async fn balance(w: &World, reseller: Uuid) -> i64 {
    sqlx::query_scalar("SELECT balance_minor FROM reseller.reseller_wallets WHERE reseller_id = $1")
        .bind(reseller)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// The ledger explains every balance, entry by entry.
pub async fn books_are_right(w: &World) {
    let wrong: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM reseller.reseller_wallets b
         WHERE balance_minor <> (SELECT coalesce(sum(credit_minor - debit_minor), 0)
                                 FROM reseller.wallet_ledger l WHERE l.reseller_id = b.reseller_id)",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(wrong, 0, "a balance differs from its ledger");
    let gaps: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (
             SELECT balance_before_minor - lag(balance_after_minor, 1, 0::bigint) OVER o AS jump,
                    sequence - row_number() OVER o AS gap
             FROM reseller.wallet_ledger WINDOW o AS (PARTITION BY reseller_id ORDER BY sequence)
         ) l WHERE jump <> 0 OR gap <> 0",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(gaps, 0, "the ledger has a gap");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_chain_goes_up_to_the_platform() {
    let w = World::new().await;
    let t = w.tree().await;
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let links: Vec<_> = chain(tx.conn(), t.customer)
        .await
        .unwrap()
        .into_iter()
        .map(|link| (link.seller, link.buyer))
        .collect();
    assert_eq!(
        links,
        [
            (Some(t.master), Buyer::Reseller(t.reseller)),
            (None, Buyer::Reseller(t.master)),
        ]
    );
    let direct = w.customer(None).await;
    let links = chain(tx.conn(), direct).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (links[0].seller, links[0].buyer),
        (None, Buyer::Customer(direct))
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn many_charges_at_once_never_exceed_balance_and_credit() {
    let w = World::new().await;
    let t = w.tree().await;
    let subscription = subscription(&w, t.customer).await;
    book(&w, t.reseller, EntryKind::ManualCredit, 100_000, "a").await;
    // Enough for 5 charges of 590, with 1000 of credit for one or two more.
    book(&w, t.master, EntryKind::TopUp, 3_000, "a").await;
    sqlx::query(
        "UPDATE reseller.reseller_wallets SET credit_limit_minor = 1000 WHERE reseller_id = $1",
    )
    .bind(t.master)
    .execute(&w.root)
    .await
    .unwrap();
    let charges = (0..20).map(|n| {
        let lines = both(&t, &format!("renewal:{n}"));
        let w = &w;
        async move { charge_once(w, subscription, &lines).await }
    });
    let results = futures_join(charges).await;
    let done = results.iter().filter(|&&r| r == Charged::Done).count();
    assert_eq!(done, 6);
    assert!(
        results
            .iter()
            .all(|r| [Charged::Done, Charged::Insufficient(t.master)].contains(r))
    );
    // A charge that failed at the master took nothing from the reseller.
    assert_eq!(balance(&w, t.master).await, 3_000 - 6 * 590);
    assert_eq!(balance(&w, t.reseller).await, 100_000 - 6 * 1000);
    books_are_right(&w).await;
}

/// How often PostgreSQL had to break a deadlock in this database.
pub async fn deadlocks(w: &World) -> i64 {
    sqlx::query_scalar("SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// Closes everything below this master, so that closing it comes to its wallet.
pub async fn nothing_below(w: &World, master: Uuid) {
    for sql in [
        "UPDATE customer.customers SET status = 'closed' WHERE reseller_id = $1 OR reseller_id IN
             (SELECT id FROM reseller.resellers WHERE parent_id = $1)",
        "UPDATE reseller.resellers SET status = 'closed' WHERE parent_id = $1",
    ] {
        sqlx::query(sql)
            .bind(master)
            .execute(&w.root)
            .await
            .unwrap();
    }
}

/// Runs all at the same time.
pub async fn futures_join<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = futures.map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|context| {
        for (future, output) in &mut pending {
            if output.is_none()
                && let std::task::Poll::Ready(value) = future.as_mut().poll(context)
            {
                *output = Some(value);
            }
        }
        if pending.iter().all(|(_, output)| output.is_some()) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    pending
        .into_iter()
        .filter_map(|(_, output)| output)
        .collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_same_charge_is_taken_once() {
    let w = World::new().await;
    let t = w.tree().await;
    let subscription = subscription(&w, t.customer).await;
    book(&w, t.reseller, EntryKind::ManualCredit, 10_000, "a").await;
    book(&w, t.master, EntryKind::ManualCredit, 10_000, "a").await;
    let same = (0..8).map(|_| {
        let lines = both(&t, "renewal:2027-02-01");
        let w = &w;
        async move { charge_once(w, subscription, &lines).await }
    });
    assert!(futures_join(same).await.iter().all(|&r| r == Charged::Done));
    assert_eq!(balance(&w, t.reseller).await, 9_000);
    assert_eq!(balance(&w, t.master).await, 9_410);
    books_are_right(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_kind_of_entry_has_its_own_limit() {
    let w = World::new().await;
    let t = w.tree().await;
    let wallet = t.reseller;
    assert_eq!(
        book(&w, wallet, EntryKind::TopUp, 500, "p1").await,
        Posted::Done
    );
    assert_eq!(
        book(&w, wallet, EntryKind::TopUp, 500, "p1").await,
        Posted::Repeated
    );
    sqlx::query(
        "UPDATE reseller.reseller_wallets SET credit_limit_minor = 1000 WHERE reseller_id = $1",
    )
    .bind(wallet)
    .execute(&w.root)
    .await
    .unwrap();
    // Credit is for buying, never for paying out.
    for (kind, amount, expected) in [
        (EntryKind::Refund, 501, Posted::Insufficient),
        (EntryKind::ManualDebit, 1501, Posted::Insufficient),
        (EntryKind::Charge, 1501, Posted::Insufficient),
        (EntryKind::Refund, 500, Posted::Done),
        (EntryKind::ManualDebit, 1000, Posted::Done),
        (EntryKind::Charge, 1, Posted::Insufficient),
        // The money is gone, whatever the limit says.
        (EntryKind::Dispute, 300, Posted::Done),
        (EntryKind::DisputeReturned, 300, Posted::Done),
        (EntryKind::RefundReturned, 500, Posted::Done),
    ] {
        assert_eq!(
            book(&w, wallet, kind, amount, "x").await,
            expected,
            "{kind:?}"
        );
    }
    assert_eq!(balance(&w, wallet).await, -500);
    books_are_right(&w).await;

    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let entry = Entry {
        kind: EntryKind::TopUp,
        amount: 501,
        reference: "p1",
        description: "Test",
        actor: None,
    };
    assert!(post(tx.conn(), wallet, &entry).await.is_err());
}

/// Not even the application itself can change a balance in another way.
#[tokio::test]
#[ignore = "needs services"]
async fn the_ledger_cannot_be_bypassed() {
    let w = World::new().await;
    let t = w.tree().await;
    book(&w, t.reseller, EntryKind::ManualCredit, 100, "a").await;
    for sql in [
        "UPDATE reseller.reseller_wallets SET balance_minor = 1000000",
        "INSERT INTO reseller.reseller_wallets (reseller_id, balance_minor)
             SELECT gen_random_uuid(), 5",
        "DELETE FROM reseller.wallet_ledger",
        "UPDATE reseller.wallet_ledger SET credit_minor = 1",
        "INSERT INTO reseller.wallet_ledger SELECT * FROM reseller.wallet_ledger",
        "UPDATE billing.charges SET net_minor = 0",
        "DELETE FROM billing.charges",
        "UPDATE billing.payments SET amount_minor = 1",
        "UPDATE billing.documents SET total_minor = 0",
        "DELETE FROM billing.document_items",
        "UPDATE billing.prices SET base_minor = 0",
        "UPDATE billing.plans SET mailboxes = 10000",
        "UPDATE billing.tax_settings SET rate_bp = 0",
    ] {
        let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
        let error = sqlx::query(sql).execute(tx.conn()).await.unwrap_err();
        assert!(
            error.to_string().contains("permission denied"),
            "{sql}: {error}"
        );
    }
    // Nor can anybody but the system use the one function.
    for scope in ["platform".to_owned(), format!("reseller:{}", t.master)] {
        let mut tx = w.app.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.scope', $1, true)")
            .bind(&scope)
            .execute(&mut *tx)
            .await
            .unwrap();
        let error = sqlx::query(
            "SELECT reseller.post_wallet_entry(gen_random_uuid(), $1, 'top_up', 5, 'x', 'x', NULL)",
        )
        .bind(t.reseller)
        .execute(&mut *tx)
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("system scope"),
            "{scope}: {error}"
        );
    }
}
