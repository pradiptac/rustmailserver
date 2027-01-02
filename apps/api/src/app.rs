use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    http::{HeaderValue, Request, StatusCode, header},
    middleware::from_fn_with_state,
    routing::get,
};
use ipnet::IpNet;
use resellermail_abuse::Abuse;
use resellermail_api_common::{
    error,
    health::{self, Checks},
    http_metrics::measure,
    request_id::{MakeUuidRequestId, REQUEST_ID_HEADER},
};
use resellermail_auth::Auth;
use resellermail_billing::{Billing, tenants::Subscriptions, wallets::Wallets};
use resellermail_brands::{Brands, Reserved};
use resellermail_config::SellingSettings;
use resellermail_crypto::Sealer;
use resellermail_domains::Domains;
use resellermail_mail_engine::Owners;
use resellermail_mail_imports::{Imports, Setup};
use resellermail_mail_log::MailLog;
use resellermail_mail_moves::Moves;
use resellermail_mailboxes::{Mailboxes, OwnPage, PhoneServer};
use resellermail_monitoring::Monitoring;
use resellermail_nodes::Nodes;
use resellermail_notifications::webhooks::Webhooks;
use resellermail_payments::{Payments, WebhookSecrets};
use resellermail_recovery::Backups;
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

use crate::{limits::Limits, recovery, routes, support::GRANTS_PER_DAY};

const MAX_BODY_BYTES: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// For how long the mail log is kept, unless the settings say otherwise.
const MAIL_LOG_DAYS: u16 = 30;

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<Auth>,
    pub users: Users,
    pub tenants: Tenants,
    pub domains: Domains,
    pub mailboxes: Mailboxes,
    pub own_page: OwnPage,
    pub nodes: Nodes,
    pub imports: Imports,
    pub moves: Moves,
    pub monitoring: Monitoring,
    pub payments: Payments,
    pub wallets: Wallets,
    pub billing: Billing,
    pub brands: Brands,
    pub abuse: Abuse,
    pub backups: Backups,
    pub mail_log: MailLog,
    pub limits: Limits,
    pub trusted_proxies: Arc<[IpNet]>,
    pub support_grants_per_day: u32,
    /// Whether another portal sells and bills, and where it is.
    pub selling: Arc<SellingSettings>,
}

fn mail_log(auth: &Auth, days: u16) -> MailLog {
    MailLog::new(auth.db().clone(), days, auth.countries().clone())
}

impl AppState {
    pub fn webhooks(&self) -> Webhooks<'_> {
        Webhooks::new(self.auth.db(), self.auth.email_sealer())
    }

    /// `platform_hosts`: names the platform uses, besides those of the portals.
    pub fn new<'a>(
        auth: Auth,
        domains: Domains,
        nodes: Nodes,
        limits: Limits,
        trusted_proxies: Vec<IpNet>,
        platform_hosts: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let reserved = Reserved::new(auth.portals(), platform_hosts);
        let auth = Arc::new(auth);
        Self {
            users: Users::new(Arc::clone(&auth)),
            tenants: Tenants::new(Arc::clone(&auth), Arc::new(Subscriptions)),
            mailboxes: Mailboxes::new(Arc::clone(&auth)),
            own_page: OwnPage::new(Arc::clone(&auth)),
            imports: Imports::new(Arc::clone(&auth), None),
            moves: Moves::new(Arc::clone(&auth)),
            monitoring: Monitoring::new(auth.db().clone(), None),
            payments: Payments::new(Arc::clone(&auth), None),
            wallets: Wallets::new(Arc::clone(&auth)),
            billing: Billing::new(Arc::clone(&auth)),
            abuse: Abuse::new(Arc::clone(&auth)),
            brands: Brands::new(Arc::clone(&auth), reserved),
            backups: Backups::new(auth.db().clone()),
            mail_log: mail_log(&auth, MAIL_LOG_DAYS),
            domains,
            nodes,
            auth,
            limits,
            trusted_proxies: trusted_proxies.into(),
            support_grants_per_day: GRANTS_PER_DAY,
            selling: Arc::default(),
        }
    }

    /// For how many customers a day a support agent gives a reason.
    #[must_use]
    pub const fn with_support_grants_per_day(mut self, most: u32) -> Self {
        self.support_grants_per_day = most;
        self
    }

    /// Another portal sells and bills, or not.
    #[must_use]
    pub fn with_selling(mut self, selling: &SellingSettings) -> Self {
        if selling.elsewhere {
            self.billing = self.billing.sold_elsewhere();
            self.wallets = self.wallets.sold_elsewhere();
            self.tenants = self.tenants.sold_elsewhere();
        }
        self.selling = Arc::new(selling.clone());
        self
    }

    /// For how many days the usage worker keeps the mail log.
    #[must_use]
    pub fn with_mail_log_days(mut self, days: u16) -> Self {
        self.mail_log = mail_log(&self.auth, days);
        self
    }

    /// With figures from Prometheus.
    #[must_use]
    pub fn with_monitoring(mut self, monitoring: Monitoring) -> Self {
        self.monitoring = monitoring;
        self
    }

    /// Lets people bring their old mail along.
    #[must_use]
    pub fn with_mail_imports(mut self, setup: Setup) -> Self {
        self.imports = Imports::new(Arc::clone(&self.auth), Some(setup));
        self
    }

    /// Lets owners of mailboxes sign in to their own page. Without a sealer nobody can set up
    /// two-step sign-in there.
    #[must_use]
    pub fn with_owners(
        mut self,
        owners: BTreeMap<String, Arc<dyn Owners>>,
        sealer: Option<Sealer>,
    ) -> Self {
        self.own_page = self.own_page.with(owners, sealer);
        self
    }

    /// Lets phones use ActiveSync, at this host.
    #[must_use]
    pub fn with_phones(mut self, server: PhoneServer) -> Self {
        self.mailboxes = self.mailboxes.with_phones(server.clone());
        self.own_page = self.own_page.with_phones(server);
        self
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
    // Only in a filter, so nothing else brings its description along.
    components(schemas(resellermail_audit::Category, resellermail_mailboxes::TwoStepFilter,
        resellermail_notifications::webhooks::State)),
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

/// The routes, and the contract that describes them.
fn described() -> (Router<AppState>, utoipa::openapi::OpenApi) {
    let (api, mut contract) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(routes::router())
        .split_for_parts();
    env!("CARGO_PKG_VERSION").clone_into(&mut contract.info.version);
    for (path, item) in &mut contract.paths.paths {
        for (method, operation) in [
            ("get", &mut item.get),
            ("post", &mut item.post),
            ("put", &mut item.put),
            ("patch", &mut item.patch),
            ("delete", &mut item.delete),
        ] {
            if let Some(operation) = operation {
                operation.operation_id = Some(operation_id(method, path));
            }
        }
    }
    (api, contract)
}

/// Unique, unlike the names of the handlers: many of them are called `list`.
fn operation_id(method: &str, path: &str) -> String {
    let words = path
        .trim_start_matches("/api/v1")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty());
    std::iter::once(method)
        .chain(words)
        .collect::<Vec<_>>()
        .join("_")
}

/// The contract as the portals' types are generated from it.
pub fn contract() -> utoipa::openapi::OpenApi {
    described().1
}

pub fn router(state: AppState, checks: Checks) -> Router {
    let (api, openapi) = described();
    Router::new()
        .route("/api/v1/openapi.json", get(|| async move { Json(openapi) }))
        .merge(
            api.route_layer(from_fn_with_state(state.clone(), recovery::refuse_changes))
                .with_state(state),
        )
        .merge(health::router(checks))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        // Answers contain tokens and personal data. Only what is public says
        // otherwise itself.
        .layer(SetResponseHeaderLayer::if_not_present(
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
        .layer(axum::middleware::from_fn(measure))
}

/// Query strings are left out because they may carry personal data.
/// The only address with a secret in it: a camera opens it, and sends nothing else along.
fn loggable(path: &str) -> &str {
    const PROFILE: &str = "/api/v1/mailbox-phone-profile/";
    if path.starts_with(PROFILE) {
        PROFILE
    } else {
        path
    }
}

fn request_span<B>(request: &Request<B>) -> tracing::Span {
    let request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|id| id.to_str().ok())
        .unwrap_or_default();
    tracing::error_span!(
        "request",
        method = %request.method(),
        path = loggable(request.uri().path()),
        request_id
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use resellermail_rbac::{Permission, Role, TenantKind};

    use super::{contract, loggable};

    #[test]
    fn the_link_for_a_phone_never_reaches_the_log() {
        let secret = "/api/v1/mailbox-phone-profile/a-token-that-nobody-may-read";
        assert_eq!(loggable(secret), "/api/v1/mailbox-phone-profile/");
        assert_eq!(loggable("/api/v1/mailboxes"), "/api/v1/mailboxes");
    }

    #[test]
    fn operations_have_names_of_their_own() {
        let contract = serde_json::to_value(contract()).unwrap();
        let operations: Vec<&str> = contract["paths"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|item| item.as_object().unwrap().values())
            .filter_map(|operation| operation["operationId"].as_str())
            .collect();
        assert!(operations.len() > 100);
        assert_eq!(
            operations.iter().collect::<BTreeSet<_>>().len(),
            operations.len()
        );
        assert!(operations.contains(&"post_customers_id_suspend"));
    }

    /// The portals' types come from here, so a wrong name breaks them.
    #[test]
    fn values_are_described_as_they_are_sent() {
        let contract = serde_json::to_value(contract()).unwrap();
        let described = |name: &str| contract["components"]["schemas"][name]["enum"].clone();
        let sent = |values: serde_json::Result<serde_json::Value>| values.unwrap();
        assert_eq!(described("Role"), sent(serde_json::to_value(Role::ALL)));
        assert_eq!(
            described("Permission"),
            sent(serde_json::to_value(Permission::ALL))
        );
        assert_eq!(
            described("TenantKind"),
            sent(serde_json::to_value(TenantKind::ALL))
        );
        // Nothing the API sends is written like a name in the code.
        for (name, schema) in contract["components"]["schemas"].as_object().unwrap() {
            for value in schema["enum"].as_array().into_iter().flatten() {
                let text = value.as_str().unwrap();
                let mixed = text.contains(char::is_lowercase) && text.contains(char::is_uppercase);
                assert!(!mixed, "{name}: {text}");
            }
        }
    }

    /// A type that only a filter uses is not described by itself.
    #[test]
    fn every_reference_leads_to_a_description() {
        fn references<'a>(value: &'a serde_json::Value, found: &mut Vec<&'a str>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, value) in map {
                        match value.as_str() {
                            Some(target) if key == "$ref" => found.push(target),
                            _ => references(value, found),
                        }
                    }
                }
                serde_json::Value::Array(list) => {
                    list.iter().for_each(|value| references(value, found));
                }
                _ => {}
            }
        }
        let contract = serde_json::to_value(contract()).unwrap();
        let mut found = Vec::new();
        references(&contract, &mut found);
        assert!(!found.is_empty());
        for target in found {
            let path = target.strip_prefix('#').unwrap();
            assert!(contract.pointer(path).is_some(), "{target}");
        }
    }

    #[test]
    fn the_contract_has_the_version_of_the_platform() {
        assert_eq!(contract().info.version, env!("CARGO_PKG_VERSION"));
    }
}
