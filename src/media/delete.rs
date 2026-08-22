//! Cloud object deletion — the upload flow run in reverse. When a post or avatar that
//! owns an R2 object goes away, the backend deletes the backing object so we don't
//! accumulate (and keep paying for, and keep exposing) data we claim is gone.
//!
//! Deletion is **best-effort**: the database state has already been committed by the
//! time we get here, and the deferred reconciliation cleanup pass will sweep up
//! anything a transient failure leaves behind, so a failed object delete must never
//! fail the user's request.

use crate::state::AppState;

/// Best-effort delete of the R2 object behind a stored media key. No-op for `None` or
/// an empty key. Failures are logged and swallowed (see module docs).
pub async fn delete_media_by_key(state: &AppState, key: Option<&str>) {
    let Some(key) = key else { return };
    if key.is_empty() {
        return;
    }

    // `delete_object` is idempotent in S3/R2 — deleting a missing key still succeeds — so
    // this is safe to fire even if the object is already gone or a retry runs.
    if let Err(e) = state
        .s3
        .delete_object()
        .bucket(&state.config.r2_bucket)
        .key(key)
        .send()
        .await
    {
        tracing::warn!(key, error = %e, "failed to delete R2 object; leaving for cleanup pass");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, DbKind};
    use sqlx::postgres::PgPoolOptions;

    fn dummy_state() -> AppState {
        // `connect_lazy` never opens a connection, so this is safe to build with no
        // real database — the test below never touches the pool anyway.
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .expect("lazy pool construction never fails");
        let database_url = String::new();
        AppState::new(
            pool,
            Config {
                db_kind: DbKind::from_database_url(&database_url),
                database_url,
                jwt_secret: "test-secret".to_string(),
                port: 0,
                r2_account_endpoint: "https://test.r2.cloudflarestorage.com".to_string(),
                r2_bucket: "test-bucket".to_string(),
                r2_access_key_id: "test-key-id".to_string(),
                r2_secret_access_key: "test-secret-key".to_string(),
                media_signing_secret: "test-signing-secret".to_string(),
            },
        )
    }

    #[tokio::test]
    async fn none_key_is_a_no_op() {
        // No R2 call happens for `None` — this only exercises the early return.
        delete_media_by_key(&dummy_state(), None).await;
    }

    #[tokio::test]
    async fn empty_key_is_a_no_op() {
        delete_media_by_key(&dummy_state(), Some("")).await;
    }
}
