//! The ways an operator can reach one node (ADR 0072, section 3).
//!
//! `GET /nodes/{id}/access` answers up to three literal commands (`via_gateway`, `overlay`,
//! `lan`). The node's admin key is the credential those commands use, so it has one state read,
//! one admin-only download that happens exactly once per key, and a rotation that installs the
//! new public half on the node before the vault changes.
//!
//! Nothing here holds a rule or a query: the service decides what the ways are and where the key
//! is.

use axum::Json;
use axum::extract::{Path, State};
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::node_tunnel::NodeAccess;
use crate::error::ApiError;
use crate::services::node_join_service::{self, NodeSshKey, NodeSshKeyDownload};
use crate::state::AppState;

/// How to reach a node: up to three ways, each with literal commands.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeAccess>, ApiError> {
    let access =
        node_join_service::access(&state.services, &state.config, &auth.principal, id).await?;
    Ok(Json(access))
}

/// The node's admin key as the Access tab shows it: public half, fingerprint, downloadable.
pub async fn ssh_key(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeSshKey>, ApiError> {
    let key = node_join_service::ssh_key(&state.services, &auth.principal, id).await?;
    Ok(Json(key))
}

/// The one-time private half. Answers 410 afterwards until the key is rotated.
pub async fn download_ssh_key(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeSshKeyDownload>, ApiError> {
    let download =
        node_join_service::download_ssh_key(&state.services, &state.config, &auth.principal, id)
            .await?;
    Ok(Json(download))
}

/// Replace the node's admin key and reinstall its public half on the machine.
pub async fn rotate_ssh_key(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeSshKey>, ApiError> {
    let key = node_join_service::rotate_ssh_key(&state.services, &state.config, &auth.principal, id)
        .await?;
    Ok(Json(key))
}
