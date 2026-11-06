//! The ways an operator can reach one node (ADR 0072, section 3).
//!
//! `GET /nodes/{id}/access` answers up to three literal commands (`via_gateway`, `overlay`,
//! `lan`) and names up to three ways. The node's admin key is the credential those commands use,
//! so it has one state read, one admin-only download that happens exactly once per key, and a
//! rotation that installs the new public half on the node before the vault changes.
//!
//! Two query parameters provision what a way needs, idempotently and only for an admin:
//!
//! * `?map=ssh` asks the node's gateway for a public SSH port (a `gateway_port_maps` row).
//! * `?map=forward&forward=<id>` does the same for one published sandbox port.
//!
//! They are on the read route because adding a router entry would touch the foundation's
//! router file; the side effect is explicit in the request and never happens on a bare read.
//!
//! Nothing here holds a rule or a query: the service decides what the ways are and where the key
//! is.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::node_tunnel::NodeAccess;
use crate::error::ApiError;
use crate::services::node_join_service::{self, NodeSshKey, NodeSshKeyDownload};
use crate::services::{access_service, network_gateway_service};
use crate::state::AppState;

/// What a caller asks besides the plain answer.
#[derive(Debug, Default, Deserialize)]
pub struct AccessQuery {
    /// `ssh` or `forward`: which kind of gateway port to provision.
    #[serde(default)]
    pub map: Option<String>,
    /// The published port to map when `map=forward`.
    #[serde(default)]
    pub forward: Option<Uuid>,
}

/// How to reach a node: up to three ways, each with literal commands.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<AccessQuery>,
) -> Result<Json<NodeAccess>, ApiError> {
    let mut access = access_service::node_access(
        &state.services,
        &state.config,
        &auth.principal,
        id,
    )
    .await?;
    let forward = match query.map.as_deref() {
        Some("ssh") => Some(None),
        Some("forward") => Some(Some(query.forward.ok_or_else(|| {
            ApiError::validation("Name the published port to map with `forward`.")
        })?)),
        Some(other) => {
            return Err(ApiError::validation(format!(
                "Unknown map kind '{other}'; use `ssh` or `forward`."
            )));
        }
        None => None,
    };
    if let Some(forward) = forward {
        network_gateway_service::ensure_port_map(
            &state.services,
            &state.config,
            &auth.principal,
            id,
            forward,
        )
        .await?;
        access = access_service::node_access(
            &state.services,
            &state.config,
            &auth.principal,
            id,
        )
        .await?;
    }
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
