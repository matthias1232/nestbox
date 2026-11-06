//! Network gateways: the row, its write path and the two node-token routes (ADR 0072).
//!
//! The old OpenShell gateway is `api/cluster.rs`; this module never touches it.
//!
//! `GET /gateway/peers` and `POST /gateway/status` are the gateway machine's own routes. They
//! do not take an `Auth` extractor: the caller is a node, which has no session, and it proves
//! itself with its node token instead. The service checks the token and scopes the answer to
//! the gateway that token runs.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::network_gateway::ClientPeer;
use crate::error::ApiError;
use crate::services::network_gateway_service::{self, NewGateway};
use crate::state::AppState;

/// Every network gateway of this data center, hub first, with its nodes and peers.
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
) -> Result<Json<serde_json::Value>, ApiError> {
    let gateway = network_gateway_service::get(&state.services, &auth.principal, id).await?;
    Ok(Json(gateway))
}

/// What a caller asks for when creating a gateway.
///
/// Deliberately no `overlay_cidr` and no `overlay_ip`: the service allocates one `/24` per
/// gateway and makes the gateway `.1` in it, so a client cannot pick a network that is taken.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateNetworkGatewayRequest {
    /// Lowercase letters, digits and hyphens.
    pub name: String,
    /// Where the gateway stands. Required: a gateway is a machine at a site.
    #[serde(default)]
    pub site_id: Option<Uuid>,
    /// The UDP port its nodes dial, 51821 by default.
    #[serde(default)]
    pub wg_listen_port: Option<i32>,
    /// The host its nodes dial; absent means the gateway is only reachable inward.
    #[serde(default)]
    pub public_endpoint: Option<String>,
    /// The LANs behind it, in CIDR notation.
    #[serde(default)]
    pub lan_cidrs: Vec<String>,
}

/// Create a gateway and issue the one-time join token for the machine that runs it.
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<CreateNetworkGatewayRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let request = NewGateway {
        name: body.name,
        site_id: body.site_id,
        wg_listen_port: body.wg_listen_port.unwrap_or(51821),
        public_endpoint: body.public_endpoint,
        lan_cidrs: body.lan_cidrs,
    };
    let gateway =
        network_gateway_service::create(&state.services, &state.config, &auth.principal, request)
            .await?;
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
) -> Result<Json<serde_json::Value>, ApiError> {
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
    let peers: Vec<ClientPeer> = network_gateway_service::client_peers(
        &state.services,
        &state.config,
        &auth.principal,
        id,
    )
    .await?;
    Ok(Json(serde_json::json!({ "items": peers })))
}

/// What a caller names when asking for a client profile.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreatePeerRequest {
    pub name: String,
    /// How many days the profile lasts; 30 when absent, at most 365.
    #[serde(default)]
    pub days: Option<i64>,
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
        &state.config,
        &auth.principal,
        id,
        body.name,
        body.days,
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
        &state.config,
        &auth.principal,
        id,
        peer_id,
    )
    .await?;
    Ok(Json(serde_json::json!({ "revoked": peer_id })))
}

/// The peer list of the gateway this node runs, in the hub's `peers.conf` format.
///
/// The sync timer on the gateway fetches this every 15 seconds; it writes the answer beside
/// the one it has and moves it into place, so a half download is never applied.
pub async fn gateway_peers(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let (node_id, token) = node_credentials(&headers)?;
    let text = network_gateway_service::peers_for_node(&state.services, node_id, &token).await?;
    let mut out = HeaderMap::new();
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((StatusCode::OK, out, text))
}

/// Take one `wg show <if> dump` from the gateway this node runs.
///
/// The body is the dump itself as `text/plain`; the public half of the gateway's own overlay
/// key travels in `x-nestbox-wg-public-key`, which is how the control plane learns the key it
/// has to hand to the nodes that dial this gateway. The private half never leaves the machine.
pub async fn gateway_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Result<StatusCode, ApiError> {
    let (node_id, token) = node_credentials(&headers)?;
    let public_key = header_value(&headers, "x-nestbox-wg-public-key");
    // The address this gateway stands on in the LAN it fronts; a LAN node routes the hub through
    // it. Optional, because a gateway with no LAN has none (G04).
    let lan_address = header_value(&headers, "x-nestbox-lan-address");
    network_gateway_service::record_status(
        &state.services,
        &state.config,
        node_id,
        &token,
        public_key.as_deref(),
        lan_address.as_deref(),
        &body,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A node's move to another gateway: `gateway_id` absent means back to the hub.
#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveNodeRequest {
    #[serde(default)]
    pub gateway_id: Option<Uuid>,
}

/// Move a joined node to another network gateway (ADR 0072, section 3).
///
/// Returns at once with the job id. The node's sync timer applies the new tunnel, and the job
/// commits only after the target gateway reports the handshake; a move that does not answer
/// within two minutes rolls back.
pub async fn move_node(
    State(state): State<AppState>,
    auth: Auth,
    Path(node_id): Path<Uuid>,
    Json(body): Json<MoveNodeRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let answer = network_gateway_service::start_move(
        &state.services,
        &state.config,
        &auth.principal,
        node_id,
        body.gateway_id,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(answer)))
}

/// The gateway facts a node's sync timer applies, plus a staged move when one exists.
pub async fn node_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (node_id, token) = node_credentials(&headers)?;
    Ok(Json(
        network_gateway_service::attachment_for_node(
            &state.services,
            &state.config,
            node_id,
            &token,
        )
        .await?,
    ))
}

/// What the node's sync timer made of a staged move: the new key, applied, or failed.
pub async fn report_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<network_gateway_service::AttachmentReport>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (node_id, token) = node_credentials(&headers)?;
    Ok(Json(
        network_gateway_service::report_attachment(
            &state.services,
            &state.config,
            node_id,
            &token,
            body,
        )
        .await?,
    ))
}

/// The node id and token a node presents. Missing either is one refusal, and it says nothing
/// about whether the node exists.
fn node_credentials(headers: &HeaderMap) -> Result<(Uuid, String), ApiError> {
    let node = header_value(headers, "x-nestbox-node")
        .and_then(|value| Uuid::parse_str(value.trim()).ok())
        .ok_or_else(|| ApiError::unauthenticated("The node token was refused."))?;
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .trim()
        .to_string();
    if token.is_empty() {
        return Err(ApiError::unauthenticated("The node token was refused."));
    }
    Ok((node, token))
}

/// A header as a trimmed string, when it is present and readable.
fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
}
