//! Which requests support staff may send, and in whose place.
//!
//! Without a grant they reach their own account, what concerns no tenant, and the names
//! of resellers and customers. With one, which the header names, a few routes answer as
//! they would for a person of that customer. A route that is not listed here is closed.

use axum::{
    extract::MatchedPath,
    http::{Method, request::Parts},
};
use resellermail_api_common::{ApiError, ErrorCode};
use resellermail_rbac::{Identity, Stage};
use uuid::Uuid;

use crate::{app::AppState, error::Failure};

pub const GRANT_HEADER: &str = "x-support-grant";

/// For how many customers a day an agent gives a reason, unless the settings say
/// otherwise.
pub const GRANTS_PER_DAY: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// Their own account, or nothing about a tenant.
    Platform,
    /// Names, and what they opened.
    Names,
    /// Only inside the customer that they opened.
    Customer,
    /// Something different with and without a customer.
    Both,
}

/// Permissions still apply. Only `GET` may be [`Route::Customer`] or [`Route::Both`]:
/// the transaction cannot write either.
fn route(method: &Method, path: &str) -> Option<Route> {
    let path = path.strip_prefix("/api/v1")?;
    if method == Method::GET {
        return Some(match path {
            "/me"
            | "/me/sessions"
            | "/me/login-history"
            | "/me/brand"
            | "/me/support"
            | "/mail-nodes"
            | "/mail-nodes/{id}"
            | "/service-alerts"
            | "/monitoring/figures" => Route::Platform,
            "/support/customers" | "/support/resellers" | "/support-grants" => Route::Names,
            // Only mail servers without a customer.
            "/summary" => Route::Both,
            "/customers/{id}"
            | "/search"
            | "/users"
            | "/users/{id}"
            | "/users/{id}/permissions"
            | "/audit-logs"
            | "/domains"
            // Whoever helps somebody who cannot get in has to see why.
            | "/customers/{id}/sign-in-rules/countries"
            | "/customers/{id}/sign-in-rules/mailboxes"
            | "/customers/{id}/sign-in-rules/phones"
            | "/customers/{id}/sign-in-rules/portal"
            | "/customers/{id}/mail-rules"
            | "/customers/{id}/mail-rules/senders"
            | "/domains/{id}"
            | "/domains/{id}/dmarc"
            | "/domains/{id}/unknown-recipients"
            | "/mail-log"
            | "/mailboxes"
            | "/mailboxes/{id}"
            | "/mailboxes/{id}/sending"
            | "/mailboxes/{id}/sign-ins"
            | "/mailboxes/{id}/connection"
            | "/mailboxes/{id}/members"
            | "/mailboxes/{id}/memberships"
            | "/mailboxes/imports/{id}"
            | "/aliases"
            | "/forwarders"
            | "/forwarders/{id}"
            | "/lists"
            | "/lists/{id}"
            | "/lists/{id}/members"
            | "/subscriptions"
            | "/subscriptions/{id}"
            | "/plans"
            | "/plans/{id}"
            | "/payments"
            | "/payments/{id}"
            | "/payment-requests"
            | "/payment-requests/{id}"
            | "/invoices"
            | "/invoices/{id}"
            | "/invoices/{id}/pdf"
            | "/billing-profiles/{id}"
            | "/import-providers"
            | "/imports"
            | "/imports/{id}"
            | "/imports/{id}/failures"
            | "/microsoft-tenants"
            | "/microsoft-tenants/{id}/commands" => Route::Customer,
            _ => return None,
        });
    }
    let own = matches!(
        (method.as_str(), path),
        ("PATCH", "/me")
            | (
                "POST",
                "/me/email"
                    | "/me/password"
                    | "/me/mfa/setup"
                    | "/me/mfa/setup/email-code"
                    | "/me/mfa/confirm"
                    | "/me/mfa/disable"
                    | "/me/mfa/recovery-codes"
                    | "/auth/mfa/verify"
                    | "/auth/logout"
            )
            | ("DELETE", "/me/sessions" | "/me/sessions/{id}")
    );
    let grants = matches!(
        (method.as_str(), path),
        ("POST", "/support-grants") | ("DELETE", "/support-grants/{id}")
    );
    match (own, grants) {
        (true, _) => Some(Route::Platform),
        (_, true) => Some(Route::Names),
        _ => None,
    }
}

fn refused(message: &'static str) -> Failure {
    ApiError::new(ErrorCode::Forbidden, message).into()
}

/// Limits a request to what support staff may see, and lets it run inside the customer
/// that the header names. Everybody else passes unchanged as long as they send no such
/// header.
pub async fn admit(
    identity: Identity,
    parts: &Parts,
    state: &AppState,
) -> Result<Identity, Failure> {
    let route = parts
        .extensions
        .get::<MatchedPath>()
        .and_then(|path| route(&parts.method, path.as_str()));
    let grant = parts.headers.get(GRANT_HEADER);
    if grant.is_none() && !identity.is_support() {
        return Ok(identity);
    }
    if identity.stage != Stage::Active {
        // Can only finish signing in, whatever else it asks for.
        return Ok(match route {
            Some(Route::Platform) => identity.on_platform(),
            _ => identity,
        });
    }
    if let Some(grant) = grant {
        const ENDED: &str = "This support access has ended or does not exist. Open the customer \
                             again and give a reason.";
        if !matches!(route, Some(Route::Customer | Route::Both)) {
            return Err(refused(
                "This does not work with support access. It only shows data of the customer.",
            ));
        }
        let id: Option<Uuid> = grant.to_str().ok().and_then(|text| text.parse().ok());
        let Some(id) = id else {
            return Err(refused(ENDED));
        };
        let opened = identity.opened(state.auth.db(), id).await?;
        return opened.ok_or_else(|| refused(ENDED));
    }
    match route {
        Some(Route::Platform | Route::Both) => Ok(identity.on_platform()),
        Some(Route::Names) => Ok(identity),
        Some(Route::Customer) => Err(refused("Open the customer first and give a reason.")),
        None => Err(refused("Support staff cannot do this.")),
    }
}
