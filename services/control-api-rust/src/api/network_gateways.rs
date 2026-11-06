//! Network gateways: list and detail answer; every write names its pending package (ADR 0072).
//!
//! The old OpenShell gateway is `api/cluster.rs`; this module never touches it.

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::network_gateway::{ClientPeer, NetworkGateway, NewNetworkGateway};
use crate::error::ApiError;
use crate::services::network_gateway_service;
use crate::state::AppState;

/// Every network gateway of this data center, hub first.
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gateways = network_gateway_service::list(&state.services, &auth.principal).await?;
    Ok(Json(serde_json::json!({ "items": gateways })))
}

/// One network gateway.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NetworkGateway>, ApiError> {
    let gateway = network_gateway_service::get(&state.services, &auth.principal, id).await?;
    Ok(Json(gateway))
}

/// Create a gateway; G02 adds the `/24` allocation and the join token.
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<NewNetworkGateway>,
) -> Result<Json<NetworkGateway>, ApiError> {
    let gateway = network_gateway_service::create(&state.services, &auth.principal, body).await?;
    Ok(Json(gateway))
}

/// The fields an operator may edit on a gateway.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateNetworkGatewayRequest {
    #[serde(default)]
    pub public_endpoint: Option<String>,
    pub wg_listen_port: i32,
    #[serde(default)]
    pub lan_cidrs: Vec<String>,
}

/// Edit a gateway's endpoint, UDP port and LAN list.
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateNetworkGatewayRequest>,
) -> Result<Json<NetworkGateway>, ApiError> {
    let gateway = network_gateway_service::update(
        &state.services,
        &auth.principal,
        id,
        body.public_endpoint,
        body.wg_listen_port,
        body.lan_cidrs,
    )
    .await?;
    Ok(Json(gateway))
}

/// Delete a gateway. Refused while nodes still belong to it.
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    network_gateway_service::delete(&state.services, &auth.principal, id).await?;
    Ok(Json(serde_json::json!({ "deleted": id })))
}

/// The client WireGuard profiles of a gateway.
pub async fn peers(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let peers: Vec<ClientPeer> =
        network_gateway_service::client_peers(&state.services, &auth.principal, id).await?;
    Ok(Json(serde_json::json!({ "items": peers })))
}

/// What a caller names when asking for a client profile.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreatePeerRequest {
    pub name: String,
}

/// Issue a one-time client profile download; G08 holds the private key in the answer only.
pub async fn create_peer(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<CreatePeerRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let answer = network_gateway_service::create_client_peer(
        &state.services,
        &auth.principal,
        id,
        body.name,
    )
    .await?;
    Ok(Json(answer))
}

/// Revoke one client profile.
pub async fn revoke_peer(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, peer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    network_gateway_service::revoke_client_peer(
        &state.services,
        &auth.principal,
        id,
        peer_id,
    )
    .await?;
    Ok(Json(serde_json::json!({ "revoked": peer_id })))
}
