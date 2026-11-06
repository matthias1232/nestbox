//! Rows of `provider_models`: what a provider profile reported at its last
//! scan (ADR 0076).
//!
//! The scan is a *replace* per profile: an id that the latest answer no longer
//! names disappears, while the catalogue (`models`) is never touched. That is
//! the fact ADR 0019 protects — a model known to the catalogue is not removed
//! because one provider stopped answering.

use sqlx::Row;
use uuid::Uuid;

use super::super::TenantScope;
use crate::domain::provider_model::ProviderModel;
use crate::error::StoreError;

/// The columns of one scanned model, named so a schema change fails here.
const MODEL_COLUMNS: &str = "id, provider_profile_id, model_id, first_seen_at, last_seen_at";

fn row_to_model(row: &sqlx::postgres::PgRow) -> Result<ProviderModel, StoreError> {
    Ok(ProviderModel {
        id: row.try_get("id")?,
        provider_profile_id: row.try_get("provider_profile_id")?,
        model_id: row.try_get("model_id")?,
        first_seen_at: row.try_get("first_seen_at")?,
        last_seen_at: row.try_get("last_seen_at")?,
    })
}

/// Every scanned model of this environment, in id order.
pub async fn list(scope: &mut TenantScope<'_>) -> Result<Vec<ProviderModel>, StoreError> {
    let sql = format!(
        "SELECT {MODEL_COLUMNS} FROM provider_models
          WHERE environment_id = $1 ORDER BY model_id"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .fetch_all(scope.connection())
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(row_to_model(row)?);
    }
    Ok(out)
}

/// The scanned models of one profile.
pub async fn list_for_profile(
    scope: &mut TenantScope<'_>,
    provider_profile_id: Uuid,
) -> Result<Vec<ProviderModel>, StoreError> {
    let sql = format!(
        "SELECT {MODEL_COLUMNS} FROM provider_models
          WHERE environment_id = $1 AND provider_profile_id = $2
          ORDER BY model_id"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(provider_profile_id)
        .fetch_all(scope.connection())
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(row_to_model(row)?);
    }
    Ok(out)
}

/// Whether one profile still offers a model id.
pub async fn offers(
    scope: &mut TenantScope<'_>,
    provider_profile_id: Uuid,
    model_id: &str,
) -> Result<bool, StoreError> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM provider_models
          WHERE environment_id = $1 AND provider_profile_id = $2 AND model_id = $3",
    )
    .bind(scope.environment_id())
    .bind(provider_profile_id)
    .bind(model_id)
    .fetch_optional(scope.connection())
    .await?;
    Ok(found.is_some())
}

/// Replace one profile's scanned models with what the scan just returned.
///
/// New ids get a fresh `first_seen_at`; ids seen again only move
/// `last_seen_at`, so the directory can say how long an upstream has offered a
/// model. An empty answer removes every row of that profile — a provider that
/// says it has no models is a fact, not a reason to keep the old list.
pub async fn replace_for_profile(
    scope: &mut TenantScope<'_>,
    provider_profile_id: Uuid,
    model_ids: &[String],
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO provider_models
             (environment_id, provider_profile_id, model_id, last_seen_at)
         SELECT $1, $2, id, now() FROM unnest($3::text[]) AS id
         ON CONFLICT (provider_profile_id, model_id)
         DO UPDATE SET last_seen_at = now()",
    )
    .bind(scope.environment_id())
    .bind(provider_profile_id)
    .bind(model_ids)
    .execute(scope.connection())
    .await?;

    sqlx::query(
        "DELETE FROM provider_models
          WHERE environment_id = $1 AND provider_profile_id = $2
            AND NOT (model_id = ANY($3::text[]))",
    )
    .bind(scope.environment_id())
    .bind(provider_profile_id)
    .bind(model_ids)
    .execute(scope.connection())
    .await?;
    Ok(())
}

/// Stamp a successful scan on the profile; the error of an earlier failure goes.
pub async fn mark_scanned(
    scope: &mut TenantScope<'_>,
    provider_profile_id: Uuid,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE provider_profiles
            SET models_scanned_at = now(), models_scan_error = NULL
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(provider_profile_id)
    .execute(scope.connection())
    .await?;
    Ok(())
}

/// Record why a scan failed, keeping the last successful list visible.
pub async fn mark_scan_failed(
    scope: &mut TenantScope<'_>,
    provider_profile_id: Uuid,
    error: &str,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE provider_profiles SET models_scan_error = $3
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(provider_profile_id)
    .bind(error)
    .execute(scope.connection())
    .await?;
    Ok(())
}
