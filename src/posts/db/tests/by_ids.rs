use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::posts::db::{get_posts_by_ids, insert_post, soft_delete_post};
use crate::posts::models::{PostType, Visibility};
use crate::test_support::{seed_user, seed_user_named};
use sqlx::PgPool;

// ── posts/by-ids ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_posts_by_ids_returns_in_range_post(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "hello",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(user_id))
        .await
        .unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].id, post_id);
}

#[sqlx::test]
async fn get_posts_by_ids_drops_out_of_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(
        &pool,
        author,
        "far away",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // caller is ~600 km away
    let posts = get_posts_by_ids(&pool, &[post_id], 57.0, LNG, Caller::User(caller))
        .await
        .unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_own_post_out_of_range_returned(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let post_id = insert_post(
        &pool,
        author,
        "mine",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // author is ~600 km away from their post
    let posts = get_posts_by_ids(&pool, &[post_id], 57.0, LNG, Caller::User(author))
        .await
        .unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].id, post_id);
}

#[sqlx::test]
async fn get_posts_by_ids_drops_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "gone",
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
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(user_id))
        .await
        .unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_drops_private_post_of_other(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(
        &pool,
        author,
        "secret",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Private,
        true,
    )
    .await
    .unwrap();
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(caller))
        .await
        .unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_empty_ids_returns_empty(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let posts = get_posts_by_ids(&pool, &[], LAT, LNG, Caller::User(user_id))
        .await
        .unwrap();
    assert!(posts.is_empty());
}
