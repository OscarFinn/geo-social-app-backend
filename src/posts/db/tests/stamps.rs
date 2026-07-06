use super::{LAT, LNG};
use crate::posts::db::{
    apply_vote, edit_post, insert_post, publish_draft, remove_vote, restore_post, soft_delete_post,
};
use crate::posts::models::{EditPostRequest, PostType, Visibility};
use crate::test_support::{seed_user, ts};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

// ── stamp split helpers ───────────────────────────────────────────────────

const PAST: &str = "2020-01-01T00:00:00Z";

async fn get_engagement_at(pool: &PgPool, post_id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT engagement_at FROM posts WHERE id = $1")
        .bind(post_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn get_access_at(pool: &PgPool, post_id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT access_at FROM posts WHERE id = $1")
        .bind(post_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn backdate_engagement_at(pool: &PgPool, post_id: Uuid) {
    sqlx::query("UPDATE posts SET engagement_at = $1 WHERE id = $2")
        .bind(ts(PAST))
        .bind(post_id)
        .execute(pool)
        .await
        .unwrap();
}

async fn backdate_access_at(pool: &PgPool, post_id: Uuid) {
    sqlx::query("UPDATE posts SET access_at = $1 WHERE id = $2")
        .bind(ts(PAST))
        .bind(post_id)
        .execute(pool)
        .await
        .unwrap();
}

// ── stamp split — engagement_at ───────────────────────────────────────────

#[sqlx::test]
async fn engagement_at_bumped_on_vote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_unvote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    remove_vote(&pool, post_id, user_id).await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_comment_add(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    crate::comments::db::insert_comment(&pool, post_id, user_id, "hi")
        .await
        .unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_comment_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let comment_id = crate::comments::db::insert_comment(&pool, post_id, user_id, "hi")
        .await
        .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    crate::comments::db::delete_comment(&pool, comment_id, user_id)
        .await
        .unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_publish(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_soft_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_restore(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    restore_post(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_visibility_change(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_engagement_at(&pool, post_id).await;
    edit_post(
        &pool,
        post_id,
        user_id,
        &EditPostRequest {
            body: None,
            visibility: Some(Visibility::Friends),
        },
    )
    .await
    .unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

// ── stamp split — access_at ───────────────────────────────────────────────

#[sqlx::test]
async fn access_at_bumped_on_publish(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_soft_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_restore(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    restore_post(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_visibility_change(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    edit_post(
        &pool,
        post_id,
        user_id,
        &EditPostRequest {
            body: None,
            visibility: Some(Visibility::Friends),
        },
    )
    .await
    .unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_vote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_comment_add(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    crate::comments::db::insert_comment(&pool, post_id, user_id, "hi")
        .await
        .unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_body_edit(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "x",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await;
    edit_post(
        &pool,
        post_id,
        user_id,
        &EditPostRequest {
            body: Some("updated".into()),
            visibility: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}
