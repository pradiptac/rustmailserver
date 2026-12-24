//! Adapter between ResellerMail and a mail server.
//!
//! [`MailEngine`] is the contract the platform relies on; [`StalwartEngine`]
//! implements it with Stalwart's documented JMAP management objects
//! (`urn:stalwart:jmap`), verified against v1.3.2.
//!
//! [`MailQueue`] covers the messages waiting for delivery. It is separate
//! because it uses other, narrower keys.
//!
//! [`Mover`] carries a domain from one server to another.
//!
//! This crate knows nothing about resellers, customers or billing. Callers
//! must check ownership before they call it.

mod client;
mod dns;
mod engine;
mod error;
mod mover;
mod queue;
mod stalwart;

pub use dns::DnsRecord;
pub use engine::*;
pub use error::MailError;
pub use mover::*;
pub use queue::*;
pub use stalwart::StalwartEngine;
