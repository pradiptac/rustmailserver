use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_billing::{
    credit_notes::{self, NewCreditNote},
    documents::DocumentDetail,
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, ClientInfo, IdempotencyKey, SignedIn},
    limits,
};

#[derive(Deserialize, ToSchema)]
pub struct IssueCreditNote {
    invoice: Uuid,
    /// Position of the item in the invoice.
    item: i16,
    /// In paise, without tax. The tax follows from the item. All credit notes
    /// together cannot exceed the item.
    net_minor: i64,
    /// Printed on the credit note.
    reason: String,
}

/// Take back all or a part of one item of an invoice. Only for the platform.
///
/// A reseller gets the amount with tax in its wallet at once. For a customer
/// directly under the platform this only writes the document: refund the payment
/// as well. Repeating the request with the same `Idempotency-Key` returns the
/// same credit note.
#[utoipa::path(post, path = "/api/v1/credit-notes", tag = "billing",
    params(("Idempotency-Key" = String, Header)), request_body = IssueCreditNote,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<DocumentDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn issue(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<IssueCreditNote>,
) -> Result<(StatusCode, ApiResponse<DocumentDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let new = NewCreditNote {
        invoice: body.invoice,
        item: body.item,
        net_minor: body.net_minor,
        reason: body.reason,
    };
    let data = credit_notes::issue(state.auth.db(), &actor, &new, key.as_deref(), &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}
