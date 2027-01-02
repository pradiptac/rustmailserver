//! Everything the platform stores about a customer, as JSON for whoever asks for their data.

use std::io::Write;

use futures_util::TryStreamExt;
use resellermail_audit::{Action, Event, record};
use resellermail_core::CustomerId;
use resellermail_rbac::{Db, Tenant};
use serde_json::json;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("there is no customer with this ID")]
    NotFound,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("cannot write: {0}")]
    Write(#[from] std::io::Error),
}

/// Each names its columns, so that a new secret does not get in by itself. `$1` is the
/// customer. Not here: hashes and secrets, and what the platform notes about abuse for itself.
const PARTS: [(&str, &str); 49] = [
    (
        "customer",
        "SELECT id, name, contact_email, contact_phone, status, suspension_reason,
                sending_blocked_at, mailbox_password_help, erased_at, created_at, updated_at
         FROM customer.customers WHERE id = $1",
    ),
    (
        "billing_profile",
        "SELECT legal_name, address, state_code, gstin, updated_at
         FROM billing.profiles WHERE customer_id = $1",
    ),
    (
        "former_billing_profiles",
        "SELECT v.legal_name, v.address, v.state_code, v.gstin, v.created_at
         FROM billing.profile_versions v JOIN billing.profiles p ON p.id = v.profile_id
         WHERE p.customer_id = $1 ORDER BY v.created_at",
    ),
    (
        "users",
        "SELECT u.id, u.email, u.display_name, u.status, u.created_at, u.password_changed_at,
                u.last_sign_in_at,
                ARRAY(SELECT r.role FROM identity.user_roles r WHERE r.user_id = u.id) AS roles,
                ARRAY(SELECT p.permission FROM identity.user_permissions p
                      WHERE p.user_id = u.id) AS permissions,
                (SELECT m.confirmed_at FROM identity.mfa_settings m
                 WHERE m.user_id = u.id) AS two_step_since
         FROM identity.users u WHERE u.customer_id = $1 ORDER BY u.id",
    ),
    (
        "rules_for_signing_in",
        "SELECT portal_two_step_from, portal_networks, mailbox_two_step_days, mailbox_networks,
                active_sync, updated_at
         FROM customer.sign_in_rules WHERE customer_id = $1",
    ),
    (
        "sessions",
        "SELECT s.id, s.user_id, s.ip, s.user_agent, s.created_at, s.last_seen_at, s.expires_at,
                s.revoked_at
         FROM identity.user_sessions s JOIN identity.users u ON u.id = s.user_id
         WHERE u.customer_id = $1 ORDER BY s.id",
    ),
    (
        "sign_ins",
        "SELECT h.user_id, h.outcome, h.ip, h.user_agent, h.created_at
         FROM identity.login_history h JOIN identity.users u ON u.id = h.user_id
         WHERE u.customer_id = $1 ORDER BY h.id",
    ),
    (
        "emails_to_users",
        "SELECT e.user_id, e.status, e.created_at, e.finished_at
         FROM identity.outgoing_emails e JOIN identity.users u ON u.id = e.user_id
         WHERE u.customer_id = $1 ORDER BY e.id",
    ),
    (
        "api_keys",
        "SELECT k.id, k.user_id, k.name, k.permissions, k.networks, k.created_at, k.expires_at,
                k.last_used_at, k.revoked_at
         FROM identity.api_keys k JOIN identity.users u ON u.id = k.user_id
         WHERE u.customer_id = $1 ORDER BY k.id",
    ),
    (
        "domains",
        "SELECT id, name, status, suspension_reason, created_at, verified_at, sending_since,
                deleted_at
         FROM mail.domains WHERE customer_id = $1 ORDER BY id",
    ),
    (
        "dns_records_for_mail_programs",
        "SELECT domain_id, name, value, state, found, checked_at
         FROM mail.program_dns_records WHERE customer_id = $1 ORDER BY domain_id, name",
    ),
    (
        "mailboxes",
        "SELECT m.id, m.kind, m.domain_id, m.local_part, m.display_name, m.status, m.suspension_reason,
                m.quota_bytes, m.used_bytes, m.allow_imap, m.allow_pop3, m.allow_manage_sieve,
                m.allow_dav, m.allow_active_sync, m.two_step_due_at, m.two_step_exempt, m.two_step_locked, m.networks_exempt, m.inside_only,
                m.allow_sending, m.two_step, m.sending_blocked_at, m.password_changed_at,
                m.awaiting_password, m.invited_to, m.invitation_expires_at,
                m.created_at, m.deleted_at,
                ARRAY(SELECT a.local_part FROM mail.addresses a
                      WHERE a.mailbox_id = m.id AND a.alias ORDER BY 1) AS aliases
         FROM mail.mailboxes m WHERE m.customer_id = $1 ORDER BY m.id",
    ),
    (
        "mail_rules",
        "SELECT footer, footer_everywhere, blocked_files, names_action, spam, changed_at
         FROM mail.rules WHERE customer_id = $1",
    ),
    (
        "blocked_and_allowed_senders",
        "SELECT sender, kind, created_at FROM mail.rule_senders
         WHERE customer_id = $1 ORDER BY kind, sender",
    ),
    (
        "protected_names",
        "SELECT name, allowed FROM mail.rule_names WHERE customer_id = $1 ORDER BY position",
    ),
    (
        "copies_for_supervisors",
        "SELECT mailbox_id, to_mailbox_id, incoming, outgoing, created_at FROM mail.rule_copies
         WHERE customer_id = $1 ORDER BY mailbox_id, to_mailbox_id",
    ),
    (
        "automatic_replies",
        "SELECT mailbox_id, state, subject, body AS text, starts_at, ends_at, replace_filters, set_at,
                ended_at, ended_by
         FROM mail.mailbox_absences WHERE customer_id = $1 ORDER BY mailbox_id",
    ),
    (
        "former_names_of_mailboxes",
        "SELECT mailbox_id, domain_id, local_part, alias, reason, until
         FROM mail.former_names WHERE customer_id = $1 ORDER BY mailbox_id, until, local_part",
    ),
    (
        "mailboxes_handed_over",
        "SELECT mailbox_id, shared_id, requested_at, folder, old_mail, copied, total, finished_at
         FROM mail.handovers WHERE customer_id = $1 ORDER BY mailbox_id",
    ),
    (
        "forwarding_addresses",
        "SELECT id, kind, domain_id, local_part, destinations, everyone, internal_only, automatic, status, created_at, deleted_at
         FROM mail.mail_forwarders WHERE customer_id = $1 ORDER BY id",
    ),
    (
        "outside_addresses_of_mailboxes",
        "SELECT mailbox_id, email, confirmed_at, usable_from, former_email
         FROM mail.mailbox_recovery WHERE customer_id = $1 ORDER BY mailbox_id",
    ),
    (
        "links_for_mailboxes",
        "SELECT mailbox_id, purpose, email, network, created_at, expires_at, used_at
         FROM mail.mailbox_links WHERE customer_id = $1 ORDER BY created_at, mailbox_id",
    ),
    (
        "phones_of_mailboxes",
        "SELECT mailbox_id, phones, checked_at
         FROM mail.mailbox_phones WHERE customer_id = $1 ORDER BY mailbox_id",
    ),
    (
        "two_step_sign_in_of_mailboxes",
        "SELECT m.id AS mailbox_id, m.two_step_reminded_at,
                (SELECT count(*) FROM mail.mailbox_recovery_codes c
                 WHERE c.mailbox_id = m.id AND c.used_at IS NULL) AS recovery_codes_left
         FROM mail.mailboxes m WHERE m.customer_id = $1 ORDER BY m.id",
    ),
    (
        "emails_to_mailbox_owners",
        "SELECT status, created_at, finished_at
         FROM identity.outgoing_emails WHERE customer_id = $1 ORDER BY id",
    ),
    (
        "members_of_shared_mailboxes",
        "SELECT mailbox_id, member_id FROM mail.mailbox_members
         WHERE customer_id = $1 ORDER BY mailbox_id, member_id",
    ),
    (
        "members_of_lists",
        "SELECT forwarder_id AS list_id, mailbox_id FROM mail.list_members
         WHERE customer_id = $1 ORDER BY forwarder_id, mailbox_id",
    ),
    (
        "sending_per_hour",
        "SELECT mailbox_id, hour, messages, recipients, refused, unknown, sign_ins,
                failed_sign_ins
         FROM abuse.sending_counts WHERE customer_id = $1 ORDER BY mailbox_id, hour",
    ),
    (
        "networks_of_sign_ins",
        "SELECT mailbox_id, day, network, sign_ins
         FROM abuse.sign_in_networks WHERE customer_id = $1 ORDER BY mailbox_id, day",
    ),
    // The other customers of the same mail server are not named here: a row only has what
    // concerns this one. What a server passed on to the new server of a domain is there again.
    (
        "mail_log",
        "SELECT holder_id AS mailbox_or_list, direction, sender, recipient, list, automatic,
                CASE WHEN state IN ('waiting', 'delayed')
                     THEN trace.state_now(mail_node_id, id, day, state, next_try)
                     ELSE state END AS state,
                changed_at, size, other_server, reason, code, answer
         FROM trace.deliveries
         WHERE customer_id = $1 AND NOT (direction = 'received' AND other_server IS TRUE) ORDER BY id",
    ),
    (
        "sign_ins_to_mailboxes",
        "SELECT mailbox_id, day, way, result, host(address) AS address, app_password, count,
                first_at, last_at
         FROM trace.sign_ins WHERE customer_id = $1 ORDER BY mailbox_id, first_at",
    ),
    (
        "countries_of_sign_ins",
        "SELECT mailbox_id, country, first_at, last_at FROM trace.sign_in_countries
         WHERE customer_id = $1 ORDER BY mailbox_id, country",
    ),
    (
        "refused_because_of_their_network",
        "SELECT mailbox_id, way, count, since, last_at, told_at FROM trace.wrong_networks
         WHERE customer_id = $1 ORDER BY mailbox_id",
    ),
    (
        "addresses_with_many_refusals",
        "SELECT hour, host(address) AS address, count, networks, last_at, told_at
         FROM trace.refused_addresses WHERE customer_id = $1 ORDER BY hour, address",
    ),
    (
        "mail_to_unknown_addresses",
        "SELECT domain_id, day, address, host(server) AS server, count, last_at
         FROM trace.unknown_recipients WHERE customer_id = $1 ORDER BY domain_id, day, address",
    ),
    (
        "blocks_of_sending",
        "SELECT id, mailbox_id, kind, severity, state, signs, opened_at, closed_at
         FROM abuse.cases WHERE customer_id = $1 ORDER BY id",
    ),
    (
        "subscriptions",
        "SELECT s.id, p.name AS plan, s.interval, s.extra_mailboxes, s.status, s.period_start,
                s.period_end, s.created_at, s.ended_at
         FROM billing.subscriptions s JOIN billing.plans p ON p.id = s.plan_id
         WHERE s.customer_id = $1 ORDER BY s.id",
    ),
    (
        "plan_from_another_portal",
        "SELECT p.name AS plan, g.mailboxes, g.storage_bytes, g.created_at, g.updated_at
         FROM billing.given_plans g JOIN billing.plans p ON p.id = g.plan_id
         WHERE g.customer_id = $1",
    ),
    (
        "invoices",
        "SELECT d.id, d.kind, d.number, d.issued_on, d.buyer, d.seller, d.currency, d.net_minor,
                d.cgst_minor, d.sgst_minor, d.igst_minor, d.total_minor, d.reason,
                (SELECT jsonb_agg(jsonb_build_object('description', i.description,
                            'net_minor', i.net_minor) ORDER BY i.position)
                 FROM billing.document_items i WHERE i.document_id = d.id) AS items
         FROM billing.documents d WHERE d.buyer_customer_id = $1 ORDER BY d.id",
    ),
    (
        "payments",
        "SELECT id, provider, provider_payment_id, amount_minor, currency, outcome, created_at
         FROM billing.payments WHERE buyer_customer_id = $1 ORDER BY id",
    ),
    (
        "refunds",
        "SELECT r.id, r.payment_id, r.amount_minor, r.status, r.created_at, r.finished_at
         FROM billing.refunds r JOIN billing.payments p ON p.id = r.payment_id
         WHERE p.buyer_customer_id = $1 ORDER BY r.id",
    ),
    (
        "usage_per_day",
        "SELECT day, domains, mailboxes, storage_used_bytes, storage_booked_bytes, messages_sent
         FROM tenant.usage_daily WHERE customer_id = $1 ORDER BY day",
    ),
    (
        "storage_per_mailbox",
        "SELECT mailbox_id, day, used_bytes, quota_bytes
         FROM mail.mailbox_usage_snapshots WHERE customer_id = $1 ORDER BY mailbox_id, day",
    ),
    (
        "visits_of_support",
        "SELECT created_at, expires_at, ended_at, reason
         FROM identity.support_grants WHERE customer_id = $1 ORDER BY id",
    ),
    // Whoever of the platform or the reseller did something is shown to the customer in the
    // portal as well, but their network address is their own.
    (
        "audit_log",
        "SELECT a.created_at, a.action, a.actor_user_id, a.resource_type, a.resource_id, a.detail,
                CASE WHEN u.customer_id = $1 THEN a.ip END AS ip
         FROM audit.audit_logs a LEFT JOIN identity.users u ON u.id = a.actor_user_id
         WHERE a.customer_id = $1 ORDER BY a.id",
    ),
    // Without the passwords and what the worker notes about single messages.
    (
        "mail_imports",
        "SELECT j.id, d.name AS domain, j.provider, j.protocol, j.host, j.port, j.microsoft_tenant,
                j.hold_days, j.include_junk, j.include_trash, j.state, j.created_by, j.created_at,
                j.started_at, j.switched_at, j.ended_at
         FROM imports.jobs j JOIN mail.domains d ON d.id = j.domain_id
         WHERE j.customer_id = $1 ORDER BY j.id",
    ),
    (
        "mail_import_mailboxes",
        "SELECT i.id, i.job_id, i.mailbox_id, i.source_user, i.state, i.problem, i.found_messages,
                i.found_bytes, i.copied_messages, i.copied_bytes, i.known_messages,
                i.failed_messages, i.held_messages, i.created_at, i.ended_at
         FROM imports.mailboxes i WHERE i.customer_id = $1 ORDER BY i.id",
    ),
    (
        "mail_import_failures",
        "SELECT f.import_mailbox_id, o.path AS folder, f.sent_at, f.bytes, f.kind, f.created_at
         FROM imports.failures f JOIN imports.folders o ON o.id = f.folder_id
         WHERE f.customer_id = $1 ORDER BY f.created_at, f.id",
    ),
    (
        "microsoft_tenants",
        "SELECT tenant, consented_at, consented_by FROM imports.microsoft_tenants
         WHERE customer_id = $1 ORDER BY consented_at",
    ),
];

/// Writes one JSON object with a list for each kind of record. Mail itself is not in it:
/// its owner reads it with any mail program. Leaves an audit entry.
pub async fn export_customer(
    db: &Db,
    id: Uuid,
    out: &mut (impl Write + Send),
) -> Result<(), ExportError> {
    let mut tx = db.begin_system().await?;
    // Everything of a large customer takes longer than a request may.
    sqlx::query!("SET LOCAL statement_timeout = 0")
        .execute(tx.conn())
        .await?;
    let known = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM customer.customers WHERE id = $1) AS "known!""#,
        id
    )
    .fetch_one(tx.conn())
    .await?;
    if !known {
        return Err(ExportError::NotFound);
    }
    let event = Event {
        action: Action::CustomerExported,
        actor: None,
        resource: ("customer", id),
        tenant: Tenant::Customer(CustomerId::from_uuid(id)),
        client: None,
        detail: json!({}),
    };
    record(tx.conn(), event).await?;
    write!(out, "{{\"format\": 1")?;
    for (name, sql) in PARTS {
        write!(out, ",\n\"{name}\": [")?;
        // One row at a time, so that the size does not matter.
        let sql = sqlx::AssertSqlSafe(format!("SELECT row_to_json(part)::text FROM ({sql}) part"));
        let mut rows = sqlx::query_scalar::<_, String>(sql)
            .bind(id)
            .fetch(tx.conn());
        let mut before = "\n";
        while let Some(row) = rows.try_next().await? {
            write!(out, "{before}{row}")?;
            before = ",\n";
        }
        write!(out, "]")?;
    }
    writeln!(out, "\n}}")?;
    out.flush()?;
    tx.commit().await?;
    Ok(())
}
