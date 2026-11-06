//! Moving a persistent root between data stores (ADR 0073).
//!
//! A move is one job of kind `root_move` whose id is the `root_moves` row's id. D03 lands
//! the same-node copy; D04 reuses `move_service`'s restic steps for the cross-node case.
//! F0 registers the contract and leaves every body a named `not_implemented`.

use uuid::Uuid;

use super::{require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::data_store::{NewRootMove, RootMove};
use crate::error::ApiError;

/// Every root move of the data center, newest first.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
) -> Result<Vec<RootMove>, ApiError> {
    require(principal, Permission::DataStoreRead)?;
    let _ = ctx;
    Err(ApiError::not_implemented("Root moves"))
}

/// One root move, or a 404.
pub async fn get(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
) -> Result<RootMove, ApiError> {
    require(principal, Permission::DataStoreRead)?;
    let _ = (ctx, id);
    Err(ApiError::not_implemented("Root moves"))
}

/// Start a move. The answer is the created row, whose id is the job id.
pub async fn start(
    ctx: &ServiceContext,
    principal: &Principal,
    root_id: Uuid,
    request: NewRootMove,
) -> Result<RootMove, ApiError> {
    require(principal, Permission::DataStoreWrite)?;
    let _ = (ctx, root_id, request);
    Err(ApiError::not_implemented("Moving a persistent root"))
}
