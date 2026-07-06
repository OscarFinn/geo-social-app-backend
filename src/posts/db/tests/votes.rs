use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use crate::posts::db::{apply_vote, get_post_by_id, insert_post, remove_vote};
use crate::posts::models::{PostType, Visibility};
use crate::test_support::{seed_friendship, seed_user, seed_user_named};
use sqlx::PgPool;

// ── votes ─────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn apply_vote_updates_counts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "vote me",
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
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.upvotes, 1);
    assert_eq!(post.downvotes, 0);
}

#[sqlx::test]
async fn apply_vote_changing_direction_recalculates(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "flip me",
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
    apply_vote(&pool, post_id, user_id, "down").await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.upvotes, 0);
    assert_eq!(post.downvotes, 1);
}

#[sqlx::test]
async fn remove_vote_decrements_count(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "unvote me",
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
    remove_vote(&pool, post_id, user_id).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.upvotes, 0);
}

#[sqlx::test]
async fn remove_vote_is_idempotent(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "no vote",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    remove_vote(&pool, post_id, user_id).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.upvotes, 0);
}

// ── interaction guards ────────────────────────────────────────────────────

#[sqlx::test]
async fn vote_on_draft_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "draft",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = apply_vote(&pool, post_id, user_id, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn remove_vote_on_draft_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "draft",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = remove_vote(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_private_post_of_other_user_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(
        &pool,
        author,
        "private",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Private,
        true,
    )
    .await
    .unwrap();
    let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_friends_only_post_without_friendship_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(
        &pool,
        author,
        "friends only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_friends_only_post_with_friendship_succeeds(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(
        &pool,
        author,
        "friends only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    seed_friendship(&pool, author, voter).await;
    apply_vote(&pool, post_id, voter, "up").await.unwrap();
}

#[sqlx::test]
async fn vote_on_own_private_post_succeeds(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "my private",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Private,
        true,
    )
    .await
    .unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
}
