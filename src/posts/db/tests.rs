use super::super::models::{EditPostRequest, PostFilter, PostType, Visibility};
use super::*;
use crate::auth::middleware::Caller;
use crate::error::AppError;
use chrono::{DateTime, Utc};
use h3o::{LatLng, Resolution};
use sqlx::{PgPool, Row};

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

async fn seed_friendship(pool: &PgPool, user_a: Uuid, user_b: Uuid) {
    sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
        .bind(user_a)
        .bind(user_b)
        .execute(pool)
        .await
        .unwrap();
}

async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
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

async fn seed_post_at(pool: &PgPool, user_id: Uuid, lat: f64, lng: f64, ts: DateTime<Utc>) -> Uuid {
    let h3_r9 = LatLng::new(lat, lng)
        .unwrap()
        .to_cell(Resolution::Nine)
        .to_string();
    let wkt = format!("POINT({lng} {lat})");
    sqlx::query(
        "INSERT INTO posts (user_id, body, location, h3_r9, pinned_at, published_at)
         VALUES ($1, 'test post', ST_GeomFromText($2, 4326), $3, $4, $4)
         RETURNING id",
    )
    .bind(user_id)
    .bind(&wkt)
    .bind(&h3_r9)
    .bind(ts)
    .fetch_one(pool)
    .await
    .unwrap()
    .get("id")
}

fn ts(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

const LAT: f64 = 51.5074;
const LNG: f64 = -0.1278;
fn no_filter() -> PostFilter {
    PostFilter {
        from: None,
        to: None,
        months: None,
    }
}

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
    assert!(post.image_url.is_none());
}

#[sqlx::test]
async fn insert_post_stores_image_url(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let url = "https://cdn.example.com/a.jpg";
    let post_id = insert_post(
        &pool,
        user_id,
        "with image",
        LAT,
        LNG,
        Some(url),
        PostType::Camera,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let post = get_post_by_id(&pool, post_id, Caller::User(user_id), LAT, LNG)
        .await
        .unwrap();
    assert_eq!(post.image_url.as_deref(), Some(url));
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

// ── discovery ─────────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_discovery_clusters_live_query(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "discoverable",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let (clusters, _) =
        get_discovery_clusters(&pool, LAT, LNG, &no_filter(), Caller::User(user_id))
            .await
            .unwrap();
    assert!(!clusters.is_empty());
    assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
    assert_eq!(clusters.iter().map(|c| c.friend_count).sum::<i64>(), 0);
}

#[sqlx::test]
async fn get_discovery_clusters_month_filter(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
    seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;
    let filter = PostFilter {
        from: None,
        to: None,
        months: Some(vec![6]),
    };
    let (clusters, _) = get_discovery_clusters(&pool, LAT, LNG, &filter, Caller::User(user_id))
        .await
        .unwrap();
    assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
}

// ── /posts/discovery/changed ──────────────────────────────────────────────

#[sqlx::test]
async fn get_discovery_changed_content_change_flags_cell(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "new",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // No move (prev == current); the post's access_at (now) is after `since`.
    let (changed, removed, _) = get_discovery_changed(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 1);
    assert!(removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_excludes_unchanged_cell(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "old",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    backdate_access_at(&pool, post_id).await; // access_at = PAST
    // Ask for changes since a later time → nothing changed → empty.
    let (changed, removed, _) = get_discovery_changed(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts("2021-01-01T00:00:00Z"),
        &no_filter(),
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(changed.is_empty());
    assert!(removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_emptied_cell_returns_zero(pool: PgPool) {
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
    soft_delete_post(&pool, post_id, user_id).await.unwrap(); // bumps access_at, count now 0
    let (changed, _removed, _) = get_discovery_changed(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        Caller::User(user_id),
    )
    .await
    .unwrap();
    // Cell is flagged (access_at bumped) but now empty → returned with post_count 0 so the client zeroes it.
    assert!(!changed.is_empty());
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 0);
}

#[sqlx::test]
async fn get_discovery_changed_movement_enters_and_removes(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "here",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // prev disc ~11km south — no overlap; the post's cell is newly entered, prev cells drop off.
    let (changed, removed, _) = get_discovery_changed(
        &pool,
        LAT,
        LNG,
        LAT - 0.1,
        LNG,
        ts(PAST),
        &no_filter(),
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 1);
    assert!(!removed.is_empty());
}

#[sqlx::test]
async fn get_discovery_changed_includes_friend_count(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    seed_friendship(&pool, caller, friend).await;
    insert_post(
        &pool,
        friend,
        "friendly",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let (changed, _removed, _) = get_discovery_changed(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        Caller::User(caller),
    )
    .await
    .unwrap();
    assert_eq!(changed.iter().map(|c| c.friend_count).sum::<i64>(), 1);
    assert_eq!(changed.iter().map(|c| c.post_count).sum::<i64>(), 0); // friends-tier, not public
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

// ── /posts/points (full mode) ─────────────────────────────────────────────

#[sqlx::test]
async fn get_post_points_full_returns_in_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "here",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(user_id))
            .await
            .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, post_id);
}

#[sqlx::test]
async fn get_post_points_full_excludes_out_of_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
        &pool,
        user_id,
        "far",
        0.0,
        0.0,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(user_id))
            .await
            .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn get_post_points_full_excludes_draft(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    insert_post(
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
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(user_id))
            .await
            .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn get_post_points_full_excludes_soft_deleted(pool: PgPool) {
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
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(user_id))
            .await
            .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn get_post_points_full_excludes_private_of_other(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    insert_post(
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
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(caller))
            .await
            .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn get_post_points_full_friends_only_filter(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    let stranger = seed_user_named(&pool, "stranger").await;
    seed_friendship(&pool, caller, friend).await;
    let friend_post = insert_post(
        &pool,
        friend,
        "friend",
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
        stranger,
        "stranger",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), true, Caller::User(caller))
            .await
            .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, friend_post);
}

#[sqlx::test]
async fn get_post_points_full_own_post_out_of_range_excluded(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    // Own post at 0,0 — strict geofence applies here unlike /posts/feed
    insert_post(
        &pool,
        user_id,
        "mine far away",
        0.0,
        0.0,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let (points, _) =
        get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::User(user_id))
            .await
            .unwrap();
    assert!(points.is_empty());
}

// ── /posts/points/changed (delta mode) ───────────────────────────────────

#[sqlx::test]
async fn get_post_points_delta_crescent_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "here",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // since = PAST, prev position = 0,0 (post not in prev disc)
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        0.0,
        0.0,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert_eq!(upserts.len(), 1);
    assert_eq!(upserts[0].id, post_id);
    assert!(removed_ids.is_empty());
}

#[sqlx::test]
async fn get_post_points_delta_published_since_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "new",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        false,
    )
    .await
    .unwrap();
    // Publish after backdating so access_at > since
    backdate_access_at(&pool, post_id).await;
    publish_draft(&pool, post_id, user_id).await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(upserts.iter().any(|p| p.id == post_id));
    assert!(removed_ids.is_empty());
}

#[sqlx::test]
async fn get_post_points_delta_vote_not_in_delta(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "voted",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // Backdate access_at so this post doesn't appear as an access change
    backdate_access_at(&pool, post_id).await;
    // Vote (bumps engagement_at, NOT access_at)
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(!upserts.iter().any(|p| p.id == post_id));
    assert!(!removed_ids.contains(&post_id));
}

#[sqlx::test]
async fn get_post_points_delta_soft_deleted_removed(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "bye",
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
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

#[sqlx::test]
async fn get_post_points_delta_visibility_change_removed(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post_id = insert_post(
        &pool,
        author,
        "was public",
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
    // Author makes it private — caller can no longer see it
    edit_post(
        &pool,
        post_id,
        author,
        &EditPostRequest {
            body: None,
            visibility: Some(Visibility::Private),
        },
    )
    .await
    .unwrap();
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(caller),
    )
    .await
    .unwrap();
    assert!(removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

#[sqlx::test]
async fn get_post_points_delta_restored_upsert(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "back",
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
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(upserts.iter().any(|p| p.id == post_id));
    assert!(!removed_ids.contains(&post_id));
}

#[sqlx::test]
async fn get_post_points_delta_out_of_range_not_in_removed(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "far",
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
    // Caller moves away — post now out of range, but access_at unchanged, so client drops locally
    let (upserts, removed_ids, _) = get_post_points_delta(
        &pool,
        0.0,
        0.0,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(!removed_ids.contains(&post_id));
    assert!(!upserts.iter().any(|p| p.id == post_id));
}

// ── /posts/points/stats ───────────────────────────────────────────────────

#[sqlx::test]
async fn get_post_points_stats_returns_voted(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "voted",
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
    let (stats, _) = get_post_points_stats(
        &pool,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    let entry = stats.iter().find(|s| s.id == post_id).unwrap();
    assert_eq!(entry.score, 1);
}

#[sqlx::test]
async fn get_post_points_stats_excludes_unchanged(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "quiet",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // engagement_at = PAST; ask for changes since a later time → excluded
    backdate_engagement_at(&pool, post_id).await;
    let (stats, _) = get_post_points_stats(
        &pool,
        LAT,
        LNG,
        ts("2021-01-01T00:00:00Z"),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_excludes_out_of_range(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    let post_id = insert_post(
        &pool,
        user_id,
        "far",
        0.0,
        0.0,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(
        &pool,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(user_id),
    )
    .await
    .unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_excludes_private_of_other(pool: PgPool) {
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
    apply_vote(&pool, post_id, author, "up").await.unwrap();
    let (stats, _) = get_post_points_stats(
        &pool,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        false,
        Caller::User(caller),
    )
    .await
    .unwrap();
    assert!(!stats.iter().any(|s| s.id == post_id));
}

#[sqlx::test]
async fn get_post_points_stats_friends_only_filter(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    let stranger = seed_user_named(&pool, "stranger").await;
    seed_friendship(&pool, caller, friend).await;
    let friend_post = insert_post(
        &pool,
        friend,
        "friend",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let stranger_post = insert_post(
        &pool,
        stranger,
        "stranger",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    apply_vote(&pool, friend_post, friend, "up").await.unwrap();
    apply_vote(&pool, stranger_post, stranger, "up")
        .await
        .unwrap();
    let (stats, _) = get_post_points_stats(
        &pool,
        LAT,
        LNG,
        ts(PAST),
        &no_filter(),
        true,
        Caller::User(caller),
    )
    .await
    .unwrap();
    assert!(stats.iter().any(|s| s.id == friend_post));
    assert!(!stats.iter().any(|s| s.id == stranger_post));
}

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
async fn guest_discovery_counts_public_only(pool: PgPool) {
    let author = seed_user(&pool).await;
    insert_post(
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
    let (clusters, _) = get_discovery_clusters(&pool, LAT, LNG, &no_filter(), Caller::Guest)
        .await
        .unwrap();
    let total_public: i64 = clusters.iter().map(|c| c.post_count).sum();
    let total_friend: i64 = clusters.iter().map(|c| c.friend_count).sum();
    assert_eq!(total_public, 1);
    assert_eq!(total_friend, 0);
}

#[sqlx::test]
async fn guest_points_returns_public_in_range(pool: PgPool) {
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
    let (points, _) = get_post_points_full(&pool, LAT, LNG, &no_filter(), false, Caller::Guest)
        .await
        .unwrap();
    assert!(points.iter().any(|p| p.id == post_id));
    assert!(points.iter().all(|p| !p.is_own && !p.is_friend));
}

#[sqlx::test]
async fn guest_points_friends_only_is_empty(pool: PgPool) {
    // friends_only is unsatisfiable for a guest (no friends) — empty, not a public fallback.
    let author = seed_user(&pool).await;
    insert_post(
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
    let (points, _) = get_post_points_full(&pool, LAT, LNG, &no_filter(), true, Caller::Guest)
        .await
        .unwrap();
    assert!(points.is_empty());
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
