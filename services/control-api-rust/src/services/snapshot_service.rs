//! Snapshots on a timer, and clearing out old ones (ADR 0049).
//!
//! A sandbox that works on a joined node is snapshotted every few minutes, so losing the machine
//! loses minutes and not the work, and so the last move home has little left to send. Pruning runs
//! where the snapshot server's files are, because the server is append-only and no node may delete.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::move_service::{repository_access, repository_password, repository_url};
use super::persist_service::{self, NewRoot};
use super::{require, ServiceContext};
use crate::config::Config;
use crate::domain::auth::{Permission, Principal};
use crate::domain::persist::PersistentRoot;
use crate::error::{ApiError, ErrorCode};
use crate::store::TenantScope;
use crate::store::postgres::persistent_roots as roots_store;

fn db(error: sqlx::Error) -> ApiError {
    ApiError::from(crate::store::map_sqlx_error(error))
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SnapshotView {
    pub id: Uuid,
    pub root_id: Uuid,
    pub snapshot: String,
    pub kind: String,
    pub bytes_added: i64,
    pub taken_at: DateTime<Utc>,
}

/// Whether a folder is due: nothing yet, or the last snapshot is older than the interval.
pub fn due(last: Option<DateTime<Utc>>, now: DateTime<Utc>, interval_minutes: i64) -> bool {
    match last {
        None => true,
        Some(at) => (now - at).num_minutes() >= interval_minutes,
    }
}

/// Measure every root whose last `du` is old enough.
///
/// The number comes from the node that holds the folder (`du` through its runner), and is
/// written with the existing `set_usage`. A node that does not answer is skipped and tried
/// again next pass; a root that has never been measured is due at once. Returns how many
/// numbers were written (A14).
///
/// Row-level security hides every folder outside the scope a transaction carries, so the pass
/// walks the data centers and opens one scope per environment, the way `policies::due_rules`
/// does. Reading `persistent_roots` through the bare pool, as this did, saw no rows at all
/// under the application role.
pub async fn measure(ctx: &ServiceContext, interval_minutes: i64) -> Result<usize, ApiError> {
    let environments: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM environments ORDER BY created_at, id")
            .fetch_all(&ctx.pool)
            .await
            .map_err(db)?;
    let now = Utc::now();
    let mut measured = 0;
    for environment_id in environments {
        // Read the due list under the tenant scope, then close it: `du` runs on the node and
        // must not hold a database transaction open.
        let rows: Vec<(Uuid, Uuid, String, Option<DateTime<Utc>>)> = {
            let mut scope = TenantScope::begin(&ctx.pool, environment_id)
                .await
                .map_err(ApiError::from)?;
            let rows = sqlx::query_as(
                "SELECT id, node_id, host_path, measured_at
                   FROM persistent_roots
                  WHERE environment_id = $1 AND archived_at IS NULL",
            )
            .bind(scope.environment_id())
            .fetch_all(scope.connection())
            .await
            .map_err(db)?;
            scope.commit().await.map_err(ApiError::from)?;
            rows
        };
        for (id, node_id, path, last) in rows {
            if !due(last, now, interval_minutes) {
                continue;
            }
            let Ok(fact) = ctx.runtime_for(node_id).root_usage(&path).await else {
                continue;
            };
            let mut scope = TenantScope::begin(&ctx.pool, environment_id)
                .await
                .map_err(ApiError::from)?;
            if roots_store::set_usage(&mut scope, id, fact.bytes)
                .await
                .is_ok()
            {
                measured += 1;
            }
            scope.commit().await.map_err(ApiError::from)?;
        }
    }
    Ok(measured)
}

/// One hour: how often a skipped root may repeat its warning.
const SKIPPED_WARN_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// When each root last produced a "scheduled snapshot was skipped" warning.
static SKIPPED_WARNED: OnceLock<Mutex<HashMap<Uuid, Instant>>> = OnceLock::new();

/// Whether a root is due for its next skipped-snapshot warning.
fn warn_due(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= SKIPPED_WARN_INTERVAL,
    }
}

/// Say that a scheduled snapshot did not happen, at most once an hour per root.
///
/// A folder on a node that is off would otherwise write the same warning every fifteen minutes,
/// and a warning that repeats is one an operator stops reading. The key is the root, so one
/// silent folder does not hide another one's failure.
fn warn_skipped(root: Uuid, environment_id: Uuid, reason: &str) {
    let seen = SKIPPED_WARNED.get_or_init(|| Mutex::new(HashMap::new()));
    let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    if !warn_due(seen.get(&root).copied(), now) {
        return;
    }
    seen.insert(root, now);
    // Folders that were archived or deleted never warn again; drop their entries so the map
    // cannot grow with every root that once existed.
    if seen.len() > 1024 {
        seen.retain(|_, at| now.duration_since(*at) < SKIPPED_WARN_INTERVAL);
    }
    tracing::warn!(
        root = %root,
        environment = %environment_id,
        reason = %reason,
        "a scheduled snapshot was skipped"
    );
}

/// One row of `nb_snapshot_candidates()`: the folder, its tenant, its node, the path on that
/// node, and when it was last snapshotted.
type SnapshotCandidate = (Uuid, Uuid, Uuid, String, Option<DateTime<Utc>>);

/// One pass: snapshot every folder that is mounted in a running sandbox on a joined node and is
/// due. A failing node is skipped and tried again next pass.
pub async fn tick(
    ctx: &ServiceContext,
    config: &Config,
    interval_minutes: i64,
) -> Result<usize, ApiError> {
    // The same fifteen-minute cadence measures the folders: `du` runs on the node, never here.
    if let Err(error) = measure(ctx, interval_minutes).await {
        tracing::debug!(code = error.code.0, "a usage measurement pass was skipped");
    }
    let Some(router) = ctx.router.clone() else {
        return Ok(0);
    };
    let rows: Vec<SnapshotCandidate> =
        sqlx::query_as("SELECT root_id, environment_id, node_id, host_path, last_snapshot FROM nb_snapshot_candidates()")
            .fetch_all(&ctx.pool)
            .await
            .map_err(db)?;
    let now = Utc::now();
    let mut taken = 0;
    for (root, environment_id, node_id, path, last) in rows {
        if !due(last, now, interval_minutes) {
            continue;
        }
        let adapter = router.for_node(Some(node_id));
        let Ok(password) = system_password(ctx, environment_id).await else {
            warn_skipped(root, environment_id, "the repository password is not in the vault");
            continue;
        };
        // The server's own credential, from the vault, on every pass: a rotated value is
        // picked up by the next snapshot instead of waiting for a restart. A data center that
        // has none gets one here; no user asked for it, so `created_by` stays empty.
        let Ok(access) = repository_access(ctx, environment_id, None).await else {
            warn_skipped(root, environment_id, "the snapshot credential could not be made");
            continue;
        };
        let repo = repository_url(config, &access);
        match adapter
            .snapshot_backup(&repo, &password, &path, &["scheduled".to_string()])
            .await
        {
            Ok(fact) => {
                sqlx::query("INSERT INTO root_snapshots (environment_id, root_id, node_id, snapshot, kind, bytes_added) VALUES ($1, $2, $3, $4, 'scheduled', $5)")
                    .bind(environment_id)
                    .bind(root)
                    .bind(node_id)
                    .bind(&fact.snapshot)
                    .bind(fact.bytes_added)
                    .execute(&ctx.pool)
                    .await
                    .map_err(db)?;
                taken += 1;
            }
            Err(error) => {
                warn_skipped(
                    root,
                    environment_id,
                    &format!("the node could not snapshot it: {error}"),
                )
            }
        }
    }
    Ok(taken)
}

async fn system_password(ctx: &ServiceContext, environment_id: Uuid) -> Result<String, ApiError> {
    super::secret_service::reveal(ctx, environment_id, "restic-repository").await
}

/// The snapshots of one folder, newest first.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
    root_id: Uuid,
) -> Result<Vec<SnapshotView>, ApiError> {
    require(principal, Permission::SandboxRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    // Visible only if the folder is: the lookup runs under the caller's row-level security.
    let visible: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM persistent_roots WHERE id = $1)")
            .bind(root_id)
            .fetch_one(scope.connection())
            .await
            .map_err(db)?;
    if !visible {
        return Err(ApiError::not_found(ErrorCode::SANDBOX_NOT_FOUND, "folder"));
    }
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, i64, DateTime<Utc>)>(
        "SELECT id, root_id, snapshot, kind, bytes_added, taken_at FROM root_snapshots
          WHERE root_id = $1 AND environment_id = $2 ORDER BY taken_at DESC LIMIT 100",
    )
    .bind(root_id)
    .bind(scope.environment_id())
    .fetch_all(scope.connection())
    .await
    .map_err(db)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(rows
        .into_iter()
        .map(
            |(id, root_id, snapshot, kind, bytes_added, taken_at)| SnapshotView {
                id,
                root_id,
                snapshot,
                kind,
                bytes_added,
                taken_at,
            },
        )
        .collect())
}

/// Restore one snapshot of a root into a new folder.
///
/// The new folder is a new persistent root of the same kind and on the same node, with a
/// slug the caller chooses. Nothing is restored over the source: a snapshot is a copy, and
/// `replace` is the backup path's job, not this one. If the restore fails the new record is
/// removed again, so no empty root is left claiming a directory that has nothing in it.
pub async fn restore_into_new_root(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    root_id: Uuid,
    snapshot: &str,
    slug: &str,
) -> Result<PersistentRoot, ApiError> {
    require(principal, Permission::PersistWrite)?;
    let snapshot = snapshot.trim();
    if snapshot.is_empty() {
        return Err(ApiError::validation("Say which snapshot to restore."));
    }
    let (source, node_name) = {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal)
            .await
            .map_err(ApiError::from)?;
        let source = roots_store::get_root(&mut scope, root_id)
            .await
            .map_err(|error| match error {
                crate::error::StoreError::NotFound => ApiError::not_found(
                    ErrorCode::ROOT_NOT_FOUND,
                    "No persistent root with that id.",
                ),
                other => ApiError::from(other),
            })?;
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM root_snapshots
                             WHERE root_id = $1 AND environment_id = $2 AND snapshot = $3)",
        )
        .bind(root_id)
        .bind(scope.environment_id())
        .bind(snapshot)
        .fetch_one(scope.connection())
        .await
        .map_err(db)?;
        if !known {
            return Err(ApiError::not_found(
                ErrorCode::ROOT_NOT_FOUND,
                "No such snapshot of this root.",
            ));
        }
        let node_name: String = sqlx::query_scalar("SELECT name FROM nodes WHERE id = $1")
            .bind(source.node_id)
            .fetch_one(scope.connection())
            .await
            .map_err(db)?;
        scope.commit().await.map_err(ApiError::from)?;
        (source, node_name)
    };

    let created = persist_service::create(
        ctx,
        principal,
        NewRoot {
            kind: source.kind.as_str().to_string(),
            node: Some(node_name),
            slug: slug.trim().to_string(),
        },
    )
    .await?;

    let password = repository_password(ctx, principal).await?;
    let access = repository_access(ctx, principal.environment_id, Some(principal.user_id)).await?;
    let repo = repository_url(config, &access);
    match ctx
        .runtime_for(source.node_id)
        .snapshot_restore(&repo, &password, snapshot, &source.host_path, &created.host_path)
        .await
    {
        Ok(_) => {
            let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
            crate::store::postgres::audit::record(
                &mut scope,
                crate::store::postgres::audit::NewAuditEvent {
                    actor_id: Some(principal.user_id),
                    actor_label: &principal.display_name,
                    kind: "root.snapshot_restore",
                    subject_type: Some("persistent_root"),
                    subject_id: Some(created.id),
                    detail: &serde_json::json!({
                        "source_root": source.slug,
                        "snapshot": snapshot,
                        "into": created.slug,
                    }),
                    request_id: None,
                },
            )
            .await
            .map_err(ApiError::from)?;
            scope.commit().await.map_err(ApiError::from)?;
            Ok(created)
        }
        Err(error) => {
            // The record goes before the error: a folder row without the restored data would
            // look like an empty root that someone has to clean up by hand.
            if let Ok(mut scope) = TenantScope::begin_for(&ctx.pool, principal).await {
                let _ = roots_store::remove_root(&mut scope, created.id, false).await;
                let _ = scope.commit().await;
            }
            Err(ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, error.to_string()))
        }
    }
}

/// Forget old snapshots of this data center's repository and reclaim the space. Administrators only.
pub async fn prune(
    ctx: &ServiceContext,
    principal: &Principal,
    keep_last: i32,
    keep_daily: i32,
) -> Result<serde_json::Value, ApiError> {
    require(principal, Permission::EnvironmentManage)?;
    let password = repository_password(ctx, principal).await?;
    // The local runner is the one that sees the snapshot server's files. A joined node reaches
    // the same rest-server over the overlay, but prune is repository-wide and belongs where the
    // data lives, so it stays here (A14 report: why this one does not follow `root.node_id`).
    let local = ctx.runtime_for(Uuid::nil());
    local
        .prune_snapshots(
            &principal.environment_id.to_string(),
            &password,
            keep_last.clamp(1, 1000),
            keep_daily.clamp(0, 366),
        )
        .await
        .map_err(|e| ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_due_when_never_snapshotted_or_the_interval_has_passed() {
        let now = Utc::now();
        assert!(due(None, now, 15));
        assert!(!due(Some(now - chrono::Duration::minutes(5)), now, 15));
        assert!(due(Some(now - chrono::Duration::minutes(15)), now, 15));
    }

    #[test]
    fn a_skipped_root_warns_at_most_once_an_hour() {
        let now = Instant::now();
        assert!(warn_due(None, now));
        assert!(!warn_due(Some(now), now));
        assert!(!warn_due(Some(now - Duration::from_secs(3599)), now));
        assert!(warn_due(Some(now - Duration::from_secs(3600)), now));
    }
}
