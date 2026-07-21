// TODO: switch sqlx::query() to sqlx::query!() macros for compile-time schema checking.
// Offline mode is configured, so this is unblocked; rerun `cargo sqlx prepare` after each change.
use crate::error::AppError;
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug)]
pub struct UserRow {
    pub id: Uuid,
    pub password_hash: String,
}

pub async fn insert_user(
    pool: &PgPool,
    username: &str,
    email: &str,
    password_hash: &str,
) -> Result<Uuid, AppError> {
    let row = sqlx::query(
        "INSERT INTO users (username, email, password_hash)
         VALUES ($1, $2, $3)
         RETURNING id",
    )
    .bind(username)
    .bind(email)
    .bind(password_hash)
    .fetch_one(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("users_username_key") => {
            AppError::BadRequest("username already taken".into())
        }
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("users_email_key") => {
            AppError::BadRequest("email already registered".into())
        }
        e => AppError::Internal(e.into()),
    })?;

    Ok(row.get("id"))
}

pub async fn find_user_by_email(pool: &PgPool, email: &str) -> Result<UserRow, AppError> {
    sqlx::query("SELECT id, password_hash FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .map(|row| UserRow {
            id: row.get("id"),
            password_hash: row.get("password_hash"),
        })
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => AppError::NotFound,
            e => AppError::Internal(e.into()),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    #[sqlx::test]
    async fn insert_user_returns_uuid(pool: PgPool) {
        let id = insert_user(&pool, "alice", "alice@example.com", "hash123")
            .await
            .unwrap();

        let row = sqlx::query("SELECT id FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!(row.get::<Uuid, _>("id"), id);
    }

    #[sqlx::test]
    async fn insert_user_duplicate_username(pool: PgPool) {
        insert_user(&pool, "alice", "alice@example.com", "hash")
            .await
            .unwrap();

        let err = insert_user(&pool, "alice", "other@example.com", "hash")
            .await
            .unwrap_err();

        match err {
            AppError::BadRequest(msg) => assert!(msg.contains("username")),
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[sqlx::test]
    async fn insert_user_duplicate_email(pool: PgPool) {
        insert_user(&pool, "alice", "alice@example.com", "hash")
            .await
            .unwrap();

        let err = insert_user(&pool, "bob", "alice@example.com", "hash")
            .await
            .unwrap_err();

        match err {
            AppError::BadRequest(msg) => assert!(msg.contains("email")),
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[sqlx::test]
    async fn find_user_by_email_returns_correct_row(pool: PgPool) {
        let id = insert_user(&pool, "alice", "alice@example.com", "my_hash")
            .await
            .unwrap();

        let user = find_user_by_email(&pool, "alice@example.com")
            .await
            .unwrap();

        assert_eq!(user.id, id);
        assert_eq!(user.password_hash, "my_hash");
    }

    #[sqlx::test]
    async fn find_user_by_email_not_found(pool: PgPool) {
        let err = find_user_by_email(&pool, "nobody@example.com")
            .await
            .unwrap_err();

        assert!(matches!(err, AppError::NotFound));
    }
}
