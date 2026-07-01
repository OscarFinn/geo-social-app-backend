use super::*;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use super::super::models::{EditPostRequest, PostFilter, PostType, Visibility};

async fn seed_user(pool: &PgPool) -> Uuid {
    sqlx::query(
        "INSERT INTO users (username, email, password_hash)
         VALUES ('testuser', 'test@example.com', 'hash')
         RETURNING id",
    )
    .fetch_one(pool).await.unwrap().get("id")
}

async fn seed_friendship(pool: &PgPool, user_a: Uuid, user_b: Uuid) {
    sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
        .bind(user_a).bind(user_b)
        .execute(pool).await.unwrap();
}

async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query(
        "INSERT INTO users (username, email, password_hash)
         VALUES ($1, $2, 'hash')
         RETURNING id",
    )
    .bind(name)
    .bind(format!("{name}@example.com"))
    .fetch_one(pool).await.unwrap().get("id")
}

fn ts(s: &str) -> DateTime<Utc> { s.parse().unwrap() }

const LAT: f64 = 51.5074;
const LNG: f64 = -0.1278;
fn no_filter() -> PostFilter { PostFilter { from: None, to: None, months: None } }

// ── insert / get ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn insert_post_stores_body_and_location(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "hello world", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.body, "hello world");
    assert!((post.lat - LAT).abs() < 1e-6);
    assert!((post.lng - LNG).abs() < 1e-6);
    assert!(post.image_url.is_none());
}

#[sqlx::test]
async fn insert_post_stores_image_url(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let url = "https://cdn.example.com/a.jpg";
    let post_id = insert_post(&pool, user_id, "with image", LAT, LNG, Some(url), PostType::Camera, Visibility::Public, true).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.image_url.as_deref(), Some(url));
}

#[sqlx::test]
async fn get_post_by_id_not_found(pool: PgPool) {
    let err = get_post_by_id(&pool, Uuid::new_v4(), Caller::User(Uuid::new_v4()), LAT, LNG).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn get_post_by_id_out_of_range_non_author_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(&pool, author, "nearby post", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // Caller is ~600 km away — well outside 500 m
    let far_lat = 57.0;
    let far_lng = -0.1278;
    let err = get_post_by_id(&pool, post_id, Caller::User(caller), far_lat, far_lng).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn get_post_by_id_author_can_read_from_outside_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let post_id = insert_post(&pool, author, "my post", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let far_lat = 57.0;
    let far_lng = -0.1278;
    let post = get_post_by_id(&pool, post_id, Caller::User(author), far_lat, far_lng).await.unwrap();
    assert_eq!(post.body, "my post");
}

// ── votes ─────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn apply_vote_updates_counts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "vote me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.upvotes, 1);
    assert_eq!(post.downvotes, 0);
}

#[sqlx::test]
async fn apply_vote_changing_direction_recalculates(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "flip me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    apply_vote(&pool, post_id, user_id, "down").await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.upvotes, 0);
    assert_eq!(post.downvotes, 1);
}

#[sqlx::test]
async fn remove_vote_decrements_count(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "unvote me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    remove_vote(&pool, post_id, user_id).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.upvotes, 0);
}

#[sqlx::test]
async fn remove_vote_is_idempotent(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "no vote", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    remove_vote(&pool, post_id, user_id).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
    assert_eq!(post.upvotes, 0);
}

// ── soft delete / restore / hard delete ───────────────────────────────────

#[sqlx::test]
async fn soft_delete_hides_post(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn soft_delete_is_idempotent(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
}

#[sqlx::test]
async fn soft_delete_wrong_user_returns_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = soft_delete_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn soft_delete_nonexistent_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = soft_delete_post(&pool, Uuid::new_v4(), user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn restore_makes_post_accessible(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "restore me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    restore_post(&pool, post_id, user_id).await.unwrap();
    get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG).await.unwrap();
}

#[sqlx::test]
async fn restore_wrong_user_returns_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_a).await.unwrap();
    let err = restore_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn hard_delete_removes_post(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    hard_delete_post(&pool, post_id, user_id).await.unwrap();
    let err = soft_delete_post(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn hard_delete_requires_soft_delete_first(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "active", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = hard_delete_post(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

// ── my posts ──────────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_my_posts_returns_active_posts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 2);
}

#[sqlx::test]
async fn get_my_posts_excludes_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, id_a, user_id).await.unwrap();
    let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn get_my_deleted_posts_returns_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "deleted", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    let deleted = get_my_deleted_posts(&pool, user_id).await.unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, post_id);
}

// ── /posts/discovery/changed ──────────────────────────────────────────────

#[sqlx::test]
async fn get_discovery_changed_content_change_flags_cell(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "new", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // No move (prev == current); the post's access_at (now) is after `since`.
    let (changed, removed, _) = get_discovery_changed(&pool, LAT, LNG, LAT, LNG, ts(PAST), &no_filter(), Caller::User(user_id)).await.unwrap();
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 1);
    assert!(removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_excludes_unchanged_cell(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "old", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await; // access_at = PAST
    // Ask for changes since a later time → nothing changed → empty.
    let (changed, removed, _) = get_discovery_changed(&pool, LAT, LNG, LAT, LNG, ts("2021-01-01T00:00:00Z"), &no_filter(), Caller::User(user_id)).await.unwrap();
    assert!(changed.is_empty());
    assert!(removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_emptied_cell_returns_zero(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap(); // bumps access_at, count now 0
    let (changed, _removed, _) = get_discovery_changed(&pool, LAT, LNG, LAT, LNG, ts(PAST), &no_filter(), Caller::User(user_id)).await.unwrap();
    // Cell is flagged (access_at bumped) but now empty → returned with post_count 0 so the client zeroes it.
    assert!(!changed.is_empty());
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 0);
}

#[sqlx::test]
async fn get_discovery_changed_movement_enters_and_removes(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "here", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // prev disc ~11km south — no overlap; the post's cell is newly entered, prev cells drop off.
    let (changed, removed, _) = get_discovery_changed(&pool, LAT, LNG, LAT - 0.1, LNG, ts(PAST), &no_filter(), Caller::User(user_id)).await.unwrap();
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 1);
    assert!(!removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_includes_friend_count(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    seed_friendship(&pool, caller, friend).await;
    insert_post(&pool, friend, "friendly", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    let (changed, _removed, _) = get_discovery_changed(&pool, LAT, LNG, LAT, LNG, ts(PAST), &no_filter(), Caller::User(caller)).await.unwrap();
    assert_eq!(changed.iter().map(|c| c.friend_count).sum::<i64>(), 1);
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 0); // friends-tier, not public
}

// ── get_user_posts_in_range ───────────────────────────────────────────────

#[sqlx::test]
async fn user_posts_self_returns_own_from_anywhere(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::User(user_id), user_id, 0.0, 0.0, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_other_only_returns_in_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(&pool, author, "nearby", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_other_out_of_range_empty(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(&pool, author, "far away", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, 0.0, 0.0, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 0);
}

#[sqlx::test]
async fn user_posts_other_respects_limit_offset(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    for i in 0..3 {
        insert_post(&pool, author, &format!("p{i}"), LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    }
    let page1 = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 2, 0).await.unwrap();
    assert_eq!(page1.len(), 2);
    let page2 = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 2, 2).await.unwrap();
    assert_eq!(page2.len(), 1);
}

#[sqlx::test]
async fn user_posts_self_respects_limit_not_capped_at_50(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    for i in 0..3 {
        insert_post(&pool, user_id, &format!("p{i}"), LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    }
    let posts = get_user_posts_in_range(&pool, Caller::User(user_id), user_id, 0.0, 0.0, 1, 0).await.unwrap();
    assert_eq!(posts.len(), 1);
}

#[sqlx::test]
async fn user_posts_friends_only_hidden_without_friendship(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::User(caller), author, LAT, LNG, 50, 0).await.unwrap();
    assert_eq!(posts.len(), 0);
}

// ── drafts ────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn insert_post_as_draft_has_null_published_at(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(&pool).await.unwrap();
    assert!(published_at.is_none());
}

#[sqlx::test]
async fn insert_post_as_published_has_published_at(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(&pool).await.unwrap();
    assert!(published_at.is_some());
}

#[sqlx::test]
async fn get_my_drafts_returns_only_drafts(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "published", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let draft_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let drafts = get_my_drafts(&pool, user_id).await.unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].id, draft_id);
    assert!(drafts[0].published_at.is_none());
}

#[sqlx::test]
async fn get_my_drafts_excludes_other_users(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    insert_post(&pool, user_a, "alice draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let drafts = get_my_drafts(&pool, user_b).await.unwrap();
    assert_eq!(drafts.len(), 0);
}

// ── publish_draft ─────────────────────────────────────────────────────────

#[sqlx::test]
async fn publish_draft_sets_published_at(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    publish_draft(&pool, post_id, user_id).await.unwrap();
    let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(&pool).await.unwrap();
    assert!(published_at.is_some());
}

#[sqlx::test]
async fn publish_draft_multibyte_body_at_limit_succeeds(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let body: String = "😀".repeat(1000);
    let post_id = insert_post(&pool, user_id, &body, LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    publish_draft(&pool, post_id, user_id).await.unwrap();
}

#[sqlx::test]
async fn publish_draft_body_over_char_limit_rejected(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let body: String = "a".repeat(1001);
    let post_id = insert_post(&pool, user_id, &body, LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)));
}

#[sqlx::test]
async fn publish_draft_empty_body_rejected(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)));
}

#[sqlx::test]
async fn publish_draft_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(&pool, user_a, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = publish_draft(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn publish_draft_nonexistent_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = publish_draft(&pool, Uuid::new_v4(), user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn publish_draft_already_published_forbidden(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

// ── edit_post ─────────────────────────────────────────────────────────────

#[sqlx::test]
async fn edit_post_body_updates_draft(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "original", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    edit_post(&pool, post_id, user_id, &EditPostRequest { body: Some("updated".into()), visibility: None }).await.unwrap();
    let body: String = sqlx::query_scalar("SELECT body FROM posts WHERE id = $1").bind(post_id).fetch_one(&pool).await.unwrap();
    assert_eq!(body, "updated");
}

#[sqlx::test]
async fn edit_post_body_on_published_forbidden(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = edit_post(&pool, post_id, user_id, &EditPostRequest { body: Some("nope".into()), visibility: None }).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn edit_post_visibility_works_on_published(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    edit_post(&pool, post_id, user_id, &EditPostRequest { body: None, visibility: Some(Visibility::Friends) }).await.unwrap();
    let vis: String = sqlx::query_scalar("SELECT visibility::text FROM posts WHERE id = $1").bind(post_id).fetch_one(&pool).await.unwrap();
    assert_eq!(vis, "friends");
}

#[sqlx::test]
async fn edit_post_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = edit_post(&pool, post_id, user_b, &EditPostRequest { body: Some("hacked".into()), visibility: None }).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

#[sqlx::test]
async fn edit_post_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let err = edit_post(&pool, Uuid::new_v4(), user_id, &EditPostRequest { body: Some("x".into()), visibility: None }).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

// ── delete_post ───────────────────────────────────────────────────────────

#[sqlx::test]
async fn delete_draft_hard_deletes_immediately(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    delete_post(&pool, post_id, user_id).await.unwrap();
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
        .bind(post_id).fetch_one(&pool).await.unwrap();
    assert!(!exists);
}

#[sqlx::test]
async fn delete_published_soft_deletes(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    delete_post(&pool, post_id, user_id).await.unwrap();
    let deleted_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT deleted_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(&pool).await.unwrap();
    assert!(deleted_at.is_some());
}

#[sqlx::test]
async fn delete_post_wrong_user_forbidden(pool: PgPool) {
    let user_a = seed_user_named(&pool, "alice").await;
    let user_b = seed_user_named(&pool, "bob").await;
    let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = delete_post(&pool, post_id, user_b).await.unwrap_err();
    assert!(matches!(err, AppError::Forbidden));
}

// ── interaction guards ────────────────────────────────────────────────────

#[sqlx::test]
async fn vote_on_draft_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = apply_vote(&pool, post_id, user_id, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn remove_vote_on_draft_returns_not_found(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let err = remove_vote(&pool, post_id, user_id).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_private_post_of_other_user_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter  = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(&pool, author, "private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_friends_only_post_without_friendship_returns_not_found(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter  = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn vote_on_friends_only_post_with_friendship_succeeds(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let voter  = seed_user_named(&pool, "voter").await;
    let post_id = insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    seed_friendship(&pool, author, voter).await;
    apply_vote(&pool, post_id, voter, "up").await.unwrap();
}

#[sqlx::test]
async fn vote_on_own_private_post_succeeds(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "my private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
}

// ── stamp split helpers ───────────────────────────────────────────────────

const PAST: &str = "2020-01-01T00:00:00Z";

async fn get_engagement_at(pool: &PgPool, post_id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT engagement_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(pool).await.unwrap()
}

async fn get_access_at(pool: &PgPool, post_id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT access_at FROM posts WHERE id = $1")
        .bind(post_id).fetch_one(pool).await.unwrap()
}

async fn backdate_engagement_at(pool: &PgPool, post_id: Uuid) {
    sqlx::query("UPDATE posts SET engagement_at = $1 WHERE id = $2")
        .bind(ts(PAST)).bind(post_id).execute(pool).await.unwrap();
}

async fn backdate_access_at(pool: &PgPool, post_id: Uuid) {
    sqlx::query("UPDATE posts SET access_at = $1 WHERE id = $2")
        .bind(ts(PAST)).bind(post_id).execute(pool).await.unwrap();
}

// ── stamp split — engagement_at ───────────────────────────────────────────

#[sqlx::test]
async fn engagement_at_bumped_on_vote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_unvote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    remove_vote(&pool, post_id, user_id).await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_comment_add(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    crate::comments::db::insert_comment(&pool, post_id, user_id, "hi").await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_bumped_on_comment_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let comment_id = crate::comments::db::insert_comment(&pool, post_id, user_id, "hi").await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    crate::comments::db::delete_comment(&pool, comment_id, user_id).await.unwrap();
    assert!(get_engagement_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_publish(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_soft_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_restore(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    restore_post(&pool, post_id, user_id).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn engagement_at_not_bumped_on_visibility_change(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    edit_post(&pool, post_id, user_id, &EditPostRequest { body: None, visibility: Some(Visibility::Friends) }).await.unwrap();
    assert_eq!(get_engagement_at(&pool, post_id).await, ts(PAST));
}

// ── stamp split — access_at ───────────────────────────────────────────────

#[sqlx::test]
async fn access_at_bumped_on_publish(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_soft_delete(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_restore(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    restore_post(&pool, post_id, user_id).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_bumped_on_visibility_change(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    edit_post(&pool, post_id, user_id, &EditPostRequest { body: None, visibility: Some(Visibility::Friends) }).await.unwrap();
    assert!(get_access_at(&pool, post_id).await > ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_vote(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_comment_add(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    crate::comments::db::insert_comment(&pool, post_id, user_id, "hi").await.unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}

#[sqlx::test]
async fn access_at_not_bumped_on_body_edit(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "x", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    edit_post(&pool, post_id, user_id, &EditPostRequest { body: Some("updated".into()), visibility: None }).await.unwrap();
    assert_eq!(get_access_at(&pool, post_id).await, ts(PAST));
}

// ── /map near layer (get_map_near) ────────────────────────────────────────

#[sqlx::test]
async fn map_near_returns_in_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "here", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user_id)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user_id), &friends).await.unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, post_id);
}

#[sqlx::test]
async fn map_near_excludes_out_of_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "far", 0.0, 0.0, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user_id)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user_id), &friends).await.unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_draft(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user_id)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user_id), &friends).await.unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_soft_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user_id)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user_id), &friends).await.unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_private_of_other(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(&pool, author, "secret", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(caller), &friends).await.unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_own_post_out_of_range_excluded(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    // Own post at 0,0 — the geofence is absolute; even an author's own post is hidden out of range.
    insert_post(&pool, user_id, "mine far away", 0.0, 0.0, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user_id)).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user_id), &friends).await.unwrap();
    assert!(points.is_empty());
}

/// Seeds public / friends-tier (friend + stranger) / own-private / stranger-private / draft /
/// out-of-range posts and returns the caller. Exercises every branch of the visibility rule.
async fn seed_points_mix(pool: &PgPool) -> Uuid {
    let caller = seed_user_named(pool, "caller").await;
    let friend = seed_user_named(pool, "friend").await;
    let stranger = seed_user_named(pool, "stranger").await;
    seed_friendship(pool, caller, friend).await;
    insert_post(pool, stranger, "pub", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    insert_post(pool, friend, "friend-fo", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    insert_post(pool, stranger, "stranger-fo", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    insert_post(pool, caller, "own-private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    insert_post(pool, stranger, "stranger-private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    insert_post(pool, friend, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    insert_post(pool, stranger, "far", 0.0, 0.0, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    caller
}

/// The full visibility mix resolves to exactly the rows a user may see, with correct
/// `is_friend`/`is_own` flags: their own private post, a friend's friends-tier post, and a
/// stranger's public post — never a stranger's friends-tier/private post, a draft, or an
/// out-of-range post.
#[sqlx::test]
async fn map_near_visibility_mix_for_user(pool: PgPool) {
    let caller = seed_points_mix(&pool).await;
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (rows, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(caller), &friends).await.unwrap();
    let mut flags: Vec<(bool, bool)> = rows.iter().map(|r| (r.is_friend, r.is_own)).collect();
    flags.sort();
    // (is_friend, is_own): stranger-public, own-private, friend-friends-tier.
    assert_eq!(flags, vec![(false, false), (false, true), (true, false)]);
}

/// A guest sees only public in-range posts — no friend overlay, no own posts.
#[sqlx::test]
async fn map_near_visibility_mix_for_guest(pool: PgPool) {
    seed_points_mix(&pool).await;
    let friends = fetch_friend_ids(&pool, Caller::Guest).await.unwrap();
    let (rows, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::Guest, &friends).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].is_friend, rows[0].is_own), (false, false));
}

#[sqlx::test]
async fn map_near_clamps_outer_to_readable_radius(pool: PgPool) {
    let user = seed_user(&pool).await;
    // ~700m north — outside the 500m readable radius. The 500m distance gate must hold even when the
    // client asks for a huge `outer`.
    let far_lat = LAT + 700.0 / 111_320.0;
    insert_post(&pool, user, "far", far_lat, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (rows, _) = get_map_near(&pool, LAT, LNG, 0.0, 10_000.0, Caller::User(user), &friends).await.unwrap();
    assert!(rows.is_empty());
}

#[sqlx::test]
async fn map_near_annulus_partitions_the_disc(pool: PgPool) {
    let user = seed_user(&pool).await;
    for d in [100.0, 250.0, 450.0] {
        insert_post(&pool, user, "p", LAT + d / 111_320.0, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    }
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    type IdSet = std::collections::HashSet<Uuid>;
    let full: IdSet = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::User(user), &friends).await.unwrap().0.into_iter().map(|r| r.id).collect();
    let near: IdSet = get_map_near(&pool, LAT, LNG, 0.0, 300.0, Caller::User(user), &friends).await.unwrap().0.into_iter().map(|r| r.id).collect();
    let far: IdSet = get_map_near(&pool, LAT, LNG, 300.0, READABLE_RADIUS_M, Caller::User(user), &friends).await.unwrap().0.into_iter().map(|r| r.id).collect();
    assert_eq!(full.len(), 3);
    assert!(near.is_disjoint(&far), "bands overlap");
    assert_eq!(&near | &far, full, "bands don't cover the disc");
}

// ── /map far layer (get_map_far) ──────────────────────────────────────────

#[sqlx::test]
async fn map_far_public_signal_with_empty_guest_overlay(pool: PgPool) {
    let author = seed_user(&pool).await;
    insert_post(&pool, author, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let cell = crate::posts::geo::h3_cells(LAT, LNG).unwrap();
    // A guest passes an empty friend list: public heat/patina still shows, the friend overlay is empty.
    let by_cell = get_map_far(&pool, &[cell.clone()], &[]).await.unwrap();
    let agg = by_cell.get(&cell).expect("public post registers the cell");
    assert!(agg.patina > 0, "public post should register patina");
    assert!(agg.heat > 0, "recent public post should register heat");
    assert!(agg.friend_ids.is_empty(), "a guest (no friends) gets no overlay");
}

#[sqlx::test]
async fn map_far_includes_friend_overlay(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    seed_friendship(&pool, caller, friend).await;
    // A friends-tier post: invisible to the public heat/patina count, but present in the overlay.
    insert_post(&pool, friend, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    let cell = crate::posts::geo::h3_cells(LAT, LNG).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let by_cell = get_map_far(&pool, &[cell.clone()], &friends).await.unwrap();
    let agg = by_cell.get(&cell).expect("friend post registers the cell");
    assert!(agg.friend_ids.contains(&friend), "a friend who posted here appears in the overlay");
}

// ── /map/delta near layer (get_map_near_delta) ────────────────────────────

#[sqlx::test]
async fn map_near_delta_first_call_sends_movement_removal(pool: PgPool) {
    let user = seed_user(&pool).await;
    // Post at the prev position — in the prev disc, ~600m from the new position (out of the new disc).
    let moved_away = insert_post(&pool, user, "prev", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let new_lat = LAT + 600.0 / 111_320.0;
    // Post at the new position — newly in the (0, 300] band, not in the prev disc.
    let entered = insert_post(&pool, user, "new", new_lat, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // First call: inner = 0, outer = 300 (below the readable radius, so not an anchor).
    let (upserts, removed, _) = get_map_near_delta(&pool, new_lat, LNG, LAT, LNG, 0.0, 300.0, ts(PAST), Caller::User(user), &friends).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == entered), "new-position post is a band add");
    assert!(upserts.iter().all(|p| p.id != moved_away), "moved-away post is not an add");
    let removed = removed.expect("first call carries movement removals");
    assert!(removed.contains(&moved_away), "post left behind is removed");
}

#[sqlx::test]
async fn map_near_delta_mid_sweep_has_no_removals(pool: PgPool) {
    let user = seed_user(&pool).await;
    // ~200m north of the new position — inside the (150, 300] band; prev position (0,0) is far away.
    let band_lat = LAT + 200.0 / 111_320.0;
    let added = insert_post(&pool, user, "p", band_lat, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Middle call: inner = 150, outer = 300 — neither first nor anchor.
    let (upserts, removed, _) = get_map_near_delta(&pool, LAT, LNG, 0.0, 0.0, 150.0, 300.0, ts(PAST), Caller::User(user), &friends).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == added), "band add present");
    assert!(removed.is_none(), "a mid-sweep call carries no removal set");
}

#[sqlx::test]
async fn map_near_delta_anchor_sends_content_upsert_and_tombstone(pool: PgPool) {
    let user = seed_user(&pool).await;
    let live = insert_post(&pool, user, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let gone = insert_post(&pool, user, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Anchor, no movement (prev == new): inner = 150, outer = readable radius.
    let (upserts, removed, _) = get_map_near_delta(&pool, LAT, LNG, LAT, LNG, 150.0, READABLE_RADIUS_M, ts(PAST), Caller::User(user), &friends).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == live), "content-changed live post is an upsert");
    let removed = removed.expect("anchor call carries a removal set");
    assert!(removed.contains(&gone), "soft-deleted post is a content tombstone");
}

#[sqlx::test]
async fn map_near_delta_single_shot_merges_movement_and_content(pool: PgPool) {
    let user = seed_user(&pool).await;
    let new_lat = LAT + 600.0 / 111_320.0;
    // Movement: a live post at the prev position, out of the new disc.
    let moved_away = insert_post(&pool, user, "moved", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // Content: a post in the prev disc that was soft-deleted (a tombstone — not readable now).
    let gone = insert_post(&pool, user, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Single shot: inner = 0 (first) AND outer = readable radius (anchor).
    let (_upserts, removed, _) = get_map_near_delta(&pool, new_lat, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), Caller::User(user), &friends).await.unwrap();
    let removed = removed.expect("single-shot carries removals");
    assert!(removed.contains(&moved_away), "movement removal present");
    assert!(removed.contains(&gone), "content tombstone present");
}

#[sqlx::test]
async fn map_near_delta_vote_is_not_a_content_change(pool: PgPool) {
    let user = seed_user(&pool).await;
    let post = insert_post(&pool, user, "voted", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post).await;
    // A vote bumps engagement_at, not access_at — so it must not surface in the near delta.
    apply_vote(&pool, post, user, "up").await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(&pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), Caller::User(user), &friends).await.unwrap();
    assert!(!upserts.iter().any(|p| p.id == post), "a vote is not a content upsert");
    assert!(!removed.unwrap_or_default().contains(&post), "a vote is not a removal");
}

#[sqlx::test]
async fn map_near_delta_visibility_change_is_a_tombstone(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post = insert_post(&pool, author, "was public", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post).await;
    // Author makes it private — the caller can no longer read it, so it tombstones.
    edit_post(&pool, post, author, &EditPostRequest { body: None, visibility: Some(Visibility::Private) }).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(&pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), Caller::User(caller), &friends).await.unwrap();
    let removed = removed.expect("anchor call carries removals");
    assert!(removed.contains(&post), "a now-hidden post is tombstoned");
    assert!(!upserts.iter().any(|p| p.id == post));
}

#[sqlx::test]
async fn map_near_delta_restore_is_an_upsert(pool: PgPool) {
    let user = seed_user(&pool).await;
    let post = insert_post(&pool, user, "back", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post, user).await.unwrap();
    backdate_access_at(&pool, post).await;
    restore_post(&pool, post, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(&pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), Caller::User(user), &friends).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == post), "a restored post is a content upsert");
    assert!(!removed.unwrap_or_default().contains(&post));
}

// ── /map/delta far layer (get_map_far_delta) ──────────────────────────────

#[sqlx::test]
async fn map_far_delta_content_appeared_loads_cell(pool: PgPool) {
    use crate::posts::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    insert_post(&pool, user, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    // No movement (prev == new): the cell sits in the overlap and its content changed since `since`.
    let (far_cells, removed) = get_map_far_delta(&pool, LAT, LNG, LAT, LNG, ts(PAST), &friends).await.unwrap();
    assert!(far_cells.iter().any(|c| c.cell_id == cell && c.patina > 0), "appeared cell is loaded with a signal");
    assert!(!removed.contains(&cell), "a live cell is not removed");
}

#[sqlx::test]
async fn map_far_delta_movement_enters_and_exits(pool: PgPool) {
    use crate::posts::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let new_lat = LAT + 0.05; // ~5.5km north — far cover sets are disjoint.
    insert_post(&pool, user, "new", new_lat, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    insert_post(&pool, user, "prev", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let new_cell = cell_id_to_u64(&h3_cells(new_lat, LNG).unwrap()).unwrap();
    let prev_cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let (far_cells, removed) = get_map_far_delta(&pool, new_lat, LNG, LAT, LNG, ts(PAST), &friends).await.unwrap();
    assert!(far_cells.iter().any(|c| c.cell_id == new_cell), "entered cell with a post is loaded");
    assert!(removed.contains(&prev_cell), "exited cell is removed");
}

#[sqlx::test]
async fn map_far_delta_emptied_cell_removed(pool: PgPool) {
    use crate::posts::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let gone = insert_post(&pool, user, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let (far_cells, removed) = get_map_far_delta(&pool, LAT, LNG, LAT, LNG, ts(PAST), &friends).await.unwrap();
    assert!(removed.contains(&cell), "emptied cell is removed");
    assert!(far_cells.iter().all(|c| c.cell_id != cell), "emptied cell is not loaded");
}

// ── /posts/points/changed (delta mode) ───────────────────────────────────

#[sqlx::test]
async fn get_post_points_delta_crescent_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "here", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // since = PAST, prev position = 0,0 (post not in prev disc)
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, 0.0, 0.0, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert_eq!(upserts.len(), 1);
    assert_eq!(upserts[0].id, post_id);
    assert!(removed_ids.is_empty());
}

#[sqlx::test]
async fn get_post_points_delta_published_since_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "new", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    // Publish after backdating so access_at > since
    backdate_access_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == post_id));
    assert!(removed_ids.is_empty());
}

#[sqlx::test]
async fn get_post_points_delta_vote_not_in_delta(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "voted", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // Backdate access_at so this post doesn't appear as an access change
    backdate_access_at(&pool, post_id).await;
    // Vote (bumps engagement_at, NOT access_at)
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(!upserts.iter().any(|p| p.id == post_id));
    assert!(!removed_ids.contains(&post_id));
}

#[sqlx::test]
async fn get_post_points_delta_soft_deleted_removed(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "bye", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

#[sqlx::test]
async fn get_post_points_delta_visibility_change_removed(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(&pool, author, "was public", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    // Author makes it private — caller can no longer see it
    edit_post(&pool, post_id, author, &EditPostRequest { body: None, visibility: Some(Visibility::Private) }).await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(caller),
    ).await.unwrap();
    assert!(removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

#[sqlx::test]
async fn get_post_points_delta_restored_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "back", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    restore_post(&pool, post_id, user_id).await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(upserts.iter().any(|p| p.id == post_id));
    assert!(!removed_ids.contains(&post_id));
}

#[sqlx::test]
async fn get_post_points_delta_out_of_range_not_in_removed(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "far", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, post_id).await;
    // Caller moves away — post now out of range, but access_at unchanged, so client drops locally
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, 0.0, 0.0, LAT, LNG, 0.0, READABLE_RADIUS_M, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(!removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

/// Outer clamped to the readable radius: a post beyond 500 m must not appear even if
/// the client passes a huge `outer`. The geofence is absolute.
#[sqlx::test]
async fn get_post_points_delta_outer_clamp_excludes_beyond_readable_radius(pool: PgPool) {
    let user = seed_user(&pool).await;
    let far_lat = LAT + 700.0 / 111_320.0; // ~700m north, outside 500m
    insert_post(&pool, user, "far", far_lat, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let (upserts, _, _) = get_post_points_delta(
        &pool, LAT, LNG, 0.0, 0.0, 0.0, 100_000.0, ts(PAST), &no_filter(), false, Caller::User(user),
    ).await.unwrap();
    assert!(upserts.is_empty(), "post beyond readable radius must not appear");
}

/// Non-anchor band (outer < READABLE_RADIUS_M): temporal and tombstone scans do not run,
/// so a published-since post at the same position is absent from upserts, and a soft-deleted
/// post is absent from removed_ids.
#[sqlx::test]
async fn get_post_points_delta_non_anchor_suppresses_temporal_and_tombstone(pool: PgPool) {
    let user_id = seed_user(&pool).await;

    // Post that would appear via temporal scan (published after `since`, stationary).
    let temporal_id = insert_post(&pool, user_id, "temporal", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
    backdate_access_at(&pool, temporal_id).await;
    publish_draft(&pool, temporal_id, user_id).await.unwrap(); // bumps access_at

    // Post that would appear via tombstone scan (soft-deleted, stationary).
    let tomb_id = insert_post(&pool, user_id, "tomb", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_access_at(&pool, tomb_id).await;
    soft_delete_post(&pool, tomb_id, user_id).await.unwrap();

    // Non-anchor band: inner=10, outer=100 — both posts are stationary (prev==new), so the
    // spatial half also returns nothing. Neither scan runs.
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool, LAT, LNG, LAT, LNG, 10.0, 100.0, ts(PAST), &no_filter(), false, Caller::User(user_id),
    ).await.unwrap();
    assert!(!upserts.iter().any(|r| r.id == temporal_id), "temporal post must not appear on non-anchor band");
    assert!(!removed_ids.contains(&tomb_id), "tombstone must not appear on non-anchor band");
}

// ── /posts/points/stats ───────────────────────────────────────────────────

#[sqlx::test]
async fn get_post_points_stats_returns_voted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "voted", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    backdate_engagement_at(&pool, post_id).await;
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(&pool, LAT, LNG, ts(PAST), &no_filter(), false, Caller::User(user_id)).await.unwrap();
    let entry = stats.iter().find(|s| s.id == post_id).unwrap();
    assert_eq!(entry.score, 1);
}

#[sqlx::test]
async fn get_post_points_stats_excludes_unchanged(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "quiet", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // engagement_at = PAST; ask for changes since a later time → excluded
    backdate_engagement_at(&pool, post_id).await;
    let (stats, _) = get_post_points_stats(&pool, LAT, LNG, ts("2021-01-01T00:00:00Z"), &no_filter(), false, Caller::User(user_id)).await.unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_excludes_out_of_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "far", 0.0, 0.0, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(&pool, LAT, LNG, ts(PAST), &no_filter(), false, Caller::User(user_id)).await.unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_excludes_private_of_other(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(&pool, author, "secret", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    apply_vote(&pool, post_id, author, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(&pool, LAT, LNG, ts(PAST), &no_filter(), false, Caller::User(caller)).await.unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_friends_only_filter(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    let stranger = seed_user_named(&pool, "stranger").await;
    seed_friendship(&pool, caller, friend).await;
    let friend_post = insert_post(&pool, friend, "friend", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let stranger_post = insert_post(&pool, stranger, "stranger", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    apply_vote(&pool, friend_post, friend, "up").await.unwrap();
    apply_vote(&pool, stranger_post, stranger, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(&pool, LAT, LNG, ts(PAST), &no_filter(), true, Caller::User(caller)).await.unwrap();
    assert!(stats.iter().any(|s| s.id == friend_post));
    assert!(!stats.iter().any(|s| s.id == stranger_post));
}

// ── posts/by-ids ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_posts_by_ids_returns_in_range_post(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(user_id)).await.unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].id, post_id);
}

#[sqlx::test]
async fn get_posts_by_ids_drops_out_of_range(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(&pool, author, "far away", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // caller is ~600 km away
    let posts = get_posts_by_ids(&pool, &[post_id], 57.0, LNG, Caller::User(caller)).await.unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_own_post_out_of_range_returned(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let post_id = insert_post(&pool, author, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    // author is ~600 km away from their post
    let posts = get_posts_by_ids(&pool, &[post_id], 57.0, LNG, Caller::User(author)).await.unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].id, post_id);
}

#[sqlx::test]
async fn get_posts_by_ids_drops_deleted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    soft_delete_post(&pool, post_id, user_id).await.unwrap();
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(user_id)).await.unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_drops_private_post_of_other(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(&pool, author, "secret", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    let posts = get_posts_by_ids(&pool, &[post_id], LAT, LNG, Caller::User(caller)).await.unwrap();
    assert!(posts.is_empty());
}

#[sqlx::test]
async fn get_posts_by_ids_empty_ids_returns_empty(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let posts = get_posts_by_ids(&pool, &[], LAT, LNG, Caller::User(user_id)).await.unwrap();
    assert!(posts.is_empty());
}

// ── Guest (logged-out) read access ──────────────────────────────────────────

#[sqlx::test]
async fn guest_reads_public_post_in_range(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "public", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG).await.unwrap();
    assert_eq!(post.body, "public");
    // No identity, so the personalised fields collapse.
    assert!(post.user_vote.is_none());
    assert!(!post.is_friend);
}

#[sqlx::test]
async fn guest_cannot_read_private_post(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "secret", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_cannot_read_friends_post(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "friends", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::Guest, LAT, LNG).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_cannot_read_public_post_out_of_range(pool: PgPool) {
    // A guest has no own-post exception, so a public post outside 500 m is unreadable.
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "far public", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let err = get_post_by_id(&pool, post_id, Caller::Guest, 57.0, LNG).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
}

#[sqlx::test]
async fn guest_points_returns_public_in_range(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::Guest).await.unwrap();
    let (points, _) = get_map_near(&pool, LAT, LNG, 0.0, READABLE_RADIUS_M, Caller::Guest, &friends).await.unwrap();
    assert!(points.iter().any(|p| p.id == post_id));
    assert!(points.iter().all(|p| !p.is_own && !p.is_friend));
}

#[sqlx::test]
async fn guest_user_posts_sees_target_public_in_range(pool: PgPool) {
    let author = seed_user(&pool).await;
    let post_id = insert_post(&pool, author, "p", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
    let posts = get_user_posts_in_range(&pool, Caller::Guest, author, LAT, LNG, 50, 0).await.unwrap();
    assert!(posts.iter().any(|p| p.id == post_id));
}
