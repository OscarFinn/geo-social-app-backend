use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use crate::posts::db::{
    delete_post, edit_post, get_my_drafts, get_post_by_id, hard_delete_post, insert_post,
    publish_draft, restore_post, soft_delete_post,
};
use crate::posts::models::{EditPostRequest, PostType, Visibility};
use crate::test_support::{seed_user, seed_user_named};
use sqlx::PgPool;
use uuid::Uuid;

// ── insert / get ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn insert_post_stores_body_and_location(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "hello world",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.body, "hello world");
    assert!((post.lat - LAT).abs() < 1e-6);
    assert!((post.lng - LNG).abs() < 1e-6);
    assert!(post.image_key.is_none());
}

#[sqlx::test]
async fn insert_post_stores_image_key(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let key = "posts/11111111-1111-1111-1111-111111111111.webp";
    let post_id = insert_post(
        &pool,
        user_id,
        "with image",
        LAT,
        LNG,
        Some(key),
        PostType::Camera,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.image_key.as_deref(), Some(key));
}

#[sqlx::test]
async fn get_post_by_id_not_found(pool: PgPool) {
    let err = get_post_by_id(
        &pool,
        Uuid::new_v4(),
        Caller::User(Uuid::new_v4()),
        LAT,
        LNG,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn get_post_by_id_out_of_range_non_author_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(
        &pool,
        author,
        "nearby post",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // Caller is ~600 km away — well outside 500 m
    let far_lat = 57.0;
    let far_lng = -0.1278;
    let err = get_post_by_id(&pool, post_id, Caller::User(caller), far_lat, far_lng)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn get_post_by_id_author_can_read_from_outside_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let post_id = insert_post(
        &pool,
        author,
        "my post",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let far_lat = 57.0;
    let far_lng = -0.1278;
    let post = get_post_by_id(&pool, post_id, Caller::User(author), far_lat, far_lng)
        .await
        .unwrap();
    assert_eq!(post.body, "my post");
}

// ── soft delete / restore / hard delete ───────────────────────────────────

#[sqlx::test]
async fn soft_delete_hides_post(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "delete me",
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
    let err = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn soft_delete_is_idempotent(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "delete me",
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
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
}

#[sqlx::test]
async fn soft_delete_wrong_user_returns_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(
        &pool,
        user_a,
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
    let err = soft_delete_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn soft_delete_nonexistent_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = soft_delete_post(&pool, Uuid::new_v4(), user_id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn restore_makes_post_accessible(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "restore me",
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
    restore_post(&pool, post_id, user_id).await.unwrap();
    get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
}

#[sqlx::test]
async fn restore_wrong_user_returns_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(
        &pool,
        user_a,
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
    soft_delete_post(&pool, post_id, user_a).await.unwrap();
    let err = restore_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn hard_delete_removes_post(pool: PgPool) {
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
    hard_delete_post(&pool, post_id, user_id).await.unwrap();
    let err = soft_delete_post(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn hard_delete_requires_soft_delete_first(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "active",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let err = hard_delete_post(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

// ── drafts ────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn insert_post_as_draft_has_null_published_at(pool: PgPool) {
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
    let published_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(published_at.is_none());
}

#[sqlx::test]
async fn insert_post_as_published_has_published_at(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "live",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let published_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(published_at.is_some());
}

#[sqlx::test]
async fn get_my_drafts_returns_only_drafts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "published",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let draft_id = insert_post(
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
    let drafts = get_my_drafts(&pool, user_id).await.unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].id, draft_id);
    assert!(drafts[0].published_at.is_none());
}

#[sqlx::test]
async fn get_my_drafts_excludes_other_users(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    insert_post(
        &pool,
        user_a,
        "alice draft",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let drafts = get_my_drafts(&pool, user_b).await.unwrap();
    assert_eq!(drafts.len(), 0);
}

// ── publish_draft ─────────────────────────────────────────────────────────

#[sqlx::test]
async fn publish_draft_sets_published_at(pool: PgPool) {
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
        false,
    )
    .await
    .unwrap();
    publish_draft(&pool, post_id, user_id).await.unwrap();
    let published_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(published_at.is_some());
}

#[sqlx::test]
async fn publish_draft_multibyte_body_at_limit_succeeds(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let body: String = "😀".repeat(1000);
    let post_id = insert_post(
        &pool,
        user_id,
        &body,
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    publish_draft(&pool, post_id, user_id).await.unwrap();
}

#[sqlx::test]
async fn publish_draft_body_over_char_limit_rejected(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let body: String = "a".repeat(1001);
    let post_id = insert_post(
        &pool,
        user_id,
        &body,
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)));
}

#[sqlx::test]
async fn publish_draft_empty_body_rejected(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)));
}

#[sqlx::test]
async fn publish_draft_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(
        &pool,
        user_a,
        "hello",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = publish_draft(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn publish_draft_nonexistent_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = publish_draft(&pool, Uuid::new_v4(), user_id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn publish_draft_already_published_forbidden(pool: PgPool) {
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
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

// ── edit_post ─────────────────────────────────────────────────────────────

#[sqlx::test]
async fn edit_post_body_updates_draft(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "original",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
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
    let body: String = sqlx::query_scalar("SELECT body FROM posts WHERE id = $1")
        .bind(post_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(body, "updated");
}

#[sqlx::test]
async fn edit_post_body_on_published_forbidden(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "live",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let err = edit_post(
        &pool,
        post_id,
        user_id,
        &EditPostRequest {
            body: Some("nope".into()),
            visibility: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn edit_post_visibility_works_on_published(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "live",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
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
    let vis: String = sqlx::query_scalar("SELECT visibility::text FROM posts WHERE id = $1")
        .bind(post_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(vis, "friends");
}

#[sqlx::test]
async fn edit_post_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(
        &pool,
        user_a,
        "mine",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    let err = edit_post(
        &pool,
        post_id,
        user_b,
        &EditPostRequest {
            body: Some("hacked".into()),
            visibility: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn edit_post_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = edit_post(
        &pool,
        Uuid::new_v4(),
        user_id,
        &EditPostRequest {
            body: Some("x".into()),
            visibility: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

// ── delete_post ───────────────────────────────────────────────────────────

#[sqlx::test]
async fn delete_draft_hard_deletes_immediately(pool: PgPool) {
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
    delete_post(&pool, post_id, user_id).await.unwrap();
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
        .bind(post_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!exists);
}

#[sqlx::test]
async fn delete_published_soft_deletes(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "live",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    delete_post(&pool, post_id, user_id).await.unwrap();
    let deleted_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT deleted_at FROM posts WHERE id = $1")
            .bind(post_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(deleted_at.is_some());
}

#[sqlx::test]
async fn delete_post_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(
        &pool,
        user_a,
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
    let err = delete_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}
