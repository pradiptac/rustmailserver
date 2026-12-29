use std::time::{Duration, Instant};

use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse, ErrorCode};
use resellermail_mailboxes::{BulkAction, BulkChange, ChangeUses};
use resellermail_rbac::Permission;
use resellermail_tenants::SuspensionReason;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::{Failure, Result},
    extract::{Body, Caller, ClientInfo},
    limits,
};

/// After that no further row is begun. Every request ends after 30 seconds, and then the caller
/// would not learn what was done.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ManyMailboxesAction {
    Suspend,
    /// Takes a deletion back, otherwise lifts the suspension.
    Restore,
    /// Closed at once, destroyed after 30 days.
    Delete,
    Change,
    /// Tells the owner once more to set up two-step sign-in, at most once a day.
    Remind,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeOfManyMailboxes {
    /// Not below what a mailbox already holds.
    quota_bytes: Option<i64>,
    /// Only the fields that should change.
    #[serde(default)]
    #[schema(value_type = Option<ChangeUses>)]
    allowed: ChangeUses,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ManyMailboxes {
    /// 1 to 100, each once.
    mailboxes: Vec<Uuid>,
    action: ManyMailboxesAction,
    /// Only with `suspend`; `admin` if absent.
    reason: Option<SuspensionReason>,
    /// Only with `change`, and needed there.
    change: Option<ChangeOfManyMailboxes>,
}

#[derive(Serialize, ToSchema)]
pub struct MailboxRowError {
    code: ErrorCode,
    /// For people.
    message: String,
}

#[derive(Serialize, ToSchema)]
pub struct MailboxRow {
    mailbox: Uuid,
    /// `null` if there is no such mailbox in your scope, or it was not tried.
    address: Option<String>,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<MailboxRowError>,
}

impl MailboxRow {
    fn failed(mailbox: Uuid, address: Option<String>, error: ApiError) -> Self {
        // The message of a field says what is wrong; the general one only that something is.
        let body = error.error;
        let message = body.fields.into_values().next().unwrap_or(body.message);
        Self {
            mailbox,
            address,
            ok: false,
            error: Some(MailboxRowError {
                code: body.code,
                message,
            }),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ManyMailboxesDone {
    /// One for each mailbox, in the order of the request.
    results: Vec<MailboxRow>,
}

fn action(body: ManyMailboxes) -> std::result::Result<BulkAction, ApiError> {
    if body.reason.is_some() && !matches!(body.action, ManyMailboxesAction::Suspend) {
        return Err(ApiError::invalid("reason", "Only suspending has a reason."));
    }
    if body.change.is_some() && !matches!(body.action, ManyMailboxesAction::Change) {
        return Err(ApiError::invalid("change", "Only for the action `change`."));
    }
    Ok(match body.action {
        ManyMailboxesAction::Suspend => {
            BulkAction::Suspend(body.reason.unwrap_or(SuspensionReason::Admin))
        }
        ManyMailboxesAction::Restore => BulkAction::Restore,
        ManyMailboxesAction::Delete => BulkAction::Delete,
        ManyMailboxesAction::Remind => BulkAction::Remind,
        ManyMailboxesAction::Change => {
            let change = body
                .change
                .ok_or_else(|| ApiError::invalid("change", "Choose what should change."))?;
            BulkAction::Change(BulkChange {
                quota_bytes: change.quota_bytes,
                allowed: change.allowed,
            })
        }
    })
}

/// Suspend, restore, delete, change or remind up to 100 mailboxes.
///
/// Each mailbox stands alone: what fails for one is done for the others, and `results` says so
/// for each. The checks are those of the same action for one mailbox, and each counts as one
/// change in the hourly limit. Deleted mailboxes can be restored for 30 days; deleting for good
/// is only possible one by one. After a deletion of several, the administrators of the customer
/// get an email.
#[utoipa::path(post, path = "/api/v1/mailboxes/bulk", tag = "mailboxes",
    operation_id = "change_many_mailboxes", request_body = ManyMailboxes,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ManyMailboxesDone>),
              (status = 403, body = ApiError), (status = 422, body = ApiError)))]
pub async fn bulk(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Body(mut body): Body<ManyMailboxes>,
) -> Result<ApiResponse<ManyMailboxesDone>> {
    let begun = Instant::now();
    let who = actor.user_id.to_string();
    let ids = std::mem::take(&mut body.mailboxes);
    actor.require(Permission::MailboxesManage)?;
    let bulk = state.mailboxes.bulk(&actor, &ids, action(body)?)?;
    let mut results = Vec::with_capacity(ids.len());
    // Why the rest is not tried.
    let mut stopped: Option<(ErrorCode, String)> = None;
    for (position, id) in (0..).zip(ids) {
        if stopped.is_none() && begun.elapsed() > PATIENCE {
            let message = "This took too long. Nothing was changed here. Try it again.";
            stopped = Some((ErrorCode::ServiceUnavailable, message.into()));
        }
        if stopped.is_none()
            && let Err(limited) = state.limits.check(limits::MAILBOX_CHANGE, &who).await
        {
            if position == 0 {
                return Err(limited.into());
            }
            stopped = Some((limited.error.code, limited.error.message));
        }
        if let Some((code, message)) = &stopped {
            results.push(MailboxRow::failed(id, None, ApiError::new(*code, message)));
            continue;
        }
        let error = match bulk.row(&actor, position, id, &client).await {
            Ok(mailbox) => {
                results.push(MailboxRow {
                    mailbox: id,
                    address: Some(mailbox.address),
                    ok: true,
                    error: None,
                });
                continue;
            }
            Err(error) => Failure::from(error).0,
        };
        let address = match error.error.code {
            ErrorCode::NotFound => None,
            ErrorCode::Internal => {
                let message = "Something went wrong before this one. Nothing was changed here. \
                               Try it again.";
                stopped = Some((ErrorCode::ServiceUnavailable, message.into()));
                None
            }
            _ => {
                let id = resellermail_core::MailboxId::from_uuid(id);
                let mailbox = state.mailboxes.get(&actor, id).await;
                mailbox.ok().map(|mailbox| mailbox.address)
            }
        };
        results.push(MailboxRow::failed(id, address, error));
    }
    Ok(ApiResponse {
        data: ManyMailboxesDone { results },
    })
}
