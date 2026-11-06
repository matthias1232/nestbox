//! Data stores: where persistent data lives on a node (ADR 0073).
//!
//! F0 lands the read path and the contract. The runner probe, the helper container and the
//! move job belong to D01 and D03/D04, which replace the `not_implemented` bodies in place.

use uuid::Uuid;

use super::{require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::data_store::{DataStore, DataStoreState, NewDataStore};
use crate::error::{ApiError, ErrorCode};
use crate::store::TenantScope;
use crate::store::postgres::data_stores as store;

/// Every store of the data center, default first; narrowed to one node when `node_id` is set.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
    node_id: Option<Uuid>,
) -> Result<Vec<DataStore>, ApiError> {
    require(principal, Permission::DataStoreRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let stores = match node_id {
        Some(node_id) => store::list_for_node(&mut scope, node_id).await,
        None => store::list(&mut scope).await,
    }
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(stores)
}

/// One store, or a 404 naming the id.
pub async fn get(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
) -> Result<DataStore, ApiError> {
    require(principal, Permission::DataStoreRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let found = store::get(&mut scope, id)
        .await
        .map_err(|error| not_found(error, id))?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(found)
}

/// Create a store on a node. D01 validates the path on the host through the runner.
pub async fn create(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _node_id: Uuid,
    _request: NewDataStore,
) -> Result<DataStore, ApiError> {
    Err(ApiError::not_implemented("Creating a data store"))
}

/// Rename, re-path or re-size a store.
pub async fn update(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
    _name: String,
    _path: String,
    _capacity_bytes: Option<i64>,
) -> Result<DataStore, ApiError> {
    Err(ApiError::not_implemented("Editing a data store"))
}

/// Make a store the node's default. D01 checks that it is reachable first.
pub async fn set_default(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
) -> Result<DataStore, ApiError> {
    Err(ApiError::not_implemented("Setting the default data store"))
}

/// Change a store's state. Draining is how a store is emptied before deletion.
pub async fn set_state(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
    _state: DataStoreState,
) -> Result<DataStore, ApiError> {
    Err(ApiError::not_implemented("Changing the state of a data store"))
}

/// Delete a store. Refused while any persistent root still lives in it.
pub async fn delete(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
) -> Result<(), ApiError> {
    Err(ApiError::not_implemented("Deleting a data store"))
}

/// Map a store miss to a 404; any other failure keeps its own status.
fn not_found(error: crate::error::StoreError, id: Uuid) -> ApiError {
    match error {
        crate::error::StoreError::NotFound => ApiError::not_found(
            ErrorCode::NOT_FOUND,
            format!("No data store {id} in this data center."),
        ),
        other => ApiError::from(other),
    }
}
