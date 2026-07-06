//! Session store: create, rotate, and revoke refresh-token sessions.

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::AppError;

// TBD — pending real-world research on idle-timeout / cap expectations.
const PERSISTENT_IDLE_DAYS: i64 = 30;
const SHARED_DEVICE_IDLE_HOURS: i64 = 1;
const SHARED_DEVICE_CAP_HOURS: i64 = 8;

/// How long after a token is rotated away a replay still counts as a benign
/// lost-response retry rather than theft. Must stay **above** the frontend's
/// refresh-request timeout + retry delay, so a legitimate slow retry lands inside
/// it; kept small to shrink the window in which a stolen token reads as a retry.
const REFRESH_GRACE_SECS: i64 = 10;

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
        "SELECT id, session_id, user_id, spent_at, revoked_at, expires_at, absolute_expiry_at, replaced_by
         FROM sessions WHERE token_hash = $1
         FOR UPDATE",
    )
    .bind(old_hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?
    .ok_or(AppError::Unauthorized)?;

    let id: Uuid = row.get("id");
    let session_id: Uuid = row.get("session_id");
    let user_id: Uuid = row.get("user_id");
    let spent_at: Option<DateTime<Utc>> = row.get("spent_at");
    let revoked_at: Option<DateTime<Utc>> = row.get("revoked_at");
    let expires_at: DateTime<Utc> = row.get("expires_at");
    let absolute_expiry_at: Option<DateTime<Utc>> = row.get("absolute_expiry_at");
    let replaced_by: Option<Uuid> = row.get("replaced_by");
    let now = Utc::now();

    // A revoked, expired, or capped token can never refresh — spent or not.
    if revoked_at.is_some() || expires_at <= now {
        return Err(AppError::Unauthorized);
    }
    if absolute_expiry_at.is_some_and(|cap| cap <= now) {
        return Err(AppError::Unauthorized);
    }

    if let Some(spent) = spent_at {
        // Already rotated away: either a benign lost-response retry (the client
        // never received the child, so it replays the parent) or theft. We tell
        // them apart by how far the chain has moved — a still-live child within a
        // short grace window is a retry; a spent child or an elapsed grace means
        // the chain advanced without this caller, i.e. someone replayed a token
        // they shouldn't hold.
        let benign = now - spent <= Duration::seconds(REFRESH_GRACE_SECS)
            && child_is_live(&mut tx, replaced_by, now).await?;
        if !benign {
            revoke_family(&mut tx, session_id).await?;
            tx.commit()
                .await
                .map_err(|e| AppError::Internal(e.into()))?;
            return Err(AppError::Unauthorized);
        }
        // Advance from the orphaned child (nobody holds it), keeping exactly one
        // live token in the family.
        let child_id = replaced_by.expect("a spent token always has a child");
        let grandchild = insert_token(
            &mut tx,
            session_id,
            user_id,
            new_hash,
            now + idle_for(absolute_expiry_at),
            absolute_expiry_at,
        )
        .await?;
        spend(&mut tx, child_id, grandchild).await?;
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        return Ok(user_id);
    }

    // Normal rotation: spend the presented token and issue its replacement.
    let child = insert_token(
        &mut tx,
        session_id,
        user_id,
        new_hash,
        now + idle_for(absolute_expiry_at),
        absolute_expiry_at,
    )
    .await?;
    spend(&mut tx, id, child).await?;

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(user_id)
}

/// True if the row that replaced a spent token is still live (unspent, unrevoked,
/// unexpired, cap not passed). A live child means the chain has not advanced past
/// it, so replaying its parent is a retry rather than theft.
async fn child_is_live(
    tx: &mut Transaction<'_, Postgres>,
    replaced_by: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<bool, AppError> {
    let Some(child_id) = replaced_by else {
        return Ok(false);
    };
    let child = sqlx::query(
        "SELECT spent_at, revoked_at, expires_at, absolute_expiry_at
         FROM sessions WHERE id = $1 FOR UPDATE",
    )
    .bind(child_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let Some(child) = child else {
        return Ok(false);
    };
    let spent_at: Option<DateTime<Utc>> = child.get("spent_at");
    let revoked_at: Option<DateTime<Utc>> = child.get("revoked_at");
    let expires_at: DateTime<Utc> = child.get("expires_at");
    let cap: Option<DateTime<Utc>> = child.get("absolute_expiry_at");
    Ok(spent_at.is_none()
        && revoked_at.is_none()
        && expires_at > now
        && cap.is_none_or(|c| c > now))
}

/// Idle window for a rotated token, inferred from cap presence: persistent
/// sessions carry no absolute cap, shared-device ones always do. This relies on
/// the invariant that the two presets are distinguished *only* by
/// `absolute_expiry_at`; if a future preset breaks that (e.g. a capped persistent
/// session), store the kind on the row instead of inferring it here.
fn idle_for(absolute_expiry_at: Option<DateTime<Utc>>) -> Duration {
    if absolute_expiry_at.is_none() {
        Duration::days(PERSISTENT_IDLE_DAYS)
    } else {
        Duration::hours(SHARED_DEVICE_IDLE_HOURS)
    }
}

/// Inserts a new live token into an existing family, returning its row id.
async fn insert_token(
    tx: &mut Transaction<'_, Postgres>,
    session_id: Uuid,
    user_id: Uuid,
    token_hash: &[u8],
    expires_at: DateTime<Utc>,
    absolute_expiry_at: Option<DateTime<Utc>>, // carried forward; only expires_at slides
) -> Result<Uuid, AppError> {
    let id: Uuid = sqlx::query(
        "INSERT INTO sessions (session_id, user_id, token_hash, expires_at, absolute_expiry_at)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(token_hash)
    .bind(expires_at)
    .bind(absolute_expiry_at)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| AppError::Internal(e.into()))?
    .get("id");
    Ok(id)
}

/// Marks a token spent and links it to the token that replaced it.
async fn spend(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    replaced_by: Uuid,
) -> Result<(), AppError> {
    sqlx::query("UPDATE sessions SET spent_at = now(), replaced_by = $2 WHERE id = $1")
        .bind(id)
        .bind(replaced_by)
        .execute(&mut **tx)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok(())
}

/// Revokes all tokens in the session family containing the given token hash.
///
/// Used by `POST /auth/logout`. After revocation the family cannot refresh;
/// the user must log in again. Idempotent: an unknown token revokes nothing and
/// still succeeds — logout must not leak whether a token exists, and a repeated
/// logout must not fail.
pub async fn revoke_session(pool: &PgPool, token_hash: &[u8]) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE sessions SET revoked_at = now()
         WHERE session_id = (SELECT session_id FROM sessions WHERE token_hash = $1)
           AND revoked_at IS NULL",
    )
    .bind(token_hash)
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
        assert!(
            row.get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
                .is_none()
        );
        assert!(
            row.get::<Option<chrono::DateTime<Utc>>, _>("revoked_at")
                .is_none()
        );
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
        assert!(
            old.get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
                .is_some()
        );

        let new = sqlx::query("SELECT spent_at, revoked_at FROM sessions WHERE token_hash = $1")
            .bind(&hash_b)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(
            new.get::<Option<chrono::DateTime<Utc>>, _>("spent_at")
                .is_none()
        );
        assert!(
            new.get::<Option<chrono::DateTime<Utc>>, _>("revoked_at")
                .is_none()
        );
    }

    #[sqlx::test]
    async fn rotate_reuse_after_chain_advances_revokes_family(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();
        let hash_c = fresh_hash();
        let hash_d = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();
        rotate_session(&pool, &hash_a, &hash_b).await.unwrap(); // A → B
        rotate_session(&pool, &hash_b, &hash_c).await.unwrap(); // B → C; A's child B now spent

        // Replay A: its child B is already spent, so the chain advanced without
        // this caller — genuine reuse, revoke the family.
        let err = rotate_session(&pool, &hash_a, &hash_d).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));

        // The previously-live token C is now revoked too.
        let err = rotate_session(&pool, &hash_c, &hash_d).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[sqlx::test]
    async fn rotate_benign_retry_within_grace_succeeds(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();
        let hash_c = fresh_hash();
        let hash_d = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();
        rotate_session(&pool, &hash_a, &hash_b).await.unwrap(); // A → B, B live

        // Lost-response retry: the client never received B, so it replays A inside
        // the grace window. B is still live, so this is benign — issue C, no revoke.
        let returned = rotate_session(&pool, &hash_a, &hash_c).await.unwrap();
        assert_eq!(returned, user_id);

        let revoked: i64 = sqlx::query(
            "SELECT COUNT(*) FROM sessions WHERE user_id = $1 AND revoked_at IS NOT NULL",
        )
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .unwrap()
        .get(0);
        assert_eq!(revoked, 0, "benign retry must not revoke anything");

        // The new token C is live and can rotate.
        rotate_session(&pool, &hash_c, &hash_d).await.unwrap();
    }

    #[sqlx::test]
    async fn rotate_replay_after_grace_revokes_family(pool: PgPool) {
        let user_id = make_user(&pool).await;
        let hash_a = fresh_hash();
        let hash_b = fresh_hash();
        let hash_c = fresh_hash();

        create_session(&pool, user_id, &hash_a, SessionKind::Persistent)
            .await
            .unwrap();
        rotate_session(&pool, &hash_a, &hash_b).await.unwrap(); // A → B, B live

        // Push A's spend time outside the grace window.
        sqlx::query(
            "UPDATE sessions SET spent_at = now() - interval '1 hour' WHERE token_hash = $1",
        )
        .bind(&hash_a)
        .execute(&pool)
        .await
        .unwrap();

        // B is still live, but the grace window has elapsed — treat as theft.
        let err = rotate_session(&pool, &hash_a, &hash_c).await.unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));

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

        let err = rotate_session(&pool, &hash, &fresh_hash())
            .await
            .unwrap_err();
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

        let err = rotate_session(&pool, &hash, &fresh_hash())
            .await
            .unwrap_err();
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

        let err = rotate_session(&pool, &hash, &fresh_hash())
            .await
            .unwrap_err();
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
