use sqlx::PgConnection;

use crate::{Scope, Tenant};

/// Who can help the people of a company that cannot open its portal: the name of the seller and
/// what it has entered as its contact, in words. For a transaction without tenant limits or
/// with those of somebody above the company.
pub async fn whom_to_ask(conn: &mut PgConnection, tenant: Tenant) -> Result<String, sqlx::Error> {
    let before = sqlx::query_scalar!(
        r#"SELECT coalesce(current_setting('app.scope', true), '') AS "scope!""#
    )
    .fetch_one(&mut *conn)
    .await?;
    enter(conn, &Scope::of(tenant, None).setting()).await?;
    let seller =
        sqlx::query!("SELECT name, email, phone, help_url FROM reseller.seller_of_scope()")
            .fetch_optional(&mut *conn)
            .await?;
    enter(conn, &before).await?;
    let Some(seller) = seller else {
        return Ok("your support".to_owned());
    };
    let ways = [seller.email, seller.phone, seller.help_url];
    let ways: Vec<String> = ways.into_iter().flatten().collect();
    Ok(in_words(seller.name, &ways))
}

fn in_words(name: Option<String>, ways: &[String]) -> String {
    let name = name.unwrap_or_else(|| "your support".to_owned());
    if ways.is_empty() {
        name
    } else {
        format!("{name} ({})", ways.join(", "))
    }
}

async fn enter(conn: &mut PgConnection, scope: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("SELECT set_config('app.scope', $1, true)", scope)
        .fetch_one(conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_entered_is_named() {
        let acme = || Some("Acme Mail".to_owned());
        let ways = ["help@acme.test", "+91 33 4000 1234"].map(str::to_owned);
        assert_eq!(
            in_words(acme(), &ways),
            "Acme Mail (help@acme.test, +91 33 4000 1234)"
        );
        assert_eq!(in_words(acme(), &[]), "Acme Mail");
        assert_eq!(in_words(None, &[]), "your support");
    }
}
