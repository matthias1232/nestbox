//! Joining nodes (ADR 0047): ask for a token, run the script, the machine appears.
//!
//! The two `join` routes are public on purpose: the machine has no account. What protects them
//! is the token, which is long, single-use, short-lived, and bound to one data center and site.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::error::ApiError;
use crate::services::node_join_service::{self, JoinAnswer, JoinToken};
use crate::state::AppState;

#[derive(Debug, Deserialize, ToSchema)]
pub struct JoinTokenRequest {
    /// Lowercase letters, digits and dashes.
    pub node_name: String,
    pub site_id: Uuid,
    /// The network gateway to attach to; absent means the hub (ADR 0072).
    #[serde(default)]
    pub gateway_id: Option<Uuid>,
    /// `wireguard` or `lan`.
    #[serde(default)]
    pub attach: Option<String>,
    /// `node_dials` or `gateway_dials`.
    #[serde(default)]
    pub dial_direction: Option<String>,
    /// `via_gateway` or `direct`.
    #[serde(default)]
    pub ssh_path: Option<String>,
    /// `sandbox`, `model`, `gateway` or `all`.
    #[serde(default)]
    pub role: Option<String>,
    /// The UDP port the node listens on when the gateway dials it.
    #[serde(default)]
    pub listen_port: Option<u16>,
    /// The node's LAN address, when it is known already.
    #[serde(default)]
    pub lan_address: Option<String>,
    /// Where the node's traffic leaves: `strict` or `exit_local` (N1). Absent keeps what a
    /// script join always did, a full tunnel.
    #[serde(default)]
    pub egress_lock: Option<String>,
}

/// Ask for a one-time link that joins one machine to a site of this data center.
pub async fn create_token(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<JoinTokenRequest>,
) -> Result<(StatusCode, Json<JoinToken>), ApiError> {
    let settings = crate::services::node_join_service::JoinSettings::from_fields(
        body.gateway_id,
        body.attach.as_deref(),
        body.dial_direction.as_deref(),
        body.ssh_path.as_deref(),
        body.role.as_deref(),
        body.listen_port,
        body.lan_address.as_deref(),
        body.egress_lock.as_deref(),
    )?;
    let made = node_join_service::create_token_with(
        &state.services,
        &state.config,
        &auth.principal,
        &body.node_name,
        body.site_id,
        &settings,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(made)))
}

/// The install script for a token. Public; the token is the credential.
pub async fn script(State(state): State<AppState>, Path(token): Path<String>) -> Result<impl IntoResponse, ApiError> {
    let text = node_join_service::script(&state.services, &state.config, &token).await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/x-shellscript; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((StatusCode::OK, headers, text))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct JoinRequest {
    /// The node's WireGuard public key. The private key never leaves the node.
    pub public_key: String,
    #[serde(default)]
    pub hostname: String,
    /// The machine's own address on the gateway LAN, which a LAN-attached node needs.
    #[serde(default)]
    pub lan_address: Option<String>,
}

/// Trade the token for an identity. Public; single use.
pub async fn join(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Json(body): Json<JoinRequest>,
) -> Result<impl IntoResponse, ApiError> {
    // The lock the token asked for. A token from before the field keeps what a script join always
    // did, a full tunnel; a gateway's token always reads `exit_local` (N1).
    let lock = node_join_service::settings_from_token(&token)
        .map(|settings| settings.lock())
        .unwrap_or("strict");
    let answer: JoinAnswer = node_join_service::join_with_details(
        &state.services,
        &state.config,
        &token,
        &body.public_key,
        &body.hostname,
        None,
        lock,
        body.lan_address.as_deref(),
    )
    .await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((StatusCode::OK, headers, Json(answer)))
}

/// Remove a joined node that has nothing running on it.
pub async fn remove(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    node_join_service::remove(&state.services, &state.config, &auth.principal, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The node package as it should be now. The node proves itself with its token.
pub async fn compose(State(state): State<AppState>, headers: HeaderMap) -> Result<impl IntoResponse, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .trim()
        .to_string();
    let node = headers
        .get("x-nestbox-node")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v.trim()).ok())
        .ok_or_else(|| ApiError::unauthenticated("The node token was refused."))?;
    let text = node_join_service::compose_for(&state.services, node, &token).await?;
    let mut out = HeaderMap::new();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/yaml; charset=utf-8"));
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((StatusCode::OK, out, text))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveRequest {
    /// The name of the node to move the sandbox to.
    pub node: String,
}

/// Move a sandbox and its persistent folders to another node. Returns at once.
pub async fn move_sandbox(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<MoveRequest>,
) -> Result<(StatusCode, Json<crate::services::move_service::MoveView>), ApiError> {
    let started = crate::services::move_service::start(&state.services, &state.config, &auth.principal, id, &body.node).await?;
    Ok((StatusCode::ACCEPTED, Json(started)))
}

/// The recent moves of this data center.
pub async fn moves(State(state): State<AppState>, auth: Auth) -> Result<Json<serde_json::Value>, ApiError> {
    let items = crate::services::move_service::list(&state.services, &auth.principal).await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

/// One move with its step log.
pub async fn get_move(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> Result<Json<crate::services::move_service::MoveView>, ApiError> {
    Ok(Json(crate::services::move_service::get(&state.services, &auth.principal, id).await?))
}

/// The snapshots of one persistent folder.
pub async fn root_snapshots(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> Result<Json<serde_json::Value>, ApiError> {
    let items = crate::services::snapshot_service::list(&state.services, &auth.principal, id).await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PruneRequest {
    #[serde(default = "keep_last")]
    pub keep_last: i32,
    #[serde(default = "keep_daily")]
    pub keep_daily: i32,
}
fn keep_last() -> i32 {
    20
}
fn keep_daily() -> i32 {
    14
}

/// Forget old snapshots of this data center and reclaim the space.
pub async fn prune_snapshots(State(state): State<AppState>, auth: Auth, Json(body): Json<PruneRequest>) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(crate::services::snapshot_service::prune(&state.services, &auth.principal, body.keep_last, body.keep_daily).await?))
}

/// Bring a sandbox back on another node after its node is gone, from the newest scheduled snapshots.
pub async fn recover_sandbox(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<MoveRequest>,
) -> Result<(StatusCode, Json<crate::services::move_service::MoveView>), ApiError> {
    let started = crate::services::move_service::recover(&state.services, &state.config, &auth.principal, id, &body.node).await?;
    Ok((StatusCode::ACCEPTED, Json(started)))
}
