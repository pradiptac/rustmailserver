use sqlx::PgConnection;

/// Something wrong that only the process sees that looks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finding {
    /// Wallets whose balance is not the sum of their ledger.
    WalletsDiffer,
    /// The payment provider does not accept our key, so nothing can be paid online.
    PaymentKeyRefused,
}

impl Finding {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WalletsDiffer => "wallets_differ",
            Self::PaymentKeyRefused => "payment_key_refused",
        }
    }
}

/// Stores the result of looking. `found`: how many, 0 if all is well.
pub async fn report(
    conn: &mut PgConnection,
    finding: Finding,
    found: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO monitoring.findings AS f (name, found, since)
         VALUES ($1, $2, CASE WHEN $2::bigint > 0 THEN now() END)
         ON CONFLICT (name) DO UPDATE SET found = excluded.found, checked_at = now(),
             since = CASE WHEN $2::bigint > 0 THEN coalesce(f.since, now()) END",
        finding.as_str(),
        found
    )
    .execute(conn)
    .await?;
    Ok(())
}
