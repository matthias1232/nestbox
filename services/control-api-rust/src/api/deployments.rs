//! Deployment endpoints.
//!
//! The plan is the only route here so far: it answers what a create would
//! produce and writes nothing. Executing a plan is the deployment job (ADR 0071,
//! package R2-11).

use axum::Json;
use axum::extract::State;

use crate::api::principal::Auth;
use crate::domain::deployment_plan::DeploymentPlan;
use crate::error::ApiError;
use crate::services::deployment_service::{self, PlanRequest};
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
