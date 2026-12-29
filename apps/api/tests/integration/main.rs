//! Drives the whole router against real PostgreSQL and Redis servers.
//! Run with `scripts/test-integration.sh`; ignored by a plain `cargo test`.

// The lint exempts test functions but not the helpers they share.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod absences;
mod abuse;
mod api_keys;
mod backups;
mod brands;
mod charging;
mod clock;
mod conditions;
mod database;
mod database_upgrade;
mod documents;
mod domains;
mod email_queue;
mod erasure;
mod forget;
mod full;
mod groups;
mod handover;
mod imports;
mod imports_live;
mod imports_work;
mod internet;
mod keys;
mod locked;
mod lost_mail;
mod mail_log;
mod mail_names;
mod mail_nodes;
mod mailbox_links;
mod mailbox_security;
mod mailboxes;
mod mailboxes_bulk;
mod matrix;
mod monitoring;
mod moves;
mod moves_live;
mod moves_storm;
mod new_addresses;
mod old_mail;
mod overview;
mod own_data;
mod payments;
mod plans;
mod razorpay;
mod recovery;
mod redis_away;
mod renewals;
mod second_domains;
mod sending;
mod servers;
mod sign_in;
mod sign_in_countries;
mod sign_in_rules;
mod staff;
mod subscriptions;
mod support;
mod tenants;
mod two_servers;
mod usage;
mod users;
mod wallets;
mod world;
