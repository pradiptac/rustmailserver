//! A Razorpay for tests: answers over HTTP with the documentation's own samples,
//! changed only where the request decides, and refuses what the real one refuses.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use aws_lc_rs::hmac;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_payments::Razorpay as Client;
use serde_json::{Value, json};
use uuid::Uuid;

pub const KEY_ID: &str = "rzp_test_abc";
pub const KEY_SECRET: &str = "rzp-key-secret-0123456789";
pub const WEBHOOK_SECRET: &str = "rzp-webhook-secret-current";
pub const OLD_WEBHOOK_SECRET: &str = "rzp-webhook-secret-previous";

macro_rules! sample {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            "../../../../crates/payments/samples/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}

#[derive(Clone, Debug)]
pub struct Page {
    pub id: String,
    pub reference: String,
    pub amount: i64,
    pub description: String,
    pub status: &'static str,
    pub order: String,
    pub payments: Vec<String>,
    pub expire_by: i64,
}

#[derive(Clone, Debug)]
pub struct Paid {
    pub amount: i64,
    pub currency: String,
    pub status: &'static str,
    pub order: String,
    /// Without what was refused.
    pub refunded: i64,
}

#[derive(Clone, Debug)]
pub struct PaidBack {
    pub id: String,
    pub payment: String,
    pub amount: i64,
    pub receipt: Option<String>,
    pub status: &'static str,
}

/// What goes wrong with the next call to a path.
#[derive(Clone, Debug)]
pub enum Fault {
    /// Does what was asked for and then never answers.
    LostAnswer,
    /// Never answers and does nothing.
    LostRequest,
    Status(StatusCode),
    /// 400 with this description.
    Refuse(&'static str),
}

#[derive(Default)]
pub struct Books {
    pub pages: Vec<Page>,
    pub payments: BTreeMap<String, Paid>,
    pub refunds: Vec<PaidBack>,
    /// Refund key to the body and the refund.
    keys: BTreeMap<String, (Value, String)>,
    /// `POST /payment_links/`, for example. The first that fits is used once.
    faults: VecDeque<(&'static str, Fault)>,
    /// Method and path, without IDs.
    pub calls: Vec<String>,
    pub bodies: Vec<Value>,
    /// Status of new refunds; `processed` if empty.
    pub refunds_become: &'static str,
    /// Answers as if a filter did not exist.
    pub ignores_filters: bool,
    /// Does not say yet to which link a payment belongs.
    pub forgets_payments: bool,
}

type Shared = Arc<Mutex<Books>>;

pub struct Razorpay {
    pub books: Shared,
    pub url: String,
}

fn new_id(kind: &str) -> String {
    format!("{kind}_{}", &Uuid::new_v4().simple().to_string()[..14])
}

/// In hexadecimal, as Razorpay sends it.
pub fn sign(secret: &str, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, body.as_bytes());
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl Razorpay {
    pub async fn start() -> Self {
        let books = Shared::default();
        let router = Router::new()
            .route("/v1/payment_links/", post(create_link).get(find_links))
            .route("/v1/payment_links/{id}", get(fetch_link))
            .route("/v1/payment_links/{id}/cancel", post(cancel_link))
            .route("/v1/payments", get(all_payments))
            .route("/v1/refunds", get(all_refunds))
            .route("/v1/payments/{id}", get(fetch_payment))
            .route("/v1/payments/{id}/refund", post(refund))
            .route("/v1/payments/{id}/refunds", get(list_refunds))
            .with_state(Arc::clone(&books));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { books, url }
    }

    pub fn client(&self) -> Client {
        let timeout = Duration::from_millis(400);
        Client::without_proxy(&self.url, KEY_ID, KEY_SECRET.into(), timeout).unwrap()
    }

    pub fn next(&self, call: &'static str, fault: Fault) {
        self.books.lock().unwrap().faults.push_back((call, fault));
    }

    pub fn calls(&self, call: &str) -> usize {
        let books = self.books.lock().unwrap();
        books.calls.iter().filter(|c| *c == call).count()
    }

    pub fn page(&self, request: Uuid) -> Page {
        let reference = request.simple().to_string();
        let books = self.books.lock().unwrap();
        let mut pages = books.pages.iter().filter(|p| p.reference == reference);
        let page = pages.next().expect("no link").clone();
        assert!(pages.next().is_none(), "two links for one request");
        page
    }

    /// Somebody pays, whatever the state of the link.
    pub fn pay(&self, request: Uuid) -> String {
        let page = self.page(request);
        self.pay_with(request, page.amount, "INR")
    }

    pub fn pay_with(&self, request: Uuid, amount: i64, currency: &str) -> String {
        let id = new_id("pay");
        let link = self.page(request).id;
        let mut books = self.books.lock().unwrap();
        let page = books.pages.iter_mut().find(|p| p.id == link).unwrap();
        page.payments.push(id.clone());
        page.status = "paid";
        let paid = Paid {
            amount,
            currency: currency.into(),
            status: "captured",
            order: page.order.clone(),
            refunded: 0,
        };
        books.payments.insert(id.clone(), paid);
        id
    }

    /// Somebody of the platform pays back in the dashboard.
    pub fn refund_by_hand(&self, payment: &str, amount: i64) -> String {
        let id = new_id("rfnd");
        let mut books = self.books.lock().unwrap();
        books.payments.get_mut(payment).unwrap().refunded += amount;
        books.refunds.push(PaidBack {
            id: id.clone(),
            payment: payment.into(),
            amount,
            receipt: None,
            status: "processed",
        });
        id
    }

    /// A pending refund ends.
    pub fn finish_refund(&self, id: &str, status: &'static str) {
        let mut books = self.books.lock().unwrap();
        let refund = books.refunds.iter_mut().find(|r| r.id == id).unwrap();
        refund.status = status;
        if status == "failed" {
            let (payment, amount) = (refund.payment.clone(), refund.amount);
            books.payments.get_mut(&payment).unwrap().refunded -= amount;
        }
    }

    // Notifications -----------------------------------------------------

    pub fn link_paid(&self, request: Uuid, payment: &str) -> Value {
        let page = self.page(request);
        let mut event = sample!("webhook_payment_link.paid");
        let paid = self.books.lock().unwrap().payments[payment].clone();
        let entity = &mut event["payload"]["payment_link"]["entity"];
        entity["id"] = json!(page.id);
        entity["reference_id"] = json!(page.reference);
        entity["amount"] = json!(page.amount);
        entity["order_id"] = json!(page.order);
        // Without its prefix, as in the documentation.
        let order = page.order.trim_start_matches("order_");
        event["payload"]["order"]["entity"]["id"] = json!(order);
        event["payload"]["order"]["entity"]["receipt"] = json!(page.reference);
        fill_payment(&mut event["payload"]["payment"]["entity"], payment, &paid);
        event
    }

    /// `payment.captured` or `payment.failed`: they do not name the link.
    pub fn payment_event(&self, event: &str, payment: &str) -> Value {
        let mut body = match event {
            "payment.captured" => sample!("webhook_payment.captured_card"),
            "payment.failed" => sample!("webhook_payment.failed_upi"),
            _ => panic!("no sample"),
        };
        let paid = self.books.lock().unwrap().payments[payment].clone();
        fill_payment(&mut body["payload"]["payment"]["entity"], payment, &paid);
        body
    }

    pub fn refund_event(&self, event: &str, refund: &str) -> Value {
        let mut body = match event {
            "refund.created" => sample!("webhook_refund.created"),
            "refund.processed" => sample!("webhook_refund.processed"),
            "refund.failed" => sample!("webhook_refund.failed"),
            _ => panic!("no sample"),
        };
        let books = self.books.lock().unwrap();
        let refund = books.refunds.iter().find(|r| r.id == refund).unwrap();
        let entity = &mut body["payload"]["refund"]["entity"];
        entity["id"] = json!(refund.id);
        entity["payment_id"] = json!(refund.payment);
        entity["amount"] = json!(refund.amount);
        let paid = &books.payments[&refund.payment];
        fill_payment(
            &mut body["payload"]["payment"]["entity"],
            &refund.payment,
            paid,
        );
        body
    }

    pub fn dispute_event(&self, state: &str, id: &str, payment: &str, amount: i64) -> Value {
        let mut body = match state {
            "created" => sample!("webhook_payment.dispute.created"),
            "won" => sample!("webhook_payment.dispute.won"),
            "lost" => sample!("webhook_payment.dispute.lost"),
            "closed" => sample!("webhook_payment.dispute.closed"),
            _ => panic!("no sample"),
        };
        let dispute = &mut body["payload"]["dispute"]["entity"];
        dispute["id"] = json!(id);
        dispute["payment_id"] = json!(payment);
        dispute["amount"] = json!(amount);
        dispute["amount_deducted"] = json!(if state == "lost" { amount } else { 0 });
        let paid = self.books.lock().unwrap().payments[payment].clone();
        fill_payment(&mut body["payload"]["payment"]["entity"], payment, &paid);
        body
    }
}

fn fill_payment(entity: &mut Value, id: &str, paid: &Paid) {
    entity["id"] = json!(id);
    entity["amount"] = json!(paid.amount);
    entity["currency"] = json!(paid.currency);
    entity["status"] = json!(paid.status);
    entity["captured"] = json!(paid.status == "captured");
    entity["order_id"] = json!(paid.order);
    entity["amount_refunded"] = json!(paid.refunded);
    entity["refund_status"] = match paid.refunded {
        0 => Value::Null,
        all if all == paid.amount => json!("full"),
        _ => json!("partial"),
    };
}

fn refuse(description: &str) -> Response {
    let mut body = sample!("payment_fetch_error");
    body["error"]["description"] = json!(description);
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// Checks the key and applies a fault. `Ok(true)`: act, then never answer.
async fn enter(books: &Shared, headers: &HeaderMap, call: &str) -> Result<bool, Response> {
    let fault = {
        let mut books = books.lock().unwrap();
        books.calls.push(call.to_owned());
        let found = books.faults.iter().position(|(path, _)| *path == call);
        found.and_then(|index| books.faults.remove(index))
    };
    let key = STANDARD.encode(format!("{KEY_ID}:{KEY_SECRET}"));
    if headers["authorization"] != format!("Basic {key}") {
        let mut body = sample!("payment_link_fetch_error");
        body["error"]["description"] = json!("The api key provided is invalid");
        return Err((StatusCode::UNAUTHORIZED, Json(body)).into_response());
    }
    match fault.map(|(_, fault)| fault) {
        None => Ok(false),
        Some(Fault::LostAnswer) => Ok(true),
        Some(Fault::LostRequest) => std::future::pending().await,
        // Also "too many requests" has the code BAD_REQUEST_ERROR.
        Some(Fault::Status(status)) => {
            let mut body = sample!("error_sample");
            body["error"]["description"] = json!("Too many requests");
            Err((status, Json(body)).into_response())
        }
        Some(Fault::Refuse(description)) => Err(refuse(description)),
    }
}

async fn answer(lost: bool, response: Response) -> Response {
    if lost {
        std::future::pending::<()>().await;
    }
    response
}

/// `sample` has the form that belongs to the call.
fn show(mut sample: Value, page: &Page, payments: Value) -> Value {
    sample["id"] = json!(page.id);
    sample["amount"] = json!(page.amount);
    sample["accept_partial"] = json!(false);
    sample["first_min_partial_amount"] = json!(0);
    sample["description"] = json!(page.description);
    sample["reference_id"] = json!(page.reference);
    sample["status"] = json!(page.status);
    sample["expire_by"] = json!(page.expire_by);
    sample["customer"] = json!([]);
    sample["payments"] = payments;
    if page.status != "created" {
        sample["order_id"] = json!(page.order);
        sample["amount_paid"] = json!(page.amount);
    }
    sample
}

async fn create_link(
    State(books): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let lost = match enter(&books, &headers, "POST /payment_links/").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let response = {
        let mut books = books.lock().unwrap();
        books.bodies.push(body.clone());
        let reference = body["reference_id"].as_str().unwrap().to_owned();
        let known = [
            "amount",
            "currency",
            "accept_partial",
            "reference_id",
            "description",
            "expire_by",
            "notify",
            "reminder_enable",
        ];
        let soon = time::OffsetDateTime::now_utc().unix_timestamp() + 15 * 60;
        if body
            .as_object()
            .unwrap()
            .keys()
            .any(|key| !known.contains(&key.as_str()))
        {
            refuse("extra fields sent.")
        } else if reference.len() > 40 {
            refuse("reference_id: the length must be no more than 40.")
        } else if body["expire_by"].as_i64().unwrap() < soon {
            refuse("expire_by should be at least 15 minutes from current time.")
        } else if books.pages.iter().any(|page| page.reference == reference) {
            refuse(&format!(
                "payment link creation with reference ID already attempted: {reference}"
            ))
        } else {
            let page = Page {
                id: new_id("plink"),
                reference,
                amount: body["amount"].as_i64().unwrap(),
                description: body["description"].as_str().unwrap().into(),
                status: "created",
                order: new_id("order"),
                payments: Vec::new(),
                expire_by: body["expire_by"].as_i64().unwrap(),
            };
            let shown = show(sample!("payment_link_create_response"), &page, Value::Null);
            books.pages.push(page);
            Json(shown).into_response()
        }
    };
    answer(lost, response).await
}

async fn find_links(
    State(books): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /payment_links/").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let found: Vec<Value> = {
        let books = books.lock().unwrap();
        let fits = |page: &&Page| {
            let by_reference = query.get("reference_id") == Some(&page.reference);
            let by_payment = query
                .get("payment_id")
                .is_some_and(|id| page.payments.contains(id) && !books.forgets_payments);
            books.ignores_filters || by_reference || by_payment
        };
        let form = sample!("payment_link_list_response")["payment_links"][0].clone();
        books
            .pages
            .iter()
            .filter(fits)
            // The list never names the payments.
            .map(|page| show(form.clone(), page, json!([])))
            .collect()
    };
    answer(lost, Json(json!({"payment_links": found})).into_response()).await
}

async fn fetch_link(
    State(books): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /payment_links/:id").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let response = {
        let books = books.lock().unwrap();
        match books.pages.iter().find(|page| page.id == id) {
            None => refuse("The id provided does not exist"),
            Some(page) => {
                let form = sample!("payment_link_fetch_response");
                let payments: Vec<Value> = page
                    .payments
                    .iter()
                    .filter(|id| books.payments[*id].status == "captured")
                    .map(|id| {
                        let mut payment = form["payments"][0].clone();
                        payment["payment_id"] = json!(id);
                        payment["amount"] = json!(books.payments[id].amount);
                        payment
                    })
                    .collect();
                Json(show(form.clone(), page, json!(payments))).into_response()
            }
        }
    };
    answer(lost, response).await
}

async fn cancel_link(
    State(books): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let lost = match enter(&books, &headers, "POST /payment_links/:id/cancel").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let response = {
        let mut books = books.lock().unwrap();
        match books.pages.iter_mut().find(|page| page.id == id) {
            None => refuse("The id provided does not exist"),
            Some(page) if page.status == "paid" => {
                refuse("cannot cancel or expire an already paid/partially paid link")
            }
            Some(page) if page.status != "created" => {
                refuse("cannot cancel or expire an expired link")
            }
            Some(page) => {
                page.status = "cancelled";
                let form = sample!("payment_link_cancel_response");
                Json(show(form, page, json!([]))).into_response()
            }
        }
    };
    answer(lost, response).await
}

/// One page of a list. Ten unless asked otherwise, a hundred at most.
fn one_page(items: impl Iterator<Item = Value>, query: &BTreeMap<String, usize>) -> Value {
    let now = usize::try_from(crate::world::unix_now()).unwrap();
    assert!(query["from"] < query["to"] && query["to"] <= now + 1);
    let items: Vec<Value> = items
        .skip(query.get("skip").copied().unwrap_or(0))
        .take(query.get("count").copied().unwrap_or(10).min(100))
        .collect();
    json!({"entity": "collection", "count": items.len(), "items": items})
}

async fn all_payments(
    State(books): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, usize>>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /payments").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let body = {
        let books = books.lock().unwrap();
        let payments = books.payments.iter().map(|(id, paid)| {
            let mut body = sample!("payment_fetch_card");
            fill_payment(&mut body, id, paid);
            body
        });
        one_page(payments, &query)
    };
    answer(lost, Json(body).into_response()).await
}

async fn all_refunds(
    State(books): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, usize>>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /refunds").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let body = {
        let form = sample!("refund_list_for_payment_response")["items"][0].clone();
        let books = books.lock().unwrap();
        let refunds = books.refunds.iter();
        one_page(refunds.map(|r| show_refund(form.clone(), r)), &query)
    };
    answer(lost, Json(body).into_response()).await
}

async fn fetch_payment(
    State(books): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /payments/:id").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let paid = books.lock().unwrap().payments.get(&id).cloned();
    let response = match paid {
        None => refuse("The id provided does not exist"),
        Some(paid) => {
            let mut body = sample!("payment_fetch_card");
            fill_payment(&mut body, &id, &paid);
            Json(body).into_response()
        }
    };
    answer(lost, response).await
}

fn show_refund(mut form: Value, refund: &PaidBack) -> Value {
    form["id"] = json!(refund.id);
    form["payment_id"] = json!(refund.payment);
    form["amount"] = json!(refund.amount);
    form["receipt"] = json!(refund.receipt);
    form["status"] = json!(refund.status);
    form
}

async fn refund(
    State(books): State<Shared>,
    headers: HeaderMap,
    Path(payment): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let lost = match enter(&books, &headers, "POST /payments/:id/refund").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let response = {
        let mut books = books.lock().unwrap();
        books.bodies.push(body.clone());
        let key = headers["x-refund-idempotency"].to_str().unwrap().to_owned();
        assert!(key.len() >= 10 && key.bytes().all(|b| b.is_ascii_alphanumeric()));
        let amount = body["amount"].as_i64().unwrap();
        let form = sample!("refund_create_response");
        let paid = books.payments.get(&payment).cloned();
        match (books.keys.get(&key).cloned(), paid) {
            (Some((same, id)), _) if same == body => {
                let refund = books.refunds.iter().find(|r| r.id == id).unwrap();
                Json(show_refund(form, refund)).into_response()
            }
            (Some(_), _) => {
                let mut body = sample!("refund_create_error");
                body["error"]["description"] = json!(
                    "Different request with the same idempotency key has already been processed."
                );
                (StatusCode::CONFLICT, Json(body)).into_response()
            }
            (None, None) => refuse("The id provided does not exist"),
            (None, Some(paid)) if paid.refunded == paid.amount => {
                refuse("The payment has been fully refunded already.")
            }
            (None, Some(paid)) if paid.refunded + amount > paid.amount => {
                refuse("The refund amount provided is greater than amount captured.")
            }
            (None, Some(_)) => {
                let status = match books.refunds_become {
                    "" => "processed",
                    status => status,
                };
                let refund = PaidBack {
                    id: new_id("rfnd"),
                    payment: payment.clone(),
                    amount,
                    receipt: body["receipt"].as_str().map(str::to_owned),
                    status,
                };
                if status != "failed" {
                    books.payments.get_mut(&payment).unwrap().refunded += amount;
                }
                let shown = show_refund(form, &refund);
                books.keys.insert(key, (body, refund.id.clone()));
                books.refunds.push(refund);
                Json(shown).into_response()
            }
        }
    };
    answer(lost, response).await
}

async fn list_refunds(
    State(books): State<Shared>,
    headers: HeaderMap,
    Path(payment): Path<String>,
    Query(query): Query<BTreeMap<String, usize>>,
) -> Response {
    let lost = match enter(&books, &headers, "GET /payments/:id/refunds").await {
        Ok(lost) => lost,
        Err(response) => return response,
    };
    let body = {
        let books = books.lock().unwrap();
        let mut list = sample!("refund_list_for_payment_response");
        let form = list["items"][0].clone();
        let items: Vec<Value> = books
            .refunds
            .iter()
            .filter(|refund| refund.payment == payment)
            .skip(query.get("skip").copied().unwrap_or(0))
            // Ten unless asked otherwise.
            .take(query.get("count").copied().unwrap_or(10))
            .map(|refund| show_refund(form.clone(), refund))
            .collect();
        list["count"] = json!(items.len());
        list["items"] = json!(items);
        list
    };
    answer(lost, Json(body).into_response()).await
}
