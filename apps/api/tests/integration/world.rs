//! Test fixture: a private copy of the database with two complete tenants.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    str::FromStr,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use argon2::{Algorithm, Argon2, Params, Version, password_hash::PasswordHasher};
use aws_lc_rs::{rand::SystemRandom, signature::Ed25519KeyPair};
use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_api::{AppState, Limits, router};
use resellermail_auth::{Auth, code_for_tests};
use resellermail_config::{AuthSettings, EmailSettings, PortalSettings, Portals, SellingSettings};
use resellermail_countries::Countries;
use resellermail_crypto::{OpaqueToken, Sealer};
use resellermail_dns::{Cloudflare, DnsSettings, Resolver};
use resellermail_domains::{Domains, Names, Pace, ReservedNames, Worker};
use resellermail_mail_engine::{
    MailEngine, MailError, MailQueue, Owners, QueuePage, QueuedMessage, QueuedMessageId,
};
use resellermail_mail_imports::Setup;
use resellermail_mailboxes::{Lane, PhoneServer, address_requested, code_requested};
use resellermail_monitoring::Monitoring;
use resellermail_nodes::{Node, Nodes, check};
use resellermail_notifications::{Job, Message, claim, finish};
use resellermail_payments::WebhookSecrets;
use resellermail_rbac::Db;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use sqlx::{
    Connection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    absences::FakeAbsences,
    internet::{FakeEngine, FakeOwners, Internet, OWN_TOKEN, OWN_ZONE},
    razorpay::{OLD_WEBHOOK_SECRET, Razorpay, WEBHOOK_SECRET},
    two_servers::{FakeMovers, Servers},
};

pub const PASSWORD: &str = "orbit-lantern-violet-42";
/// Another portal that sells.
pub const SHOP: &str = "https://shop.test/plans";
/// For customers without a brand.
pub const PORTAL: &str = "https://portal.test";
pub const ADMIN_PORTAL: &str = "https://admin.test";
pub const RESELLER_PORTAL: &str = "https://reseller.test";
pub const WEBMAIL: &str = "https://webmail.brands.test";
/// Of a brand: `https://<subdomain>.brands.test`.
pub const BRANDS: &str = "brands.test";
const TEMPLATE: &str = "resellermail_platform";

/// Databases of tests that are over. The next test removes them, because all of
/// them together would fill the memory of the test server.
static FINISHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Database(String);

impl Drop for Database {
    fn drop(&mut self) {
        if let Ok(mut finished) = FINISHED.lock() {
            finished.push(std::mem::take(&mut self.0));
        }
    }
}

/// Name of the mail node that the API of the tests is connected to.
pub const NODE: &str = "node01";
/// Where phones find ActiveSync.
pub const PHONES: &str = "phones.platform.test";

/// A mail server that does what the test wants and remembers its calls.
pub struct FakeQueue {
    root: PgPool,
    pub waiting: Mutex<Vec<QueuedMessage>>,
    /// Answer to every call from now on.
    pub fails: Mutex<Option<MailError>>,
    pub hangs: Mutex<bool>,
    /// Answers about secrets, each once and then the last one again. Empty: masked.
    pub secrets: Mutex<Vec<Result<bool, MailError>>>,
    /// Each call, with the number of audit entries about queues at that moment.
    pub calls: Mutex<Vec<(String, i64)>>,
}

impl FakeQueue {
    async fn called(&self, call: String) -> Result<(), MailError> {
        let entries = sqlx::query_scalar(
            "SELECT count(*) FROM audit.audit_logs WHERE action LIKE 'mail_queue.%'",
        )
        .fetch_one(&self.root)
        .await
        .unwrap();
        self.calls.lock().unwrap().push((call, entries));
        self.answer().await
    }

    async fn answer(&self) -> Result<(), MailError> {
        if *self.hangs.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}

#[async_trait::async_trait]
impl MailQueue for FakeQueue {
    async fn queue_length(&self) -> Result<u64, MailError> {
        self.answer().await?;
        Ok(self.waiting.lock().unwrap().len() as u64)
    }
    async fn shows_secrets(&self) -> Result<bool, MailError> {
        self.answer().await?;
        let mut answers = self.secrets.lock().unwrap();
        match answers.len() {
            0 => Ok(false),
            1 => answers[0].clone(),
            _ => answers.remove(0),
        }
    }
    async fn queued_messages(
        &self,
        address: Option<&str>,
        limit: u32,
    ) -> Result<QueuePage, MailError> {
        self.called(format!("list {address:?} {limit}")).await?;
        let messages = self.waiting.lock().unwrap().clone();
        Ok(QueuePage {
            total: messages.len() as u64,
            messages,
            complete: true,
        })
    }
    async fn retry_message(&self, id: &QueuedMessageId) -> Result<(), MailError> {
        self.called(format!("retry {}", id.as_str())).await
    }
    async fn cancel_message(&self, id: &QueuedMessageId) -> Result<(), MailError> {
        self.called(format!("cancel {}", id.as_str())).await
    }
}

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set; use scripts/test-integration.sh"))
}

fn password_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        let params = Params::new(19 * 1024, 2, 1, None).unwrap();
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password(PASSWORD.as_bytes())
            .unwrap()
            .to_string()
    })
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub role: &'static str,
}

#[derive(Clone, Copy)]
pub enum Home {
    Platform,
    Master(Uuid),
    Reseller(Uuid),
    Customer(Uuid),
}

#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// `Null` if it is not JSON.
    pub body: Value,
    pub bytes: Vec<u8>,
}

impl Reply {
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    pub fn data(&self) -> &Value {
        &self.body["data"]
    }
    pub fn token(&self) -> String {
        self.data()["access_token"].as_str().unwrap().to_owned()
    }
    /// Value of the refresh cookie.
    pub fn cookie(&self) -> Option<String> {
        let cookie = self.headers.get(header::SET_COOKIE)?.to_str().unwrap();
        let value = cookie
            .strip_prefix("__Host-rm_refresh=")?
            .split(';')
            .next()?;
        Some(value.to_owned())
    }
    #[track_caller]
    pub fn expect(self, status: u16) -> Self {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        self
    }
    #[track_caller]
    pub fn expect_error(self, status: u16, code: &str) -> Self {
        assert_eq!(
            (self.status.as_u16(), self.code()),
            (status, code),
            "{}",
            self.body
        );
        self
    }
}

pub struct Call<'a> {
    world: &'a World,
    method: String,
    path: String,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    peer: IpAddr,
}

impl Call<'_> {
    /// What follows a `#` is support access to a customer, see [`World::opened`].
    pub fn token(self, token: &str) -> Self {
        let (token, grant) = match token.split_once('#') {
            Some((token, grant)) => (token, Some(grant)),
            None => (token, None),
        };
        let call = self.header("authorization", &format!("Bearer {token}"));
        match grant {
            Some(grant) => call.header("x-support-grant", grant),
            None => call,
        }
    }
    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.insert(name, value.parse().unwrap());
        self
    }
    pub fn json(self, body: Value) -> Self {
        self.text(body.to_string())
    }
    /// JSON exactly as it is written.
    pub fn text(mut self, body: String) -> Self {
        self.body = Some(body.into_bytes());
        self
    }
    pub fn file(mut self, content_type: &str, bytes: &[u8]) -> Self {
        self.body = Some(bytes.to_vec());
        self.header("content-type", content_type)
    }
    pub fn from(mut self, ip: IpAddr) -> Self {
        self.peer = ip;
        self
    }
    pub async fn send(self) -> Reply {
        let mut request = Request::builder()
            .method(self.method.as_str())
            .uri(&self.path);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let body = match self.body {
            Some(body) => {
                if !self.headers.contains_key("content-type") {
                    request = request.header("content-type", "application/json");
                }
                Body::from(body)
            }
            None => Body::empty(),
        };
        let mut request = request.body(body).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(self.peer, 40_000)));
        let response = self.world.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 22).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            bytes: bytes.to_vec(),
        }
    }
}

pub struct World {
    pub router: Router,
    pub state: AppState,
    /// The same API without the settings of Razorpay.
    offline: Router,
    pub auth: Arc<Auth>,
    pub queue: Arc<FakeQueue>,
    pub engine: Arc<FakeEngine>,
    pub replies: Arc<FakeAbsences>,
    pub internet: Internet,
    pub razorpay: Razorpay,
    /// Superuser connection: sees everything and can move time.
    pub root: PgPool,
    /// The role the application uses, without going through its code.
    pub app: PgPool,
    pub signing_key: Vec<u8>,
    /// Address of this test's client. Random, so tests do not share limits.
    pub ip: IpAddr,
    /// Last, so that the connections above are closed first.
    _database: Database,
}

/// One tenant tree: a master, two resellers under it and their customers.
pub struct Tree {
    pub master: Uuid,
    pub master_admin: User,
    pub reseller: Uuid,
    pub reseller_admin: User,
    pub reseller_staff: User,
    pub sibling: Uuid,
    pub sibling_admin: User,
    pub customer: Uuid,
    pub customer_admin: User,
    pub customer_staff: User,
    pub sibling_customer_admin: User,
    pub master_customer_admin: User,
}

impl Tree {
    pub fn users(&self) -> Vec<&User> {
        vec![
            &self.master_admin,
            &self.reseller_admin,
            &self.reseller_staff,
            &self.sibling_admin,
            &self.customer_admin,
            &self.customer_staff,
            &self.sibling_customer_admin,
            &self.master_customer_admin,
        ]
    }
}

pub fn portals() -> Portals {
    PortalSettings {
        admin_url: ADMIN_PORTAL.into(),
        reseller_url: RESELLER_PORTAL.into(),
        customer_url: PORTAL.into(),
        brand_url: format!("https://{{brand}}.{BRANDS}"),
        webmail_url: WEBMAIL.into(),
        brand_webmail_url: format!("https://{{brand}}-mail.{BRANDS}"),
    }
    .check(true)
    .unwrap()
}

/// Of emails that wait to be sent.
pub fn encryption_keys() -> SecretString {
    format!("t1:{}", STANDARD.encode([7; 32])).into()
}

/// Of the secrets of two-step sign-in, which only the API has.
pub fn two_step_keys() -> SecretString {
    format!("two1:{}", STANDARD.encode([8; 32])).into()
}

/// Of passwords of old mailboxes.
pub fn import_sealer() -> Sealer {
    let key = format!("i:{}", STANDARD.encode([5; 32]));
    Sealer::new(&key.into()).unwrap()
}

/// Of what sets up two-step sign-in of mailboxes, until the mail server has it.
pub fn mailbox_sealer() -> Sealer {
    let key = format!("m:{}", STANDARD.encode([6; 32]));
    Sealer::new(&key.into()).unwrap()
}

/// As the API starts with these keys.
pub fn auth_with(
    app: &PgPool,
    signing_key: &[u8],
    two_step: &SecretString,
    emails: &SecretString,
) -> Auth {
    let settings = AuthSettings {
        signing_key: STANDARD.encode(signing_key).into(),
        previous_public_keys: String::new(),
        encryption_keys: two_step.clone(),
        portal_url: None,
    };
    let emails = EmailSettings {
        encryption_keys: emails.clone(),
        portal_url: None,
    };
    Auth::new(Db::new(app.clone()), &settings, &emails, portals())
        .unwrap()
        .with_countries(countries())
}

/// Addresses for documentation: 192.0.2.x is in India, the lower half of 198.51.100.x in
/// Germany and the upper one in France, that of 203.0.113.x in the United States and in Brazil.
pub fn countries() -> Countries {
    let list = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/countries/tests/list"
    );
    Countries::open(std::path::Path::new(list)).unwrap()
}

pub fn random_ip() -> IpAddr {
    let [a, b, c, ..] = *Uuid::new_v4().as_bytes();
    IpAddr::V4(Ipv4Addr::new(10, a, b, c))
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub fn code(secret: &str, offset_steps: i64) -> String {
    let time = unix_now().checked_add_signed(offset_steps * 30).unwrap();
    code_for_tests(&SecretString::from(secret), time).unwrap()
}

impl World {
    pub async fn new() -> Self {
        let redis = redis::Client::open(env("TEST_REDIS_URL")).unwrap();
        Self::with_redis(redis).await
    }

    pub async fn with_redis(redis: redis::Client) -> Self {
        // A copy of the migrated database, so that no test sees another.
        let admin = env("TEST_ADMIN_DATABASE_URL");
        let name = format!("test_{}", Uuid::new_v4().simple());
        let mut connection = sqlx::PgConnection::connect(&admin).await.unwrap();
        let finished = std::mem::take(&mut *FINISHED.lock().unwrap());
        for old in finished {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE {old} WITH (FORCE)"
            )))
            .execute(&mut connection)
            .await
            .unwrap();
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE {name} TEMPLATE {TEMPLATE}"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
        connection.close().await.unwrap();
        let pool = |url: String| {
            let options = PgConnectOptions::from_str(&url).unwrap().database(&name);
            PgPoolOptions::new()
                .max_connections(6)
                .connect_lazy_with(options)
        };
        let app = pool(env("TEST_DATABASE_URL"));

        let signing_key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .unwrap()
            .as_ref()
            .to_vec();
        let auth = auth_with(&app, &signing_key, &two_step_keys(), &encryption_keys());
        let limits = Limits::new(redis).unwrap();
        let root = pool(admin);
        // The worker has the key of the API.
        sqlx::query("INSERT INTO infrastructure.mailbox_key (sealed, readable) VALUES ($1, true)")
            .bind(mailbox_sealer().seal("mailbox key", b"").unwrap())
            .execute(&root)
            .await
            .unwrap();
        let queue = Arc::new(FakeQueue {
            root: root.clone(),
            waiting: Mutex::default(),
            fails: Mutex::default(),
            hangs: Mutex::default(),
            secrets: Mutex::default(),
            calls: Mutex::default(),
        });
        let nodes = Nodes::new(
            Db::new(app.clone()),
            [(NODE.to_owned(), Arc::clone(&queue) as Arc<dyn MailQueue>)].into(),
            Duration::from_secs(1),
        );
        let internet = Internet::start().await;
        let domains = Domains::new(
            Db::new(app.clone()),
            Cloudflare::without_proxy(&format!("{}/cloudflare", internet.url)).unwrap(),
            ReservedNames::new(
                ["platform.test", OWN_ZONE]
                    .into_iter()
                    .chain(portals().hosts()),
            )
            .unwrap(),
        );
        // One proxy network, for the tests of forwarded addresses.
        let proxies = vec!["192.0.2.0/24".parse().unwrap()];
        let offline = AppState::new(auth, domains, nodes, limits, proxies, ["mx1.brands.test"])
            .with_mail_imports(Setup {
                sealer: import_sealer(),
                microsoft: Some((
                    "11111111-2222-3333-4444-555555555555".into(),
                    "https://login.microsoftonline.com".into(),
                )),
            });
        let state = offline.clone().with_online_payment(WebhookSecrets {
            current: WEBHOOK_SECRET.into(),
            previous: Some(OLD_WEBHOOK_SECRET.into()),
        });
        let engine = Arc::<FakeEngine>::default();
        let owners = Arc::new(FakeOwners(Arc::clone(&engine))) as Arc<dyn Owners>;
        let state = state
            .with_owners([(NODE.to_owned(), owners)].into(), Some(mailbox_sealer()))
            .with_phones(PhoneServer::at(PHONES));
        Self {
            auth: Arc::clone(&state.auth),
            router: router(state.clone(), Arc::default()),
            state,
            offline: router(offline, Arc::default()),
            queue,
            engine,
            replies: Arc::default(),
            internet,
            razorpay: Razorpay::start().await,
            root,
            app,
            signing_key,
            ip: random_ip(),
            _database: Database(name),
        }
    }

    /// As if the window of every limit of this user had passed.
    pub async fn reset_limits(&self, user: Uuid) {
        let mut redis = redis::Client::open(env("TEST_REDIS_URL"))
            .unwrap()
            .get_multiplexed_async_connection()
            .await
            .unwrap();
        for limit in [
            "list",
            "search",
            "mailbox",
            "mailbox-change",
            "mail-import",
            "mail-import-change",
            "create",
            "check",
            "cloudflare",
            "queue",
            "wallet",
            "refund",
            "confirm",
            "branding",
            "subdomain",
            "move",
            "cancel-move",
            "mail-node",
            "abuse",
            "support",
            "summary",
            "export",
            "list-export",
            "mail-log",
        ] {
            let key = format!("limit:{limit}:{user}");
            let _: () = redis::cmd("DEL")
                .arg(key)
                .query_async(&mut redis)
                .await
                .unwrap();
        }
    }

    /// Checks the mail server once, as the worker does, and returns the ID of
    /// its node.
    pub async fn check_node(&self) -> Uuid {
        let node = Node {
            name: NODE.into(),
            hostname: "mail.test".into(),
        };
        check(
            self.auth.db(),
            &*self.queue,
            &node,
            Duration::from_millis(200),
        )
        .await
        .unwrap();
        sqlx::query_scalar("SELECT id FROM infrastructure.mail_nodes WHERE name = $1")
            .bind(NODE)
            .fetch_one(&self.root)
            .await
            .unwrap()
    }

    pub fn set_monitoring(&mut self, monitoring: Monitoring) {
        self.router = router(
            self.state.clone().with_monitoring(monitoring),
            Arc::default(),
        );
    }

    /// As if the operator did not offer ActiveSync.
    pub fn without_active_sync(&mut self) {
        let state = self.state.clone().with_phones(PhoneServer::default());
        self.router = router(state, Arc::default());
    }

    /// As if `MAILBOXES_ENCRYPTION_KEYS` were missing.
    pub fn without_mailbox_key(&mut self) {
        let mut state = self.state.clone();
        state.own_page = state.own_page.with(std::collections::BTreeMap::new(), None);
        self.router = router(state, Arc::default());
    }

    /// As `BILLING_ELSEWHERE=on`, or off again.
    pub fn sell_elsewhere(&mut self, elsewhere: bool) {
        let state = if elsewhere {
            self.state.clone().with_selling(&SellingSettings {
                elsewhere,
                portal_url: Some(SHOP.to_owned()),
                ..SellingSettings::default()
            })
        } else {
            self.state.clone()
        };
        self.router = router(state, Arc::default());
    }

    pub fn switch_online_payment_off(&mut self) {
        self.router = self.offline.clone();
    }

    pub fn payment_worker(&self) -> resellermail_payments::Worker {
        let provider = Arc::new(self.razorpay.client());
        let sealer = resellermail_crypto::Sealer::new(&encryption_keys()).unwrap();
        resellermail_payments::Worker::new(self.auth.db().clone(), sealer, provider)
    }

    /// Lets the billing worker do everything about payments that is due now.
    pub async fn work_on_payments(&self) {
        let worker = self.payment_worker();
        for lane in resellermail_payments::Lane::ALL {
            while worker.run_once(lane).await.unwrap() {}
        }
    }

    /// The same after every waiting time and every lease.
    pub async fn work_on_payments_later(&self) {
        for table in ["payment_requests", "refunds", "payment_webhooks"] {
            let sql = format!(
                "UPDATE billing.{table} SET next_run_at = now(),
                     leased_until = leased_until - interval '1 hour'"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&self.root)
                .await
                .unwrap();
        }
        self.work_on_payments().await;
    }

    pub fn mailbox_worker(&self) -> resellermail_mailboxes::Worker {
        self.mailbox_worker_on(NODE, &self.engine)
    }

    pub fn mailbox_worker_on<E: MailEngine + 'static>(
        &self,
        node: &str,
        engine: &Arc<E>,
    ) -> resellermail_mailboxes::Worker {
        let engine = Arc::clone(engine) as Arc<dyn MailEngine>;
        resellermail_mailboxes::Worker::new(self.auth.db().clone(), engine, node)
            .with_sealer(mailbox_sealer())
            .with_phones(true)
    }

    /// Rules of companies for their mail.
    pub fn rule_worker(&self) -> resellermail_mailboxes::RuleWorker {
        self.rule_worker_on([(NODE, &self.engine)])
    }

    pub fn rule_worker_on<'a>(
        &self,
        engines: impl IntoIterator<Item = (&'a str, &'a Arc<FakeEngine>)>,
    ) -> resellermail_mailboxes::RuleWorker {
        let engines = engines
            .into_iter()
            .map(|(node, engine)| (node.to_owned(), Arc::clone(engine) as Arc<dyn MailEngine>));
        resellermail_mailboxes::RuleWorker::new(self.auth.db().clone(), engines.collect())
    }

    pub fn absence_worker(&self) -> resellermail_mailboxes::AbsenceWorker {
        let replies = Arc::clone(&self.replies) as Arc<dyn resellermail_mail_engine::Absences>;
        self.absence_worker_with(Some(replies))
    }

    pub fn absence_worker_with(
        &self,
        replies: Option<Arc<dyn resellermail_mail_engine::Absences>>,
    ) -> resellermail_mailboxes::AbsenceWorker {
        let engine = Arc::clone(&self.engine) as Arc<dyn MailEngine>;
        resellermail_mailboxes::AbsenceWorker::new(self.auth.db().clone(), engine, replies, NODE)
    }

    pub fn move_worker(
        &self,
        servers: &Arc<Servers>,
        pace: resellermail_mail_moves::Pace,
    ) -> resellermail_mail_moves::Worker {
        let nodes = servers.engines.keys().cloned().collect();
        self.move_worker_with(Arc::new(FakeMovers(Arc::clone(servers))), nodes, pace)
    }

    pub fn move_worker_with(
        &self,
        movers: Arc<dyn resellermail_mail_engine::Movers>,
        nodes: Vec<String>,
        pace: resellermail_mail_moves::Pace,
    ) -> resellermail_mail_moves::Worker {
        resellermail_mail_moves::Worker::new(
            self.auth.db().clone(),
            movers,
            resellermail_crypto::Sealer::new(&encryption_keys()).unwrap(),
            portals(),
            nodes,
            pace,
        )
    }

    /// Runs in the billing worker.
    pub fn move_watch(&self) -> resellermail_mail_moves::Watch {
        let sealer = resellermail_crypto::Sealer::new(&encryption_keys()).unwrap();
        resellermail_mail_moves::Watch::new(self.auth.db().clone(), sealer, portals())
    }

    pub fn billing_worker(&self) -> resellermail_billing::work::Worker {
        let sealer = resellermail_crypto::Sealer::new(&encryption_keys()).unwrap();
        let emails = resellermail_billing::emails::Emails::new(sealer, portals());
        resellermail_billing::work::Worker::new(self.auth.db().clone(), emails)
    }

    fn resolver(&self) -> Resolver {
        Resolver::new(&DnsSettings {
            endpoints: [0, 1].map(|n| format!("{}/dns/{n}", self.internet.url)),
            system_proxy: false,
            ..DnsSettings::default()
        })
        .unwrap()
    }

    /// Whoever keeps the platform's own DNS entries, with a key for Cloudflare or
    /// without.
    pub fn names(&self, zone: Option<&str>, automatic: bool) -> Names {
        let url = format!("{}/cloudflare", self.internet.url);
        let cloudflare =
            automatic.then(|| (Cloudflare::without_proxy(&url).unwrap(), OWN_TOKEN.into()));
        let db = self.auth.db().clone();
        Names::new(db, self.resolver(), zone.map(Into::into), cloudflare)
    }

    /// Lets it do everything, after every waiting time.
    pub async fn work_on_names(&self, names: &Names) {
        for _ in 0..2 {
            self.sql(
                "UPDATE infrastructure.mail_zone SET next_run_at = now(), compared_at = NULL;
                 UPDATE infrastructure.mail_names SET publish_at = now()",
            )
            .await;
            while names.publish_once().await.unwrap() {}
            self.sql("UPDATE infrastructure.mail_names SET next_check_at = now()")
                .await;
            while names.look_once().await.unwrap() {}
            while names.follow_once().await.unwrap() {}
        }
    }

    pub fn worker(&self) -> Worker {
        self.patient_worker(Duration::from_millis(50))
    }

    pub fn worker_on<E: MailEngine + 'static>(&self, node: &str, engine: &Arc<E>) -> Worker {
        self.any_worker(node, engine, Duration::from_millis(50))
    }

    /// Waits so long for the DKIM keys and the name of a new domain.
    pub fn patient_worker(&self, keys_at_most: Duration) -> Worker {
        self.any_worker(NODE, &self.engine, keys_at_most)
    }

    fn any_worker<E: MailEngine + 'static>(
        &self,
        node: &str,
        engine: &Arc<E>,
        keys_at_most: Duration,
    ) -> Worker {
        let resolver = self.resolver();
        let pace = Pace {
            keys_every: Duration::from_millis(5),
            keys_at_most,
        };
        let engine = Arc::clone(engine) as Arc<dyn MailEngine>;
        Worker::new(self.auth.db().clone(), engine, resolver, node, pace)
    }

    /// Lets the provisioning worker do everything that is due now.
    pub async fn provision(&self) {
        self.provision_on(NODE, &self.engine).await;
        let stale = *self.engine.stale.lock().unwrap();
        assert!(!stale, "the mail server still acts on the old state");
    }

    pub async fn provision_on<E: MailEngine + 'static>(&self, node: &str, engine: &Arc<E>) {
        let worker = self.worker_on(node, engine);
        // While the server fails there is no answer, and the old one counts.
        worker.rules_once().await.unwrap();
        worker.block_moving_once().await.unwrap();
        while worker.run_once().await.unwrap() {}
        let worker = self.mailbox_worker_on(node, engine);
        // The copy of old mail leaves work for the others.
        for lane in [
            Lane::Urgent,
            Lane::Mailboxes,
            Lane::Rest,
            Lane::OldMail,
            Lane::Mailboxes,
        ] {
            while worker.run_once(lane).await.unwrap() {}
        }
    }

    /// As the provisioning worker does what is urgent while a request waits for it.
    pub async fn while_working<T>(&self, request: impl Future<Output = T>) -> T {
        let worker = self.mailbox_worker();
        let work = async {
            loop {
                if !worker.run_once(Lane::Urgent).await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        };
        tokio::select! {
            done = request => done,
            () = work => unreachable!(),
        }
    }

    /// The same after every waiting time.
    pub async fn provision_later(&self) {
        for table in ["domains", "mailboxes", "mail_forwarders", "handovers"] {
            let sql = format!("UPDATE mail.{table} SET next_run_at = now(), leased_until = NULL");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&self.root)
                .await
                .unwrap();
        }
        self.provision().await;
    }

    /// As if the names of mailboxes that were given away or destroyed had rested for their time.
    /// Only those that the mail server refuses: before that the rest does not begin.
    pub async fn names_have_rested(&self) {
        self.sql(
            "UPDATE mail.mailboxes
             SET rested = mail.name_rest(), next_run_at = now(), leased_until = NULL
             WHERE refused_since IS NOT NULL AND (status = 'purging'
                 OR release_requested_at IS NOT NULL AND address_free_at IS NULL);
             WITH n AS (UPDATE mail.resting_names SET rested = mail.name_rest()
                        WHERE rest_seen_at IS NOT NULL RETURNING mailbox_id)
             UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL
             WHERE id IN (SELECT mailbox_id FROM n)",
        )
        .await;
    }

    /// The worker does what is due, and once more when the names have rested. The rest begins
    /// with the first visit after which no list leads to the mailbox.
    pub async fn provision_and_rest(&self) {
        self.provision().await;
        self.sql(
            "UPDATE mail.mailboxes SET next_run_at = now()
             WHERE status = 'purging' OR release_requested_at IS NOT NULL AND address_free_at IS NULL
                 OR id IN (SELECT mailbox_id FROM mail.resting_names)",
        )
        .await;
        self.provision().await;
        self.names_have_rested().await;
        self.provision().await;
    }

    pub async fn reseller(&self, parent: Option<Uuid>) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO reseller.resellers (id, kind, parent_id, name) VALUES ($1, $2, $3, 'R')",
        )
        .bind(id)
        .bind(if parent.is_some() {
            "reseller"
        } else {
            "master"
        })
        .bind(parent)
        .execute(&self.root)
        .await
        .unwrap();
        id
    }

    pub async fn customer(&self, reseller: Option<Uuid>) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query(
            // With the limits from before subscriptions. Tests of billing turn it off.
            "INSERT INTO customer.customers (id, reseller_id, name, billing_exempt)
             VALUES ($1, $2, 'C', true)",
        )
        .bind(id)
        .bind(reseller)
        .execute(&self.root)
        .await
        .unwrap();
        id
    }

    /// An active user with [`PASSWORD`].
    pub async fn user(&self, home: Home, role: &'static str) -> User {
        let id = Uuid::now_v7();
        let email = format!("{}@{}.test", role.to_lowercase(), id.simple());
        let (kind, reseller, customer) = match home {
            Home::Platform => ("platform", None, None),
            Home::Master(id) => ("master", Some(id), None),
            Home::Reseller(id) => ("reseller", Some(id), None),
            Home::Customer(id) => ("customer", None, Some(id)),
        };
        sqlx::query(
            "INSERT INTO identity.users (id, tenant_kind, reseller_id, customer_id, email,
                 display_name, status, password_hash)
             VALUES ($1, $2, $3, $4, $5, 'Test User', 'active', $6)",
        )
        .bind(id)
        .bind(kind)
        .bind(reseller)
        .bind(customer)
        .bind(&email)
        .bind(password_hash())
        .execute(&self.root)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO identity.user_roles (user_id, tenant_kind, role) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(kind)
        .bind(role)
        .execute(&self.root)
        .await
        .unwrap();
        User { id, email, role }
    }

    pub async fn tree(&self) -> Tree {
        let master = self.reseller(None).await;
        let reseller = self.reseller(Some(master)).await;
        let sibling = self.reseller(Some(master)).await;
        let customer = self.customer(Some(reseller)).await;
        let sibling_customer = self.customer(Some(sibling)).await;
        let master_customer = self.customer(Some(master)).await;
        Tree {
            master_admin: self.user(Home::Master(master), "MASTER_RESELLER").await,
            reseller_admin: self.user(Home::Reseller(reseller), "RESELLER_ADMIN").await,
            reseller_staff: self.user(Home::Reseller(reseller), "RESELLER_STAFF").await,
            sibling_admin: self.user(Home::Reseller(sibling), "RESELLER_ADMIN").await,
            customer_admin: self.user(Home::Customer(customer), "CUSTOMER_ADMIN").await,
            customer_staff: self.user(Home::Customer(customer), "CUSTOMER_STAFF").await,
            sibling_customer_admin: self
                .user(Home::Customer(sibling_customer), "CUSTOMER_ADMIN")
                .await,
            master_customer_admin: self
                .user(Home::Customer(master_customer), "CUSTOMER_ADMIN")
                .await,
            master,
            reseller,
            sibling,
            customer,
        }
    }

    pub fn call(&self, method: &str, path: &str) -> Call<'_> {
        Call {
            world: self,
            method: method.into(),
            path: path.into(),
            headers: HeaderMap::new(),
            body: None,
            peer: self.ip,
        }
    }
    pub fn get(&self, path: &str) -> Call<'_> {
        self.call("GET", path)
    }
    pub fn post(&self, path: &str, body: Value) -> Call<'_> {
        self.call("POST", path).json(body)
    }

    pub async fn login(&self, email: &str, password: &str) -> Reply {
        self.post(
            "/api/v1/auth/login",
            json!({"email": email, "password": password}),
        )
        .send()
        .await
    }

    pub async fn refresh(&self, cookie: &str) -> Reply {
        self.call("POST", "/api/v1/auth/refresh")
            .header("cookie", &format!("__Host-rm_refresh={cookie}"))
            .header("origin", PORTAL)
            .send()
            .await
    }

    /// Complete sign-in, including the setup of a second factor if the role
    /// requires it. Returns the final reply.
    pub async fn sign_in_reply(&self, user: &User) -> Reply {
        let reply = self.login(&user.email, PASSWORD).await.expect(200);
        if reply.data()["stage"] != "mfa_setup" {
            assert_eq!(reply.data()["stage"], "active");
            return reply;
        }
        let secret = self.begin_mfa(&reply.token(), json!({})).await;
        self.confirm_mfa(&reply.token(), &secret).await
    }

    /// Finishes the setup of a second factor and returns the new tokens, in
    /// the shape of a sign-in. Later codes stay usable.
    pub async fn confirm_mfa(&self, token: &str, secret: &str) -> Reply {
        // The previous code is used, so that later ones stay usable. It must
        // not expire on the way.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        if now.as_secs() % 30 >= 27 {
            tokio::time::sleep(std::time::Duration::from_secs(30 - now.as_secs() % 30)).await;
        }
        let done = self
            .post("/api/v1/me/mfa/confirm", json!({"code": code(secret, -1)}))
            .token(token)
            .send()
            .await
            .expect(200);
        Reply {
            status: done.status,
            body: json!({"data": done.data()["sign_in"]}),
            headers: done.headers,
            bytes: Vec::new(),
        }
    }

    /// A signed-in user turns on two-step sign-in. Returns the new access
    /// token, confirmed as with [`Self::sign_in`], and the secret.
    pub async fn enable_mfa(&self, token: &str) -> (String, String) {
        let secret = self.begin_mfa(token, json!({"password": PASSWORD})).await;
        let token = self.confirm_mfa(token, &secret).await.token();
        self.set_confirmed(&token, "now()").await;
        (token, secret)
    }

    /// As somebody who has just entered the own password once more, so that tests of other
    /// things do not ask for it. The tests in `confirm` begin with [`Self::sign_in_reply`],
    /// which leaves the session as it is.
    pub async fn sign_in(&self, user: &User) -> String {
        let token = self.sign_in_reply(user).await.token();
        self.set_confirmed(&token, "now()").await;
        token
    }

    /// When the person behind this token last entered the own password again, in SQL.
    pub async fn set_confirmed(&self, token: &str, at: &str) {
        let claims = token.split('.').nth(1).unwrap();
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(claims);
        let claims: Value = serde_json::from_slice(&claims.unwrap()).unwrap();
        let session = claims["sid"].as_str().unwrap();
        self.sql_with(format!(
            "UPDATE identity.user_sessions SET confirmed_at = {at} WHERE id = '{session}'"
        ))
        .await;
    }

    /// Opens a customer with a reason. The result works like a token.
    pub async fn opened(&self, token: &str, customer: Uuid) -> String {
        let body = json!({"customer_id": customer, "reason": "A question about mail"});
        let reply = self.post("/api/v1/support-grants", body).token(token);
        let reply = reply.send().await.expect(201);
        format!("{token}#{}", reply.data()["id"].as_str().unwrap())
    }

    /// The code for the first setup of a second factor, without its email.
    pub async fn setup_code(&self, token: &str) -> String {
        let me = self.get("/api/v1/me").token(token).send().await.expect(200);
        let id: Uuid = me.data()["id"].as_str().unwrap().parse().unwrap();
        let mut tx = self.auth.db().begin_system().await.unwrap();
        let email = me.data()["email"].as_str().unwrap();
        let code = self
            .auth
            .mfa_setup_code(tx.conn(), resellermail_core::UserId::from_uuid(id), email)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        code.expose_secret().to_owned()
    }

    /// Starts the setup and returns the secret.
    pub async fn begin_mfa(&self, token: &str, mut body: Value) -> String {
        if body.get("code").is_none() {
            body["email_code"] = json!(self.setup_code(token).await);
        }
        let reply = self
            .post("/api/v1/me/mfa/setup", body)
            .token(token)
            .send()
            .await
            .expect(200);
        reply.data()["secret"].as_str().unwrap().to_owned()
    }

    /// Does the worker's job and returns the emails it would send.
    pub async fn deliver(&self) -> Vec<Message> {
        let mut sent = Vec::new();
        while let Some(claimed) = claim(self.auth.db(), self.auth.email_sealer())
            .await
            .unwrap()
        {
            let mut tx = self.auth.db().begin_system().await.unwrap();
            match claimed.job.unwrap() {
                Job::Message(message) => sent.push(message),
                Job::ResetRequest { email } => {
                    self.auth
                        .emails()
                        .handle_reset_request(&mut tx, &email)
                        .await
                        .unwrap();
                }
                Job::MailboxCode {
                    address,
                    browser,
                    ip,
                } => {
                    let emails = self.auth.emails();
                    code_requested(emails, &mut tx, &address, &browser, ip)
                        .await
                        .unwrap();
                }
                Job::MailboxAddress { address, ip } => {
                    let emails = self.auth.emails();
                    address_requested(emails, &mut tx, &address, ip)
                        .await
                        .unwrap();
                }
            }
            finish(&mut tx, claimed.id).await.unwrap();
            tx.commit().await.unwrap();
        }
        sent
    }

    /// An API key of this user that works for a day, without going through the
    /// API. Returns the secret.
    pub async fn api_key(&self, user: Uuid, permissions: &[&str]) -> String {
        let secret = OpaqueToken::generate().unwrap();
        sqlx::query(
            "INSERT INTO identity.api_keys
                 (id, user_id, name, prefix, secret_hash, permissions, expires_at)
             VALUES ($1, $2, 'K', 'rm_live_abcdef', $3, $4, now() + interval '1 day')",
        )
        .bind(Uuid::now_v7())
        .bind(user)
        .bind(&secret.hash[..])
        .bind(permissions)
        .execute(&self.root)
        .await
        .unwrap();
        format!("rm_live_{}", secret.token.expose_secret())
    }

    /// As [`Self::sql`], with values in it.
    pub async fn sql_with(&self, sql: String) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.root)
            .await
            .unwrap();
    }

    /// Runs SQL as superuser, for example to let time pass.
    pub async fn sql(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.root).await.unwrap();
    }

    /// As if the clock had jumped a year ahead. Nobody has looked at it since.
    pub async fn clock_jumps(&self) {
        self.clock_moves("1 year").await;
    }
    /// The clock moves by so much, and nobody has looked since. The tests move the last look
    /// and not the clock: that is the same, seen from the database.
    pub async fn clock_moves(&self, by: &str) {
        sqlx::query(
            "UPDATE infrastructure.clock SET last_seen = last_seen - $1::text::interval,
                 expected = expected - $1::text::interval,
                 waits_until = waits_until - $1::text::interval,
                 rows_wait_until = rows_wait_until - $1::text::interval",
        )
        .bind(by)
        .execute(&self.root)
        .await
        .unwrap();
    }
    /// What two workers do each minute. `true`: nothing waits.
    pub async fn look_at_clock(&self) -> bool {
        self.billing_worker().look_at_clock().await.unwrap();
        sqlx::query_scalar("SELECT waits_until IS NULL FROM infrastructure.clock")
            .fetch_one(&self.root)
            .await
            .unwrap()
    }
    /// The clock stayed as it is for three days.
    pub async fn waiting_is_over(&self) {
        self.sql("UPDATE infrastructure.clock SET waits_until = now()")
            .await;
        assert!(self.look_at_clock().await);
    }
    pub async fn count(&self, sql: &'static str, id: Uuid) -> i64 {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&self.root)
            .await
            .unwrap()
    }

    pub async fn audited(&self, action: &str, user: Uuid) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM audit.audit_logs WHERE action = $1 AND resource_id = $2)",
        )
        .bind(action)
        .bind(user)
        .fetch_one(&self.root)
        .await
        .unwrap()
    }
}

/// The token of the link in an email.
pub fn link_token(message: &Message, page: &str) -> String {
    let (before, rest) = message
        .text
        .split_once(&format!("/{page}#token="))
        .expect("no link");
    let origin = before.split_whitespace().last().unwrap();
    assert!(portals().by_origin(origin).is_some(), "{origin}");
    rest.split_whitespace().next().unwrap().to_owned()
}
