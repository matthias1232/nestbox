//! Deployment endpoints.
//!
//! Two routes: the plan answers what a create would produce and writes nothing,
//! and the run queues one job that executes a plan step by step (ADR 0071).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

use crate::api::principal::Auth;
use crate::domain::deployment_plan::DeploymentPlan;
use crate::error::ApiError;
use crate::services::deployment_service::{self, PlanRequest, RunRequest};
use crate::state::AppState;

/// Answer what a deployment would create, in which order, without creating it.
///
/// A plan defect is a `200` with `valid: false` and the full error list; an
/// unknown pack is the existing `404`. Nothing is written either way.
pub async fn plan(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<PlanRequest>,
) -> Result<Json<DeploymentPlan>, ApiError> {
    let plan = deployment_service::plan(&state.services, &auth.principal, body).await?;
    Ok(Json(plan))
}

/// Queue one job that executes a validated plan, and answer `202` with its id.
///
/// The body is the plan `POST /deployments/plan` answered. It is validated
/// again here, so a defect is a `422` with the plan's own messages and no job;
/// a name that is already taken is the existing `409`. The job runs detached:
/// the console follows it in the dock.
pub async fn run(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<RunRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let answer = deployment_service::run(&state.services, &auth.principal, body).await?;
    Ok((StatusCode::ACCEPTED, Json(answer)))
}
