use super::models::{MeProfile, UpdateMeRequest, UserCard, UserProfile};
use crate::{
    auth::middleware::Caller,
    error::AppError,
    social::{db::relationship_between, models::Relationship},
};
use sqlx::PgPool;
use uuid::Uuid;

pub async fn get_me(pool: &PgPool, user_id: Uuid) -> Result<MeProfile, AppError> {
    sqlx::query_as::<_, MeProfile>(
        "SELECT u.id, u.username, u.email, u.display_name, u.bio, u.avatar_key, u.created_at,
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

pub async fn update_me(
    pool: &PgPool,
    user_id: Uuid,
    req: &UpdateMeRequest,
) -> Result<MeProfile, AppError> {
    // CASE WHEN: if the field was sent (non-NULL bind), apply NULLIF(TRIM(...), '') so
    // an empty string clears the column. If the field was absent (NULL bind), leave it unchanged.
    sqlx::query(
        "UPDATE users SET
             display_name = CASE WHEN $2::text IS NOT NULL THEN NULLIF(TRIM($2::text), '') ELSE display_name END,
             bio          = CASE WHEN $3::text IS NOT NULL THEN NULLIF(TRIM($3::text), '') ELSE bio END,
             avatar_key   = CASE WHEN $4::text IS NOT NULL THEN NULLIF(TRIM($4::text), '') ELSE avatar_key END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(req.display_name.as_deref())
    .bind(req.bio.as_deref())
    .bind(req.avatar_key.as_deref())
    .execute(pool)
    .await?;

    get_me(pool, user_id).await
}

pub async fn search_users(
    pool: &PgPool,
    caller: Caller,
    q: &str,
    limit: i64,
) -> Result<Vec<UserCard>, AppError> {
    let q = q.trim();
    if q.is_empty() {
        return Err(AppError::BadRequest("search query cannot be empty".into()));
    }
    // Escape LIKE metacharacters (\ % _) so they match literally rather than as wildcards —
    // e.g. a username containing '_' (common, Instagram-style) is matched as typed. Backslash is
    // escaped first so the escapes added for % and _ aren't themselves re-escaped. Kept on ILIKE
    // (not position()) so it stays upgradeable to a pg_trgm index — see MVP2_PLAN §4.5.
    let pattern = format!(
        "%{}%",
        q.replace('\\', r"\\")
            .replace('%', r"\%")
            .replace('_', r"\_"),
    );
    // A guest has no self to exclude, so `$2` is NULL and the exclusion is a no-op.
    sqlx::query_as::<_, UserCard>(
        "SELECT id, username, display_name, avatar_key
         FROM users
         WHERE (username ILIKE $1 OR display_name ILIKE $1)
           AND ($2::uuid IS NULL OR id <> $2)
         ORDER BY username
         LIMIT $3",
    )
    .bind(pattern)
    .bind(caller.user_id())
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

// Private intermediate row — the relationship field is computed separately.
#[derive(sqlx::FromRow)]
struct UserProfileRow {
    id: Uuid,
    username: String,
    display_name: Option<String>,
    bio: Option<String>,
    avatar_key: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
    post_count: i64,
    friend_count: i64,
}

pub async fn get_user_profile(
    pool: &PgPool,
    caller: Caller,
    target_id: Uuid,
) -> Result<UserProfile, AppError> {
    let row = sqlx::query_as::<_, UserProfileRow>(
        "SELECT u.id, u.username, u.display_name, u.bio, u.avatar_key, u.created_at,
                (SELECT count(*) FROM posts
                 WHERE user_id = $1 AND deleted_at IS NULL AND published_at IS NOT NULL) AS post_count,
                (SELECT count(*) FROM friendships WHERE user_id = $1) AS friend_count
         FROM users u
         WHERE u.id = $1",
    )
    .bind(target_id)
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::NotFound)?;

    // A guest has no relationship to anyone; only an authenticated caller has one to compute.
    let relationship = match caller {
        Caller::User(id) => relationship_between(pool, id, target_id).await?,
        Caller::Guest => Relationship::None,
    };

    Ok(UserProfile {
        id: row.id,
        username: row.username,
        display_name: row.display_name,
        bio: row.bio,
        avatar_key: row.avatar_key,
        avatar: None,
        created_at: row.created_at,
        post_count: row.post_count,
        friend_count: row.friend_count,
        relationship,
    })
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
        let profile = update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: Some("Alice".into()),
                bio: Some("Hello world".into()),
                avatar_key: Some("avatars/11111111-1111-1111-1111-111111111111.jpg".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(profile.bio.as_deref(), Some("Hello world"));
        assert_eq!(
            profile.avatar_key.as_deref(),
            Some("avatars/11111111-1111-1111-1111-111111111111.jpg")
        );
    }

    #[sqlx::test]
    async fn update_me_none_preserves_existing(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: Some("Alice".into()),
                bio: Some("Hello".into()),
                avatar_key: None,
            },
        )
        .await
        .unwrap();
        // Partial update: only bio changes; display_name must stay
        let profile = update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: None,
                bio: Some("Updated".into()),
                avatar_key: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(profile.bio.as_deref(), Some("Updated"));
    }

    #[sqlx::test]
    async fn update_me_empty_string_clears_field(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: Some("Alice".into()),
                bio: None,
                avatar_key: None,
            },
        )
        .await
        .unwrap();
        let profile = update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: Some("".into()),
                bio: None,
                avatar_key: None,
            },
        )
        .await
        .unwrap();
        assert!(profile.display_name.is_none());
    }

    #[sqlx::test]
    async fn update_me_trims_whitespace(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let profile = update_me(
            &pool,
            user_id,
            &UpdateMeRequest {
                display_name: Some("  Bob  ".into()),
                bio: None,
                avatar_key: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(profile.display_name.as_deref(), Some("Bob"));
    }

    // ── search_users ──────────────────────────────────────────────────────────

    async fn seed_named(pool: &PgPool, username: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO users (username, email, password_hash)
             VALUES ($1, $2, 'hash') RETURNING id",
        )
        .bind(username)
        .bind(format!("{username}@example.com"))
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test]
    async fn search_finds_by_username(pool: PgPool) {
        let caller = seed_user(&pool).await;
        seed_named(&pool, "alice").await;
        seed_named(&pool, "bob").await;
        let results = search_users(&pool, Caller::User(caller), "ali", 20)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].username, "alice");
    }

    #[sqlx::test]
    async fn search_finds_by_display_name(pool: PgPool) {
        let caller = seed_user(&pool).await;
        let id = seed_named(&pool, "xuser").await;
        sqlx::query("UPDATE users SET display_name = 'Alice Wonder' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let results = search_users(&pool, Caller::User(caller), "Wonder", 20)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].username, "xuser");
    }

    #[sqlx::test]
    async fn search_treats_underscore_literally(pool: PgPool) {
        let caller = seed_user(&pool).await;
        seed_named(&pool, "a_b").await;
        seed_named(&pool, "axb").await;
        // Unescaped, '_' would match any char and return both; escaped, only the literal match.
        let results = search_users(&pool, Caller::User(caller), "a_b", 20)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].username, "a_b");
    }

    #[sqlx::test]
    async fn search_excludes_self(pool: PgPool) {
        let caller = seed_user(&pool).await;
        // caller's username is "testuser" — a search for "test" should not include self
        let results = search_users(&pool, Caller::User(caller), "test", 20)
            .await
            .unwrap();
        assert_eq!(results.len(), 0);
    }

    #[sqlx::test]
    async fn search_rejects_empty_query(pool: PgPool) {
        let caller = seed_user(&pool).await;
        let err = search_users(&pool, Caller::User(caller), "  ", 20)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    // ── get_user_profile ──────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_user_profile_returns_profile(pool: PgPool) {
        let caller = seed_user(&pool).await;
        let target = seed_named(&pool, "alice").await;
        let profile = get_user_profile(&pool, Caller::User(caller), target)
            .await
            .unwrap();
        assert_eq!(profile.username, "alice");
        assert_eq!(profile.post_count, 0);
        assert_eq!(profile.friend_count, 0);
    }

    #[sqlx::test]
    async fn get_user_profile_not_found(pool: PgPool) {
        let caller = seed_user(&pool).await;
        let err = get_user_profile(&pool, Caller::User(caller), Uuid::new_v4())
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn get_user_profile_shows_relationship(pool: PgPool) {
        use crate::social::models::Relationship;
        let caller = seed_user(&pool).await;
        let target = seed_named(&pool, "alice").await;

        let none = get_user_profile(&pool, Caller::User(caller), target)
            .await
            .unwrap();
        assert_eq!(none.relationship, Relationship::None);

        sqlx::query("INSERT INTO friend_requests (requester_id, addressee_id) VALUES ($1, $2)")
            .bind(caller)
            .bind(target)
            .execute(&pool)
            .await
            .unwrap();
        let sent = get_user_profile(&pool, Caller::User(caller), target)
            .await
            .unwrap();
        assert_eq!(sent.relationship, Relationship::RequestSent);
    }

    #[sqlx::test]
    async fn get_user_profile_guest_sees_no_relationship(pool: PgPool) {
        let target = seed_named(&pool, "alice").await;
        let profile = get_user_profile(&pool, Caller::Guest, target)
            .await
            .unwrap();
        assert_eq!(profile.relationship, Relationship::None);
    }

    #[sqlx::test]
    async fn search_users_guest_excludes_nobody(pool: PgPool) {
        // A guest has no self to exclude, so every match is returned.
        seed_named(&pool, "alice").await;
        let results = search_users(&pool, Caller::Guest, "ali", 20).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].username, "alice");
    }
}
