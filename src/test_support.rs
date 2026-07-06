//! Shared DB seed helpers for `#[sqlx::test]` suites across `posts::db` and `map::db` — the bits
//! every area's tests need (a bare user, a named user, a friendship, a parsed timestamp) so each
//! area's own test files only carry the setup specific to what they exercise.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub(crate) async fn seed_user(pool: &PgPool) -> Uuid {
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

pub(crate) async fn seed_friendship(pool: &PgPool, user_a: Uuid, user_b: Uuid) {
    sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
        .bind(user_a)
        .bind(user_b)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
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

pub(crate) fn ts(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}
