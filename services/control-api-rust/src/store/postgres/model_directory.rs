//! Reads that compose the model directory (ADR 0076).
//!
//! The directory is not one table: a row is a catalogue entry, an install on a
//! node, a scanned provider model or a cluster. These queries return the facts
//! each of those contributes, so the service can merge them once and every
//! consumer (console, accounting, tests) sees the same list.
//!
//! `environments.model_access` lives here as well: it is a property of the data
//! center that the directory and the access preview both read.

use sqlx::Row;
use uuid::Uuid;

use super::super::TenantScope;
use crate::domain::model_directory::{GrantUsage, ModelAccess};
use crate::error::StoreError;

/// One install of a catalogue model on a node.
#[derive(Debug, Clone)]
pub struct InstalledModel {
    /// The catalogue key.
    pub model_key: String,
    /// The node that holds it.
    pub node: String,
    /// `installing`, `installed`, `failed`, …
    pub state: String,
    /// Whether the install may serve.
    pub enabled: bool,
    /// The profile the install serves through.
    pub provider_profile_id: Option<Uuid>,
}

/// One sandbox the access preview looks at.
#[derive(Debug, Clone)]
pub struct SandboxForAccess {
    /// The sandbox.
    pub id: Uuid,
    /// Its name in the console.
    pub name: String,
    /// The owner whose user grants apply.
    pub owner_user_id: Option<Uuid>,
    /// The owner's display name.
    pub owner: Option<String>,
}

/// The access switch in force for this data center.
pub async fn model_access(scope: &mut TenantScope<'_>) -> Result<ModelAccess, StoreError> {
    let raw: String = sqlx::query_scalar("SELECT model_access FROM environments WHERE id = $1")
        .bind(scope.environment_id())
        .fetch_one(scope.connection())
        .await?;
    ModelAccess::parse(&raw).ok_or_else(|| StoreError::UnexpectedData(format!("model_access {raw}")))
}

/// Move the access switch. The service previews the cost before calling this.
pub async fn set_model_access(
    scope: &mut TenantScope<'_>,
    access: ModelAccess,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE environments SET model_access = $2 WHERE id = $1")
        .bind(scope.environment_id())
        .bind(access.as_str())
        .execute(scope.connection())
        .await?;
    Ok(())
}

/// Every install of this data center with its node name, in key then node order.
pub async fn installed(scope: &mut TenantScope<'_>) -> Result<Vec<InstalledModel>, StoreError> {
    let rows = sqlx::query(
        "SELECT i.model_key, n.name AS node, i.state, i.enabled, i.provider_profile_id
           FROM model_installs i
           JOIN nodes n ON n.id = i.node_id
          WHERE i.environment_id = $1
          ORDER BY i.model_key, n.name",
    )
    .bind(scope.environment_id())
    .fetch_all(scope.connection())
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(InstalledModel {
            model_key: row.try_get("model_key")?,
            node: row.try_get("node")?,
            state: row.try_get("state")?,
            enabled: row.try_get("enabled")?,
            provider_profile_id: row.try_get("provider_profile_id")?,
        });
    }
    Ok(out)
}

/// Every sandbox that still exists, with its owner.
pub async fn sandboxes(scope: &mut TenantScope<'_>) -> Result<Vec<SandboxForAccess>, StoreError> {
    let rows = sqlx::query(
        "SELECT s.id, s.name, s.owner_user_id, u.display_name AS owner
           FROM sandboxes s
           LEFT JOIN users u ON u.id = s.owner_user_id
          WHERE s.environment_id = $1 AND s.status <> 'deleted'
          ORDER BY s.name",
    )
    .bind(scope.environment_id())
    .fetch_all(scope.connection())
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(SandboxForAccess {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            owner_user_id: row.try_get("owner_user_id")?,
            owner: row.try_get("owner")?,
        });
    }
    Ok(out)
}

/// How many grants each model name has, by scope.
pub async fn grant_usage(
    scope: &mut TenantScope<'_>,
) -> Result<Vec<(String, GrantUsage)>, StoreError> {
    let rows = sqlx::query(
        "SELECT model_name,
                bool_or(scope = 'environment') AS on_environment,
                count(*) FILTER (WHERE scope = 'user') AS users,
                count(*) FILTER (WHERE scope = 'sandbox') AS sandboxes
           FROM model_grants
          WHERE environment_id = $1
          GROUP BY model_name
          ORDER BY model_name",
    )
    .bind(scope.environment_id())
    .fetch_all(scope.connection())
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push((
            row.try_get("model_name")?,
            GrantUsage {
                environment: row.try_get("on_environment")?,
                users: row.try_get("users")?,
                sandboxes: row.try_get("sandboxes")?,
            },
        ));
    }
    Ok(out)
}
