use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    http::{HeaderValue, Request, StatusCode, header},
    routing::get,
};
use ipnet::IpNet;
use resellermail_api_common::{
    error,
    health::{self, HealthCheck},
    request_id::{MakeUuidRequestId, REQUEST_ID_HEADER},
};
use resellermail_auth::Auth;
use resellermail_billing::{Billing, tenants::Subscriptions, wallets::Wallets};
use resellermail_domains::Domains;
use resellermail_mailboxes::Mailboxes;
use resellermail_nodes::Nodes;
use resellermail_payments::{Payments, WebhookSecrets};
use resellermail_tenants::Tenants;
use resellermail_users::Users;
use tower_http::{
    limit::RequestBodyLimitLayer,
    request_id::{PropagateRequestIdLayer, SetRequestIdLayer},
    set_header::SetResponseHeaderLayer,
    timeout::TimeoutLayer,
    trace::TraceLayer,
};
use utoipa::{
    Modify, OpenApi,
    openapi::security::{Http, HttpAuthScheme, SecurityScheme},
};
use utoipa_axum::router::OpenApiRouter;

use crate::{limits::Limits, routes};

const MAX_BODY_BYTES: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<Auth>,
    pub users: Users,
    pub tenants: Tenants,
    pub domains: Domains,
    pub mailboxes: Mailboxes,
    pub nodes: Nodes,
    pub payments: Payments,
    pub wallets: Wallets,
    pub billing: Billing,
    pub limits: Limits,
    pub trusted_proxies: Arc<[IpNet]>,
}

impl AppState {
    pub fn new(
        auth: Auth,
        domains: Domains,
        nodes: Nodes,
        limits: Limits,
        trusted_proxies: Vec<IpNet>,
    ) -> Self {
        let auth = Arc::new(auth);
        Self {
            users: Users::new(Arc::clone(&auth)),
            tenants: Tenants::new(Arc::clone(&auth), Arc::new(Subscriptions)),
            mailboxes: Mailboxes::new(Arc::clone(&auth)),
            payments: Payments::new(Arc::clone(&auth), None),
            wallets: Wallets::new(Arc::clone(&auth)),
            billing: Billing::new(Arc::clone(&auth)),
            domains,
            nodes,
            auth,
            limits,
            trusted_proxies: trusted_proxies.into(),
        }
    }

    /// Lets people pay online. The secrets check what Razorpay reports.
    #[must_use]
    pub fn with_online_payment(mut self, secrets: WebhookSecrets) -> Self {
        self.payments = Payments::new(Arc::clone(&self.auth), Some(secrets));
        self.billing = self.billing.with_online_payment();
        self
    }
}

#[derive(OpenApi)]
#[openapi(
    info(title = "ResellerMail API", description = "Control plane API"),
    paths(health::live, health::ready),
    modifiers(&Security)
)]
struct ApiDoc;

struct Security;

impl Modify for Security {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi
            .components
            .get_or_insert_default()
            .add_security_scheme(
                "access_token",
                SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
            );
        // Sent in the same way. Only for the operations that name it.
        openapi
            .components
            .get_or_insert_default()
            .add_security_scheme(
                "api_key",
                SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
            );
    }
}

pub fn router(state: AppState, checks: Vec<Box<dyn HealthCheck>>) -> Router {
    let (api, openapi) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(routes::router())
        .split_for_parts();
    Router::new()
        .route("/api/v1/openapi.json", get(|| async move { Json(openapi) }))
        .merge(api.with_state(state))
        .merge(health::router(checks))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        // Answers contain tokens and personal data.
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER))
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER, MakeUuidRequestId))
}

/// Query strings are left out because they may carry personal data.
fn request_span<B>(request: &Request<B>) -> tracing::Span {
    let request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|id| id.to_str().ok())
        .unwrap_or_default();
    tracing::error_span!(
        "request",
        method = %request.method(),
        path = request.uri().path(),
        request_id
    )
}
