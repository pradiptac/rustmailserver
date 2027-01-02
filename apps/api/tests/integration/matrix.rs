//! The acceptance test of the tenant boundary. Every route of the OpenAPI
//! document must be listed here; a new route without an entry fails the test.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    internet::{TOKEN, ZONE},
    world::{Home, PASSWORD, Reply, Tree, User, World, random_ip},
};

/// What an ID names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    User,
    Reseller,
    Customer,
    MailNode,
    MailMove,
    Domain,
    /// Of a person or shared.
    Mailbox,
    Shared,
    /// Also a list.
    Forwarder,
    List,
    Import,
    /// Of old mail.
    MailImport,
    MicrosoftTenant,
    TopUp,
    PaymentRequest,
    Payment,
    /// A reseller or a customer.
    Tenant,
    Document,
    ApiKey,
    Plan,
    Price,
    Subscription,
    SupportGrant,
    AbuseCase,
}

enum Access {
    /// Reachable without a session.
    Public,
    /// Any session, also one that still waits for the second factor.
    AnyStage,
    /// Any complete session; concerns only the caller.
    Own,
    /// The caller's own session in the path.
    OwnSession,
    Permission,
    /// Needs this permission and names something of this kind in the path.
    On(Kind, &'static str, Value),
}
use Access::{AnyStage, On, Own, OwnSession, Permission, Public};

/// Placeholders in paths and bodies: `{id}` is the ID under test, `{home}` the
/// caller's own reseller, `{own}` a customer of the caller, `{new}` is unique,
/// `{message}` a message in the mail queue, `{plan}` something the caller can buy.
fn routes() -> BTreeMap<&'static str, Access> {
    use Kind::{
        AbuseCase, ApiKey, Customer, Document, Domain, Forwarder, Import, List, MailImport,
        MailMove, MailNode, Mailbox, MicrosoftTenant, Payment, PaymentRequest, Plan, Price,
        Reseller, Shared, Subscription, SupportGrant, Tenant, TopUp, User,
    };
    let none = Value::Null;
    let name = json!({"name": "Changed"});
    let reason = json!({"reason": "admin"});
    let no_rules = json!({"two_step": "optional", "networks": []});
    let some_of_it = json!({"mailboxes": 1, "storage_bytes": 1});
    BTreeMap::from([
        ("GET /health/live", Public),
        ("GET /health/ready", Public),
        ("POST /api/v1/auth/login", Public),
        ("POST /api/v1/auth/refresh", Public), // cookie and origin instead
        ("POST /api/v1/auth/password/forgot", Public),
        ("POST /api/v1/auth/password/reset", Public),
        ("POST /api/v1/auth/invitation/accept", Public),
        ("POST /api/v1/auth/email/confirm", Public),
        ("POST /api/v1/auth/mfa/verify", AnyStage),
        ("POST /api/v1/auth/logout", AnyStage),
        ("GET /api/v1/me", AnyStage),
        ("PATCH /api/v1/me", Own),
        ("POST /api/v1/me/email", Own),
        ("GET /api/v1/me/tenant", Own),
        ("PATCH /api/v1/me/tenant", Own),
        // Refused only without any of the permissions, which leaves blocks out.
        ("GET /api/v1/summary", Own),
        ("GET /api/v1/search", Own),
        ("POST /api/v1/me/mfa/setup", AnyStage),
        ("POST /api/v1/me/mfa/setup/email-code", AnyStage),
        ("POST /api/v1/me/mfa/confirm", AnyStage),
        ("GET /api/v1/me/sessions", Own),
        ("DELETE /api/v1/me/sessions", Own),
        ("DELETE /api/v1/me/sessions/{id}", OwnSession),
        ("GET /api/v1/me/login-history", Own),
        ("GET /api/v1/me/brand", Own),
        ("GET /api/v1/me/support", Own),
        ("GET /api/v1/me/support-contact", Permission),
        ("PUT /api/v1/me/support-contact", Permission),
        ("GET /api/v1/subdomains", Permission),
        ("GET /api/v1/brand", Public),
        ("GET /api/v1/brand/logo/{hash}", Public),
        (
            "GET /api/v1/brands/{id}",
            On(Reseller, "branding:manage", none.clone()),
        ),
        (
            "PUT /api/v1/brands/{id}",
            On(
                Reseller,
                "branding:manage",
                json!({"name": "B {new}", "color": "#123456", "subdomain": null}),
            ),
        ),
        // Sent as a file.
        (
            "PUT /api/v1/brands/{id}/logo",
            On(Reseller, "branding:manage", none.clone()),
        ),
        (
            "DELETE /api/v1/brands/{id}/logo",
            On(Reseller, "branding:manage", none.clone()),
        ),
        (
            "POST /api/v1/brands/{id}/block",
            On(Reseller, PLATFORM_BRANDS, json!({"reason": "R"})),
        ),
        (
            "DELETE /api/v1/brands/{id}/block",
            On(Reseller, PLATFORM_BRANDS, none.clone()),
        ),
        ("POST /api/v1/me/password", Own),
        ("POST /api/v1/me/mfa/disable", Own),
        ("POST /api/v1/me/mfa/recovery-codes", Own),
        ("GET /api/v1/audit-logs", Permission),
        ("GET /api/v1/users", Permission),
        ("POST /api/v1/users", Permission),
        ("GET /api/v1/roles", Permission),
        ("GET /api/v1/wallets", Permission),
        ("GET /api/v1/aliases", Permission),
        ("GET /api/v1/resellers", Permission),
        ("POST /api/v1/resellers", Permission),
        ("GET /api/v1/customers", Permission),
        ("POST /api/v1/customers", Permission),
        (
            "GET /api/v1/users/{id}",
            On(User, "users:read", none.clone()),
        ),
        (
            "PATCH /api/v1/users/{id}",
            On(User, "users:manage", json!({"display_name": "Changed"})),
        ),
        (
            "DELETE /api/v1/users/{id}",
            On(User, "users:manage", none.clone()),
        ),
        (
            "PUT /api/v1/users/{id}/role",
            On(User, "users:manage", json!({"role": "CUSTOMER_STAFF"})),
        ),
        (
            "GET /api/v1/users/{id}/permissions",
            On(User, "users:read", none.clone()),
        ),
        (
            "PUT /api/v1/users/{id}/permissions",
            On(
                User,
                "users:manage",
                json!({"permissions": ["customers:manage"]}),
            ),
        ),
        (
            "POST /api/v1/users/{id}/block",
            On(User, "users:manage", none.clone()),
        ),
        (
            "POST /api/v1/users/{id}/restore",
            On(User, "users:manage", none.clone()),
        ),
        (
            "POST /api/v1/users/{id}/invitation",
            On(User, "users:manage", none.clone()),
        ),
        (
            "POST /api/v1/users/{id}/mfa/reset",
            On(User, "users:support", none.clone()),
        ),
        (
            "DELETE /api/v1/users/{id}/sessions",
            On(User, "users:support", none.clone()),
        ),
        (
            "GET /api/v1/resellers/{id}",
            On(Reseller, "resellers:read", none.clone()),
        ),
        (
            "PATCH /api/v1/resellers/{id}",
            On(Reseller, "resellers:manage", name.clone()),
        ),
        (
            "POST /api/v1/resellers/{id}/suspend",
            On(Reseller, "resellers:manage", reason.clone()),
        ),
        (
            "POST /api/v1/resellers/{id}/restore",
            On(Reseller, "resellers:manage", none.clone()),
        ),
        (
            "POST /api/v1/resellers/{id}/close",
            On(Reseller, "resellers:manage", none.clone()),
        ),
        (
            "GET /api/v1/customers/{id}",
            On(Customer, "customers:read", none.clone()),
        ),
        (
            "PATCH /api/v1/customers/{id}",
            On(Customer, "customers:manage", name),
        ),
        (
            "POST /api/v1/customers/{id}/suspend",
            On(Customer, "customers:manage", reason.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/restore",
            On(Customer, "customers:manage", none.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/close",
            On(Customer, "customers:manage", none.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/erase",
            On(
                Customer,
                "customers:manage",
                json!({"name": "A name", "reason": "The customer asked for it"}),
            ),
        ),
        (
            "POST /api/v1/customers/{id}/move",
            On(Customer, "customers:manage", json!({"reseller": "{home}"})),
        ),
        (
            "GET /api/v1/customers/{id}/plan",
            On(Customer, "customers:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/plan",
            On(
                Customer,
                "plans:assign",
                json!({"plan": "{plan}", "extra_mailboxes": 1}),
            ),
        ),
        (
            "DELETE /api/v1/customers/{id}/plan",
            On(Customer, "plans:assign", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/billing-block",
            On(Customer, "plans:assign", none.clone()),
        ),
        (
            "DELETE /api/v1/customers/{id}/billing-block",
            On(Customer, "plans:assign", none.clone()),
        ),
        (
            "PUT /api/v1/resellers/{id}/billing-block",
            On(Reseller, "plans:assign", none.clone()),
        ),
        (
            "DELETE /api/v1/resellers/{id}/billing-block",
            On(Reseller, "plans:assign", none.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/first-administrator",
            On(
                Customer,
                "plans:assign",
                json!({"email": "{new}@example.com"}),
            ),
        ),
        (
            "POST /api/v1/resellers/{id}/first-administrator",
            On(
                Reseller,
                "plans:assign",
                json!({"email": "{new}@example.com"}),
            ),
        ),
        (
            "GET /api/v1/resellers/{id}/total",
            On(Reseller, "resellers:read", none.clone()),
        ),
        (
            "PUT /api/v1/resellers/{id}/total",
            On(Reseller, "resellers:manage", some_of_it.clone()),
        ),
        (
            "DELETE /api/v1/resellers/{id}/total",
            On(Reseller, "resellers:manage", none.clone()),
        ),
        (
            "GET /api/v1/resellers/{id}/shares",
            On(Reseller, "customers:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/share",
            On(Customer, "customers:manage", some_of_it),
        ),
        (
            "DELETE /api/v1/customers/{id}/share",
            On(Customer, "customers:manage", none.clone()),
        ),
        (
            "GET /api/v1/customers/{id}/sign-in-rules/portal",
            On(Customer, "users:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/sign-in-rules/portal",
            On(Customer, "users:manage", no_rules.clone()),
        ),
        (
            "GET /api/v1/resellers/{id}/sign-in-rules/portal",
            On(Reseller, "users:read", none.clone()),
        ),
        (
            "PUT /api/v1/resellers/{id}/sign-in-rules/portal",
            On(Reseller, "users:manage", no_rules),
        ),
        ("GET /api/v1/mail-names", Permission),
        ("GET /api/v1/service-alerts", Permission),
        ("GET /api/v1/monitoring/figures", Permission),
        ("GET /api/v1/backups", Permission),
        ("GET /api/v1/backup-jobs", Permission),
        ("GET /api/v1/mail-nodes", Permission),
        (
            "GET /api/v1/mail-nodes/{id}",
            On(MailNode, "mail-nodes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/mail-nodes/{id}",
            On(MailNode, "mail-nodes:manage", json!({"region": "x"})),
        ),
        (
            "DELETE /api/v1/mail-nodes/{id}",
            On(MailNode, "mail-nodes:manage", none.clone()),
        ),
        (
            "GET /api/v1/mail-nodes/{id}/queue",
            On(MailNode, "mail-queue:manage", none.clone()),
        ),
        (
            "POST /api/v1/mail-nodes/{id}/queue/{message}/retry",
            On(MailNode, "mail-queue:manage", none.clone()),
        ),
        (
            "DELETE /api/v1/mail-nodes/{id}/queue/{message}",
            On(MailNode, "mail-queue:manage", none.clone()),
        ),
        (
            "POST /api/v1/mail-nodes/{id}/drain",
            On(
                MailNode,
                "mail-nodes:manage",
                json!({"mail_nodes": [Uuid::nil()], "close_at": "2100-01-01T00:00:00Z",
                    "per_day": 5}),
            ),
        ),
        ("GET /api/v1/mail-moves", Permission),
        (
            "POST /api/v1/mail-moves",
            On(
                Domain,
                "mail-nodes:manage",
                json!({"domain": "{id}", "mail_node": Uuid::nil(),
                    "close_at": "2100-01-01T00:00:00Z"}),
            ),
        ),
        (
            "GET /api/v1/mail-moves/{id}",
            On(MailMove, "mail-nodes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/mail-moves/{id}",
            On(
                MailMove,
                "mail-nodes:manage",
                json!({"close_at": "2100-01-01T00:00:00Z"}),
            ),
        ),
        (
            "POST /api/v1/mail-moves/{id}/cancel",
            On(MailMove, "mail-nodes:manage", none.clone()),
        ),
        ("GET /api/v1/domains", Permission),
        ("POST /api/v1/domains", Permission),
        (
            "GET /api/v1/domains/{id}",
            On(Domain, "domains:read", none.clone()),
        ),
        (
            "DELETE /api/v1/domains/{id}",
            On(Domain, "domains:manage", none.clone()),
        ),
        (
            "POST /api/v1/domains/{id}/check",
            On(Domain, "domains:manage", none.clone()),
        ),
        (
            "POST /api/v1/domains/{id}/suspend",
            On(Domain, "domains:manage", reason.clone()),
        ),
        (
            "POST /api/v1/domains/{id}/restore",
            On(Domain, "domains:manage", none.clone()),
        ),
        (
            "PUT /api/v1/domains/{id}/mail-node",
            On(Domain, "mail-nodes:manage", json!({"mail_node": null})),
        ),
        (
            "PUT /api/v1/domains/{id}/main",
            On(Domain, "domains:manage", json!({"main": Uuid::nil()})),
        ),
        (
            "DELETE /api/v1/domains/{id}/main",
            On(Domain, "domains:manage", none.clone()),
        ),
        (
            "PUT /api/v1/domains/{id}/catch-all",
            On(Domain, "domains:manage", json!({"mailbox": Uuid::nil()})),
        ),
        (
            "DELETE /api/v1/domains/{id}/catch-all",
            On(Domain, "domains:manage", none.clone()),
        ),
        (
            "POST /api/v1/domains/{id}/cloudflare/preview",
            On(Domain, "domains:manage", json!({"token": TOKEN})),
        ),
        (
            "POST /api/v1/domains/{id}/cloudflare/apply",
            On(
                Domain,
                "domains:manage",
                json!({"token": TOKEN, "fingerprint": "x"}),
            ),
        ),
        ("GET /api/v1/import-providers", Permission),
        ("GET /api/v1/import-switch", Permission),
        ("PUT /api/v1/import-switch", Permission),
        (
            "GET /api/v1/mail-nodes/{id}/imports",
            On(MailNode, "mail-nodes:read", none.clone()),
        ),
        ("GET /api/v1/imports", Permission),
        (
            "POST /api/v1/imports",
            On(
                Domain,
                "mailboxes:manage",
                json!({"domain": "{id}", "provider": "google",
                    "mailboxes": [{"address": "anna", "password": "x"}]}),
            ),
        ),
        (
            "GET /api/v1/imports/{id}",
            On(MailImport, "mailboxes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/imports/{id}",
            On(
                MailImport,
                "mailboxes:manage",
                json!({"server": {"protocol": "pop3", "host": "pop.gmail.com", "port": 995}}),
            ),
        ),
        (
            "POST /api/v1/imports/{id}/mailboxes",
            On(
                MailImport,
                "mailboxes:manage",
                json!({"mailboxes": [{"address": "bea", "password": "x"}]}),
            ),
        ),
        (
            "PATCH /api/v1/imports/{id}/mailboxes/{mailbox}",
            On(MailImport, "mailboxes:manage", json!({"password": "y"})),
        ),
        (
            "DELETE /api/v1/imports/{id}/mailboxes/{mailbox}",
            On(MailImport, "mailboxes:manage", none.clone()),
        ),
        (
            "POST /api/v1/imports/{id}/check",
            On(MailImport, "mailboxes:manage", none.clone()),
        ),
        (
            "POST /api/v1/imports/{id}/start",
            On(MailImport, "mailboxes:manage", json!({})),
        ),
        (
            "POST /api/v1/imports/{id}/finish",
            On(MailImport, "mailboxes:manage", none.clone()),
        ),
        (
            "POST /api/v1/imports/{id}/stop",
            On(MailImport, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/imports/{id}/failures",
            On(MailImport, "mailboxes:read", none.clone()),
        ),
        ("GET /api/v1/microsoft-tenants", Permission),
        (
            "POST /api/v1/microsoft-tenants/consent",
            On(Customer, "mailboxes:manage", json!({"customer": "{id}"})),
        ),
        ("GET /api/v1/microsoft/consented", Public), // a random value instead
        (
            "DELETE /api/v1/microsoft-tenants/{id}",
            On(MicrosoftTenant, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/microsoft-tenants/{id}/commands",
            On(MicrosoftTenant, "mailboxes:read", none.clone()),
        ),
        ("GET /api/v1/mailboxes", Permission),
        ("POST /api/v1/mailboxes", Permission),
        ("POST /api/v1/mailboxes/import", Permission),
        ("POST /api/v1/mailboxes/bulk", Permission),
        ("GET /api/v1/lists", Permission),
        ("POST /api/v1/lists", Permission),
        (
            "GET /api/v1/lists/{id}",
            On(List, "mailboxes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/lists/{id}",
            On(List, "mailboxes:manage", json!({"internal_only": true})),
        ),
        (
            "DELETE /api/v1/lists/{id}",
            On(List, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/lists/{id}/members",
            On(List, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/lists/{id}/members",
            On(List, "mailboxes:manage", json!({"members": []})),
        ),
        (
            "GET /api/v1/mailboxes/{id}/memberships",
            On(Mailbox, "mailboxes:read", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}/absence",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "PUT /api/v1/mailboxes/{id}/absence",
            On(
                Mailbox,
                "mailboxes:manage",
                json!({"subject": "Away", "text": "Back soon"}),
            ),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/absence",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}/members",
            On(Shared, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/mailboxes/{id}/members",
            On(Shared, "mailboxes:manage", json!({"members": []})),
        ),
        ("GET /api/v1/forwarders", Permission),
        ("POST /api/v1/forwarders", Permission),
        (
            "GET /api/v1/mailboxes/imports/{id}",
            On(Import, "mailboxes:read", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}",
            On(Mailbox, "mailboxes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/mailboxes/{id}",
            On(
                Mailbox,
                "mailboxes:manage",
                json!({"display_name": "Changed"}),
            ),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "PUT /api/v1/mailboxes/{id}/aliases",
            On(Mailbox, "mailboxes:manage", json!({"aliases": ["info"]})),
        ),
        (
            "POST /api/v1/mailboxes/{id}/address",
            On(
                Mailbox,
                "mailboxes:manage",
                json!({"address": "new@example.com"}),
            ),
        ),
        (
            "POST /api/v1/mailboxes/{id}/handover",
            On(
                Mailbox,
                "mailboxes:manage",
                json!({"members": [Uuid::now_v7()], "old_mail": false}),
            ),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/handover",
            On(
                Mailbox,
                "mailboxes:manage",
                json!({"address_for_shared": "team@example.com"}),
            ),
        ),
        (
            "POST /api/v1/mailboxes/{id}/password",
            On(Mailbox, "mailboxes:manage", json!({"password": PASSWORD})),
        ),
        (
            "POST /api/v1/mailboxes/{id}/invitation",
            On(Mailbox, "mailboxes:manage", json!({"link": true})),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/invitation",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/recovery",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/customers/{id}/password-help",
            On(Customer, "mailboxes:manage", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/password-help",
            On(Customer, "mailboxes:manage", json!({"enabled": false})),
        ),
        (
            "POST /api/v1/customers/{id}/sign-in-rules/mailboxes/preview",
            On(
                Customer,
                "mailboxes:manage",
                json!({"networks": ["203.0.113.0/24"]}),
            ),
        ),
        (
            "GET /api/v1/customers/{id}/sign-in-rules/countries",
            On(Customer, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/sign-in-rules/countries",
            On(Customer, "mailboxes:manage", json!({"warnings": false})),
        ),
        (
            "GET /api/v1/customers/{id}/sign-in-rules/mailboxes",
            On(Customer, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/sign-in-rules/mailboxes",
            On(
                Customer,
                "mailboxes:manage",
                json!({"two_step_days": 14, "networks": []}),
            ),
        ),
        (
            "POST /api/v1/mailboxes/{id}/two-step/link",
            On(Mailbox, "mailboxes:manage", json!({"link": true})),
        ),
        (
            "GET /api/v1/customers/{id}/sign-in-rules/phones",
            On(Customer, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/sign-in-rules/phones",
            On(Customer, "mailboxes:manage", json!({"active_sync": true})),
        ),
        (
            "GET /api/v1/mailboxes/{id}/phones",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/phones/{phone}",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/customers/{id}/mail-rules",
            On(Customer, "mailboxes:read", none.clone()),
        ),
        (
            "PUT /api/v1/customers/{id}/mail-rules",
            On(Customer, "mailboxes:manage", mail_rules()),
        ),
        (
            "POST /api/v1/customers/{id}/mail-rules/off",
            On(Customer, "mailboxes:manage", json!({"part": "footer"})),
        ),
        (
            "GET /api/v1/customers/{id}/mail-rules/senders",
            On(Customer, "mailboxes:read", none.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/mail-rules/senders",
            On(
                Customer,
                "mailboxes:manage",
                json!({"sender": "{new}@other.test", "kind": "blocked"}),
            ),
        ),
        (
            "DELETE /api/v1/customers/{id}/mail-rules/senders/{sender}",
            On(Customer, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}/copies",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "PUT /api/v1/mailboxes/{id}/copies",
            On(Mailbox, "mailboxes:manage", json!({"to": []})),
        ),
        ("GET /api/v1/mailbox-security/phones", Public),
        ("DELETE /api/v1/mailbox-security/phones/{phone}", Public),
        ("POST /api/v1/mailbox-security/phone-profile", Public),
        ("GET /api/v1/mailbox-phone-profile/{token}", Public),
        // The password of the mailbox, and then a cookie, is the proof.
        ("GET /api/v1/mailbox-security", Public),
        ("POST /api/v1/mailbox-security/link", Public),
        ("POST /api/v1/mailbox-security/open", Public),
        ("POST /api/v1/mailbox-security/close", Public),
        ("POST /api/v1/mailbox-security/two-step/link", Public),
        ("POST /api/v1/mailbox-security/two-step/begin", Public),
        ("POST /api/v1/mailbox-security/two-step/confirm", Public),
        ("POST /api/v1/mailbox-security/two-step/remove", Public),
        ("POST /api/v1/mailbox-security/recovery-codes", Public),
        ("POST /api/v1/mailbox-security/password", Public),
        ("POST /api/v1/mailbox-security/app-passwords", Public),
        ("DELETE /api/v1/mailbox-security/app-passwords", Public),
        (
            "DELETE /api/v1/mailbox-security/app-passwords/{app_password}",
            Public,
        ),
        // The link or the code is the proof.
        ("POST /api/v1/mailbox-password/open", Public),
        ("POST /api/v1/mailbox-password/set", Public),
        ("POST /api/v1/mailbox-password/forgot", Public),
        ("POST /api/v1/mailbox-password/code", Public),
        ("POST /api/v1/mailbox-recovery/request", Public),
        ("POST /api/v1/mailbox-recovery/open", Public),
        ("POST /api/v1/mailbox-recovery/change", Public),
        ("POST /api/v1/mailbox-recovery/confirm", Public),
        ("POST /api/v1/mailbox-recovery/undo", Public),
        (
            "GET /api/v1/mailboxes/{id}/connection",
            On(Mailbox, "mailboxes:read", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}/app-passwords",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/app-passwords",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "POST /api/v1/mailboxes/{id}/suspend",
            On(Mailbox, "mailboxes:manage", reason),
        ),
        (
            "POST /api/v1/mailboxes/{id}/restore",
            On(Mailbox, "mailboxes:manage", none.clone()),
        ),
        (
            "POST /api/v1/mailboxes/{id}/sending-block",
            On(Mailbox, "abuse:manage", json!({"reason": "Spam"})),
        ),
        (
            "DELETE /api/v1/mailboxes/{id}/sending-block",
            On(Mailbox, "abuse:manage", none.clone()),
        ),
        (
            "POST /api/v1/customers/{id}/sending-block",
            On(Customer, "abuse:manage", json!({"reason": "Spam"})),
        ),
        (
            "DELETE /api/v1/customers/{id}/sending-block",
            On(Customer, "abuse:manage", none.clone()),
        ),
        (
            "GET /api/v1/mailboxes/{id}/sending",
            On(Mailbox, "mailboxes:read", none.clone()),
        ),
        (
            "GET /api/v1/domains/{id}/dmarc",
            On(Domain, "domains:read", none.clone()),
        ),
        ("GET /api/v1/blocklists", Permission),
        ("GET /api/v1/abuse-cases", Permission),
        (
            "GET /api/v1/abuse-cases/{id}",
            On(AbuseCase, "abuse:read", none.clone()),
        ),
        (
            "PATCH /api/v1/abuse-cases/{id}",
            On(AbuseCase, "abuse:manage", json!({"note": "Called"})),
        ),
        (
            "POST /api/v1/abuse-cases/{id}/close",
            On(AbuseCase, "abuse:manage", json!({})),
        ),
        (
            "GET /api/v1/forwarders/{id}",
            On(Forwarder, "mailboxes:read", none.clone()),
        ),
        (
            "PATCH /api/v1/forwarders/{id}",
            On(
                Forwarder,
                "mailboxes:manage",
                json!({"destinations": ["new@example.org"]}),
            ),
        ),
        (
            "DELETE /api/v1/forwarders/{id}",
            On(Forwarder, "mailboxes:manage", none.clone()),
        ),
        (
            "GET /api/v1/wallets/{id}",
            On(Reseller, "billing:read", none.clone()),
        ),
        (
            "GET /api/v1/wallets/{id}/entries",
            On(Reseller, "billing:read", none.clone()),
        ),
        (
            "POST /api/v1/wallets/{id}/adjustments",
            On(
                Reseller,
                "wallets:manage",
                json!({"kind": "payment", "direction": "credit", "amount_minor": 100, "reference": "{new}"}),
            ),
        ),
        (
            "PUT /api/v1/wallets/{id}/credit-limit",
            On(
                Reseller,
                "wallets:manage",
                json!({"credit_limit_minor": 100}),
            ),
        ),
        (
            "POST /api/v1/wallets/{id}/top-ups",
            On(Reseller, "billing:manage", json!({"amount_minor": 100})),
        ),
        (
            "GET /api/v1/wallets/top-ups/{id}",
            On(TopUp, "billing:read", none.clone()),
        ),
        // Signed by Razorpay instead.
        ("POST /api/v1/webhooks/razorpay", Public),
        ("GET /api/v1/payments", Permission),
        (
            "GET /api/v1/payments/{id}",
            On(Payment, "billing:read", none.clone()),
        ),
        (
            "POST /api/v1/payments/{id}/refund",
            On(Payment, PLATFORM_WALLETS, json!({"amount_minor": 100})),
        ),
        ("GET /api/v1/payment-requests", Permission),
        (
            "GET /api/v1/payment-requests/{id}",
            On(PaymentRequest, "billing:read", none.clone()),
        ),
        // Only for the platform.
        ("GET /api/v1/tax-settings", Permission),
        ("POST /api/v1/tax-settings", Permission),
        ("POST /api/v1/credit-notes", Permission),
        (
            "GET /api/v1/billing-profiles/{id}",
            On(Tenant, "billing:read", none.clone()),
        ),
        (
            "PUT /api/v1/billing-profiles/{id}",
            On(
                Tenant,
                "billing:manage",
                json!({"legal_name": "N", "address": "A", "state_code": "27"}),
            ),
        ),
        ("GET /api/v1/charges", Permission),
        ("GET /api/v1/invoices", Permission),
        (
            "GET /api/v1/invoices/{id}",
            On(Document, "billing:read", none.clone()),
        ),
        (
            "GET /api/v1/invoices/{id}/pdf",
            On(Document, "billing:read", none.clone()),
        ),
        // Of the platform alone. There are no messages of a customer or reseller to keep apart.
        ("GET /api/v1/selling-webhook", Permission),
        ("PUT /api/v1/selling-webhook", Permission),
        ("DELETE /api/v1/selling-webhook", Permission),
        ("POST /api/v1/selling-webhook/secret", Permission),
        ("POST /api/v1/selling-webhook/test", Permission),
        ("GET /api/v1/selling-webhook/deliveries", Permission),
        (
            "POST /api/v1/selling-webhook/deliveries/{id}/again",
            Permission,
        ),
        ("GET /api/v1/api-keys", Permission),
        ("POST /api/v1/api-keys", Permission),
        (
            "DELETE /api/v1/api-keys/{id}",
            On(ApiKey, "api-keys:manage", none.clone()),
        ),
        ("GET /api/v1/plans", Permission),
        ("POST /api/v1/plans", Permission),
        (
            "GET /api/v1/plans/{id}",
            On(Plan, "billing:read", none.clone()),
        ),
        (
            "PATCH /api/v1/plans/{id}",
            On(Plan, CATALOGUE, json!({"description": "Changed"})),
        ),
        ("GET /api/v1/prices", Permission),
        ("POST /api/v1/prices", Permission),
        (
            "DELETE /api/v1/prices/{id}",
            On(Price, "plans:manage", none.clone()),
        ),
        ("GET /api/v1/subscriptions", Permission),
        ("POST /api/v1/subscriptions", Permission),
        ("POST /api/v1/subscriptions/preview", Permission),
        (
            "GET /api/v1/subscriptions/{id}",
            On(Subscription, "billing:read", none.clone()),
        ),
        (
            "POST /api/v1/subscriptions/{id}/preview",
            On(Subscription, "billing:manage", choice(json!({}))),
        ),
        (
            "POST /api/v1/subscriptions/{id}/change",
            On(
                Subscription,
                "billing:manage",
                choice(json!({"amount_minor": 1})),
            ),
        ),
        (
            "POST /api/v1/subscriptions/{id}/cancel",
            On(Subscription, "billing:manage", none.clone()),
        ),
        (
            "POST /api/v1/subscriptions/{id}/resume",
            On(Subscription, "billing:manage", none.clone()),
        ),
        ("GET /api/v1/mail-log", Permission),
        (
            "GET /api/v1/mailboxes/{id}/sign-ins",
            On(Mailbox, "mail-log:read", none.clone()),
        ),
        (
            "GET /api/v1/domains/{id}/unknown-recipients",
            On(Domain, "mail-log:read", none.clone()),
        ),
        ("GET /api/v1/mailboxes/export", Permission),
        ("GET /api/v1/customers/export", Permission),
        ("GET /api/v1/audit-logs/export", Permission),
        ("GET /api/v1/usage", Permission),
        ("GET /api/v1/usage/total", Permission),
        ("GET /api/v1/usage/export", Permission),
        (
            "GET /api/v1/customers/{id}/usage",
            On(Customer, "customers:read", none.clone()),
        ),
        ("GET /api/v1/support/customers", Permission),
        ("GET /api/v1/support/resellers", Permission),
        ("GET /api/v1/support-grants", Permission),
        ("POST /api/v1/support-grants", Permission),
        (
            "DELETE /api/v1/support-grants/{id}",
            On(SupportGrant, "support:access", none),
        ),
    ])
}

/// `plans:manage` at the platform: all others only set prices with it.
const CATALOGUE: &str = "plans:manage at the platform";
/// `billing:read` of those who sell something.
const SELLER: &str = "billing:read of a seller";

/// A plan with two further mailboxes.
fn choice(more: Value) -> Value {
    let mut body = json!({"plan": "{plan}", "interval": "month", "extra_mailboxes": 2});
    let more = more.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    body
}

fn price(more: Value) -> Value {
    let mut body = choice(more);
    body["base_minor"] = json!(5);
    body
}

/// Requests that name a tenant in the body or in a filter.
fn mentions() -> Vec<(&'static str, Access)> {
    use Kind::{Customer, Reseller, User};
    let invite = |kind: &str, role: &str| {
        json!({"email": "{new}@example.com", "display_name": "N", "role": role,
               "tenant": {"kind": kind, "id": "{id}"}})
    };
    vec![
        (
            "POST /api/v1/resellers",
            On(
                Reseller,
                "resellers:manage",
                json!({"kind": "reseller", "name": "N", "parent": "{id}"}),
            ),
        ),
        (
            "POST /api/v1/customers",
            On(
                Reseller,
                "customers:manage",
                json!({"name": "N", "reseller": "{id}"}),
            ),
        ),
        (
            "POST /api/v1/customers/{own}/move",
            On(Reseller, "customers:manage", json!({"reseller": "{id}"})),
        ),
        (
            "POST /api/v1/users",
            On(Reseller, "users:manage", invite("master", "RESELLER_STAFF")),
        ),
        (
            "POST /api/v1/users",
            On(
                Reseller,
                "users:manage",
                invite("reseller", "RESELLER_STAFF"),
            ),
        ),
        (
            "POST /api/v1/users",
            On(
                Customer,
                "users:manage",
                invite("customer", "CUSTOMER_STAFF"),
            ),
        ),
        (
            "GET /api/v1/resellers?parent={id}",
            On(Reseller, "resellers:read", Value::Null),
        ),
        (
            "GET /api/v1/abuse-cases?reseller={id}",
            On(Reseller, "abuse:read", Value::Null),
        ),
        (
            "GET /api/v1/abuse-cases?customer={id}",
            On(Customer, "abuse:read", Value::Null),
        ),
        (
            "GET /api/v1/customers?reseller={id}",
            On(Reseller, "customers:read", Value::Null),
        ),
        (
            "GET /api/v1/users?reseller={id}",
            On(Reseller, "users:read", Value::Null),
        ),
        (
            "GET /api/v1/users?customer={id}",
            On(Customer, "users:read", Value::Null),
        ),
        (
            "POST /api/v1/domains",
            On(
                Customer,
                "domains:manage",
                json!({"customer": "{id}", "name": "{new}.example"}),
            ),
        ),
        (
            "GET /api/v1/domains?customer={id}",
            On(Customer, "domains:read", Value::Null),
        ),
        (
            "GET /api/v1/domains?reseller={id}",
            On(Reseller, "domains:read", Value::Null),
        ),
        (
            "GET /api/v1/mailboxes?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/imports?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/imports?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/microsoft-tenants?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/forwarders?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/lists?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/lists?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/aliases?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/aliases?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/subscriptions?reseller={id}",
            On(Reseller, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/payments?reseller={id}",
            On(Reseller, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/payments?customer={id}",
            On(Customer, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/invoices?reseller={id}",
            On(Reseller, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/invoices?customer={id}",
            On(Customer, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/audit-logs?reseller={id}",
            On(Reseller, "audit:read", Value::Null),
        ),
        (
            "GET /api/v1/audit-logs?customer={id}",
            On(Customer, "audit:read", Value::Null),
        ),
        (
            "GET /api/v1/roles?reseller={id}",
            On(Reseller, "users:manage", Value::Null),
        ),
        (
            "GET /api/v1/roles?customer={id}",
            On(Customer, "users:manage", Value::Null),
        ),
        (
            "GET /api/v1/mailboxes?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/forwarders?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/mailboxes/export?customer={id}",
            On(Customer, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/mailboxes/export?reseller={id}",
            On(Reseller, "mailboxes:read", Value::Null),
        ),
        (
            "GET /api/v1/customers/export?reseller={id}",
            On(Reseller, "customers:read", Value::Null),
        ),
        (
            "GET /api/v1/audit-logs/export?customer={id}",
            On(Customer, "audit:read", Value::Null),
        ),
        (
            "GET /api/v1/audit-logs/export?reseller={id}",
            On(Reseller, "audit:read", Value::Null),
        ),
        (
            "GET /api/v1/charges?reseller={id}",
            On(Reseller, "billing:read", Value::Null),
        ),
        (
            "GET /api/v1/api-keys?user={id}",
            On(User, "api-keys:manage", Value::Null),
        ),
        (
            "GET /api/v1/subscriptions?customer={id}",
            On(Customer, "billing:read", Value::Null),
        ),
        (
            "POST /api/v1/subscriptions/preview",
            On(
                Customer,
                "billing:manage",
                choice(json!({"customer": "{id}"})),
            ),
        ),
        (
            "POST /api/v1/subscriptions",
            On(
                Customer,
                "billing:manage",
                choice(json!({"customer": "{id}", "amount_minor": 1})),
            ),
        ),
        (
            "GET /api/v1/prices?customer={id}",
            On(Customer, SELLER, Value::Null),
        ),
        (
            "GET /api/v1/prices?reseller={id}",
            On(Reseller, SELLER, Value::Null),
        ),
        (
            "POST /api/v1/prices",
            On(Customer, "plans:manage", price(json!({"customer": "{id}"}))),
        ),
        (
            "POST /api/v1/prices",
            On(Reseller, "plans:manage", price(json!({"reseller": "{id}"}))),
        ),
        (
            "POST /api/v1/support-grants",
            On(
                Customer,
                "support:access",
                json!({"customer_id": "{id}", "reason": "A question about mail"}),
            ),
        ),
    ]
}

/// Every request that names something by ID.
fn naming_requests() -> impl Iterator<Item = (&'static str, Kind, &'static str, Value)> {
    routes()
        .into_iter()
        .chain(mentions())
        .filter_map(|(route, access)| match access {
            On(kind, needs, body) => Some((route, kind, needs, body)),
            _ => None,
        })
}

async fn send(w: &World, route: &str, id: Uuid, token: Option<&str>, body: &Value) -> Reply {
    // Of a company whose ID is under test. Nobody has one with this.
    let route = &route.replace("{sender}", &Uuid::nil().to_string());
    let fill = |text: &str| {
        text.replace("{id}", &id.to_string())
            .replace("{message}", "m1")
            // The same as its import, see `mail_in`.
            .replace("{mailbox}", &id.to_string())
            .replace("{new}", &Uuid::now_v7().simple().to_string())
    };
    let (method, path) = route.split_once(' ').unwrap();
    let mut call = w.call(method, &fill(path));
    if let Some(token) = token {
        call = call.token(token);
    }
    // Mandatory where money moves.
    if method != "GET" {
        call = call.header("idempotency-key", &Uuid::now_v7().to_string());
    }
    if !body.is_null() {
        call = call.json(serde_json::from_str(&fill(&body.to_string())).unwrap());
    } else if method == "PUT" && path.ends_with("/logo") {
        call = call.file("image/png", crate::brands::PNG);
    }
    call.send().await
}

fn mail_rules() -> Value {
    json!({"footer": null, "attachments": null, "names": null, "spam": "strict"})
}

/// Any body that parses, so that the test gets past the JSON extractor.
fn any_body(route: &str) -> Value {
    if route == "DELETE /api/v1/mailboxes/{id}/handover" {
        return json!({"address_for_shared": "a@example.com"});
    }
    if route.starts_with("GET") || route.starts_with("DELETE") {
        return Value::Null;
    }
    if route.ends_with("/absence") {
        return json!({"subject": "Away", "text": "Back soon"});
    }
    if route.ends_with("/sign-in-rules/mailboxes/preview") {
        return json!({"networks": []});
    }
    if route == "PUT /api/v1/selling-webhook" {
        return json!({"url": "https://shop.example/hooks"});
    }
    if route.ends_with("/sign-in-rules/countries") {
        return json!({"warnings": true});
    }
    // Refuses what it does not know: a `lock` with a typing mistake would keep a password.
    if route == "POST /api/v1/mailboxes/{id}/invitation"
        || route == "POST /api/v1/mailboxes/{id}/two-step/link"
    {
        return json!({"link": true});
    }
    if route == "PUT /api/v1/customers/{id}/mail-rules" {
        return mail_rules();
    }
    if route.ends_with("/mail-rules/off") {
        return json!({"part": "footer"});
    }
    if route.ends_with("/mail-rules/senders") {
        return json!({"sender": "x@other.test", "kind": "blocked"});
    }
    if route.ends_with("/copies") {
        return json!({"to": []});
    }
    if route == "PUT /api/v1/customers/{id}/sign-in-rules/phones" {
        return json!({"active_sync": false});
    }
    if route == "PUT /api/v1/customers/{id}/sign-in-rules/mailboxes" {
        return json!({"two_step_days": null, "networks": []});
    }
    if route.ends_with("/sign-in-rules/portal") {
        return json!({"two_step": "optional", "networks": []});
    }
    let mut body = json!({"email": "a@example.com", "password": PASSWORD, "current_password": PASSWORD,
           "code": "000000", "token": "x", "display_name": "A", "role": "CUSTOMER_STAFF",
           "permissions": [], "kind": "reseller", "name": "A", "color": "#123456", "reason": "admin", "reseller": null,
           "fingerprint": "x", "address": "a@example.com", "aliases": [], "destinations": [],
           "csv": "", "direction": "credit", "amount_minor": 100, "reference": "x",
           "credit_limit_minor": 0, "plan": Uuid::nil(), "interval": "month", "base_minor": 1,
           "mailboxes": 1, "storage_bytes": 10_485_760, "domains": 1, "forwarders": 1,
           "api_access": false, "valid_from": "2027-01-01", "legal_name": "A", "state_code": "27",
           "sac": "998315", "rate_bp": 0, "receipt_vouchers": true, "invoice": Uuid::nil(),
           "item": 1, "net_minor": 1, "mail_node": null, "expires_at": "2030-01-01T00:00:00Z"});
    if route == "POST /api/v1/mailboxes" {
        body["kind"] = json!("person");
    }
    if route.ends_with("/mailboxes/bulk") {
        return json!({"mailboxes": [Uuid::nil()], "action": "restore"});
    }
    // On its own, because one macro does not take more names.
    body["members"] = json!([]);
    body["old_mail"] = json!(false);
    body["enabled"] = json!(true);
    if route.contains("/domains/") {
        body["main"] = json!(Uuid::nil());
        body["mailbox"] = json!(Uuid::nil());
    }
    if route.contains("/mail-") {
        body["domain"] = json!(Uuid::nil());
        body["mail_node"] = json!(Uuid::nil());
        body["mail_nodes"] = json!([Uuid::nil()]);
        body["per_day"] = json!(1);
        body["close_at"] = json!("2030-01-01T00:00:00Z");
    }
    if route.ends_with("/support-grants") {
        body["customer_id"] = json!(Uuid::nil());
        body["reason"] = json!("A question about mail");
    }
    if route.ends_with("/adjustments") {
        body["kind"] = json!("payment");
    }
    if route.contains("/imports") {
        body["domain"] = json!(Uuid::nil());
        body["provider"] = json!("google");
        body["mailboxes"] = json!([]);
        body.as_object_mut().unwrap().remove("csv");
        body["server"] = json!({"protocol": "imap", "host": "imap.gmail.com", "port": 993});
    }
    if route.ends_with("/start") {
        body["mailboxes"] = json!("ready");
    }
    if route.ends_with("/import-switch") {
        body["stopped"] = json!(true);
    }
    // A number here, names elsewhere.
    if route.contains("/plans") {
        body["aliases"] = json!(1);
    }
    body
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_route_is_covered() {
    let w = World::new().await;
    let document = w.get("/api/v1/openapi.json").send().await.expect(200).body;
    let mut documented = BTreeSet::new();
    for (path, operations) in document["paths"].as_object().unwrap() {
        for (method, operation) in operations.as_object().unwrap() {
            let route = format!("{} {path}", method.to_uppercase());
            let access = routes().remove(route.as_str());
            let access = access.unwrap_or_else(|| panic!("{route} has no access test"));
            let public = matches!(access, Public);
            assert_eq!(
                operation["security"].is_null(),
                public,
                "documentation of {route}"
            );
            documented.insert(route);
        }
    }
    let listed: BTreeSet<_> = routes().into_keys().map(str::to_owned).collect();
    assert_eq!(listed, documented);
    // What only a query uses is not collected by itself, and the portals cannot make types then.
    let text = document.to_string();
    for name in text.split("#/components/schemas/").skip(1) {
        let name = name.split('"').next().unwrap();
        let schema = &document["components"]["schemas"][name];
        assert!(schema.is_object(), "{name} is not in the document");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_route_needs_a_complete_session_and_its_permission() {
    let w = World::new().await;
    let tree = w.tree().await;
    let half = w
        .login(&tree.master_admin.email, PASSWORD)
        .await
        .expect(200);
    assert_eq!(half.data()["stage"], "mfa_setup");
    let nobody = w.sign_in(&tree.customer_staff).await;
    let target = tree.customer_admin.id;

    for (route, access) in routes() {
        let body = any_body(route);
        if matches!(access, Public) {
            continue;
        }
        send(&w, route, target, None, &body)
            .await
            .expect_error(401, "UNAUTHENTICATED");
        send(&w, route, target, Some("a.b.c"), &body)
            .await
            .expect_error(401, "UNAUTHENTICATED");
        if !matches!(access, AnyStage) {
            send(&w, route, target, Some(&half.token()), &body)
                .await
                .expect_error(403, "MFA_REQUIRED");
        }
        if matches!(access, Permission | On(..)) {
            send(&w, route, target, Some(&nobody), &body)
                .await
                .expect_error(403, "FORBIDDEN");
        }
    }
}

/// Everything an API key is for. A route that is missing here refuses keys.
const FOR_API_KEYS: &[&str] = &[
    "GET /api/v1/payments",
    "GET /api/v1/payments/{id}",
    "GET /api/v1/payment-requests",
    "GET /api/v1/payment-requests/{id}",
    "GET /api/v1/plans",
    "GET /api/v1/plans/{id}",
    "GET /api/v1/prices",
    "GET /api/v1/subscriptions",
    "GET /api/v1/subscriptions/{id}",
    "GET /api/v1/audit-logs",
    "GET /api/v1/customers",
    "POST /api/v1/customers",
    "GET /api/v1/customers/{id}",
    "GET /api/v1/customers/{id}/usage",
    "GET /api/v1/customers/{id}/password-help",
    "GET /api/v1/customers/{id}/sign-in-rules/mailboxes",
    "GET /api/v1/customers/{id}/sign-in-rules/phones",
    "GET /api/v1/customers/{id}/mail-rules",
    "PUT /api/v1/customers/{id}/mail-rules",
    "POST /api/v1/customers/{id}/mail-rules/off",
    "GET /api/v1/customers/{id}/mail-rules/senders",
    "POST /api/v1/customers/{id}/mail-rules/senders",
    "DELETE /api/v1/customers/{id}/mail-rules/senders/{sender}",
    "GET /api/v1/mailboxes/{id}/copies",
    "POST /api/v1/customers/{id}/sign-in-rules/mailboxes/preview",
    "GET /api/v1/customers/{id}/sign-in-rules/countries",
    "GET /api/v1/usage",
    "GET /api/v1/usage/total",
    "GET /api/v1/usage/export",
    "GET /api/v1/mailboxes/export",
    "GET /api/v1/customers/export",
    "GET /api/v1/audit-logs/export",
    "PATCH /api/v1/customers/{id}",
    "POST /api/v1/customers/{id}/suspend",
    "GET /api/v1/resellers/{id}/total",
    "PUT /api/v1/resellers/{id}/total",
    "DELETE /api/v1/resellers/{id}/total",
    "GET /api/v1/resellers/{id}/shares",
    "PUT /api/v1/customers/{id}/share",
    "DELETE /api/v1/customers/{id}/share",
    "POST /api/v1/customers/{id}/restore",
    // Refused for an ID that exists, unless another portal sells: selling_plans.rs
    "POST /api/v1/customers/{id}/close",
    "POST /api/v1/resellers/{id}/close",
    "POST /api/v1/customers/{id}/first-administrator",
    "POST /api/v1/resellers/{id}/first-administrator",
    "GET /api/v1/customers/{id}/plan",
    "PUT /api/v1/customers/{id}/plan",
    "DELETE /api/v1/customers/{id}/plan",
    "PUT /api/v1/customers/{id}/billing-block",
    "DELETE /api/v1/customers/{id}/billing-block",
    "PUT /api/v1/resellers/{id}/billing-block",
    "DELETE /api/v1/resellers/{id}/billing-block",
    "GET /api/v1/resellers",
    "POST /api/v1/resellers",
    "GET /api/v1/resellers/{id}",
    "PATCH /api/v1/resellers/{id}",
    "POST /api/v1/resellers/{id}/suspend",
    "POST /api/v1/resellers/{id}/restore",
    "GET /api/v1/mail-names",
    "GET /api/v1/mail-nodes",
    "GET /api/v1/mail-nodes/{id}",
    "GET /api/v1/domains",
    "POST /api/v1/domains",
    "GET /api/v1/domains/{id}",
    "DELETE /api/v1/domains/{id}",
    "POST /api/v1/domains/{id}/check",
    "POST /api/v1/domains/{id}/suspend",
    "POST /api/v1/domains/{id}/restore",
    "PUT /api/v1/domains/{id}/main",
    "DELETE /api/v1/domains/{id}/main",
    "PUT /api/v1/domains/{id}/catch-all",
    "DELETE /api/v1/domains/{id}/catch-all",
    "POST /api/v1/domains/{id}/cloudflare/preview",
    "POST /api/v1/domains/{id}/cloudflare/apply",
    "GET /api/v1/import-providers",
    "GET /api/v1/imports",
    "GET /api/v1/imports/{id}",
    "GET /api/v1/imports/{id}/failures",
    "GET /api/v1/mailboxes",
    "POST /api/v1/mailboxes",
    "POST /api/v1/mailboxes/import",
    "POST /api/v1/mailboxes/bulk",
    "GET /api/v1/mailboxes/imports/{id}",
    "GET /api/v1/mailboxes/{id}",
    "PATCH /api/v1/mailboxes/{id}",
    "DELETE /api/v1/mailboxes/{id}",
    "PUT /api/v1/mailboxes/{id}/aliases",
    "POST /api/v1/mailboxes/{id}/address",
    "GET /api/v1/mailboxes/{id}/connection",
    "GET /api/v1/mailboxes/{id}/sending",
    "GET /api/v1/domains/{id}/dmarc",
    "GET /api/v1/blocklists",
    "GET /api/v1/abuse-cases",
    "GET /api/v1/abuse-cases/{id}",
    "GET /api/v1/mailboxes/{id}/app-passwords",
    "DELETE /api/v1/mailboxes/{id}/app-passwords",
    "GET /api/v1/mailboxes/{id}/phones",
    "DELETE /api/v1/mailboxes/{id}/phones/{phone}",
    "POST /api/v1/mailboxes/{id}/suspend",
    "POST /api/v1/mailboxes/{id}/restore",
    "GET /api/v1/mailboxes/{id}/absence",
    "PUT /api/v1/mailboxes/{id}/absence",
    "DELETE /api/v1/mailboxes/{id}/absence",
    "GET /api/v1/mailboxes/{id}/members",
    "GET /api/v1/mailboxes/{id}/memberships",
    "POST /api/v1/mailboxes/{id}/handover",
    "DELETE /api/v1/mailboxes/{id}/handover",
    "PUT /api/v1/mailboxes/{id}/members",
    "GET /api/v1/lists",
    "POST /api/v1/lists",
    "GET /api/v1/lists/{id}",
    "PATCH /api/v1/lists/{id}",
    "DELETE /api/v1/lists/{id}",
    "GET /api/v1/lists/{id}/members",
    "PUT /api/v1/lists/{id}/members",
    "GET /api/v1/forwarders",
    "POST /api/v1/forwarders",
    "GET /api/v1/forwarders/{id}",
    "PATCH /api/v1/forwarders/{id}",
    "DELETE /api/v1/forwarders/{id}",
    "GET /api/v1/aliases",
    "GET /api/v1/wallets",
    "GET /api/v1/wallets/{id}",
    "GET /api/v1/wallets/{id}/entries",
    "GET /api/v1/invoices",
    "GET /api/v1/invoices/{id}",
    "GET /api/v1/invoices/{id}/pdf",
    "GET /api/v1/charges",
    "GET /api/v1/billing-profiles/{id}",
];

/// The key of a super administrator, with everything a key can have and even
/// with what it cannot, as if someone had written that into the database.
#[tokio::test]
#[ignore = "needs services"]
async fn an_api_key_reaches_only_the_routes_meant_for_it() {
    let w = World::new().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    w.sign_in(&admin).await; // sets up the second factor
    let key = w.api_key(admin.id, &["audit:read"]).await;
    w.sql(
        "UPDATE identity.api_keys
         SET permissions = ARRAY(SELECT code FROM identity.permissions)",
    )
    .await;
    // Below the routes there is a second barrier.
    let found = w.auth.authenticate_key(&key, w.ip).await.unwrap();
    let identity = found.unwrap().1.unwrap();
    assert!(identity.permissions.iter().all(|p| p.for_api_keys()));
    assert!(w.auth.sessions(&identity).await.is_err());

    let document = w.get("/api/v1/openapi.json").send().await.expect(200).body;
    for (route, access) in routes() {
        if matches!(access, Public) {
            continue;
        }
        let meant = FOR_API_KEYS.contains(&route);
        let (method, path) = route.split_once(' ').unwrap();
        let security = &document["paths"][path][method.to_lowercase()]["security"];
        let documented = security
            .as_array()
            .unwrap()
            .iter()
            .any(|scheme| scheme.get("api_key").is_some());
        assert_eq!(documented, meant, "documentation of {route}");

        let reply = send(&w, route, Uuid::now_v7(), Some(&key), &any_body(route)).await;
        if meant {
            assert!(
                reply.status.is_success() || [404, 422].contains(&reply.status.as_u16()),
                "{route}: {} {}",
                reply.status,
                reply.body
            );
        } else {
            let reply = reply.expect_error(403, "FORBIDDEN");
            let message = reply.body["error"]["message"].as_str().unwrap();
            assert!(message.contains("API key"), "{route}: {message}");
        }
    }
    for route in FOR_API_KEYS {
        assert!(routes().contains_key(route), "{route} does not exist");
    }
}

/// What support staff reach without a customer: their own account, the mail servers and
/// names. A route that is in neither list is closed for them.
const FOR_SUPPORT: &[&str] = &[
    "POST /api/v1/auth/mfa/verify",
    "POST /api/v1/auth/logout",
    "GET /api/v1/me",
    "PATCH /api/v1/me",
    "POST /api/v1/me/email",
    "POST /api/v1/me/password",
    "POST /api/v1/me/mfa/setup",
    "POST /api/v1/me/mfa/setup/email-code",
    "POST /api/v1/me/mfa/confirm",
    "POST /api/v1/me/mfa/disable",
    "POST /api/v1/me/mfa/recovery-codes",
    "GET /api/v1/me/sessions",
    "DELETE /api/v1/me/sessions",
    "DELETE /api/v1/me/sessions/{id}",
    "GET /api/v1/me/login-history",
    "GET /api/v1/me/brand",
    "GET /api/v1/me/support",
    "GET /api/v1/summary",
    "GET /api/v1/mail-nodes",
    "GET /api/v1/mail-nodes/{id}",
    "GET /api/v1/service-alerts",
    "GET /api/v1/monitoring/figures",
    "GET /api/v1/support/customers",
    "GET /api/v1/support/resellers",
    "GET /api/v1/support-grants",
    "POST /api/v1/support-grants",
    "DELETE /api/v1/support-grants/{id}",
];

/// What they reach inside a customer that they opened with a reason.
const FOR_OPENED: &[&str] = &[
    "GET /api/v1/summary",
    "GET /api/v1/search",
    "GET /api/v1/customers/{id}",
    "GET /api/v1/customers/{id}/sign-in-rules/countries",
    "GET /api/v1/customers/{id}/sign-in-rules/mailboxes",
    "GET /api/v1/customers/{id}/sign-in-rules/phones",
    "GET /api/v1/customers/{id}/sign-in-rules/portal",
    "GET /api/v1/customers/{id}/mail-rules",
    "GET /api/v1/customers/{id}/mail-rules/senders",
    "GET /api/v1/users",
    "GET /api/v1/users/{id}",
    "GET /api/v1/users/{id}/permissions",
    "GET /api/v1/audit-logs",
    "GET /api/v1/domains",
    "GET /api/v1/domains/{id}",
    "GET /api/v1/domains/{id}/dmarc",
    "GET /api/v1/domains/{id}/unknown-recipients",
    "GET /api/v1/mail-log",
    "GET /api/v1/import-providers",
    "GET /api/v1/imports",
    "GET /api/v1/imports/{id}",
    "GET /api/v1/imports/{id}/failures",
    "GET /api/v1/microsoft-tenants",
    "GET /api/v1/microsoft-tenants/{id}/commands",
    "GET /api/v1/mailboxes",
    "GET /api/v1/mailboxes/{id}",
    "GET /api/v1/mailboxes/{id}/sending",
    "GET /api/v1/mailboxes/{id}/sign-ins",
    "GET /api/v1/mailboxes/{id}/connection",
    "GET /api/v1/mailboxes/imports/{id}",
    "GET /api/v1/aliases",
    "GET /api/v1/mailboxes/{id}/members",
    "GET /api/v1/mailboxes/{id}/memberships",
    "GET /api/v1/lists",
    "GET /api/v1/lists/{id}",
    "GET /api/v1/lists/{id}/members",
    "GET /api/v1/forwarders",
    "GET /api/v1/forwarders/{id}",
    "GET /api/v1/subscriptions",
    "GET /api/v1/subscriptions/{id}",
    "GET /api/v1/plans",
    "GET /api/v1/plans/{id}",
    "GET /api/v1/payments",
    "GET /api/v1/payments/{id}",
    "GET /api/v1/payment-requests",
    "GET /api/v1/payment-requests/{id}",
    "GET /api/v1/invoices",
    "GET /api/v1/invoices/{id}",
    "GET /api/v1/invoices/{id}/pdf",
    "GET /api/v1/billing-profiles/{id}",
];

#[tokio::test]
#[ignore = "needs services"]
async fn support_staff_reach_only_the_routes_meant_for_them() {
    let mut w = World::new().await;
    let tree = w.tree().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    for route in FOR_SUPPORT.iter().chain(FOR_OPENED) {
        assert!(routes().contains_key(route), "{route} does not exist");
    }
    for route in FOR_OPENED {
        assert!(route.starts_with("GET"), "{route} changes something");
    }
    let admin = w.sign_in(&admin).await;
    let admin = w.opened(&admin, tree.customer).await;
    let (mut token, mut opened) = (String::new(), String::new());
    for (route, access) in routes() {
        if matches!(access, Public) {
            continue;
        }
        // Signing out and the like end the session.
        if token.is_empty() || !route.starts_with("GET") {
            let agent = w.user(Home::Platform, "SUPPORT_AGENT").await;
            // Sign-ins are limited by address.
            w.ip = random_ip();
            token = w.sign_in(&agent).await;
            opened = w.opened(&token, tree.customer).await;
        }
        let body = any_body(route);
        let id = Uuid::now_v7();
        for (state, token, meant) in [
            ("with a customer", &opened, FOR_OPENED.contains(&route)),
            // Whoever names a customer looks as support does.
            ("as administrator", &admin, FOR_OPENED.contains(&route)),
            // Last, because it may end the session.
            ("without a customer", &token, FOR_SUPPORT.contains(&route)),
        ] {
            let before = state_of(&w).await;
            let reply = send(&w, route, id, Some(token), &body).await;
            let message = reply.body["error"]["message"].as_str().unwrap_or_default();
            let closed = reply.status == 403
                && [
                    "Support staff cannot do this.",
                    "Open the customer first and give a reason.",
                    "This does not work with support access. It only shows data of the customer.",
                ]
                .contains(&message);
            assert_eq!(!closed, meant, "{route} {state}: {}", reply.body);
            if !meant {
                assert_eq!(
                    state_of(&w).await,
                    before,
                    "{route} {state} changed something"
                );
            }
        }
    }
}

/// Everything that a refused request must not change: all tenants, users and
/// permissions, and the number of emails and audit entries.
async fn state_of(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT 'reseller ' || t::text FROM reseller.resellers t
         UNION ALL SELECT 'customer ' || t::text FROM customer.customers t
         UNION ALL SELECT 'user ' || t::text FROM identity.users t
         UNION ALL SELECT 'role ' || t::text FROM identity.user_roles t
         UNION ALL SELECT 'permission ' || t::text FROM identity.user_permissions t
         UNION ALL SELECT 'mfa ' || t::text FROM identity.mfa_settings t
         UNION ALL SELECT format('session %s %s', id, revoked_at) FROM identity.user_sessions
         UNION ALL SELECT 'key ' || t::text FROM identity.api_keys t
         UNION ALL SELECT 'node ' || t::text FROM infrastructure.mail_nodes t
         UNION ALL SELECT 'move ' || t::text FROM infrastructure.mail_moves t
         UNION ALL SELECT 'domain ' || t::text FROM mail.domains t
         UNION ALL SELECT 'record ' || t::text FROM mail.domain_dns_records t
         UNION ALL SELECT 'mailbox ' || t::text FROM mail.mailboxes t
         UNION ALL SELECT 'outside ' || t::text FROM mail.mailbox_recovery t
         UNION ALL SELECT 'link ' || t::text FROM mail.mailbox_links t
         UNION ALL SELECT 'case ' || t::text FROM abuse.cases t
         UNION ALL SELECT 'case event ' || t::text FROM abuse.case_events t
         UNION ALL SELECT 'forwarder ' || t::text FROM mail.mail_forwarders t
         UNION ALL SELECT 'member ' || t::text FROM mail.mailbox_members t
         UNION ALL SELECT 'rules ' || t::text FROM customer.sign_in_rules t
         UNION ALL SELECT 'rules ' || t::text FROM reseller.sign_in_rules t
         UNION ALL SELECT 'mail rules ' || t::text FROM mail.rules t
         UNION ALL SELECT 'sender ' || t::text FROM mail.rule_senders t
         UNION ALL SELECT 'copies ' || t::text FROM mail.rule_copies t
         UNION ALL SELECT 'absence ' || t::text FROM mail.mailbox_absences t
         UNION ALL SELECT 'list member ' || t::text FROM mail.list_members t
         UNION ALL SELECT 'address ' || t::text FROM mail.addresses t
         UNION ALL SELECT 'import ' || t::text FROM mail.mailbox_imports t
         UNION ALL SELECT 'old mail ' || t::text FROM imports.jobs t
         UNION ALL SELECT 'old mailbox ' || t::text FROM imports.mailboxes t
         UNION ALL SELECT 'microsoft ' || t::text FROM imports.microsoft_tenants t
         UNION ALL SELECT 'consent ' || t::text FROM imports.microsoft_consents t
         UNION ALL SELECT 'switch ' || t::text FROM imports.switch t
         UNION ALL SELECT 'wallet ' || t::text FROM reseller.reseller_wallets t
         UNION ALL SELECT 'entry ' || t::text FROM reseller.wallet_ledger t
         UNION ALL SELECT 'reversal ' || t::text FROM billing.payment_reversals t
         UNION ALL SELECT 'request ' || t::text FROM billing.payment_requests t
         UNION ALL SELECT 'payment ' || t::text FROM billing.payments t
         UNION ALL SELECT 'refund ' || t::text FROM billing.refunds t
         UNION ALL SELECT 'profile ' || t::text FROM billing.profiles t
         UNION ALL SELECT 'document ' || t::text FROM billing.documents t
         UNION ALL SELECT 'tax ' || t::text FROM billing.tax_settings t
         UNION ALL SELECT 'plan ' || t::text FROM billing.plans t
         UNION ALL SELECT 'price ' || t::text FROM billing.prices t
         UNION ALL SELECT 'subscription ' || t::text FROM billing.subscriptions t
         UNION ALL SELECT 'given ' || t::text FROM billing.given_plans t
         UNION ALL SELECT 'total ' || t::text FROM billing.reseller_totals t
         UNION ALL SELECT 'sold ' || t::text FROM billing.subscription_prices t
         UNION ALL SELECT 'charge ' || t::text FROM billing.charges t
         UNION ALL SELECT 'brand ' || t::text FROM reseller.brands t
         UNION ALL SELECT 'subdomain ' || t::text FROM reseller.subdomains t
         UNION ALL SELECT 'block ' || t::text FROM reseller.brand_blocks t
         UNION ALL SELECT 'support ' || t::text FROM reseller.support_contacts t
         UNION ALL SELECT 'grant ' || t::text FROM identity.support_grants t
         UNION ALL SELECT 'usage ' || t::text FROM tenant.usage_daily t
         UNION ALL SELECT 'emails ' || count(*) FROM identity.outgoing_emails
         UNION ALL SELECT 'audit ' || count(*) FROM audit.audit_logs
         ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

/// Two trees, a direct customer of the platform, platform users, and staff who
/// were given everything that staff can get.
struct Scene {
    a: Tree,
    b: Tree,
    super_admin: User,
    support: User,
    direct: User,
    master_staff: User,
    full_staff: User,
    mail_node: Uuid,
    /// Of the domain of a customer in the first tree.
    mail_move: Uuid,
    customer_of: BTreeMap<Uuid, Uuid>,
    /// An active domain of each customer.
    domain_of: BTreeMap<Uuid, Uuid>,
    /// Its mailbox, forwarding address and import.
    mail_of: BTreeMap<Uuid, Mail>,
    groups_of: BTreeMap<Uuid, Groups>,
    /// A top-up of each reseller, although only masters can ask for one.
    top_up_of: BTreeMap<Uuid, Uuid>,
    /// What each customer was asked to pay.
    order_of: BTreeMap<Uuid, Uuid>,
    /// A payment of each reseller and customer.
    payment_of: BTreeMap<Uuid, Uuid>,
    /// An invoice of each reseller and each customer.
    document_of: BTreeMap<Uuid, Uuid>,
    /// An API key of each user.
    key_of: BTreeMap<Uuid, Uuid>,
    /// The plan of each tree, and the prices of each seller; `None` is the
    /// platform.
    plans: [Uuid; 2],
    prices_of: BTreeMap<Option<Uuid>, Vec<Uuid>>,
    subscription_of: BTreeMap<Uuid, Uuid>,
    /// Works inside the customer of the first tree. The role is only a name for the
    /// tests here, in the database it is the same as that of `support`.
    opened: User,
    /// Support access of `super_admin` and of `support`.
    grant_of: BTreeMap<Uuid, Uuid>,
}

/// Support access from a session that is over since.
async fn grant_row(w: &World, user: Uuid, customer: Uuid) -> Uuid {
    let (id, session) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query(
        "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
         VALUES ($1, $2, 'active', '10.0.0.1', 'x', now())",
    )
    .bind(session)
    .bind(user)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO identity.support_grants
             (id, user_id, session_id, customer_id, reason, expires_at)
         VALUES ($1, $2, $3, $4, 'A question about mail', now() + interval '1 hour')",
    )
    .bind(id)
    .bind(user)
    .bind(session)
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

/// An API key that nobody knows the secret of.
async fn key_row(w: &World, user: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO identity.api_keys
             (id, user_id, name, prefix, secret_hash, permissions, expires_at)
         VALUES ($1, $2, 'K', 'rm_live_abcdef', sha256($1::text::bytea), '{domains:read}',
                 now() + interval '1 day')",
    )
    .bind(id)
    .bind(user)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

/// An invoice of the platform for a reseller or a customer, with its file.
async fn document_for(w: &World, tenant: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO billing.documents (id, kind, number, issued_on, buyer_reseller_id,
               buyer_customer_id, seller, buyer, place_of_supply, net_minor, cgst_minor,
               sgst_minor, igst_minor, total_minor)
           SELECT $1, 'invoice', 'T/' || (SELECT count(*) FROM billing.documents), '2027-01-01',
               (SELECT id FROM reseller.resellers WHERE id = $2),
               (SELECT id FROM customer.customers WHERE id = $2), p, p, '27', 1, 0, 0, 0, 1
           FROM (SELECT '{"legal_name": "N", "address": "A", "state_code": "27"}'::jsonb) x (p)"#,
    )
    .bind(id)
    .bind(tenant)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query("INSERT INTO billing.document_files (document_id, bytes) VALUES ($1, '%PDF-')")
        .bind(id)
        .execute(&w.root)
        .await
        .unwrap();
    id
}

/// The platform sells the plan to the master alone, which sells it to everybody
/// below. The first reseller does the same, its sibling sells nothing. Large, because each
/// request below has a domain of its own.
async fn plan_of(w: &World, tree: &Tree, prices: &mut BTreeMap<Option<Uuid>, Vec<Uuid>>) -> Uuid {
    let plan = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders,
             aliases, api_access)
         VALUES ($1, $1::text, 200, 1073741824000, 300, 200, 80, true)",
    )
    .bind(plan)
    .execute(&w.root)
    .await
    .unwrap();
    for (seller, buyer) in [
        (None, Some(tree.master)),
        (Some(tree.master), None),
        (Some(tree.reseller), None),
    ] {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO billing.prices (id, plan_id, interval, seller_id, buyer_reseller_id,
                 plan_name, base_minor, extra_mailbox_minor, created_by)
             VALUES ($1, $2, 'month', $3, $4, 'P', 1000, 100, $5)",
        )
        .bind(id)
        .bind(plan)
        .bind(seller)
        .bind(buyer)
        .bind(tree.master_admin.id)
        .execute(&w.root)
        .await
        .unwrap();
        prices.entry(seller).or_default().push(id);
    }
    plan
}

async fn subscription_in(w: &World, customer: Uuid, plan: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day)
         VALUES ($1, $2, $3, 'month', 'active', billing.today(), billing.today() + 30, 1)",
    )
    .bind(id)
    .bind(customer)
    .bind(plan)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

#[derive(Clone, Copy)]
pub struct Mail {
    pub mailbox: Uuid,
    pub forwarder: Uuid,
    pub import: Uuid,
    pub case: Uuid,
    /// An import of old mail, and its only mailbox.
    pub old_mail: Uuid,
    pub microsoft: Uuid,
}

/// As the worker leaves them, without a mail server.
pub async fn mail_in(w: &World, customer: Uuid, domain: Uuid) -> Mail {
    let mail = Mail {
        mailbox: Uuid::now_v7(),
        forwarder: Uuid::now_v7(),
        import: Uuid::now_v7(),
        case: Uuid::now_v7(),
        old_mail: Uuid::now_v7(),
        microsoft: Uuid::now_v7(),
    };
    for sql in [
        "INSERT INTO mail.mailbox_imports (id, customer_id, total) VALUES ($5, $1, 1)",
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status,
             engine_id, applied_revision, import_id, next_run_at)
         VALUES ($3, $1, $2, 'anna', 1073741824, 'active', 'a1', 1, $5, now() + interval '1 day')",
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations,
             engine_id, on_server, applied_revision, next_run_at)
         VALUES ($4, $1, $2, 'team', '{out@example.org}', 'f1', true, 1, now() + interval '1 day')",
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, forwarder_id)
         VALUES ($2, $1, 'anna', $3, NULL), ($2, $1, 'team', NULL, $4)",
        "INSERT INTO mail.mailbox_usage_snapshots
             (mailbox_id, customer_id, day, used_bytes, quota_bytes)
         VALUES ($3, $1, '2026-01-01', 1, 2)",
        "INSERT INTO abuse.cases (id, customer_id, mailbox_id, kind, severity, state)
         VALUES ($6, $1, $3, 'complaint', 'low', 'open')",
        "INSERT INTO abuse.case_events (id, customer_id, case_id, kind) VALUES ($6, $1, $6, 'complaint')",
        "INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour)
         VALUES ($3, $1, '2026-01-01T00:00:00Z')",
        "INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, last_at)
         VALUES ($3, $1, '2026-01-01', '10.0.0.0/24', now())",
        "INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port)
         VALUES ($7, $1, $2, 'google', 'imap', 'imap.gmail.com', 993)",
        "INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
             password_sealed, password_at, problem, next_run_at)
         VALUES ($7, $7, $1, $3, 'anna@old.example', 'x', now(), 'sign_in_refused',
             now() + interval '1 day')",
        "INSERT INTO imports.microsoft_tenants (id, customer_id, tenant) VALUES ($8, $1, $8)",
        "INSERT INTO abuse.dmarc_days (domain_id, customer_id, day) VALUES ($2, $1, '2026-01-01')",
    ] {
        // Every statement has the same parameters, whether it needs them or not.
        let sql = format!(
            "WITH p AS (SELECT $1::uuid, $2::uuid, $3::uuid, $4::uuid, $5::uuid, $6::uuid, $7::uuid, $8::uuid) {sql}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(customer)
            .bind(domain)
            .bind(mail.mailbox)
            .bind(mail.forwarder)
            .bind(mail.import)
            .bind(mail.case)
            .bind(mail.old_mail)
            .bind(mail.microsoft)
            .execute(&w.root)
            .await
            .unwrap();
    }
    mail
}

/// A shared mailbox and a list, both with the mailbox of [`mail_in`] as their member.
#[derive(Clone, Copy)]
pub struct Groups {
    pub shared: Uuid,
    pub list: Uuid,
}

pub async fn groups_in(w: &World, customer: Uuid, domain: Uuid, member: Uuid) -> Groups {
    let groups = Groups {
        shared: Uuid::now_v7(),
        list: Uuid::now_v7(),
    };
    for sql in [
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status,
             engine_id, applied_revision, kind, allow_pop3, allow_manage_sieve, next_run_at)
         VALUES ($3, $1, $2, 'support', 1073741824, 'active', 'g1', 1, 'shared', false, false,
                 now() + interval '1 day')",
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations,
             kind, engine_id, on_server, applied_revision, next_run_at)
         VALUES ($4, $1, $2, 'all', '{x@example.org}', 'list', 'l1', true, 1, now() + interval '1 day')",
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, forwarder_id)
         VALUES ($2, $1, 'support', $3, NULL), ($2, $1, 'all', NULL, $4)",
        "INSERT INTO mail.mailbox_members (mailbox_id, member_id, domain_id, customer_id)
         VALUES ($3, $5, $2, $1)",
        "INSERT INTO mail.list_members (forwarder_id, mailbox_id, domain_id, customer_id)
         VALUES ($4, $5, $2, $1)",
        "INSERT INTO mail.mailbox_absences (mailbox_id, customer_id, subject, body)
         VALUES ($5, $1, 'Away', 'Back soon')",
    ] {
        let sql =
            format!("WITH p AS (SELECT $1::uuid, $2::uuid, $3::uuid, $4::uuid, $5::uuid) {sql}");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(customer)
            .bind(domain)
            .bind(groups.shared)
            .bind(groups.list)
            .bind(member)
            .execute(&w.root)
            .await
            .unwrap();
    }
    groups
}

/// As the worker leaves it, without a mail server.
pub async fn active_domain(w: &World, customer: Uuid, node: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    let name = format!("d{}.{ZONE}", id.simple());
    sqlx::query(
        "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id,
             engine_id, engine_enabled, next_run_at)
         VALUES ($1, $2, $3, 'active', now(), $4, 'e1', true, now() + interval '1 day')",
    )
    .bind(id)
    .bind(customer)
    .bind(&name)
    .bind(node)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value)
         VALUES ($1, $2, 'mx', $3, '10 mx.platform.test')",
    )
    .bind(id)
    .bind(customer)
    .bind(&name)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

async fn scene(w: &World) -> Scene {
    let (a, b) = (w.tree().await, w.tree().await);
    let direct_customer = w.customer(None).await;
    let direct = w
        .user(Home::Customer(direct_customer), "CUSTOMER_ADMIN")
        .await;
    let master_staff = w.user(Home::Master(a.master), "RESELLER_STAFF").await;
    let full_staff = w.user(Home::Reseller(a.reseller), "RESELLER_STAFF").await;
    sqlx::query(
        "INSERT INTO identity.user_permissions (user_id, role, tenant_kind, permission, granted_by)
         SELECT r.user_id, r.role, r.tenant_kind, g.permission, r.user_id
         FROM identity.user_roles r
         JOIN identity.grantable_permissions g USING (role, tenant_kind)
         WHERE r.user_id = ANY($1)",
    )
    .bind([master_staff.id, full_staff.id])
    .execute(&w.root)
    .await
    .unwrap();
    let customer_of: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, customer_id FROM identity.users WHERE customer_id IS NOT NULL")
            .fetch_all(&w.root)
            .await
            .unwrap();
    let customer_of: BTreeMap<Uuid, Uuid> = customer_of.into_iter().collect();
    let mail_node = w.check_node().await;
    let (mut domain_of, mut mail_of) = (BTreeMap::new(), BTreeMap::new());
    let mut groups_of = BTreeMap::new();
    for customer in customer_of.values().copied().collect::<BTreeSet<_>>() {
        let domain = active_domain(w, customer, mail_node).await;
        domain_of.insert(customer, domain);
        let mail = mail_in(w, customer, domain).await;
        mail_of.insert(customer, mail);
        groups_of.insert(customer, groups_in(w, customer, domain, mail.mailbox).await);
    }
    let (mail_move, other_node) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES ($1, 'other', 'o.test')",
    )
    .bind(other_node)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO infrastructure.mail_moves
             (id, domain_id, customer_id, source_node_id, target_node_id, close_at)
         VALUES ($1, $2, $3, $4, $5, now() + interval '9 days')",
    )
    .bind(mail_move)
    .bind(domain_of[&a.customer])
    .bind(a.customer)
    .bind(mail_node)
    .bind(other_node)
    .execute(&w.root)
    .await
    .unwrap();
    let mut top_up_of = BTreeMap::new();
    for reseller in [
        a.master, a.reseller, a.sibling, b.master, b.reseller, b.sibling,
    ] {
        crate::wallets::can_be_invoiced(w, reseller).await;
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO billing.payment_requests (id, buyer_reseller_id, purpose, description,
                 amount_minor, expires_at) VALUES ($1, $2, 'top_up', 'T', 100, now())",
        )
        .bind(id)
        .bind(reseller)
        .execute(&w.root)
        .await
        .unwrap();
        top_up_of.insert(reseller, id);
    }
    let mut prices_of = BTreeMap::new();
    let plans = [
        plan_of(w, &a, &mut prices_of).await,
        plan_of(w, &b, &mut prices_of).await,
    ];
    let mut subscription_of = BTreeMap::new();
    for customer in customer_of.values().copied().collect::<BTreeSet<_>>() {
        let id = subscription_in(w, customer, plans[0]).await;
        subscription_of.insert(customer, id);
    }
    let mut order_of = BTreeMap::new();
    for (&customer, &subscription) in &subscription_of {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO billing.payment_requests (id, buyer_customer_id, purpose, subscription_id,
                 subscription_version, plan_id, interval, extra_mailboxes, description,
                 amount_minor, expires_at)
             SELECT $1, $2, 'renewal', $3, version, plan_id, interval, 0, 'O', 100, now()
             FROM billing.subscriptions WHERE id = $3",
        )
        .bind(id)
        .bind(customer)
        .bind(subscription)
        .execute(&w.root)
        .await
        .unwrap();
        order_of.insert(customer, id);
    }
    let mut payment_of = BTreeMap::new();
    for (&buyer, &request) in top_up_of.iter().chain(&order_of) {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO billing.payments (id, provider, provider_payment_id, request_id,
                 buyer_reseller_id, buyer_customer_id, amount_minor, currency, outcome)
             SELECT $1, 'razorpay', $1::text, id, buyer_reseller_id, buyer_customer_id, 100, 'INR',
                 'applied' FROM billing.payment_requests WHERE id = $2",
        )
        .bind(id)
        .bind(request)
        .execute(&w.root)
        .await
        .unwrap();
        payment_of.insert(buyer, id);
    }
    let mut document_of = BTreeMap::new();
    let resellers = [&a, &b]
        .into_iter()
        .flat_map(|t| [t.master, t.reseller, t.sibling]);
    for tenant in resellers.chain(domain_of.keys().copied()) {
        document_of.insert(tenant, document_for(w, tenant).await);
    }
    let super_admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let mut grant_of = BTreeMap::new();
    for user in [super_admin.id, support.id] {
        grant_of.insert(user, grant_row(w, user, a.customer).await);
    }
    let mut scene = Scene {
        document_of,
        super_admin,
        support,
        opened: User {
            role: OPENED,
            ..w.user(Home::Platform, "SUPPORT_AGENT").await
        },
        grant_of,
        mail_node,
        mail_move,
        customer_of,
        domain_of,
        mail_of,
        groups_of,
        top_up_of,
        order_of,
        payment_of,
        plans,
        prices_of,
        subscription_of,
        a,
        b,
        direct,
        master_staff,
        full_staff,
        key_of: BTreeMap::new(),
    };
    let users: Vec<Uuid> = scene.users().iter().map(|user| user.id).collect();
    for user in users {
        scene.key_of.insert(user, key_row(w, user).await);
    }
    scene
}

/// Support staff inside a customer.
const OPENED: &str = "SUPPORT_AGENT with a customer";

/// Someone who sends requests, and exactly what the plan lets them see.
struct Caller<'a> {
    user: &'a User,
    holds: &'static [&'static str],
    users: BTreeSet<Uuid>,
    resellers: BTreeSet<Uuid>,
    customers: BTreeSet<Uuid>,
    mail_nodes: BTreeSet<Uuid>,
    mail_moves: BTreeSet<Uuid>,
    domains: BTreeSet<Uuid>,
    mailboxes: BTreeSet<Uuid>,
    shared: BTreeSet<Uuid>,
    forwarders: BTreeSet<Uuid>,
    lists: BTreeSet<Uuid>,
    imports: BTreeSet<Uuid>,
    mail_imports: BTreeSet<Uuid>,
    microsoft_tenants: BTreeSet<Uuid>,
    abuse_cases: BTreeSet<Uuid>,
    top_ups: BTreeSet<Uuid>,
    orders: BTreeSet<Uuid>,
    payments: BTreeSet<Uuid>,
    /// Resellers and customers.
    tenants: BTreeSet<Uuid>,
    documents: BTreeSet<Uuid>,
    api_keys: BTreeSet<Uuid>,
    plans: BTreeSet<Uuid>,
    prices: BTreeSet<Uuid>,
    subscriptions: BTreeSet<Uuid>,
    grants: BTreeSet<Uuid>,
    home: Uuid,
    own: Uuid,
}

impl Caller<'_> {
    /// `holds` is shared with staff who were given permissions, but some are
    /// for administrators only.
    fn may(&self, needs: &str) -> bool {
        let admin = !["SUPPORT_AGENT", OPENED, "RESELLER_STAFF", "CUSTOMER_STAFF"]
            .contains(&self.user.role);
        self.holds.contains(&needs) || (admin && needs == "api-keys:manage")
    }

    /// Whether the route is open for this kind of caller at all.
    fn reaches(&self, route: &str) -> bool {
        let route = route.split('?').next().unwrap();
        match self.user.role {
            "SUPPORT_AGENT" => FOR_SUPPORT.contains(&route),
            OPENED => FOR_OPENED.contains(&route),
            _ => true,
        }
    }

    async fn sign_in(&self, w: &World) -> String {
        let token = w.sign_in(self.user).await;
        if self.user.role == OPENED {
            return w.opened(&token, self.own).await;
        }
        token
    }

    fn sees(&self, kind: Kind) -> &BTreeSet<Uuid> {
        match kind {
            Kind::User => &self.users,
            Kind::Reseller => &self.resellers,
            Kind::Customer => &self.customers,
            Kind::MailNode => &self.mail_nodes,
            Kind::MailMove => &self.mail_moves,
            Kind::Domain => &self.domains,
            Kind::Mailbox => &self.mailboxes,
            Kind::Shared => &self.shared,
            Kind::Forwarder => &self.forwarders,
            Kind::List => &self.lists,
            Kind::Import => &self.imports,
            Kind::MailImport => &self.mail_imports,
            Kind::MicrosoftTenant => &self.microsoft_tenants,
            Kind::TopUp => &self.top_ups,
            Kind::PaymentRequest => &self.orders,
            Kind::Payment => &self.payments,
            Kind::Tenant => &self.tenants,
            Kind::Document => &self.documents,
            Kind::ApiKey => &self.api_keys,
            Kind::Plan => &self.plans,
            Kind::Price => &self.prices,
            Kind::Subscription => &self.subscriptions,
            Kind::SupportGrant => &self.grants,
            Kind::AbuseCase => &self.abuse_cases,
        }
    }

    /// Fills in the caller's own tenants.
    fn fill(&self, text: &str) -> String {
        text.replace("{home}", &self.home.to_string())
            .replace("{own}", &self.own.to_string())
            .replace(
                "{plan}",
                &self.plans.first().copied().unwrap_or_default().to_string(),
            )
    }
}

/// Not a permission: masters have `wallets:manage` as well, but only the
/// platform can pay back.
const PLATFORM_WALLETS: &str = "wallets:manage on the platform";
/// The same for switching a brand off.
const PLATFORM_BRANDS: &str = "branding:manage on the platform";
/// Permissions by role, as the plans of Phases 2 to 6 have them.
const SUPER: &[&str] = &[
    "abuse:read",
    "abuse:manage",
    "backups:read",
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "resellers:read",
    "resellers:manage",
    "customers:read",
    "customers:manage",
    "mail-nodes:read",
    "mail-nodes:manage",
    "mail-queue:manage",
    "monitoring:read",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
    "wallets:manage",
    PLATFORM_WALLETS,
    "branding:manage",
    PLATFORM_BRANDS,
    "plans:assign",
    "plans:manage",
    CATALOGUE,
    SELLER,
    "support:access",
];
const MASTER: &[&str] = &[
    "abuse:read",
    "abuse:manage",
    "branding:manage",
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "resellers:read",
    "resellers:manage",
    "customers:read",
    "customers:manage",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
    "wallets:manage",
    "plans:manage",
    SELLER,
];
/// Who was given everything that staff of a master can get.
const MASTER_STAFF: &[&str] = &[
    "abuse:read",
    "abuse:manage",
    "branding:manage",
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "resellers:read",
    "resellers:manage",
    "customers:read",
    "customers:manage",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
    SELLER,
];
const RESELLER: &[&str] = &[
    "abuse:read",
    "abuse:manage",
    "branding:manage",
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "resellers:read",
    "customers:read",
    "customers:manage",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
    "plans:manage",
    SELLER,
];
/// Who was given everything that staff of a reseller can get.
const FULL_STAFF: &[&str] = &[
    "abuse:read",
    "abuse:manage",
    "branding:manage",
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "resellers:read",
    "customers:read",
    "customers:manage",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
    SELLER,
];
/// Which of them do not depend on a customer.
const SUPPORT: &[&str] = &["mail-nodes:read", "monitoring:read", "support:access"];
const SUPPORT_OPENED: &[&str] = &[
    "users:read",
    "audit:read",
    "customers:read",
    "domains:read",
    "mail-log:read",
    "mailboxes:read",
    "billing:read",
];
const STAFF: &[&str] = &[
    "users:read",
    "resellers:read",
    "customers:read",
    "domains:read",
    "mailboxes:read",
];
const CUSTOMER: &[&str] = &[
    "users:read",
    "users:manage",
    "users:support",
    "audit:read",
    "domains:read",
    "domains:manage",
    "mail-log:read",
    "mailboxes:read",
    "mailboxes:manage",
    "billing:read",
    "billing:manage",
];

impl Scene {
    fn users(&self) -> Vec<&User> {
        let mut users = self.a.users();
        users.extend(self.b.users());
        users.extend([
            &self.super_admin,
            &self.support,
            &self.opened,
            &self.direct,
            &self.master_staff,
            &self.full_staff,
        ]);
        users
    }

    fn resellers(&self) -> Vec<Uuid> {
        let (a, b) = (&self.a, &self.b);
        vec![
            a.master, a.reseller, a.sibling, b.master, b.reseller, b.sibling,
        ]
    }

    fn customers(&self) -> Vec<Uuid> {
        let all: BTreeSet<Uuid> = self.customer_of.values().copied().collect();
        all.into_iter().collect()
    }

    /// All for the platform, else what the direct seller offers.
    fn plans_for(&self, user: &User, resellers: &[Uuid]) -> BTreeSet<Uuid> {
        if ["SUPER_ADMIN", "SUPPORT_AGENT"].contains(&user.role) {
            return self.plans.into();
        }
        let mut plans = BTreeSet::new();
        for (tree, plan) in [&self.a, &self.b].into_iter().zip(self.plans) {
            let buyers = [
                tree.customer_admin.id,
                tree.customer_staff.id,
                tree.master_customer_admin.id,
            ];
            let opened = user.role == OPENED && tree.master == self.a.master;
            let below = [tree.master, tree.reseller, tree.sibling];
            if opened || buyers.contains(&user.id) || resellers.iter().any(|id| below.contains(id))
            {
                plans.insert(plan);
            }
        }
        plans
    }

    fn callers(&self) -> Vec<Caller<'_>> {
        let (a, b) = (&self.a, &self.b);
        let caller = |user, holds, users: &[&User], resellers: &[Uuid], customers: &[Uuid]| {
            Caller {
                orders: BTreeSet::new(),
                payments: BTreeSet::new(),
                grants: BTreeSet::new(),
                user,
                holds,
                users: users.iter().map(|user| user.id).collect(),
                resellers: resellers.iter().copied().collect(),
                customers: customers.iter().copied().collect(),
                // Mail servers belong to the platform.
                mail_nodes: (user.role == "SUPER_ADMIN" || user.role == "SUPPORT_AGENT")
                    .then_some(self.mail_node)
                    .into_iter()
                    .collect(),
                mail_moves: (user.role == "SUPER_ADMIN" || user.role == "SUPPORT_AGENT")
                    .then_some(self.mail_move)
                    .into_iter()
                    .collect(),
                domains: customers.iter().map(|id| self.domain_of[id]).collect(),
                mailboxes: customers
                    .iter()
                    .flat_map(|id| [self.mail_of[id].mailbox, self.groups_of[id].shared])
                    .collect(),
                shared: customers
                    .iter()
                    .map(|id| self.groups_of[id].shared)
                    .collect(),
                forwarders: customers
                    .iter()
                    .flat_map(|id| [self.mail_of[id].forwarder, self.groups_of[id].list])
                    .collect(),
                lists: customers.iter().map(|id| self.groups_of[id].list).collect(),
                api_keys: users.iter().map(|user| self.key_of[&user.id]).collect(),
                imports: customers.iter().map(|id| self.mail_of[id].import).collect(),
                mail_imports: customers
                    .iter()
                    .map(|id| self.mail_of[id].old_mail)
                    .collect(),
                microsoft_tenants: customers
                    .iter()
                    .map(|id| self.mail_of[id].microsoft)
                    .collect(),
                abuse_cases: customers.iter().map(|id| self.mail_of[id].case).collect(),
                top_ups: resellers.iter().map(|id| self.top_up_of[id]).collect(),
                tenants: resellers.iter().chain(customers).copied().collect(),
                // What a customer bought from the platform is not shown to its
                // reseller, which may be a later one.
                documents: resellers
                    .iter()
                    .chain(customers.iter().filter(|_| {
                        user.role.starts_with("CUSTOMER")
                            || ["SUPER_ADMIN", "SUPPORT_AGENT", OPENED].contains(&user.role)
                    }))
                    .map(|id| self.document_of[id])
                    .collect(),
                plans: self.plans_for(user, resellers),
                prices: self
                    .prices_of
                    .get(&match user.role {
                        "SUPER_ADMIN" | "SUPPORT_AGENT" => None,
                        _ => Some(resellers.first().copied().unwrap_or_default()),
                    })
                    .into_iter()
                    .flatten()
                    .copied()
                    .collect(),
                subscriptions: customers
                    .iter()
                    .map(|id| self.subscription_of[id])
                    .collect(),
                home: resellers.first().copied().unwrap_or_default(),
                own: customers.first().copied().unwrap_or_default(),
            }
        };
        let tree = |t: &Tree| {
            (
                [t.master, t.reseller, t.sibling],
                [
                    t.customer,
                    self.customer_of[&t.sibling_customer_admin.id],
                    self.customer_of[&t.master_customer_admin.id],
                ],
            )
        };
        let mut a_users = a.users();
        a_users.extend([&self.master_staff, &self.full_staff]);
        let (a_resellers, a_customers) = tree(a);
        let (b_resellers, b_customers) = tree(b);
        let team = [
            &a.reseller_admin,
            &a.reseller_staff,
            &self.full_staff,
            &a.customer_admin,
            &a.customer_staff,
        ];
        let b_team = [
            &b.reseller_admin,
            &b.reseller_staff,
            &b.customer_admin,
            &b.customer_staff,
        ];
        let (all_users, all_resellers) = (self.users(), self.resellers());
        // The customer to move comes first.
        let mut all_customers = vec![a.customer];
        all_customers.extend(self.customers());
        let (under, own) = ([a.reseller], [a.customer]);
        let mut callers = vec![
            caller(
                &self.super_admin,
                SUPER,
                &all_users,
                &all_resellers,
                &all_customers,
            ),
            caller(
                &self.support,
                SUPPORT,
                &all_users,
                &all_resellers,
                &all_customers,
            ),
            caller(
                &self.opened,
                SUPPORT_OPENED,
                &[&a.customer_admin, &a.customer_staff],
                &[],
                &own,
            ),
            caller(
                &a.master_admin,
                MASTER,
                &a_users,
                &a_resellers,
                &a_customers,
            ),
            caller(
                &self.master_staff,
                MASTER_STAFF,
                &a_users,
                &a_resellers,
                &a_customers,
            ),
            caller(&a.reseller_admin, RESELLER, &team, &under, &own),
            caller(&self.full_staff, FULL_STAFF, &team, &under, &own),
            caller(&a.reseller_staff, STAFF, &team, &under, &own),
            caller(
                &a.sibling_admin,
                RESELLER,
                &[&a.sibling_admin, &a.sibling_customer_admin],
                &[a.sibling],
                &a_customers[1..2],
            ),
            caller(
                &a.customer_admin,
                CUSTOMER,
                &[&a.customer_admin, &a.customer_staff],
                &[],
                &own,
            ),
            caller(&a.customer_staff, &[], &[], &[], &own),
            caller(
                &a.master_customer_admin,
                CUSTOMER,
                &[&a.master_customer_admin],
                &[],
                &a_customers[2..],
            ),
            caller(
                &self.direct,
                CUSTOMER,
                &[&self.direct],
                &[],
                &[self.customer_of[&self.direct.id]],
            ),
            caller(
                &b.master_admin,
                MASTER,
                &b.users(),
                &b_resellers,
                &b_customers,
            ),
            caller(
                &b.reseller_admin,
                RESELLER,
                &b_team,
                &[b.reseller],
                &[b.customer],
            ),
        ];
        for caller in &mut callers {
            caller.grants = match caller.user.role {
                "SUPER_ADMIN" => self.grant_of.values().copied().collect(),
                _ => self
                    .grant_of
                    .get(&caller.user.id)
                    .copied()
                    .into_iter()
                    .collect(),
            };
            let mut buyers = caller.resellers.clone();
            // Between a customer and the platform. No reseller sees it.
            if ["SUPER_ADMIN", "SUPPORT_AGENT"].contains(&caller.user.role) || buyers.is_empty() {
                buyers.extend(&caller.customers);
            }
            for buyer in &buyers {
                let asked = self.top_up_of.get(buyer).or(self.order_of.get(buyer));
                caller.orders.extend(asked);
                caller.payments.extend(self.payment_of.get(buyer));
            }
        }
        callers
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn foreign_ids_do_not_exist() {
    let w = World::new().await;
    let scene = scene(&w).await;
    // Something to lose for every possible victim.
    for user in scene.users() {
        sqlx::query(
            "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
             VALUES ($1, $2, 'active', '10.0.0.1', 'x', now() + interval '1 day')",
        )
        .bind(Uuid::now_v7())
        .bind(user.id)
        .execute(&w.root)
        .await
        .unwrap();
    }
    // The status of a foreign tenant must not show either.
    for sql in [
        "UPDATE reseller.resellers SET status = 'closed', status_rank = 100 WHERE id = $1",
        "UPDATE customer.customers SET status = 'suspended', status_rank = 100
         WHERE reseller_id = $1",
    ] {
        sqlx::query(sql)
            .bind(scene.b.sibling)
            .execute(&w.root)
            .await
            .unwrap();
    }
    let users: Vec<Uuid> = scene.users().iter().map(|user| user.id).collect();
    // The ID of a customer is no reseller's, and the reverse.
    let tenants = [scene.resellers(), scene.customers()].concat();
    let nodes = vec![scene.mail_node];
    let moves = vec![scene.mail_move];
    let domains: Vec<Uuid> = scene.domain_of.values().copied().collect();
    let mail = |id: fn(&Mail) -> Uuid| scene.mail_of.values().map(id).collect::<Vec<Uuid>>();
    let mailboxes = mail(|mail| mail.mailbox);
    let forwarders = mail(|mail| mail.forwarder);
    let shared: Vec<Uuid> = scene.groups_of.values().map(|g| g.shared).collect();
    let lists: Vec<Uuid> = scene.groups_of.values().map(|g| g.list).collect();
    let imports = mail(|mail| mail.import);
    let mail_imports = mail(|mail| mail.old_mail);
    let microsoft_tenants = mail(|mail| mail.microsoft);
    let abuse_cases = mail(|mail| mail.case);
    let top_ups: Vec<Uuid> = scene.top_up_of.values().copied().collect();
    let mut orders = top_ups.clone();
    orders.extend(scene.order_of.values());
    let payments: Vec<Uuid> = scene.payment_of.values().copied().collect();
    let documents: Vec<Uuid> = scene.document_of.values().copied().collect();
    let api_keys: Vec<Uuid> = scene.key_of.values().copied().collect();
    let plans = scene.plans.to_vec();
    let prices = scene.prices_of.values().flatten().copied().collect();
    let subscriptions = scene.subscription_of.values().copied().collect();
    let grants = scene.grant_of.values().copied().collect();

    let (mut hidden, mut refused) = (0, 0);
    for caller in scene.callers() {
        let role = caller.user.role;
        let token = caller.sign_in(&w).await;
        let before = state_of(&w).await;
        for (route, kind, needs, body) in naming_requests() {
            let allowed = caller.may(needs) && caller.reaches(route);
            w.reset_limits(caller.user.id).await;
            let route = caller.fill(route);
            let body = match body {
                Value::Null => Value::Null,
                body => serde_json::from_str(&caller.fill(&body.to_string())).unwrap(),
            };
            let missing = send(&w, &route, Uuid::now_v7(), Some(&token), &body).await;
            let (status, code) = if allowed {
                (404, "NOT_FOUND")
            } else {
                (403, "FORBIDDEN")
            };
            assert_eq!(
                (missing.status.as_u16(), missing.code()),
                (status, code),
                "{role} {route}: {}",
                missing.body
            );
            let everything = match kind {
                Kind::User => &users,
                Kind::Reseller | Kind::Customer | Kind::Tenant => &tenants,
                Kind::MailNode => &nodes,
                Kind::MailMove => &moves,
                Kind::Domain => &domains,
                Kind::Mailbox => &mailboxes,
                Kind::Shared => &shared,
                Kind::Forwarder => &forwarders,
                Kind::List => &lists,
                Kind::Import => &imports,
                Kind::MailImport => &mail_imports,
                Kind::MicrosoftTenant => &microsoft_tenants,
                Kind::TopUp => &top_ups,
                Kind::PaymentRequest => &orders,
                Kind::Payment => &payments,
                Kind::Document => &documents,
                Kind::ApiKey => &api_keys,
                Kind::Plan => &plans,
                Kind::Price => &prices,
                Kind::Subscription => &subscriptions,
                Kind::SupportGrant => &grants,
                Kind::AbuseCase => &abuse_cases,
            };
            for id in everything {
                // Without the permission even the caller's own IDs say nothing.
                if allowed && caller.sees(kind).contains(id) {
                    continue;
                }
                if route.contains("/export") {
                    w.reset_limits(caller.user.id).await; // ten files an hour
                }
                let reply = send(&w, &route, *id, Some(&token), &body).await;
                assert_eq!(
                    (reply.status, &reply.body),
                    (missing.status, &missing.body),
                    "{role} {route} reveals that {id} exists"
                );
                *(if allowed { &mut hidden } else { &mut refused }) += 1;
            }
        }
        // The platform is a foreign tenant as well.
        if caller.holds.contains(&"users:manage") && role != "SUPER_ADMIN" {
            w.post(
                "/api/v1/users",
                json!({"email": "new@example.com", "display_name": "N",
                    "role": "SUPPORT_AGENT", "tenant": {"kind": "platform", "id": null}}),
            )
            .token(&token)
            .send()
            .await
            .expect_error(404, "NOT_FOUND");
        }
        assert_eq!(state_of(&w).await, before, "{role} changed something");
    }
    assert!(hidden > 2000, "only {hidden} foreign IDs");
    assert!(refused > 1000, "only {refused} refusals");
}

/// All pages of a list. Also checks the order and that nothing comes twice.
async fn list(w: &World, token: &str, path: &str) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut cursor = String::new();
    let and = if path.contains('?') { '&' } else { '?' };
    loop {
        let page = w
            .get(&format!("{path}{and}limit=2{cursor}"))
            .token(token)
            .send()
            .await
            .expect(200);
        items.extend(page.data().as_array().unwrap().iter().cloned());
        match page.body["page"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    let order: Vec<Uuid> = items.iter().map(|item| id_in(&item["id"])).collect();
    assert!(order.is_sorted_by(|a, b| a > b), "{path}: {order:?}");
    items
}

fn id_in(value: &Value) -> Uuid {
    value.as_str().unwrap().parse().unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_contain_exactly_the_scope() {
    let w = World::new().await;
    let scene = scene(&w).await;
    for caller in scene.callers() {
        let role = caller.user.role;
        let token = caller.sign_in(&w).await;
        for (path, needs, kind, above) in [
            ("/api/v1/users", "users:read", Kind::User, None),
            (
                "/api/v1/resellers",
                "resellers:read",
                Kind::Reseller,
                Some("parent"),
            ),
            (
                "/api/v1/customers",
                "customers:read",
                Kind::Customer,
                Some("reseller"),
            ),
            (
                "/api/v1/mail-moves",
                "mail-nodes:read",
                Kind::MailMove,
                None,
            ),
            ("/api/v1/domains", "domains:read", Kind::Domain, None),
            ("/api/v1/mailboxes", "mailboxes:read", Kind::Mailbox, None),
            ("/api/v1/imports", "mailboxes:read", Kind::MailImport, None),
            (
                "/api/v1/forwarders",
                "mailboxes:read",
                Kind::Forwarder,
                None,
            ),
            ("/api/v1/lists", "mailboxes:read", Kind::List, None),
            ("/api/v1/abuse-cases", "abuse:read", Kind::AbuseCase, None),
            ("/api/v1/invoices", "billing:read", Kind::Document, None),
            ("/api/v1/payments", "billing:read", Kind::Payment, None),
            (
                "/api/v1/payment-requests",
                "billing:read",
                Kind::PaymentRequest,
                None,
            ),
            ("/api/v1/plans", "billing:read", Kind::Plan, None),
            ("/api/v1/prices", SELLER, Kind::Price, None),
            (
                "/api/v1/usage?of=customers",
                "customers:read",
                Kind::Customer,
                Some("reseller"),
            ),
            (
                "/api/v1/support/resellers",
                "support:access",
                Kind::Reseller,
                Some("reseller"),
            ),
            (
                "/api/v1/support/customers",
                "support:access",
                Kind::Customer,
                Some("reseller"),
            ),
            (
                "/api/v1/support-grants",
                "support:access",
                Kind::SupportGrant,
                None,
            ),
            (
                "/api/v1/subscriptions",
                "billing:read",
                Kind::Subscription,
                None,
            ),
        ] {
            if !caller.may(needs) || !caller.reaches(&format!("GET {path}")) {
                w.get(path)
                    .token(&token)
                    .send()
                    .await
                    .expect_error(403, "FORBIDDEN");
                continue;
            }
            let items = list(&w, &token, path).await;
            let listed: BTreeSet<Uuid> = items.iter().map(|item| id_in(&item["id"])).collect();
            assert_eq!(&listed, caller.sees(kind), "{role} {path}");
            // Whoever is above the scope is not named.
            for item in &items {
                let above = above.map_or(&Value::Null, |field| &item[field]);
                assert!(
                    above.is_null() || caller.resellers.contains(&id_in(above)),
                    "{role}: {item}"
                );
            }
        }
    }
}

/// Something to divide, unless the reseller has it already.
const SOME_TOTAL: &str =
    "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
     SELECT $1, (SELECT id FROM billing.plans ORDER BY id LIMIT 1),
         CASE WHEN parent_id IS NULL THEN 1000 ELSE 100 END, 1073741824
     FROM reseller.resellers WHERE id = $1 ON CONFLICT DO NOTHING";

/// Proves that the 404 answers above come from the tenant check: the same
/// requests work inside the scope.
#[tokio::test]
#[ignore = "needs services"]
async fn the_same_requests_work_inside_the_scope() {
    let mut w = World::new().await;
    let scene = scene(&w).await;
    let a = &scene.a;
    for reseller in [a.master, a.reseller] {
        crate::subscriptions::fund(&w, reseller, 1_000_000).await;
        sqlx::query(SOME_TOTAL)
            .bind(reseller)
            .execute(&w.root)
            .await
            .unwrap();
    }
    let mut callers = scene.callers();
    callers.retain(|caller| [a.reseller_admin.id, a.master_admin.id].contains(&caller.user.id));
    // The master last, because it moves the reseller's customer away.
    callers.reverse();
    let mut failures = Vec::new();
    for caller in callers {
        let master = caller.user.id == a.master_admin.id;
        let token = caller.sign_in(&w).await;
        for (route, kind, needs, body) in naming_requests() {
            let to_master = body["tenant"]["kind"] == "master";
            if !caller.may(needs) || (to_master && !master) {
                continue;
            }
            // Only a master pays the platform online.
            let top_up = route.ends_with("/top-ups");
            if top_up && !master {
                continue;
            }
            // A price is for those directly below: a reseller has only customers,
            // and the customer of the reseller is not the master's.
            let price = route.contains("/prices");
            if price && kind == Kind::Reseller && !master {
                continue;
            }
            let own_customer = if master && price {
                scene.customer_of[&a.master_customer_admin.id]
            } else {
                a.customer
            };
            let orders = route.contains("/subscriptions") && route.starts_with("POST");
            w.sell_elsewhere(route.ends_with("/total") || route.ends_with("/share"));
            let in_path = route.contains("/{id}");
            let fresh_mail = async || {
                let domain = active_domain(&w, a.customer, scene.mail_node).await;
                mail_in(&w, a.customer, domain).await
            };
            let id = match kind {
                Kind::Mailbox => fresh_mail().await.mailbox,
                Kind::Forwarder => fresh_mail().await.forwarder,
                Kind::Shared | Kind::List => {
                    let domain = active_domain(&w, a.customer, scene.mail_node).await;
                    let member = mail_in(&w, a.customer, domain).await.mailbox;
                    let groups = groups_in(&w, a.customer, domain, member).await;
                    if kind == Kind::Shared {
                        groups.shared
                    } else {
                        groups.list
                    }
                }
                Kind::Import => fresh_mail().await.import,
                Kind::MailImport => fresh_mail().await.old_mail,
                Kind::MicrosoftTenant => fresh_mail().await.microsoft,
                Kind::AbuseCase => fresh_mail().await.case,
                Kind::User if route.ends_with("/permissions") => {
                    let home = Home::Reseller(a.reseller);
                    w.user(home, "RESELLER_STAFF").await.id
                }
                Kind::User => {
                    let home = Home::Customer(a.customer);
                    w.user(home, "CUSTOMER_ADMIN").await.id
                }
                Kind::Customer if in_path => w.customer(Some(a.reseller)).await,
                Kind::Tenant => a.customer,
                Kind::Document => scene.document_of[&a.reseller],
                Kind::PaymentRequest => scene.top_up_of[&a.reseller],
                Kind::Payment => scene.payment_of[&a.reseller],
                Kind::Customer if orders => w.customer(Some(a.reseller)).await,
                Kind::Customer => own_customer,
                Kind::Plan => scene.plans[0],
                Kind::Price => {
                    // The others are still needed.
                    let id = Uuid::now_v7();
                    sqlx::query(
                        "INSERT INTO billing.prices (id, plan_id, interval, seller_id, base_minor,
                             created_by) VALUES ($1, $2, 'year', $3, 5, $4)",
                    )
                    .bind(id)
                    .bind(scene.plans[0])
                    .bind(caller.home)
                    .bind(caller.user.id)
                    .execute(&w.root)
                    .await
                    .unwrap();
                    id
                }
                Kind::SupportGrant => unreachable!("only for the platform"),
                Kind::Subscription => {
                    let customer = w.customer(Some(a.reseller)).await;
                    subscription_in(&w, customer, scene.plans[0]).await
                }
                Kind::TopUp => scene.top_up_of[&a.reseller],
                Kind::Reseller if top_up => a.master,
                // Each reseller changes only its own brand.
                Kind::Reseller if route.contains("/brands/") => caller.home,
                Kind::Reseller if in_path && master => w.reseller(Some(a.master)).await,
                Kind::Reseller if to_master || !body["parent"].is_null() => a.master,
                Kind::Reseller if master && route.ends_with("/move") => a.sibling,
                Kind::Reseller => a.reseller,
                Kind::ApiKey => {
                    let home = Home::Customer(a.customer);
                    key_row(&w, w.user(home, "CUSTOMER_ADMIN").await.id).await
                }
                Kind::MailNode => scene.mail_node,
                Kind::MailMove => scene.mail_move,
                Kind::Domain => active_domain(&w, a.customer, scene.mail_node).await,
            };
            // Bring the target into the state that the request changes.
            let prepare = match (kind, route.rsplit('/').next().unwrap()) {
                (Kind::User, "invitation") => Some(
                    "UPDATE identity.users SET status = 'invited', password_hash = NULL
                     WHERE id = $1",
                ),
                (Kind::User, "{id}") if route.starts_with("DELETE") => Some(
                    "UPDATE identity.users SET status = 'invited', password_hash = NULL
                     WHERE id = $1",
                ),
                (Kind::User, "restore") => {
                    Some("UPDATE identity.users SET status = 'blocked' WHERE id = $1")
                }
                (Kind::Reseller, "restore") => {
                    Some("UPDATE reseller.resellers SET status = 'suspended' WHERE id = $1")
                }
                (Kind::Customer, "restore") => {
                    Some("UPDATE customer.customers SET status = 'suspended' WHERE id = $1")
                }
                (Kind::Customer, "plan") => Some(
                    "INSERT INTO billing.given_plans (customer_id, plan_id, mailboxes)
                     SELECT $1, id, 5 FROM billing.plans LIMIT 1",
                ),
                (Kind::Reseller, "total") => Some(SOME_TOTAL),
                (Kind::Customer, "share") if route.starts_with("DELETE") => Some(
                    "INSERT INTO billing.given_plans
                         (customer_id, plan_id, mailboxes, storage_bytes, reseller_id)
                     SELECT c.id, t.plan_id, 1, 1, c.reseller_id FROM customer.customers c
                     JOIN billing.reseller_totals t USING (reseller_id) WHERE c.id = $1",
                ),
                (Kind::Domain, "imports") => Some(
                    "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
                     SELECT uuidv7(), customer_id, id, 'anna', 1 FROM mail.domains WHERE id = $1",
                ),
                (Kind::MailImport, "mailboxes") => Some(
                    "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
                     SELECT uuidv7(), customer_id, domain_id, 'bea', 1 FROM imports.jobs
                     WHERE id = $1",
                ),
                (Kind::MailImport, "start") => Some(
                    "UPDATE imports.mailboxes SET state = 'ready', problem = NULL WHERE id = $1",
                ),
                (Kind::MailImport, "finish") => Some(
                    "UPDATE imports.jobs SET state = 'running', started_at = now() WHERE id = $1",
                ),
                (Kind::Mailbox, "handover") if route.starts_with("POST") => {
                    Some("DELETE FROM imports.mailboxes WHERE mailbox_id = $1")
                }
                (Kind::Mailbox, "handover") => Some(
                    "WITH shared AS (
                         INSERT INTO mail.mailboxes
                             (id, customer_id, domain_id, local_part, quota_bytes, kind)
                         SELECT uuidv7(), customer_id, domain_id, local_part, quota_bytes, 'shared'
                         FROM mail.mailboxes WHERE id = $1 RETURNING *),
                     closed AS (
                         UPDATE mail.mailboxes SET release_requested_at = now(),
                             address_free_at = now() WHERE id = $1),
                     moved AS (
                         UPDATE mail.addresses SET mailbox_id = shared.id FROM shared
                         WHERE mailbox_id = $1),
                     had AS (
                         INSERT INTO mail.former_names
                             (mailbox_id, domain_id, customer_id, local_part, reason, returns)
                         SELECT $1, domain_id, customer_id, local_part, 'released', true FROM shared)
                     INSERT INTO mail.handovers (mailbox_id, shared_id, domain_id, customer_id,
                         folder, old_mail, address_moved_at)
                     SELECT $1, id, domain_id, customer_id, 'Anna', 'none', now() FROM shared",
                ),
                (Kind::Mailbox, "invitation") if route.starts_with("DELETE") => Some(
                    "UPDATE mail.mailboxes SET invitation_expires_at = now() WHERE id = $1",
                ),
                (Kind::Mailbox, "recovery") => Some(
                    "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, usable_from)
                     SELECT id, customer_id, 'x@other.test', now() FROM mail.mailboxes WHERE id = $1",
                ),
                (Kind::Mailbox, "restore") => Some(
                    "UPDATE mail.mailboxes SET suspension_reason = 'abuse', suspension_rank = 0
                     WHERE id = $1",
                ),
                (Kind::Mailbox, "sending-block") if route.starts_with("DELETE") => Some(
                    "UPDATE mail.mailboxes SET sending_blocked_at = now() - interval '1 hour',
                         sending_block_rank = 60, password_changed_at = now() WHERE id = $1",
                ),
                (Kind::Domain, "restore") => Some(
                    "UPDATE mail.domains SET suspension_reason = 'abuse', suspension_rank = 0
                     WHERE id = $1",
                ),
                (Kind::Reseller, "logo") => Some(
                    "INSERT INTO reseller.brands
                         (reseller_id, name, name_key, color, logo, logo_type, logo_hash)
                     VALUES ($1, 'Old', $1::text, '#123456', 'x', 'image/png', sha256('x'))
                     ON CONFLICT (reseller_id) DO UPDATE
                     SET logo = 'x', logo_type = 'image/png', logo_hash = sha256('x')",
                ),
                (Kind::Subscription, "resume") => Some(
                    "UPDATE billing.subscriptions SET cancel_at_period_end = true WHERE id = $1",
                ),
                _ => None,
            };
            if let Some(sql) = prepare {
                sqlx::query(sql).bind(id).execute(&w.root).await.unwrap();
            }
            let linked = async |sql: &'static str, other: Uuid| {
                sqlx::query(sql)
                    .bind(id)
                    .bind(other)
                    .execute(&w.root)
                    .await
                    .unwrap();
            };
            let mut body = body;
            if route == "DELETE /api/v1/mailboxes/{id}/absence" {
                let sql =
                    "INSERT INTO mail.mailbox_absences (mailbox_id, customer_id, subject, body)
                           SELECT id, customer_id, 'Away', 'Back soon' FROM mail.mailboxes
                           WHERE id = $1 ON CONFLICT DO NOTHING";
                sqlx::query(sql).bind(id).execute(&w.root).await.unwrap();
            }
            if route == "POST /api/v1/mailboxes/{id}/handover" {
                let sql = "INSERT INTO mail.mailboxes
                               (id, customer_id, domain_id, local_part, quota_bytes)
                           SELECT uuidv7(), customer_id, domain_id, 'colleague', 1
                           FROM mail.mailboxes WHERE id = $1 RETURNING id";
                let colleague: Uuid = sqlx::query_scalar(sql)
                    .bind(id)
                    .fetch_one(&w.root)
                    .await
                    .unwrap();
                body["members"] = json!([colleague]);
            }
            let new = match route {
                "POST /api/v1/mailboxes/{id}/address" => Some("address"),
                "DELETE /api/v1/mailboxes/{id}/handover" => Some("address_for_shared"),
                _ => None,
            };
            if let Some(field) = new {
                let sql = "SELECT 'new@' || d.name FROM mail.mailboxes m
                           JOIN mail.domains d ON d.id = m.domain_id WHERE m.id = $1";
                let address: String = sqlx::query_scalar(sql)
                    .bind(id)
                    .fetch_one(&w.root)
                    .await
                    .unwrap();
                body[field] = json!(address);
            }
            match route.split_once("/domains/{id}/") {
                Some((method, "main")) => {
                    let other = active_domain(&w, a.customer, scene.mail_node).await;
                    if method.starts_with("DELETE") {
                        let sql = "UPDATE mail.domains SET main_domain_id = $2 WHERE id = $1";
                        linked(sql, other).await;
                    } else {
                        w.sql("UPDATE infrastructure.mail_nodes SET rules_version = 1000")
                            .await;
                        body["main"] = json!(other);
                    }
                }
                Some((method, "catch-all")) => {
                    let mailbox = mail_in(&w, a.customer, id).await.mailbox;
                    if method.starts_with("DELETE") {
                        let sql = "UPDATE mail.domains SET catch_all_mailbox_id = $2 WHERE id = $1";
                        linked(sql, mailbox).await;
                    } else {
                        w.sql("UPDATE infrastructure.mail_nodes SET rules_version = 1000")
                            .await;
                        body["mailbox"] = json!(mailbox);
                    }
                }
                _ => {}
            }
            let asked = route;
            if route.ends_with("/mail-rules/off") {
                let sql = "INSERT INTO mail.rules (customer_id, footer) VALUES ($1, 'x')";
                sqlx::query(sql).bind(id).execute(&w.root).await.unwrap();
            }
            let mut route = caller.fill(route);
            if route.ends_with("/phones/{phone}") {
                for sql in [
                    "INSERT INTO customer.sign_in_rules (customer_id, active_sync)
                     SELECT customer_id, true FROM mail.mailboxes WHERE id = $1
                     ON CONFLICT (customer_id) DO UPDATE SET active_sync = true",
                    "INSERT INTO mail.mailbox_phones (mailbox_id, customer_id, phones)
                     SELECT id, customer_id, '[{\"device_id\": \"TEST1234567890\", \"kind\": \"iPhone\",
                         \"first_seen_at\": null, \"last_seen_at\": null}]'
                     FROM mail.mailboxes WHERE id = $1
                     ON CONFLICT (mailbox_id) DO UPDATE SET phones = excluded.phones, removing = '{}'",
                ] {
                    sqlx::query(sql).bind(id).execute(&w.root).await.unwrap();
                }
                let path = format!("/api/v1/mailboxes/{id}/phones");
                let phones = w.get(&path).token(&token).send().await.expect(200);
                let phone = phones.data()["items"][0]["id"].as_str().unwrap();
                route = route.replace("{phone}", phone);
            }
            let body = match body {
                Value::Null => Value::Null,
                body => serde_json::from_str(&caller.fill(&body.to_string())).unwrap(),
            };
            let mut body = body;
            if route.ends_with("/cloudflare/apply") {
                let preview = route.replace("/apply", "/preview");
                let plan = send(&w, &preview, id, Some(&token), &body)
                    .await
                    .expect(200);
                body["fingerprint"] = plan.data()["fingerprint"].clone();
            }
            if orders && !body["amount_minor"].is_null() {
                let preview = match route.strip_suffix("/change") {
                    Some(path) => format!("{path}/preview"),
                    None => format!("{route}/preview"),
                };
                let quote = send(&w, &preview, id, Some(&token), &body).await;
                body["amount_minor"] = quote.expect(200).data()["amount_minor"].clone();
            }
            let before = state_of(&w).await;
            let reply = send(&w, &route, id, Some(&token), &body).await;
            // Sees the customer, but only the platform decides this.
            let platform_only = ["/sending-block", "/erase"];
            if kind == Kind::Customer && platform_only.iter().any(|end| route.ends_with(end)) {
                reply.expect_error(403, "FORBIDDEN");
                continue;
            }
            // So is that, by the company itself.
            let company_only = [
                "PUT /api/v1/customers/{id}/mail-rules",
                "PUT /api/v1/mailboxes/{id}/copies",
                "POST /api/v1/customers/{id}/mail-rules/senders",
                "DELETE /api/v1/customers/{id}/mail-rules/senders/{sender}",
            ];
            if company_only.contains(&asked) {
                reply.expect_error(403, "FORBIDDEN");
                continue;
            }
            if !reply.status.is_success() {
                failures.push(format!("{} {route}: {}", caller.user.role, reply.body));
                continue;
            }
            // The comparison in the test above would notice this change. A
            // reseller has only itself to move a customer to.
            let reads = route.starts_with("GET") || route.ends_with("/preview");
            if !reads && !(route.ends_with("/move") && !master) {
                assert_ne!(state_of(&w).await, before, "{route} did nothing");
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn filters_return_only_the_named_tenant() {
    let w = World::new().await;
    let scene = scene(&w).await;
    let a = &scene.a;
    let staff = [
        a.reseller_admin.id,
        a.reseller_staff.id,
        scene.full_staff.id,
    ];
    let cases = [
        (
            format!("resellers?parent={}", a.master),
            vec![a.reseller, a.sibling],
        ),
        (format!("resellers?parent={}", a.reseller), vec![]),
        (
            format!("customers?reseller={}", a.reseller),
            vec![a.customer],
        ),
        (
            format!("customers?reseller={}", a.master),
            vec![scene.customer_of[&a.master_customer_admin.id]],
        ),
        (
            format!("usage?of=customers&reseller={}", a.reseller),
            vec![a.customer],
        ),
        (
            format!("usage?of=resellers&reseller={}", a.reseller),
            vec![a.reseller],
        ),
        (format!("users?reseller={}", a.reseller), staff.to_vec()),
        (
            format!("users?customer={}", a.customer),
            vec![a.customer_admin.id, a.customer_staff.id],
        ),
        (
            format!("domains?customer={}", a.customer),
            vec![scene.domain_of[&a.customer]],
        ),
        (
            format!("imports?customer={}", a.customer),
            vec![scene.mail_of[&a.customer].old_mail],
        ),
        (
            format!("imports?domain={}", scene.domain_of[&a.customer]),
            vec![scene.mail_of[&a.customer].old_mail],
        ),
        (
            format!("microsoft-tenants?customer={}", a.customer),
            vec![scene.mail_of[&a.customer].microsoft],
        ),
        (
            format!("payments?reseller={}", a.reseller),
            vec![scene.payment_of[&a.reseller]],
        ),
        (
            format!("invoices?reseller={}", a.reseller),
            vec![scene.document_of[&a.reseller]],
        ),
        (
            format!("subscriptions?customer={}", a.customer),
            vec![scene.subscription_of[&a.customer]],
        ),
    ];
    // The platform reads through a different query than everyone else.
    for user in [&a.master_admin, &scene.super_admin] {
        let token = w.sign_in(user).await;
        for (path, expected) in &cases {
            let path = format!("/api/v1/{path}");
            let reply = w.get(&path).token(&token).send().await.expect(200);
            let listed: BTreeSet<Uuid> = reply
                .data()
                .as_array()
                .unwrap()
                .iter()
                .map(|item| id_in(&item["id"]))
                .collect();
            let expected = expected.iter().copied().collect();
            assert_eq!(listed, expected, "{} {path}", user.role);
        }
    }
}

/// A reseller in a filter stands for everything below it as well.
#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_in_a_filter_includes_those_below_it() {
    let w = World::new().await;
    let scene = scene(&w).await;
    let a = &scene.a;
    let in_master: BTreeSet<Uuid> = a
        .users()
        .iter()
        .filter_map(|user| scene.customer_of.get(&user.id).copied())
        .collect();
    assert_eq!(in_master.len(), 3);
    for user in [&a.master_admin, &scene.super_admin] {
        let token = w.sign_in(user).await;
        for (reseller, customers) in [
            (a.master, in_master.clone()),
            (a.reseller, BTreeSet::from([a.customer])),
        ] {
            for (path, of) in [
                ("domains", &scene.domain_of),
                (
                    "mailboxes",
                    &scene.mail_of.iter().map(|(c, m)| (*c, m.mailbox)).collect(),
                ),
                (
                    "lists",
                    &scene.groups_of.iter().map(|(c, g)| (*c, g.list)).collect(),
                ),
                (
                    "imports",
                    &scene
                        .mail_of
                        .iter()
                        .map(|(c, m)| (*c, m.old_mail))
                        .collect(),
                ),
                (
                    "forwarders",
                    // Without the lists.
                    &scene
                        .mail_of
                        .iter()
                        .map(|(c, m)| (*c, m.forwarder))
                        .collect(),
                ),
                ("subscriptions", &scene.subscription_of),
            ] {
                let kind = match path {
                    "mailboxes" => "&kind=person",
                    "forwarders" => "&kind=forwarder",
                    _ => "",
                };
                let path = format!("/api/v1/{path}?reseller={reseller}{kind}");
                let reply = w.get(&path).token(&token).send().await.expect(200);
                let listed: BTreeSet<Uuid> = reply
                    .data()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| id_in(&item["id"]))
                    .collect();
                let expected: BTreeSet<Uuid> = customers.iter().map(|id| of[id]).collect();
                assert_eq!(listed, expected, "{} {path}", user.role);
            }
        }
    }
}

/// All texts like `name-<id>` with the path of their field.
fn names_in(path: &str, value: &Value, names: &mut Vec<(String, String)>) {
    match value {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix("name-")
                && !name.starts_with("platform-")
            {
                names.push((path.to_owned(), name.to_owned()));
            }
        }
        Value::Array(items) => items.iter().for_each(|item| names_in(path, item, names)),
        Value::Object(fields) => {
            for (field, item) in fields {
                names_in(&format!("{path}.{field}"), item, names);
            }
        }
        _ => {}
    }
}

/// Every tenant, plan and user gets a name of its own, and then nobody may find
/// one that is outside the scope, wherever the portals read.
#[tokio::test]
#[ignore = "needs services"]
async fn no_answer_names_anybody_outside_the_scope() {
    let w = World::new().await;
    let scene = scene(&w).await;
    for sql in [
        "UPDATE reseller.resellers SET name = 'name-' || id",
        "UPDATE customer.customers SET name = 'name-' || id",
        "UPDATE identity.users SET display_name = 'name-' || id",
        "UPDATE billing.plans SET name = 'name-platform-' || id",
        "UPDATE billing.prices SET plan_name = 'name-' || seller_id WHERE seller_id IS NOT NULL",
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, alias)
         SELECT domain_id, customer_id, 'info', id, true FROM mail.mailboxes WHERE kind = 'person'",
        "INSERT INTO audit.audit_logs (id, actor_user_id, resource_type, resource_id, action, category,
             reseller_id, customer_id)
         SELECT uuidv7(), u.id, 'user', u.id, 'x.y', 'admin', r.id, NULL
         FROM reseller.resellers r CROSS JOIN identity.users u
         UNION ALL SELECT uuidv7(), u.id, 'user', u.id, 'x.y', 'admin', NULL, c.id
         FROM customer.customers c CROSS JOIN identity.users u",
    ] {
        w.sql(sql).await;
    }
    let a = &scene.a;
    let mut wallets_seen = 0;
    for caller in scene.callers() {
        let role = caller.user.role;
        let platform = caller.may("mail-nodes:read");
        let token = caller.sign_in(&w).await;
        w.reset_limits(caller.user.id).await;
        let known: BTreeSet<String> = [&caller.users, &caller.resellers, &caller.customers]
            .into_iter()
            .flatten()
            .chain([&caller.user.id])
            .map(Uuid::to_string)
            .collect();
        let of_customer = (role == OPENED).then_some(a.customer);
        let seller: Option<Uuid> = sqlx::query_scalar(
            "SELECT coalesce(r.parent_id, c.reseller_id) FROM identity.users u
             LEFT JOIN reseller.resellers r ON r.id = u.reseller_id
             LEFT JOIN customer.customers c ON c.id = coalesce($2, u.customer_id)
             WHERE u.id = $1",
        )
        .bind(caller.user.id)
        .bind(of_customer)
        .fetch_one(&w.root)
        .await
        .unwrap();
        for (path, needs) in [
            ("users", "users:read"),
            ("resellers", "resellers:read"),
            ("customers", "customers:read"),
            ("domains", "domains:read"),
            ("mailboxes", "mailboxes:read"),
            ("imports", "mailboxes:read"),
            ("forwarders", "mailboxes:read"),
            ("aliases", "mailboxes:read"),
            ("invoices", "billing:read"),
            ("payments", "billing:read"),
            ("payment-requests", "billing:read"),
            ("subscriptions", "billing:read"),
            ("plans", "billing:read"),
            ("prices", SELLER),
            ("wallets", "billing:read"),
            ("audit-logs", "audit:read"),
            ("usage", "customers:read"),
            ("usage?of=customers", "customers:read"),
            ("usage?of=resellers", "customers:read"),
            ("support/customers", "support:access"),
            ("support/resellers", "support:access"),
            ("support-grants", "support:access"),
            ("summary", ""),
            ("search?q=name", ""),
            ("search?q=anna", ""),
            ("me", ""),
        ] {
            let path = format!("/api/v1/{path}");
            if (!needs.is_empty() && !caller.may(needs)) || !caller.reaches(&format!("GET {path}"))
            {
                continue;
            }
            let reply = w.get(&path).token(&token).send().await.expect(200);
            let mut names = Vec::new();
            names_in("", reply.data(), &mut names);
            for (field, name) in names {
                // A plan has the name that the direct seller gave it.
                let plan = (field.contains("plan") || path.ends_with("/plans"))
                    && seller.is_some_and(|id| id.to_string() == name);
                assert!(
                    platform || plan || known.contains(&name),
                    "{role} {path}: {field} {name}"
                );
            }
            if path.ends_with("/wallets") {
                let of: BTreeSet<Uuid> = reply
                    .data()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|wallet| id_in(&wallet["reseller"]))
                    .collect();
                assert_eq!(of, caller.resellers, "{role} wallets");
                wallets_seen += of.len();
            }
            if path.ends_with("/aliases") {
                let of: BTreeSet<Uuid> = reply
                    .data()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|alias| id_in(&alias["customer"]))
                    .collect();
                assert_eq!(of, caller.customers, "{role} aliases");
            }
        }
    }
    assert!(wallets_seen > 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn audit_log_and_own_data_stay_inside_the_tenant() {
    let w = World::new().await;
    let scene = scene(&w).await;
    let (a, b) = (&scene.a, &scene.b);
    // Sign-ins and one administrative action per tenant create entries.
    let mut tokens = BTreeMap::new();
    for user in scene.users() {
        tokens.insert(user.id, w.sign_in(user).await);
    }
    for tree in [a, b] {
        w.post(
            &format!("/api/v1/users/{}/block", tree.customer_staff.id),
            json!({}),
        )
        .token(&tokens[&tree.master_admin.id])
        .send()
        .await
        .expect(200);
    }
    for caller in scene.callers() {
        if caller.user.id == a.customer_staff.id {
            continue; // blocked above
        }
        let mut token = &tokens[&caller.user.id];
        let opened;
        if caller.user.role == OPENED {
            opened = w.opened(token, caller.own).await;
            token = &opened;
        }
        if !caller.holds.contains(&"audit:read") {
            w.get("/api/v1/audit-logs")
                .token(token)
                .send()
                .await
                .expect_error(403, "FORBIDDEN");
            continue;
        }
        let visible = &caller.users;
        let reply = w
            .get("/api/v1/audit-logs?limit=200")
            .token(token)
            .send()
            .await
            .expect(200);
        let entries = reply.data().as_array().unwrap().clone();
        let seen: BTreeSet<Uuid> = entries
            .iter()
            // Besides that of the support access.
            .filter(|entry| !entry["action"].as_str().unwrap().starts_with("support."))
            .map(|entry| entry["resource_id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(&seen, visible, "{}", caller.user.role);
        // The actor above the scope is not named.
        if caller.user.id == a.reseller_admin.id {
            let block = entries
                .iter()
                .find(|e| e["action"] == "user.blocked")
                .unwrap();
            for hidden in ["actor_email", "ip", "request_id"] {
                assert_eq!(block[hidden], Value::Null, "{hidden}");
            }
            let own = entries
                .iter()
                .find(|e| e["actor_email"] == a.reseller_admin.email.as_str())
                .unwrap();
            assert!(own["ip"].is_string());
        }
        // A filter for a foreign user finds nothing.
        if let Some(foreign) = scene
            .users()
            .iter()
            .find(|user| !visible.contains(&user.id))
        {
            let path = format!("/api/v1/audit-logs?resource={}", foreign.id);
            let reply = w.get(&path).token(token).send().await.expect(200);
            assert_eq!(reply.data(), &json!([]));
        }

        if caller.user.role == OPENED {
            continue; // no route of a customer
        }
        let sessions = w
            .get("/api/v1/me/sessions")
            .token(token)
            .send()
            .await
            .expect(200);
        assert_eq!(sessions.data().as_array().unwrap().len(), 1);
        let history = w
            .get("/api/v1/me/login-history")
            .token(token)
            .send()
            .await
            .expect(200);
        assert_eq!(history.data().as_array().unwrap().len(), 1);
    }

    // Not even a colleague's session, although their row is visible.
    let session: Uuid =
        sqlx::query_scalar("SELECT id FROM identity.user_sessions WHERE user_id = $1")
            .bind(a.reseller_staff.id)
            .fetch_one(&w.root)
            .await
            .unwrap();
    let path = format!("/api/v1/me/sessions/{session}");
    w.call("DELETE", &path)
        .token(&tokens[&a.reseller_admin.id])
        .send()
        .await
        .expect_error(404, "NOT_FOUND");
    w.call("DELETE", &path)
        .token(&tokens[&a.reseller_staff.id])
        .send()
        .await
        .expect(204);
}

/// Every kind of resource that the code writes entries about, read from the sources.
fn kinds_in_the_sources() -> BTreeSet<String> {
    let mut kinds = BTreeSet::new();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut folders = vec![root.join("crates"), root.join("apps")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() && !["tests", "target"].contains(&name) {
                folders.push(path);
            } else if name.ends_with(".rs") {
                // Pairs like ("user", id.as_uuid()), wherever they stand.
                for start in std::fs::read_to_string(&path).unwrap().split("(\"").skip(1) {
                    let Some((kind, rest)) = start.split_once("\", ") else {
                        continue;
                    };
                    let name = kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
                    let id: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || "_.() ".contains(*c))
                        .collect();
                    let id = id.trim_end_matches(')').trim_end_matches('(');
                    let ends = [
                        "id",
                        "uuid",
                        "unwrap_or_default",
                        "reseller",
                        "customer",
                        "payment",
                        "subscription",
                        "user",
                        "domain",
                        "mailbox",
                    ];
                    if name && ends.iter().any(|end| id.ends_with(end)) {
                        kinds.insert(kind.to_owned());
                    }
                }
            }
        }
    }
    kinds
}

/// The portals show it. A new kind of resource needs a line in `resellermail_audit`.
#[tokio::test]
#[ignore = "needs services"]
async fn every_kind_of_resource_has_a_name_in_the_audit_log() {
    use resellermail_audit::{Action, Event, record};
    use resellermail_core::{CustomerId, ResellerId};
    use resellermail_rbac::{Db, Tenant};

    let w = World::new().await;
    let scene = scene(&w).await;
    let a = &scene.a;
    for sql in [
        "UPDATE billing.prices SET plan_name = 'Sold as this' WHERE seller_id IS NOT NULL",
        "UPDATE billing.plans SET name = 'Plan ' || id",
        "UPDATE billing.payments SET request_id = NULL, outcome = 'unmatched'
         WHERE buyer_customer_id IS NULL",
        "INSERT INTO infrastructure.recoveries (servers)
         VALUES ('[{\"server\": \"platform\"}, {\"server\": \"node01\"}]')",
        "INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, sac,
             rate_bp, created_by)
         SELECT uuidv7(), '2020-01-01', 'Legal', 'x', '27', '998315', 0, id
         FROM identity.users LIMIT 1",
    ] {
        w.sql(sql).await;
    }
    let one = async |sql: &'static str, id: Uuid| -> Uuid {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let text = async |sql: &'static str, id: Uuid| -> String {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let tax = one(
        "SELECT id FROM billing.tax_settings WHERE legal_name = 'Legal' AND $1::uuid IS NOT NULL",
        a.master,
    )
    .await;
    let recovery = one(
        "SELECT id FROM infrastructure.recoveries WHERE $1::uuid IS NOT NULL",
        a.master,
    )
    .await;
    let upgrade = one(
        "INSERT INTO infrastructure.planned_upgrades
             (id, server, reason, system, timeline, ended_at, result)
         VALUES ($1, 'node01', 'For this test', '1', '00000001', now(), 'cancelled') RETURNING id",
        Uuid::now_v7(),
    )
    .await;
    let sold = one(
        "SELECT id FROM billing.prices WHERE seller_id = $1 LIMIT 1",
        a.reseller,
    )
    .await;
    let mail = &scene.mail_of[&a.customer];
    let domain = scene.domain_of[&a.customer];
    let domain_name = text("SELECT name FROM mail.domains WHERE id = $1", domain).await;
    let paid = scene.payment_of[&a.reseller];
    let provider = text(
        "SELECT provider_payment_id FROM billing.payments WHERE id = $1",
        paid,
    )
    .await;
    let order = scene.payment_of[&a.customer];
    let order_text = text(
        "SELECT r.description FROM billing.payments p
         JOIN billing.payment_requests r ON r.id = p.request_id WHERE p.id = $1",
        order,
    )
    .await;
    let platform = Tenant::Platform;
    let reseller = Tenant::Reseller(ResellerId::from_uuid(a.reseller));
    let customer = Tenant::Customer(CustomerId::from_uuid(a.customer));
    let reseller_name = text(
        "SELECT name FROM reseller.resellers WHERE id = $1",
        a.reseller,
    )
    .await;
    let nil = Uuid::nil();
    let cases = [
        (
            "user",
            a.customer_admin.id,
            customer,
            "email",
            a.customer_admin.email.as_str(),
        ),
        (
            "api_key",
            scene.key_of[&a.customer_admin.id],
            customer,
            "name",
            "K",
        ),
        ("reseller", a.reseller, reseller, "name", &reseller_name),
        ("wallet", a.reseller, reseller, "name", &reseller_name),
        ("brand", a.reseller, reseller, "name", &reseller_name),
        (
            "support_contact",
            a.reseller,
            reseller,
            "name",
            &reseller_name,
        ),
        ("usage", a.reseller, reseller, "name", &reseller_name),
        ("brand", nil, platform, "name", "Platform"),
        ("support_contact", nil, platform, "name", "Platform"),
        ("usage", nil, platform, "name", "Platform"),
        ("customer", a.customer, customer, "name", "C"),
        ("domain", domain, customer, "domain", &domain_name),
        (
            "mailbox",
            mail.mailbox,
            customer,
            "address",
            &format!("anna@{domain_name}"),
        ),
        (
            "forwarder",
            mail.forwarder,
            customer,
            "address",
            &format!("team@{domain_name}"),
        ),
        ("mailbox_import", mail.import, customer, "name", "C"),
        (
            "mail_import",
            mail.old_mail,
            customer,
            "domain",
            &domain_name,
        ),
        (
            "abuse_case",
            mail.case,
            reseller,
            "address",
            &format!("anna@{domain_name}"),
        ),
        (
            "mail_node",
            scene.mail_node,
            platform,
            "name",
            crate::world::NODE,
        ),
        (
            "mail_move",
            scene.mail_move,
            platform,
            "domain",
            &domain_name,
        ),
        (
            "plan",
            scene.plans[0],
            platform,
            "name",
            &format!("Plan {}", scene.plans[0]),
        ),
        ("price", sold, reseller, "name", "Sold as this"),
        (
            "subscription",
            scene.subscription_of[&a.customer],
            customer,
            "name",
            "Sold as this",
        ),
        ("payment", order, customer, "name", &order_text),
        ("payment", paid, reseller, "name", &provider),
        ("tax_settings", tax, platform, "name", "Legal"),
        ("platform", Uuid::nil(), platform, "name", "Platform"),
        ("recovery", recovery, platform, "name", "platform, node01"),
        ("planned_upgrade", upgrade, platform, "name", "node01"),
    ];
    let named: BTreeSet<String> = cases.iter().map(|case| case.0.to_owned()).collect();
    assert_eq!(kinds_in_the_sources(), named);

    let db: &Db = w.auth.db();
    for (kind, id, tenant, key, name) in cases {
        let write = async |tx: &mut sqlx::PgConnection, detail: Value| {
            let event = Event {
                action: Action::DomainAdded,
                actor: None,
                resource: (kind, id),
                tenant,
                client: None,
                detail,
            };
            record(tx, event).await.unwrap();
            let last = "SELECT detail FROM audit.audit_logs ORDER BY id DESC LIMIT 1";
            let detail: Value = sqlx::query_scalar(last).fetch_one(tx).await.unwrap();
            detail
        };
        // As a job of the platform, and as a request of the tenant itself.
        let scope = match tenant {
            Tenant::Customer(id) => format!("customer:{id}"),
            _ => format!("reseller:{}", a.reseller),
        };
        for scope in ["system".to_owned(), "platform".to_owned(), scope] {
            if tenant == platform && scope.starts_with("reseller") {
                continue;
            }
            let mut tx = crate::database::scoped(&w, &scope).await;
            let detail = write(&mut tx, json!({"reason": "x"})).await;
            assert_eq!(detail, json!({"reason": "x", key: name}), "{kind} {scope}");
        }
        let mut tx = db.begin_system().await.unwrap();
        for given in [
            json!({"name": "given"}),
            json!({"address": "given"}),
            json!({"email": "given"}),
            json!({"domain": "given"}),
        ] {
            assert_eq!(write(tx.conn(), given.clone()).await, given, "{kind}");
        }
        assert_eq!(
            write(tx.conn(), json!({key: null})).await,
            json!({key: name}),
            "{kind}"
        );
    }
    // Nobody learns a name from outside: an entry about it gets none.
    let mut tx = crate::database::scoped(&w, &format!("customer:{}", a.customer)).await;
    let event = Event {
        action: Action::DomainAdded,
        actor: None,
        resource: ("customer", scene.b.customer),
        tenant: customer,
        client: None,
        detail: json!({}),
    };
    record(&mut tx, event).await.unwrap();
    let last = "SELECT detail FROM audit.audit_logs ORDER BY id DESC LIMIT 1";
    let detail: Value = sqlx::query_scalar(last).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(detail, json!({}));
}
