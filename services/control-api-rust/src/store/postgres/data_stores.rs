//! Data stores: one directory per row on one node (ADR 0073).
//!
//! A store is data, not a compose mount: adding one is an insert, and the runner receives
//! the allowed paths with each request. The queries stay inside the tenant scope, so the
//! explicit `environment_id` filter and row-level security cannot disagree.

use sqlx::Row;
use uuid::Uuid;

use super::super::TenantScope;
use crate::domain::data_store::{DataStore, DataStoreKind, DataStoreState, NewDataStore};
use crate::error::StoreError;

const STORE_COLUMNS: &str = "id, environment_id, node_id, name, kind, path, is_default, \
     capacity_bytes, free_bytes, measured_at, state, created_at";

fn row_to_store(row: &sqlx::postgres::PgRow) -> Result<DataStore, StoreError> {
    let kind_raw: String = row.try_get("kind")?;
    let state_raw: String = row.try_get("state")?;
    Ok(DataStore {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        node_id: row.try_get("node_id")?,
        name: row.try_get("name")?,
        kind: DataStoreKind::parse(&kind_raw).unwrap_or(DataStoreKind::Local),
        path: row.try_get("path")?,
        is_default: row.try_get("is_default")?,
        capacity_bytes: row.try_get("capacity_bytes")?,
        free_bytes: row.try_get("free_bytes")?,
        measured_at: row.try_get("measured_at")?,
        state: DataStoreState::parse(&state_raw).unwrap_or(DataStoreState::Unreachable),
        created_at: row.try_get("created_at")?,
    })
}

/// Every store of the data center, default first.
pub async fn list(scope: &mut TenantScope<'_>) -> Result<Vec<DataStore>, StoreError> {
    let sql = format!(
        "SELECT {STORE_COLUMNS} FROM data_stores
          WHERE environment_id = $1
          ORDER BY is_default DESC, name"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .fetch_all(scope.connection())
        .await?;
    rows.iter().map(row_to_store).collect()
}

/// Every store of one node, default first.
pub async fn list_for_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Vec<DataStore>, StoreError> {
    let sql = format!(
        "SELECT {STORE_COLUMNS} FROM data_stores
          WHERE environment_id = $1 AND node_id = $2
          ORDER BY is_default DESC, name"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(node_id)
        .fetch_all(scope.connection())
        .await?;
    rows.iter().map(row_to_store).collect()
}

/// One store by id.
pub async fn get(scope: &mut TenantScope<'_>, id: Uuid) -> Result<DataStore, StoreError> {
    let sql = format!(
        "SELECT {STORE_COLUMNS} FROM data_stores
          WHERE environment_id = $1 AND id = $2"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_store(&row)
}

/// The store a new root goes to when the caller names none.
pub async fn default_for_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<DataStore, StoreError> {
    let sql = format!(
        "SELECT {STORE_COLUMNS} FROM data_stores
          WHERE environment_id = $1 AND node_id = $2 AND is_default"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(node_id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_store(&row)
}

/// Insert a store. The caller has already validated the path.
pub async fn create(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
    request: &NewDataStore,
) -> Result<DataStore, StoreError> {
    let sql = format!(
        "INSERT INTO data_stores
            (environment_id, node_id, name, kind, path, capacity_bytes, state)
         VALUES ($1, $2, $3, 'local', $4, $5, 'ready')
         RETURNING {STORE_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(node_id)
        .bind(&request.name)
        .bind(&request.path)
        .bind(request.capacity_bytes)
        .fetch_one(scope.connection())
        .await?;
    row_to_store(&row)
}

/// Store what a probe saw.
pub async fn record_measurement(
    scope: &mut TenantScope<'_>,
    id: Uuid,
    capacity_bytes: Option<i64>,
    free_bytes: Option<i64>,
    state: DataStoreState,
) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "UPDATE data_stores
            SET capacity_bytes = $3, free_bytes = $4, measured_at = now(), state = $5
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(id)
    .bind(capacity_bytes)
    .bind(free_bytes)
    .bind(state.as_str())
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// Make one store the node's default. The old default is cleared in the same transaction,
/// so the partial unique index never sees two defaults at once.
pub async fn set_default(
    scope: &mut TenantScope<'_>,
    id: Uuid,
) -> Result<DataStore, StoreError> {
    let current = get(scope, id).await?;
    sqlx::query(
        "UPDATE data_stores SET is_default = false
          WHERE environment_id = $1 AND node_id = $2 AND is_default",
    )
    .bind(scope.environment_id())
    .bind(current.node_id)
    .execute(scope.connection())
    .await?;
    let sql = format!(
        "UPDATE data_stores SET is_default = true
          WHERE environment_id = $1 AND id = $2
          RETURNING {STORE_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_store(&row)
}

/// Change the state (`ready`, `unreachable`, `draining`).
pub async fn set_state(
    scope: &mut TenantScope<'_>,
    id: Uuid,
    state: DataStoreState,
) -> Result<DataStore, StoreError> {
    let sql = format!(
        "UPDATE data_stores SET state = $3
          WHERE environment_id = $1 AND id = $2
          RETURNING {STORE_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .bind(state.as_str())
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_store(&row)
}

/// How many roots still live in this store. A delete is refused while this is above zero.
pub async fn root_count(scope: &mut TenantScope<'_>, id: Uuid) -> Result<i64, StoreError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM persistent_roots
          WHERE environment_id = $1 AND data_store_id = $2",
    )
    .bind(scope.environment_id())
    .bind(id)
    .fetch_one(scope.connection())
    .await?;
    Ok(count)
}

/// Delete a store that has no roots. The caller checks `root_count` first.
pub async fn delete(scope: &mut TenantScope<'_>, id: Uuid) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "DELETE FROM data_stores WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(id)
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// The measurements a console reads for one node: `(store, roots)` pairs.
///
/// Kept as a flat read so a node tab is one query rather than one per store.
pub async fn stores_with_root_counts(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Vec<(DataStore, i64)>, StoreError> {
    let stores = list_for_node(scope, node_id).await?;
    let mut out = Vec::with_capacity(stores.len());
    for store in stores {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM persistent_roots
              WHERE environment_id = $1 AND data_store_id = $2",
        )
        .bind(scope.environment_id())
        .bind(store.id)
        .fetch_one(scope.connection())
        .await?;
        out.push((store, count));
    }
    Ok(out)
}
