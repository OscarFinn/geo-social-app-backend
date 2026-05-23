// TODO: switch sqlx::query() to sqlx::query!() macros once offline mode is configured
use sqlx::{PgPool, Row};
use uuid::Uuid;
use crate::error::AppError;
use super::models::Comment;

pub async fn insert_comment(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    body: &str,
) -> Result<Uuid, AppError> {
    let mut tx = pool.begin().await?;

    let row = sqlx::query(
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
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("comments_post_id_fkey") => {
            AppError::NotFound
        }
        e => AppError::Internal(e.into()),
    })?;

    sqlx::query("UPDATE posts SET activity_at = now() WHERE id = $1")
        .bind(post_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(row.get("id"))
}

pub async fn get_comments_for_post(
    pool: &PgPool,
    post_id: Uuid,
) -> Result<Vec<Comment>, AppError> {
    let rows = sqlx::query(
        "SELECT c.id, c.post_id, c.user_id, u.username, c.body, c.created_at
         FROM comments c
         JOIN users u ON u.id = c.user_id
         WHERE c.post_id = $1
         ORDER BY c.created_at ASC",
    )
    .bind(post_id)
    .fetch_all(pool)
    .await?;

    Ok(rows.iter().map(|row| Comment {
        id: row.get("id"),
        post_id: row.get("post_id"),
        user_id: row.get("user_id"),
        username: row.get("username"),
        body: row.get("body"),
        created_at: row.get("created_at"),
    }).collect())
}

pub async fn delete_comment(
    pool: &PgPool,
    comment_id: Uuid,
    caller_id: Uuid,
) -> Result<(), AppError> {
    // Allow deletion if the caller authored the comment OR owns the post it belongs to.
    // RETURNING post_id so we can update activity_at on the parent post.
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
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM comments WHERE id = $1)")
            .bind(comment_id)
            .fetch_one(pool)
            .await?;
        return Err(if exists { AppError::Forbidden } else { AppError::NotFound });
    };

    let post_id: Uuid = row.get("post_id");
    sqlx::query("UPDATE posts SET activity_at = now() WHERE id = $1")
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

    async fn seed_post(pool: &PgPool, user_id: Uuid) -> Uuid {
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r11, h3_r12, h3_r13, h3_r14)
             VALUES ($1, 'test body', ST_GeomFromText('POINT(-0.1278 51.5074)', 4326),
                     'cell11', 'cell12', 'cell13', 'cell14')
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

        let comments = get_comments_for_post(&pool, post_id).await.unwrap();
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
    async fn get_comments_ordered_by_created_at(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_post(&pool, user_id).await;

        insert_comment(&pool, post_id, user_id, "first").await.unwrap();
        insert_comment(&pool, post_id, user_id, "second").await.unwrap();

        let comments = get_comments_for_post(&pool, post_id).await.unwrap();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].body, "first");
        assert_eq!(comments[1].body, "second");
    }

    #[sqlx::test]
    async fn get_comments_for_post_empty(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = seed_post(&pool, user_id).await;

        let comments = get_comments_for_post(&pool, post_id).await.unwrap();
        assert!(comments.is_empty());
    }
}
