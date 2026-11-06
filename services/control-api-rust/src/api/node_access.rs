//! The ways an operator can reach one node (ADR 0072, section 3).
//!
//! `GET /nodes/{id}/access` answers up to three literal commands (`via_gateway`, `overlay`,
//! `lan`) and names up to three ways. The node's admin key is the credential those commands use,
//! so it has one state read, one admin-only download that happens exactly once per key, and a
//! rotation that installs the new public half on the node before the vault changes.
//!
//! Provisioning what a way needs is a separate `POST` on the same path (ADR 0072, section 3):
//!
//! * `{"map": "ssh"}` asks the node's gateway for a public SSH port (a `gateway_port_maps` row).
//! * `{"map": "forward", "forward": "<id>"}` does the same for one published sandbox port.
//!
//! The side effect is a write, so it must carry the session's CSRF token like every other
//! write. It used to hang off the read as `?map=`, which made a GET able to open a public port.
//!
//! Nothing here holds a rule or a query: the service decides what the ways are and where the key
//! is.

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::node_tunnel::NodeAccess;
use crate::error::ApiError;
use crate::services::node_join_service::{self, NodeSshKey, NodeSshKeyDownload};
use crate::services::{access_service, network_gateway_service};
use crate::state::AppState;

/// What a caller asks the gateway to provision.
#[derive(Debug, Deserialize)]
pub struct ProvisionRequest {
    /// `ssh` or `forward`: which kind of gateway port to map.
    pub map: String,
    /// The published port to map when `map` is `forward`.
    #[serde(default)]
    pub forward: Option<Uuid>,
}

/// How to reach a node: up to three ways, each with literal commands. A pure read.
pub async fn get(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<NodeAccess>, ApiError> {
    let access =
        access_service::node_access(&state.services, &state.config, &auth.principal, id).await?;
    Ok(Json(access))
}

/// Provision the gateway port one way needs, then answer the ways again.
///
/// A `POST` because it writes: it is idempotent and admin-only, but it opens a public port, so
/// it goes through the same CSRF check as every other mutation.
pub async fn provision(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<ProvisionRequest>,
) -> Result<Json<NodeAccess>, ApiError> {
    let forward = requested_map(&body.map, body.forward)?;
    network_gateway_service::ensure_port_map(
        &state.services,
        &state.config,
        &auth.principal,
        id,
        forward,
    )
    .await?;
    let access =
        access_service::node_access(&state.services, &state.config, &auth.principal, id).await?;
    Ok(Json(access))
}

/// The published port a request names, or the one sentence that says why it names none.
///
/// `Ok(None)` is the SSH map; `Ok(Some(id))` is the forward map.
fn requested_map(map: &str, forward: Option<Uuid>) -> Result<Option<Uuid>, ApiError> {
    match map {
        "ssh" => Ok(None),
        "forward" => forward
            .map(Some)
            .ok_or_else(|| ApiError::validation("Name the published port to map with `forward`.")),
        other => Err(ApiError::validation(format!(
            "Unknown map kind '{other}'; use `ssh` or `forward`."
        ))),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_request_names_the_port_it_maps() {
        assert_eq!(requested_map("ssh", None).ok(), Some(None));
        let forward = Uuid::new_v4();
        assert_eq!(
            requested_map("forward", Some(forward)).ok(),
            Some(Some(forward))
        );
        // A forward without its port and an unknown kind are both refused.
        assert!(requested_map("forward", None).is_err());
        assert!(requested_map("read", None).is_err());
    }
}
