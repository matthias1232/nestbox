//! The live report of a model request, from the broker or the accounting proxy.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};

use crate::error::ApiError;
use crate::services::chat_live::{self, LiveChunk};
use crate::state::AppState;

/// Accept one live report. Nothing is stored.
pub async fn accept(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(chunk): Json<LiveChunk>,
) -> Result<StatusCode, ApiError> {
    // A node may only report a turn for a sandbox on that node; otherwise it
    // could publish another machine's chat into a viewer's stream (OP A13). The
    // check runs before the bus is touched, so a refusal publishes nothing.
    let caller = crate::api::accounting::authenticated_caller(&state, &headers).await?;
    crate::api::accounting::require_hosted_by(&state, caller, chunk.sandbox_id).await?;
    chat_live::accept(&state.services, chunk).await?;
    Ok(StatusCode::NO_CONTENT)
}
