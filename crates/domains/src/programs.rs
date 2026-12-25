//! Optional DNS records with which mail programs find their servers (RFC 6186 and
//! RFC 8314). Good to have: nothing waits for them, and a domain without them is not
//! shown as faulty.
//!
//! Other programs ask `autoconfig.` and `autodiscover.` of the domain by HTTPS. The mail
//! server could answer, but only with a certificate for each of these names.

use resellermail_dns::{RecordPurpose, RecordState, RecordType};
use resellermail_rbac::{ScopedTx, SystemTx};
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DomainError, Record};

/// Only with encryption, and the better way to send first. IMAP and POP3 without it are
/// not offered, and no record says the same.
const SERVICES: [(&str, u16); 4] = [
    ("_imaps._tcp", 993),
    ("_pop3s._tcp", 995),
    ("_submissions._tcp", 465),
    ("_submission._tcp", 587),
];

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct RecommendedRecord {
    #[serde(rename = "type")]
    pub record_type: RecordType,
    pub name: String,
    /// Priority, weight, port and server.
    pub value: String,
    /// Absent until this value was checked.
    pub state: Option<RecordState>,
    /// What is published instead.
    pub found: Vec<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
}

/// Name and value, for the server in the record for receiving mail. So they follow it at
/// once when the domain moves or gets its permanent name.
pub(crate) fn wanted(domain: &str, mx: &str) -> Vec<(String, String)> {
    let Some((_, host)) = mx.split_once(' ') else {
        return Vec::new();
    };
    SERVICES
        .map(|(service, port)| (format!("{service}.{domain}"), format!("0 1 {port} {host}")))
        .into()
}

pub(crate) async fn recommended(
    tx: &mut ScopedTx,
    id: Uuid,
    domain: &str,
    records: &[Record],
) -> Result<Vec<RecommendedRecord>, DomainError> {
    let Some(mx) = records.iter().find(|r| r.purpose == RecordPurpose::Mx) else {
        return Ok(Vec::new());
    };
    let mut known = sqlx::query!(
        "SELECT name, value, state, found, checked_at FROM mail.program_dns_records
         WHERE domain_id = $1",
        id
    )
    .fetch_all(tx.conn())
    .await?;
    wanted(domain, &mx.value)
        .into_iter()
        .map(|(name, value)| {
            let known = known
                .iter()
                .position(|row| row.name == name && row.value == value)
                .map(|index| known.swap_remove(index));
            let state = known
                .as_ref()
                .map(|row| RecordState::parse(&row.state).ok_or(DomainError::Data("record state")));
            Ok(RecommendedRecord {
                record_type: RecordType::Srv,
                name,
                value,
                state: state.transpose()?,
                checked_at: known.as_ref().map(|row| row.checked_at),
                found: known.map(|row| row.found).unwrap_or_default(),
            })
        })
        .collect()
}

pub(crate) async fn store(
    tx: &mut SystemTx,
    (domain, customer): (Uuid, Uuid),
    (name, value): (&str, &str),
    (state, found): (RecordState, &[String]),
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO mail.program_dns_records (domain_id, customer_id, name, value, state, found)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (domain_id, name) DO UPDATE SET value = excluded.value,
             state = excluded.state, found = excluded.found, checked_at = now()",
        domain,
        customer,
        name,
        value,
        state.as_str(),
        found
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_name_the_server_that_receives_mail() {
        let records = wanted("example.com", "10 k3x.mail.example.net");
        assert_eq!(records.len(), 4);
        let sending = (
            "_submissions._tcp.example.com",
            "0 1 465 k3x.mail.example.net",
        );
        assert!(records.contains(&(sending.0.into(), sending.1.into())));
        assert!(wanted("example.com", "").is_empty());
    }
}
