use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::map::db::get_map_near;
use crate::posts::db::{READABLE_RADIUS_M, insert_post, soft_delete_post};
use crate::posts::models::{PostType, Visibility};
use crate::social::db::fetch_friend_ids;
use crate::test_support::{seed_friendship, seed_user, seed_user_named};
use sqlx::PgPool;
use uuid::Uuid;

// ── /map near layer (get_map_near) ────────────────────────────────────────

#[sqlx::test]
async fn map_near_returns_in_range(pool: PgPool) {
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
    let friends = fetch_friend_ids(&pool, Caller::User(user_id))
        .await
        .unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user_id),
        &friends,
    )
    .await
    .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, post_id);
}

#[sqlx::test]
async fn map_near_excludes_out_of_range(pool: PgPool) {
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
    let friends = fetch_friend_ids(&pool, Caller::User(user_id))
        .await
        .unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user_id),
        &friends,
    )
    .await
    .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_draft(pool: PgPool) {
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
    let friends = fetch_friend_ids(&pool, Caller::User(user_id))
        .await
        .unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user_id),
        &friends,
    )
    .await
    .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_soft_deleted(pool: PgPool) {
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
    let friends = fetch_friend_ids(&pool, Caller::User(user_id))
        .await
        .unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user_id),
        &friends,
    )
    .await
    .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_excludes_private_of_other(pool: PgPool) {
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
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(caller),
        &friends,
    )
    .await
    .unwrap();
    assert!(points.is_empty());
}

#[sqlx::test]
async fn map_near_own_post_out_of_range_excluded(pool: PgPool) {
    let user_id = seed_user(&pool).await;
    // Own post at 0,0 — the geofence is absolute; even an author's own post is hidden out of range.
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
    let friends = fetch_friend_ids(&pool, Caller::User(user_id))
        .await
        .unwrap();
    let (points, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user_id),
        &friends,
    )
    .await
    .unwrap();
    assert!(points.is_empty());
}

/// Seeds public / friends-tier (friend + stranger) / own-private / stranger-private / draft /
/// out-of-range posts and returns the caller. Exercises every branch of the visibility rule.
async fn seed_points_mix(pool: &PgPool) -> Uuid {
    let caller = seed_user_named(pool, "caller").await;
    let friend = seed_user_named(pool, "friend").await;
    let stranger = seed_user_named(pool, "stranger").await;
    seed_friendship(pool, caller, friend).await;
    insert_post(
        pool,
        stranger,
        "pub",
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
        pool,
        friend,
        "friend-fo",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    insert_post(
        pool,
        stranger,
        "stranger-fo",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    insert_post(
        pool,
        caller,
        "own-private",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Private,
        true,
    )
    .await
    .unwrap();
    insert_post(
        pool,
        stranger,
        "stranger-private",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Private,
        true,
    )
    .await
    .unwrap();
    insert_post(
        pool,
        friend,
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
    insert_post(
        pool,
        stranger,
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
    let (rows, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(caller),
        &friends,
    )
    .await
    .unwrap();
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
    let (rows, _) = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::Guest,
        &friends,
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].is_friend, rows[0].is_own), (false, false));
}

#[sqlx::test]
async fn map_near_clamps_outer_to_readable_radius(pool: PgPool) {
    let user = seed_user(&pool).await;
    // ~700m north — outside the 500m readable radius. The 500m distance gate must hold even when the
    // client asks for a huge `outer`.
    let far_lat = LAT + 700.0 / 111_320.0;
    insert_post(
        &pool,
        user,
        "far",
        far_lat,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (rows, _) = get_map_near(&pool, LAT, LNG, 0.0, 10_000.0, Caller::User(user), &friends)
        .await
        .unwrap();
    assert!(rows.is_empty());
}

#[sqlx::test]
async fn map_near_annulus_partitions_the_disc(pool: PgPool) {
    let user = seed_user(&pool).await;
    for d in [100.0, 250.0, 450.0] {
        insert_post(
            &pool,
            user,
            "p",
            LAT + d / 111_320.0,
            LNG,
            None,
            PostType::TextOnly,
            Visibility::Public,
            true,
        )
        .await
        .unwrap();
    }
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    type IdSet = std::collections::HashSet<Uuid>;
    let full: IdSet = get_map_near(
        &pool,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap()
    .0
    .into_iter()
    .map(|r| r.id)
    .collect();
    let near: IdSet = get_map_near(&pool, LAT, LNG, 0.0, 300.0, Caller::User(user), &friends)
        .await
        .unwrap()
        .0
        .into_iter()
        .map(|r| r.id)
        .collect();
    let far: IdSet = get_map_near(
        &pool,
        LAT,
        LNG,
        300.0,
        READABLE_RADIUS_M,
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap()
    .0
    .into_iter()
    .map(|r| r.id)
    .collect();
    assert_eq!(full.len(), 3);
    assert!(near.is_disjoint(&far), "bands overlap");
    assert_eq!(&near | &far, full, "bands don't cover the disc");
}
