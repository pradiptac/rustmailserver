//! Domain primitives shared by every crate. No I/O.

mod csv_file;
mod refusal;

pub use csv_file::{CsvError, CsvFile, LINES_AT_ONCE, harmless, megabytes};
pub use refusal::{Refusal, RefusalKind, storage_words};

use std::net::IpAddr;

/// Declares a UUID newtype so IDs of different entities cannot be mixed up.
macro_rules! typed_id {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $name(uuid::Uuid);

        impl $name {
            /// Creates a time-ordered (UUIDv7) identifier.
            pub fn new() -> Self {
                Self(uuid::Uuid::now_v7())
            }
            pub const fn from_uuid(id: uuid::Uuid) -> Self {
                Self(id)
            }
            pub const fn as_uuid(self) -> uuid::Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                s.parse().map(Self)
            }
        }
    )+};
}

typed_id!(
    UserId, SessionId, ApiKeyId, ResellerId, CustomerId, DomainId, MailboxId, MailNodeId
);

/// Who sent a request, as far as the network tells. For the audit trail.
#[derive(Clone, Debug)]
pub struct Client {
    pub ip: IpAddr,
    pub user_agent: String,
    pub request_id: Option<String>,
}

/// One page of a list. IDs are time-ordered, so the last ID is the cursor.
#[derive(Clone, Copy, Debug)]
pub struct PageRequest {
    pub limit: i64,
    pub before: Option<uuid::Uuid>,
}

#[derive(Clone, Debug)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<uuid::Uuid>,
}

impl<T> Page<T> {
    /// `rows` were queried with `limit + 1` to learn whether more follow.
    pub fn from_rows(mut rows: Vec<T>, limit: i64, id: impl Fn(&T) -> uuid::Uuid) -> Self {
        let limit = usize::try_from(limit).unwrap_or(0);
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next = if more { rows.last().map(id) } else { None };
        Self { items: rows, next }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_through_text() {
        let id = DomainId::new();
        assert_eq!(id.to_string().parse::<DomainId>().unwrap(), id);
    }

    #[test]
    fn rejects_malformed_ids() {
        assert!("not-a-uuid".parse::<CustomerId>().is_err());
    }
}
