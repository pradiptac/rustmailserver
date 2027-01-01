//! The own password, and the code of two-step sign-in, before something that a stolen session
//! must not do. The session remembers it for ten minutes.

use resellermail_api_common::{ApiError, ErrorCode};
use resellermail_auth::{Confirm, NEEDS_SESSION};
use resellermail_core::Client;
use resellermail_rbac::{Identity, Permission};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{app::AppState, error::Result, limits};

/// The body of a route that had none before. Other keys are ignored, as the whole body was.
#[derive(Deserialize, ToSchema)]
pub struct OnlyConfirm {
    pub confirm: Option<Confirm>,
}

/// Call it at the start of a handler, before a transaction is open. Whoever may not do it
/// anyway is refused for that, and not asked for a password.
pub async fn confirmed(
    state: &AppState,
    actor: &Identity,
    needs: Permission,
    given: Option<&Confirm>,
    client: &Client,
) -> Result<()> {
    actor.require(needs)?;
    if actor.session().is_none() {
        return Err(ApiError::new(ErrorCode::Forbidden, NEEDS_SESSION).into());
    }
    if state.auth.confirmed(actor).await? {
        return Ok(());
    }
    if given.is_some() {
        let who = actor.user_id.to_string();
        state.limits.check(limits::CONFIRM, &who).await?;
    }
    Ok(state.auth.confirm(actor, given, client).await?)
}

/// For what opens mail of somebody, or leads it elsewhere. A stolen session must not do that.
/// API keys may: they were made with the password, and only for what they are meant for.
pub async fn confirmed_by_people(
    state: &AppState,
    actor: &Identity,
    needs: Permission,
    given: Option<&Confirm>,
    client: &Client,
) -> Result<()> {
    if actor.session().is_none() {
        return Ok(actor.require(needs)?);
    }
    confirmed(state, actor, needs, given, client).await
}
