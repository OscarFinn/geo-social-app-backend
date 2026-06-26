//! Session store: create, rotate, and revoke refresh-token sessions.

use chrono::{Duration, Utc};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::AppError;

// TBD — pending real-world research on idle-timeout / cap expectations.
const PERSISTENT_IDLE_DAYS: i64 = 30;
const SHARED_DEVICE_IDLE_HOURS: i64 = 1;
const SHARED_DEVICE_CAP_HOURS: i64 = 8;

/// Session type chosen at login.
pub enum SessionKind {
    /// Default: 30-day sliding idle window, no absolute cap.
    Persistent,
    /// Short sliding idle window and a hard absolute cap from login time.
    SharedDevice,
}

/// Creates a new session and rotation family.
///
/// `token_hash` must be the SHA-256 of the raw refresh token; the raw value
/// is never stored. Returns the new `session_id`.
pub async fn create_session(
    pool: &PgPool,
    user_id: Uuid,
    token_hash: &[u8],
    kind: SessionKind,
) -> Result<Uuid, AppError> {
    let session_id = Uuid::new_v4();
    let (idle, cap) = session_windows(&kind);
    let expires_at = Utc::now() + idle;
    let absolute_expiry_at = cap.map(|d| Utc::now() + d);

    sqlx::query(
        "INSERT INTO sessions (session_id, user_id, token_hash, expires_at, absolute_expiry_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(token_hash)
    .bind(expires_at)
    .bind(absolute_expiry_at)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    Ok(session_id)
}

/// Rotates a session: marks the old token spent and issues a new one.
///
/// - Unknown, expired, or revoked token → [`AppError::Unauthorized`].
/// - Already-spent token → reuse detected; the entire rotation family is
///   revoked and [`AppError::Unauthorized`] is returned. One forced re-login
///   is better than leaving a stolen session live.
///
/// On success, returns the `user_id` so the caller can issue a fresh access token.
pub async fn rotate_session(
    pool: &PgPool,
    old_hash: &[u8],
    new_hash: &[u8],
) -> Result<Uuid, AppError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let row = sqlx::query(
        "SELECT session_id, user_id, spent_at, revoked_at, expires_at, absolute_expiry_at
         FROM sessions WHERE token_hash = $1
         FOR UPDATE",
    )
    .bind(old_hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?
    .ok_or(AppError::Unauthorized)?;

    let session_id: Uuid = row.get("session_id");
    let user_id: Uuid = row.get("user_id");
    let spent_at: Option<chrono::DateTime<Utc>> = row.get("spent_at");
    let revoked_at: Option<chrono::DateTime<Utc>> = row.get("revoked_at");
    let expires_at: chrono::DateTime<Utc> = row.get("expires_at");
    let absolute_expiry_at: Option<chrono::DateTime<Utc>> = row.get("absolute_expiry_at");
    let now = Utc::now();

    if revoked_at.is_some() || expires_at <= now {
        return Err(AppError::Unauthorized);
    }
    if absolute_expiry_at.map_or(false, |cap| cap <= now) {
        return Err(AppError::Unauthorized);
    }

    if spent_at.is_some() {
        // Token exists but is already spent — reuse means theft; kill the family.
        revoke_family(&mut tx, session_id).await?;
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        return Err(AppError::Unauthorized);
    }

    sqlx::query("UPDATE sessions SET spent_at = now() WHERE token_hash = $1")
        .bind(old_hash)
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    // Derive the idle window from session kind: persistent if no absolute cap.
    let new_idle = if absolute_expiry_at.is_none() {
        Duration::days(PERSISTENT_IDLE_DAYS)
    } else {
        Duration::hours(SHARED_DEVICE_IDLE_HOURS)
    };

    sqlx::query(
        "INSERT INTO sessions (session_id, user_id, token_hash, expires_at, absolute_expiry_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(new_hash)
    .bind(now + new_idle)
    .bind(absolute_expiry_at) // carried forward; only expires_at slides
    .execute(&mut *tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(user_id)
}

/// Revokes all tokens in the session family containing the given token hash.
///
/// Used by `POST /auth/logout`. After revocation the family cannot refresh;
/// the user must log in again.
pub async fn revoke_session(pool: &PgPool, token_hash: &[u8]) -> Result<(), AppError> {
    let session_id: Uuid = sqlx::query(
        "SELECT session_id FROM sessions WHERE token_hash = $1",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?
    .ok_or(AppError::Unauthorized)?
    .get("session_id");

    sqlx::query(
        "UPDATE sessions SET revoked_at = now() WHERE session_id = $1 AND revoked_at IS NULL",
    )
    .bind(session_id)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    Ok(())
}

async fn revoke_family(
    tx: &mut Transaction<'_, Postgres>,
    session_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE sessions SET revoked_at = now() WHERE session_id = $1 AND revoked_at IS NULL",
    )
    .bind(session_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    Ok(())
}

fn session_windows(kind: &SessionKind) -> (Duration, Option<Duration>) {
    match kind {
        SessionKind::Persistent => (Duration::days(PERSISTENT_IDLE_DAYS), None),
        SessionKind::SharedDevice => (
            Duration::hours(SHARED_DEVICE_IDLE_HOURS),
            Some(Duration::hours(SHARED_DEVICE_CAP_HOURS)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token::{generate_refresh_token, hash_refresh_token};
    use sqlx::PgPool;

    async fn make_user(pool: &PgPool) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind("testuser")
        .bind("test@example.com")
        .bind("hash")
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    fn fresh_hash() -> Vec<u8> {
        hash_refresh_token(&generate_refresh_token())
    }

    #[sqlx::test]
    async fn create_session_persists_row(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash = fresh_hash();

        let session_id = create_session(&pool, user_id, &hash, SessionKind::Persistent)
            .await
            .unwrap();

        let row = sqlx::query(
            "SELECT session_id, user_id, spent_at, revoked_at
             FROM sessions WHERE token_hash = $1",
        )
        .bind(&hash)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(row.get::<Uuid, _>("session_id"), session_id);
        assert_eq!(row.get::<Uuid, _>("user_id"), user_id);
        assert!(row
            .get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
            .is_none());
        assert!(row
            .get::<Option<chrono::DateTime<Utc>>, _>("revoked_at")
            .is_none());
    }

    #[sqlx::test]
    async fn rotate_session_ok(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();

        let returned = rotate_session(&pool, &hash_a, &hash_b).await.unwrap();
        assert_eq!(returned, user_id);

        let old = sqlx::query("SELECT spent_at FROM sessions WHERE token_hash = $1")
            .bind(&hash_a)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(old
            .get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
            .is_some());

        let new = sqlx::query(
            "SELECT spent_at, revoked_at FROM sessions WHERE token_hash = $1",
        )
        .bind(&hash_b)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(new
            .get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
            .is_none());
        assert!(new
            .get::<Option<chrono::DateTime<Utc>>, _>("revoked_at")
            .is_none());
    }

    #[sqlx::test]
    async fn rotate_reuse_revokes_family(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();
        let hash_c = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();
        rotate_session(&pool, &hash_a, &hash_b).await.unwrap(); // A → B

        // Replay spent token A — reuse detected
        let err = rotate_session(&pool, &hash_a, &hash_c).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));

        // The live token B must also be revoked now
        let err = rotate_session(&pool, &hash_b, &hash_c).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[sqlx::test]
    async fn rotate_expired_token_rejected(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash = fresh_hash();

        create_session(&pool, user_id, &hash, SessionKind::Persistent)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE sessions SET expires_at = now() - interval '1 second'
             WHERE token_hash = $1",
        )
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();

        let err = rotate_session(&pool, &hash, &fresh_hash()).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[sqlx::test]
    async fn rotate_revoked_token_rejected(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash = fresh_hash();

        create_session(&pool, user_id, &hash, SessionKind::Persistent)
            .await
            .unwrap();
        revoke_session(&pool, &hash).await.unwrap();

        let err = rotate_session(&pool, &hash, &fresh_hash()).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[sqlx::test]
    async fn rotate_absolute_cap_expired_rejected(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash = fresh_hash();

        create_session(&pool, user_id, &hash, SessionKind::SharedDevice)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE sessions SET absolute_expiry_at = now() - interval '1 second'
             WHERE token_hash = $1",
        )
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();

        let err = rotate_session(&pool, &hash, &fresh_hash()).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[sqlx::test]
    async fn revoke_session_marks_whole_family(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();
        let hash_c = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();
        rotate_session(&pool, &hash_a, &hash_b).await.unwrap();
        rotate_session(&pool, &hash_b, &hash_c).await.unwrap();

        revoke_session(&pool, &hash_c).await.unwrap();

        let count: i64 = sqlx::query(
            "SELECT COUNT(*) FROM sessions
             WHERE revoked_at IS NOT NULL
               AND session_id = (SELECT session_id FROM sessions WHERE token_hash = $1)",
        )
        .bind(&hash_c)
        .fetch_one(&pool)
        .await
        .unwrap()
        .get(0);

        assert_eq!(count, 3);
    }
}
