use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::posts::db::{
    get_my_deleted_posts, get_my_posts, get_user_posts_in_range, insert_post, soft_delete_post,
};
use crate::posts::models::{PostType, Visibility};
use crate::test_support::{seed_user, seed_user_named};
use sqlx::PgPool;

// ── my posts ──────────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_my_posts_returns_active_posts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "post a",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    insert_post(
        &pool,
        user_id,
        "post b",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 2);
}

#[sqlx::test]
async fn get_my_posts_excludes_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let id_a = insert_post(
        &pool,
        user_id,
        "post a",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    insert_post(
        &pool,
        user_id,
        "post b",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    soft_delete_post(&pool, id_a, user_id).await.unwrap();
    let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn get_my_deleted_posts_returns_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "deleted",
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
    let deleted = get_my_deleted_posts(&pool, user_id).await.unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, post_id);
}

// ── get_user_posts_in_range ───────────────────────────────────────────────

#[sqlx::test]
async fn user_posts_self_returns_own_from_anywhere(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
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
    let posts = get_user_posts_in_range(&pool, Caller::User(user_id), user_id, 0.0, 0.0, 50, 0)
        .await
        .unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_other_only_returns_in_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(
        &pool,
        author,
        "nearby",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 50, 0)
        .await
        .unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_other_out_of_range_empty(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(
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
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, 0.0, 0.0, 50, 0)
        .await
        .unwrap();
    assert_eq!(posts.len(), 0);
}

#[sqlx::test]
async fn user_posts_other_respects_limit_offset(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    for i in 0..3 {
        insert_post(
            &pool,
            author,
            &format!("p{i}"),
            LAT,
            LNG,
            None,
            PostType::TextOnly,
            Visibility::Public,
            true,
        )
        .await
        .unwrap();
    }
    let page1 = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 2, 0)
        .await
        .unwrap();
    assert_eq!(page1.len(), 2);
    let page2 = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 2, 2)
        .await
        .unwrap();
    assert_eq!(page2.len(), 1);
}

#[sqlx::test]
async fn user_posts_self_respects_limit_not_capped_at_50(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    for i in 0..3 {
        insert_post(
            &pool,
            user_id,
            &format!("p{i}"),
            LAT,
            LNG,
            None,
            PostType::TextOnly,
            Visibility::Public,
            true,
        )
        .await
        .unwrap();
    }
    let posts = get_user_posts_in_range(&pool, Caller::User(user_id), user_id, 0.0, 0.0, 1, 0)
        .await
        .unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_friends_only_hidden_without_friendship(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(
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
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 50, 0)
        .await
        .unwrap();
    assert_eq!(posts.len(), 0);
}
