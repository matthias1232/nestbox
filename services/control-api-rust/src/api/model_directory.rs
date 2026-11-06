//! The model directory's own routes: the caller's shelf and the access switch
//! (ADR 0076).
//!
//! `GET /models/directory` lives with the other model reads (`api/models.rs`);
//! this file holds the two questions that are about one person or one data
//! center rather than about the list.

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::api::principal::Auth;
use crate::domain::model_directory::{ModelAccess, ModelAccessPreview, ModelAccessUpdate};
use crate::domain::model_grant::EffectiveModel;
use crate::error::ApiError;
use crate::services::model_directory_service;
use crate::state::AppState;

/// Query parameters of the preview.
#[derive(Debug, Default, Deserialize)]
pub struct AccessQuery {
    /// The value to preview: `open` or `released`. Omitted previews the switch
    /// to the other value, which is what the console's toggle shows.
    #[serde(default)]
    pub model_access: Option<String>,
}

/// `GET /users/me/models`: the models this user may use.
pub async fn my_models(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<EffectiveModel>>, ApiError> {
    let models = model_directory_service::my_models(&state.services, &auth.principal).await?;
    Ok(Json(models))
}

/// `GET /environment/model-access/preview`: what switching would cost.
pub async fn preview_access(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<AccessQuery>,
) -> Result<Json<ModelAccessPreview>, ApiError> {
    let requested = match query.model_access.as_deref() {
        Some(value) => Some(
            ModelAccess::parse(value)
                .ok_or_else(|| ApiError::validation("The model access must be open or released."))?,
        ),
        None => None,
    };
    let preview =
        model_directory_service::model_access_preview(&state.services, &auth.principal, requested)
            .await?;
    Ok(Json(preview))
}

/// `PUT /environment/model-access`: move the switch (ME1).
pub async fn put_access(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<ModelAccessUpdate>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let access = body.parse().map_err(ApiError::validation)?;
    let access = model_directory_service::set_model_access(&state.services, &auth.principal, access)
        .await?;
    Ok(Json(serde_json::json!({ "model_access": access.as_str() })))
}
