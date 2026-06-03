use sqlx::PgPool;
use uuid::Uuid;
use crate::error::AppError;
use super::models::{MeProfile, UpdateMeRequest};

pub async fn get_me(pool: &PgPool, user_id: Uuid) -> Result<MeProfile, AppError> {
    sqlx::query_as::<_, MeProfile>(
        "SELECT u.id, u.username, u.email, u.display_name, u.bio, u.avatar_url, u.created_at,
                (SELECT count(*) FROM posts
                 WHERE user_id = $1 AND deleted_at IS NULL AND published_at IS NOT NULL) AS post_count,
                (SELECT count(*) FROM friendships WHERE user_id = $1) AS friend_count
         FROM users u
         WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        e => AppError::Internal(e.into()),
    })
}

pub async fn update_me(pool: &PgPool, user_id: Uuid, req: &UpdateMeRequest) -> Result<MeProfile, AppError> {
    // CASE WHEN: if the field was sent (non-NULL bind), apply NULLIF(TRIM(...), '') so
    // an empty string clears the column. If the field was absent (NULL bind), leave it unchanged.
    sqlx::query(
        "UPDATE users SET
             display_name = CASE WHEN $2::text IS NOT NULL THEN NULLIF(TRIM($2::text), '') ELSE display_name END,
             bio          = CASE WHEN $3::text IS NOT NULL THEN NULLIF(TRIM($3::text), '') ELSE bio END,
             avatar_url   = CASE WHEN $4::text IS NOT NULL THEN NULLIF(TRIM($4::text), '') ELSE avatar_url END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(req.display_name.as_deref())
    .bind(req.bio.as_deref())
    .bind(req.avatar_url.as_deref())
    .execute(pool)
    .await?;

    get_me(pool, user_id).await
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO users (username, email, password_hash)
             VALUES ('testuser', 'test@example.com', 'hash')
             RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test]
    async fn get_me_returns_profile(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let profile = get_me(&pool, user_id).await.unwrap();
        assert_eq!(profile.username, "testuser");
        assert_eq!(profile.email, "test@example.com");
        assert_eq!(profile.post_count, 0);
        assert_eq!(profile.friend_count, 0);
        assert!(profile.display_name.is_none());
        assert!(profile.bio.is_none());
    }

    #[sqlx::test]
    async fn get_me_not_found(pool: PgPool) {
        let err = get_me(&pool, Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn update_me_sets_fields(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let profile = update_me(&pool, user_id, &UpdateMeRequest {
            display_name: Some("Alice".into()),
            bio: Some("Hello world".into()),
            avatar_url: Some("https://example.com/a.jpg".into()),
        }).await.unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(profile.bio.as_deref(), Some("Hello world"));
        assert_eq!(profile.avatar_url.as_deref(), Some("https://example.com/a.jpg"));
    }

    #[sqlx::test]
    async fn update_me_none_preserves_existing(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        update_me(&pool, user_id, &UpdateMeRequest {
            display_name: Some("Alice".into()),
            bio: Some("Hello".into()),
            avatar_url: None,
        }).await.unwrap();
        // Partial update: only bio changes; display_name must stay
        let profile = update_me(&pool, user_id, &UpdateMeRequest {
            display_name: None,
            bio: Some("Updated".into()),
            avatar_url: None,
        }).await.unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(profile.bio.as_deref(), Some("Updated"));
    }

    #[sqlx::test]
    async fn update_me_empty_string_clears_field(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        update_me(&pool, user_id, &UpdateMeRequest {
            display_name: Some("Alice".into()),
            bio: None,
            avatar_url: None,
        }).await.unwrap();
        let profile = update_me(&pool, user_id, &UpdateMeRequest {
            display_name: Some("".into()),
            bio: None,
            avatar_url: None,
        }).await.unwrap();
        assert!(profile.display_name.is_none());
    }

    #[sqlx::test]
    async fn update_me_trims_whitespace(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let profile = update_me(&pool, user_id, &UpdateMeRequest {
            display_name: Some("  Bob  ".into()),
            bio: None,
            avatar_url: None,
        }).await.unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Bob"));
    }
}
