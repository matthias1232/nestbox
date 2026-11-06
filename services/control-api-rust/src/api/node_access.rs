//! The ways an operator can reach one node (ADR 0072, section 3).
//!
//! F0 registers the contract; G08 fills it with the three literal answers
//! (`via_gateway`, `overlay`, `lan`). Until then the route exists, is authenticated, and
//! says exactly which package is missing.

use axum::Json;
use axum::extract::{Path, State};
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::node_tunnel::NodeAccess;
use crate::error::ApiError;
use crate::state::AppState;

/// How to reach a node: up to three ways, each with literal commands.
pub async fn get(
    State(_state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeAccess>, ApiError> {
    let _ = (auth, id);
    Err(ApiError::not_implemented("Node access"))
}
