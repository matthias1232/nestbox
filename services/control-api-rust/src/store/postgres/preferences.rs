//! The row of `user_preferences`: what one person chose to see.
//!
//! The table is per person, not per data center, so the statements take the
//! pool and the user id instead of a [`crate::store::TenantScope`]. It holds UI
//! choices the server has to know about while it builds a notification (the
//! alert pop-up switch); nothing here is a secret and nothing here is tenant
//! data.

use uuid::Uuid;

use crate::error::StoreError;

/// The stored preferences of one person, or `None` when there is no row yet.
///
/// A signed-in person who has never changed a preference has no row; the caller
/// answers its defaults instead of writing one on every sign-in.
pub async fn read(
    pool: &sqlx::PgPool,
    user_id: Uuid,
) -> Result<Option<serde_json::Value>, StoreError> {
    sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT preferences FROM user_preferences WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(StoreError::Database)
}

/// Replace the stored preferences of one person, creating the row if needed.
///
/// One upsert rather than a read and a write: two devices changing a
/// preference at the same moment must not fail with a unique violation, and the
/// last write wins, which is what a switch means.
pub async fn write(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    preferences: &serde_json::Value,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO user_preferences (user_id, preferences) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE
            SET preferences = EXCLUDED.preferences, updated_at = now()",
    )
    .bind(user_id)
    .bind(preferences)
    .execute(pool)
    .await
    .map_err(StoreError::Database)?;
    Ok(())
}
