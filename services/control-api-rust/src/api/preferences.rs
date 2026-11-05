//! The caller's own UI preferences: what the server has to know about how this
//! person reads the console.
//!
//! Signed in, own row only. No permission beyond a session: a preference is not
//! tenant data, and somebody else's switch is never named in a request.

use axum::Json;
use axum::extract::State;

use crate::api::principal::Auth;
use crate::error::ApiError;
use crate::services::preference_service::{self, UserPreferences};
use crate::state::AppState;

/// Read the caller's preferences; an unset choice is absent, not replaced by a default.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<UserPreferences>, ApiError> {
    Ok(Json(
        preference_service::get(&state.services, &auth.principal).await?,
    ))
}

/// Store the caller's preferences and answer what was stored.
pub async fn put(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<UserPreferences>,
) -> Result<Json<UserPreferences>, ApiError> {
    Ok(Json(
        preference_service::put(&state.services, &auth.principal, body).await?,
    ))
}
