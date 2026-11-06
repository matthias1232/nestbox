//! Data stores: list and detail answer; every write names its pending package (ADR 0073).
//!
//! A store is a host path on one node. Nothing here creates a container or a bind mount:
//! the runner does filesystem work in a helper container (D01).

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::data_store::{DataStore, NewDataStore};
use crate::error::ApiError;
use crate::services::data_store_service;
use crate::state::AppState;

/// Narrow the list to one node. Without it, every store of the data center is listed.
#[derive(Debug, Deserialize)]
pub struct StoreQuery {
    pub node_id: Option<Uuid>,
}

/// Every store, default first.
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<StoreQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let stores = data_store_service::list(&state.services, &auth.principal, query.node_id).await?;
    Ok(Json(serde_json::json!({ "items": stores })))
}

/// One store.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<DataStore>, ApiError> {
    let store = data_store_service::get(&state.services, &auth.principal, id).await?;
    Ok(Json(store))
}

/// What a caller sends to create a store on a node.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateDataStoreRequest {
    pub node_id: Uuid,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub capacity_bytes: Option<i64>,
}

/// Create a store; D01 checks the path exists on the host through the runner.
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<CreateDataStoreRequest>,
) -> Result<Json<DataStore>, ApiError> {
    let request = NewDataStore {
        name: body.name,
        path: body.path,
        capacity_bytes: body.capacity_bytes,
    };
    let store =
        data_store_service::create(&state.services, &auth.principal, body.node_id, request)
            .await?;
    Ok(Json(store))
}

/// The fields an operator may change on a store.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateDataStoreRequest {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub capacity_bytes: Option<i64>,
}

/// Rename, re-path or re-size a store.
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateDataStoreRequest>,
) -> Result<Json<DataStore>, ApiError> {
    let store = data_store_service::update(
        &state.services,
        &auth.principal,
        id,
        body.name,
        body.path,
        body.capacity_bytes,
    )
    .await?;
    Ok(Json(store))
}

/// Make a store the node's default.
pub async fn set_default(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<DataStore>, ApiError> {
    let store = data_store_service::set_default(&state.services, &auth.principal, id).await?;
    Ok(Json(store))
}

/// Delete a store. Refused while a persistent root still lives in it.
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    data_store_service::delete(&state.services, &auth.principal, id).await?;
    Ok(Json(serde_json::json!({ "deleted": id })))
}
