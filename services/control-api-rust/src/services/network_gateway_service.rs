//! Network gateways: the row and its lifecycle (ADR 0072).
//!
//! F0 lands the read path and the contract: list and get answer, every write names its
//! pending package instead of pretending to have run. The rule work (allocating a `/24`,
//! issuing a join token, peer push, move) belongs to G02, G05 and G11, which replace the
//! `not_implemented` bodies in place.

use uuid::Uuid;

use super::{require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::network_gateway::{ClientPeer, NetworkGateway};
use crate::error::{ApiError, ErrorCode};
use crate::store::TenantScope;
use crate::store::postgres::network_gateways as store;

/// Every network gateway of the caller's data center, hub first.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
) -> Result<Vec<NetworkGateway>, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateways = store::list(&mut scope).await.map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(gateways)
}

/// One network gateway, or a 404 naming the id.
pub async fn get(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
) -> Result<NetworkGateway, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, id)
        .await
        .map_err(|error| not_found(error, id))?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(gateway)
}

/// Create a gateway. G02 allocates the `/24` and issues the gateway join token.
pub async fn create(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _request: crate::domain::network_gateway::NewNetworkGateway,
) -> Result<NetworkGateway, ApiError> {
    Err(ApiError::not_implemented("Creating a network gateway"))
}

/// Edit the operator fields of a gateway.
pub async fn update(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
    _public_endpoint: Option<String>,
    _wg_listen_port: i32,
    _lan_cidrs: Vec<String>,
) -> Result<NetworkGateway, ApiError> {
    Err(ApiError::not_implemented("Editing a network gateway"))
}

/// Delete a gateway. G02 refuses while nodes still belong to it.
pub async fn delete(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _id: Uuid,
) -> Result<(), ApiError> {
    Err(ApiError::not_implemented("Deleting a network gateway"))
}

/// The personal WireGuard profiles of one gateway.
pub async fn client_peers(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
) -> Result<Vec<ClientPeer>, ApiError> {
    Err(ApiError::not_implemented("Client WireGuard profiles"))
}

/// Issue a one-time profile download. G08 owns the key material and the FORWARD rule.
pub async fn create_client_peer(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
    _name: String,
) -> Result<serde_json::Value, ApiError> {
    Err(ApiError::not_implemented("Creating a client WireGuard profile"))
}

/// Revoke a profile; the gateway removes the peer on its next sync.
pub async fn revoke_client_peer(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
    _peer_id: Uuid,
) -> Result<(), ApiError> {
    Err(ApiError::not_implemented("Revoking a client WireGuard profile"))
}

/// Map a store miss to a 404 without inventing a code the client cannot branch on yet.
fn not_found(error: crate::error::StoreError, id: Uuid) -> ApiError {
    match error {
        crate::error::StoreError::NotFound => ApiError::not_found(
            ErrorCode::NOT_FOUND,
            format!("No network gateway {id} in this data center."),
        ),
        other => ApiError::from(other),
    }
}
