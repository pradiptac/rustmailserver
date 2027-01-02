//! Adapter between ResellerMail and a mail server.
//!
//! [`MailEngine`] is the contract the platform relies on; [`StalwartEngine`]
//! implements it with Stalwart's documented JMAP management objects
//! (`urn:stalwart:jmap`), verified against v1.3.2.
//!
//! [`MailQueue`] covers the messages waiting for delivery. It is separate
//! because it uses other, narrower keys.
//!
//! [`MailReports`] are complaints and DMARC figures that others sent us.
//!
//! [`Mover`] carries a domain from one server to another; [`StalwartMovers`]
//! implements it with keys that are far more powerful than those of the other
//! two. Only the moving process may have them.
//!
//! [`LostMailbox`] brings lost mail back from a copy of the server, with keys that the
//! same powerful ones make and that can only add.
//!
//! [`Importer`] adds old mail from other providers, with a key that can add and search mail,
//! but not open, change or delete it.
//!
//! [`OldMail`] copies what is in the closed mailbox of somebody who left into a shared one.
//! [`Absences`] sets the automatic reply of a mailbox, with a key that can do nothing else.
//!
//! [`Owners`] does what the owner of a mailbox does himself on our page, with his password.
//!
//! This crate knows nothing about resellers, customers or billing. Callers
//! must check ownership before they call it.

mod absence;
mod client;
mod company;
mod dns;
mod engine;
mod error;
mod groups;
mod handover;
mod importer;
mod importing;
mod lost;
mod mover;
mod moving;
mod owner;
mod phones;
mod queue;
mod reports;
mod stalwart;
mod unconfirmed;

pub use absence::*;
pub use company::{DomainRules, MOST_RULE_BYTES, NameAction, RuleEntries, SpamFilter, Supervised};
pub use dns::DnsRecord;
pub use engine::*;
pub use error::MailError;
pub use handover::*;
pub use importer::*;
pub use importing::{ImportNode, StalwartImporters, fit_to_import};
pub use lost::*;
pub use mover::*;
pub use moving::{MoveNode, StalwartLostMailbox, StalwartMovers};
pub use owner::*;
pub use phones::EnginePhone;
pub use queue::*;
pub use reports::*;
pub use stalwart::StalwartEngine;
pub use unconfirmed::Unconfirmed;
