use super::models::Comment;
use crate::{auth::middleware::Caller, common::forbidden_or_not_found, error::AppError};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub async fn insert_comment(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    body: &str,
) -> Result<Uuid, AppError> {
    let mut tx = pool.begin().await?;

    if !crate::posts::db::post_visible_to(&mut *tx, post_id, Caller::User(user_id)).await? {
        return Err(AppError::NotFound);
    }

    let comment_id: Uuid = sqlx::query_scalar(
        "INSERT INTO comments (post_id, user_id, body)
         VALUES ($1, $2, $3)
         RETURNING id",
    )
    .bind(post_id)
    .bind(user_id)
    .bind(body)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db_err)
            if db_err.constraint() == Some("comments_post_id_fkey") =>
        {
            AppError::NotFound
        }
        e => AppError::Internal(e.into()),
    })?;

    sqlx::query("UPDATE posts SET engagement_at = now() WHERE id = $1")
        .bind(post_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(comment_id)
}

pub async fn get_comments_for_post(
    pool: &PgPool,
    post_id: Uuid,
    caller: Caller,
) -> Result<Vec<Comment>, AppError> {
    if !crate::posts::db::post_visible_to(pool, post_id, caller).await? {
        return Err(AppError::NotFound);
    }
    sqlx::query_as!(
        Comment,
        "SELECT c.id, c.post_id, c.user_id, u.username, c.body, c.created_at
         FROM comments c
         JOIN users u ON u.id = c.user_id
         WHERE c.post_id = $1
         ORDER BY c.created_at ASC",
        post_id,
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

pub async fn delete_comment(
    pool: &PgPool,
    comment_id: Uuid,
    caller_id: Uuid,
) -> Result<(), AppError> {
    // Allow deletion if the caller authored the comment OR owns the post it belongs to.
    let mut tx = pool.begin().await?;

    let row = sqlx::query(
        "DELETE FROM comments
         WHERE id = $1
           AND (user_id = $2
                OR post_id IN (SELECT id FROM posts WHERE user_id = $2))
         RETURNING post_id",
    )
    .bind(comment_id)
    .bind(caller_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        drop(tx);
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM comments WHERE id = $1)")
                .bind(comment_id)
                .fetch_one(pool)
                .await?;
        return Err(forbidden_or_not_found(exists));
    };

    let post_id: Uuid = row.get("post_id");
    sqlx::query("UPDATE posts SET engagement_at = now() WHERE id = $1")
        .bind(post_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ('testuser', 'test@example.com', 'hash')
             RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ($1, $2, 'hash')
             RETURNING id",
        )
        .bind(name)
        .bind(format!("{name}@example.com"))
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    async fn seed_post_with_visibility(pool: &PgPool, user_id: Uuid, visibility: &str) -> Uuid {
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r9, published_at, visibility)
             VALUES ($1, 'test body', ST_GeomFromText('POINT(-0.1278 51.5074)', 4326),
                     'cell9', now(), $2::visibility)
             RETURNING id",
        )
        .bind(user_id)
        .bind(visibility)
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    async fn seed_friendship(pool: &PgPool, user_a: Uuid, user_b: Uuid) {
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(user_a)
            .bind(user_b)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn seed_post(pool: &PgPool, user_id: Uuid) -> Uuid {
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r9, published_at)
             VALUES ($1, 'test body', ST_GeomFromText('POINT(-0.1278 51.5074)', 4326),
                     'cell9', now())
             RETURNING id",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    async fn seed_draft(pool: &PgPool, user_id: Uuid) -> Uuid {
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r9)
             VALUES ($1, 'draft body', ST_GeomFromText('POINT(-0.1278 51.5074)', 4326), 'cell9')
             RETURNING id",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
        .get("id")
    }

    #[sqlx::test]
    async fn insert_comment_stores_body(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_post(&pool, user_id).await;

        let comment_id = insert_comment(&pool, post_id, user_id, "great post")
            .await
            .unwrap();

        let comments = get_comments_for_post(&pool, post_id, Caller::User(user_id))
            .await
            .unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].id, comment_id);
        assert_eq!(comments[0].body, "great post");
    }

    #[sqlx::test]
    async fn insert_comment_nonexistent_post_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;

        let err = insert_comment(&pool, Uuid::new_v4(), user_id, "oops")
            .await
            .unwrap_err();

        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn insert_comment_on_draft_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_draft(&pool, user_id).await;

        let err = insert_comment(&pool, post_id, user_id, "sneaky")
            .await
            .unwrap_err();

        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn get_comments_ordered_by_created_at(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_post(&pool, user_id).await;

        insert_comment(&pool, post_id, user_id, "first")
            .await
            .unwrap();
        insert_comment(&pool, post_id, user_id, "second")
            .await
            .unwrap();

        let comments = get_comments_for_post(&pool, post_id, Caller::User(user_id))
            .await
            .unwrap();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].body, "first");
        assert_eq!(comments[1].body, "second");
    }

    #[sqlx::test]
    async fn get_comments_for_post_empty(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_post(&pool, user_id).await;

        let comments = get_comments_for_post(&pool, post_id, Caller::User(user_id))
            .await
            .unwrap();
        assert!(comments.is_empty());
    }

    // ── visibility guards ─────────────────────────────────────────────────────

    #[sqlx::test]
    async fn insert_comment_on_private_post_of_other_user_returns_not_found(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let commenter = seed_user_named(&pool, "commenter").await;
        let post_id = seed_post_with_visibility(&pool, author, "private").await;
        let err = insert_comment(&pool, post_id, commenter, "sneaky")
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn insert_comment_on_friends_only_post_without_friendship_returns_not_found(
        pool: PgPool,
    ) {
        let author = seed_user_named(&pool, "author").await;
        let commenter = seed_user_named(&pool, "commenter").await;
        let post_id = seed_post_with_visibility(&pool, author, "friends").await;
        let err = insert_comment(&pool, post_id, commenter, "sneaky")
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn insert_comment_on_friends_only_post_with_friendship_succeeds(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let commenter = seed_user_named(&pool, "commenter").await;
        let post_id = seed_post_with_visibility(&pool, author, "friends").await;
        seed_friendship(&pool, author, commenter).await;
        insert_comment(&pool, post_id, commenter, "hello friend")
            .await
            .unwrap();
    }

    #[sqlx::test]
    async fn get_comments_on_private_post_of_other_user_returns_not_found(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let caller = seed_user_named(&pool, "caller").await;
        let post_id = seed_post_with_visibility(&pool, author, "private").await;
        insert_comment(&pool, post_id, author, "only I can see this")
            .await
            .unwrap();
        let err = get_comments_for_post(&pool, post_id, Caller::User(caller))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn get_comments_on_public_post_visible_to_guest(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let post_id = seed_post_with_visibility(&pool, author, "public").await;
        insert_comment(&pool, post_id, author, "hi all")
            .await
            .unwrap();
        let comments = get_comments_for_post(&pool, post_id, Caller::Guest)
            .await
            .unwrap();
        assert_eq!(comments.len(), 1);
    }

    #[sqlx::test]
    async fn get_comments_on_private_post_hidden_from_guest(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let post_id = seed_post_with_visibility(&pool, author, "private").await;
        insert_comment(&pool, post_id, author, "secret")
            .await
            .unwrap();
        let err = get_comments_for_post(&pool, post_id, Caller::Guest)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }
}
