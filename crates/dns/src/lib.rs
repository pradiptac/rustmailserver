//! DNS records that customers publish for their domains: looking them up,
//! judging them, and setting them at Cloudflare.
//!
//! [`Resolver`] asks two independent public resolvers over HTTPS and never
//! contacts a server that a customer names. [`Cloudflare`] works with a token
//! that the customer hands over for one call; nothing here stores it. For the
//! platform's own zone it uses that of the settings. [`NearResolver`] asks a resolver of ours,
//! for blocklists.
//!
//! This crate knows nothing about resellers or customers. Callers must check
//! ownership before they call it.

mod cloudflare;
mod error;
mod http;
mod judge;
mod near;
mod own;
mod record;
mod resolver;
mod text;

pub use cloudflare::{CLOUDFLARE_API, Change, ChangeAction, Cloudflare, Known, MAX_LABELS, Plan};
pub use error::{CloudflareError, DnsError};
pub use near::NearResolver;
pub use own::{OwnEntry, OwnType, Placed, Placement};
pub use record::{ExpectedRecord, Finding, RecordPurpose, RecordState, RecordType};
pub use resolver::{DnsSettings, Resolver};
