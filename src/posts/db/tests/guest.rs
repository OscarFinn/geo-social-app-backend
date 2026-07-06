use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use crate::posts::db::{get_post_by_id, get_user_posts_in_range, insert_post};
use crate::posts::models::{PostType, Visibility};
use crate::test_support::seed_user;
use sqlx::PgPool;

// ── Guest (logged-out) read access ──────────────────────────────────────────

#[sqlx::test]
async fn guest_reads_public_post_in_range(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        author,
        "public",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.body, "public");
    // No identity, so the personalised fields collapse.
    assert!(post.user_vote.is_none());
    assert!(!post.is_friend);
}

#[sqlx::test]
async fn guest_cannot_read_private_post(pool: PgPool) {
    let author = seed_user(&pool).await;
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
    let err = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_cannot_read_friends_post(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        author,
        "friends",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_cannot_read_public_post_out_of_range(pool: PgPool) {
    // A guest has no own-post exception, so a public post outside 500 m is unreadable.
    let author = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        author,
        "far public",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::Guest, 57.0, LNG)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_user_posts_sees_target_public_in_range(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        author,
        "p",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::Guest, author, LAT, LNG, 50, 0)
        .await
        .unwrap();
    assert!(posts.iter().any(|p| p.id == post_id));
}
