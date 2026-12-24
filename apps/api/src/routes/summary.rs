use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_mail_moves::MoveCounts;
use resellermail_nodes::{MailNode, NodeState, NodeStatus};
use resellermail_rbac::Permission;
use resellermail_tenants::{SearchHits, Summary};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{
    app::AppState,
    error::Result,
    extract::{Params, SignedIn},
    limits,
};

/// `up`, `down` and `unknown` only count servers that work for customers, so also
/// `draining` ones.
#[derive(Serialize, ToSchema)]
pub struct MailNodeCounts {
    up: usize,
    down: usize,
    /// Not checked lately.
    unknown: usize,
    /// Whatever their state is: somebody is working on them.
    maintenance: usize,
    /// Wait for a person to put them to use.
    new: usize,
    /// Show password hashes, whatever their status is: critical, see
    /// `shows_secrets` of `/mail-nodes`.
    shows_secrets: usize,
}

impl From<Vec<MailNode>> for MailNodeCounts {
    fn from(nodes: Vec<MailNode>) -> Self {
        let with = |status| nodes.iter().filter(|node| node.status == status).count();
        let works =
            |node: &&MailNode| matches!(node.status, NodeStatus::Active | NodeStatus::Draining);
        let count = |state| {
            let working = nodes.iter().filter(works);
            working.filter(|node| node.state == state).count()
        };
        Self {
            up: count(NodeState::Up),
            down: count(NodeState::Down),
            unknown: count(NodeState::Unknown),
            maintenance: with(NodeStatus::Maintenance),
            new: with(NodeStatus::New),
            shows_secrets: nodes
                .iter()
                .filter(|node| node.shows_secrets == Some(true))
                .count(),
        }
    }
}

/// Entries of the platform in its own DNS zone.
#[derive(Serialize, ToSchema)]
pub struct MailNameCounts {
    /// Not right, or not checked yet.
    problems: i64,
}

#[derive(Serialize, ToSchema)]
pub struct Dashboard {
    #[serde(flatten)]
    summary: Summary,
    /// Only for the platform.
    mail_nodes: Option<MailNodeCounts>,
    /// Only for the platform.
    mail_moves: Option<MoveCounts>,
    /// Only for the platform.
    mail_names: Option<MailNameCounts>,
}

/// Figures of everything in your scope, for the first page of a portal.
#[utoipa::path(get, path = "/api/v1/summary", tag = "account",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Dashboard>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 429, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<Dashboard>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUMMARY, &who).await?;
    let (mail_nodes, mail_moves, mail_names) = if actor.has(Permission::MailNodesRead) {
        let problems = state.domains.mail_name_problems(&actor).await?;
        (
            Some(state.nodes.list(&actor).await?.into()),
            Some(state.moves.counts(&actor).await?),
            Some(MailNameCounts { problems }),
        )
    } else {
        (None, None, None)
    };
    let summary = state.tenants.summary(&actor).await?;
    Ok(ApiResponse {
        data: Dashboard {
            summary,
            mail_nodes,
            mail_moves,
            mail_names,
        },
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchParams {
    /// Part of a name or address, in any case. 2 to 200 characters.
    q: String,
}

/// Resellers, customers, domains and mailboxes in your scope by name.
#[utoipa::path(get, path = "/api/v1/search", tag = "account", params(SearchParams),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<SearchHits>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn search(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<SearchParams>,
) -> Result<ApiResponse<SearchHits>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SEARCH, &who).await?;
    let data = state.tenants.search(&actor, &params.q).await?;
    Ok(ApiResponse { data })
}
