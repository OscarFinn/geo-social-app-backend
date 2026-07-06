use super::{LAT, LNG, PAST};
use crate::auth::middleware::Caller;
use crate::map::db::{get_map_far_delta, get_map_near_delta};
use crate::posts::db::{
    READABLE_RADIUS_M, apply_vote, edit_post, insert_post, restore_post, soft_delete_post,
};
use crate::posts::models::{EditPostRequest, PostType, Visibility};
use crate::social::db::fetch_friend_ids;
use crate::test_support::{seed_user, seed_user_named, ts};
use sqlx::PgPool;
use uuid::Uuid;

/// Pushes `access_at` into the past so a subsequent write's bump is observable against a known
/// baseline. A small local duplicate of the `posts::db` stamps suite's helper of the same name —
/// the two areas' test suites don't share a module, so each keeps its own copy.
async fn backdate_access_at(pool: &PgPool, post_id: Uuid) {
    sqlx::query("UPDATE posts SET access_at = $1 WHERE id = $2")
        .bind(ts(PAST))
        .bind(post_id)
        .execute(pool)
        .await
        .unwrap();
}

// ── /map/delta near layer (get_map_near_delta) ────────────────────────────

#[sqlx::test]
async fn map_near_delta_first_call_sends_movement_removal(pool: PgPool) {
    let user = seed_user(&pool).await;
    // Post at the prev position — in the prev disc, ~600m from the new position (out of the new disc).
    let moved_away = insert_post(
        &pool,
        user,
        "prev",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let new_lat = LAT + 600.0 / 111_320.0;
    // Post at the new position — newly in the (0, 300] band, not in the prev disc.
    let entered = insert_post(
        &pool,
        user,
        "new",
        new_lat,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // First call: inner = 0, outer = 300 (below the readable radius, so not an anchor).
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        new_lat,
        LNG,
        LAT,
        LNG,
        0.0,
        300.0,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    assert!(
        upserts.iter().any(|p| p.id == entered),
        "new-position post is a band add"
    );
    assert!(
        upserts.iter().all(|p| p.id != moved_away),
        "moved-away post is not an add"
    );
    let removed = removed.expect("first call carries movement removals");
    assert!(removed.contains(&moved_away), "post left behind is removed");
}

#[sqlx::test]
async fn map_near_delta_mid_sweep_has_no_removals(pool: PgPool) {
    let user = seed_user(&pool).await;
    // ~200m north of the new position — inside the (150, 300] band; prev position (0,0) is far away.
    let band_lat = LAT + 200.0 / 111_320.0;
    let added = insert_post(
        &pool,
        user,
        "p",
        band_lat,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Middle call: inner = 150, outer = 300 — neither first nor anchor.
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        LAT,
        LNG,
        0.0,
        0.0,
        150.0,
        300.0,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    assert!(upserts.iter().any(|p| p.id == added), "band add present");
    assert!(removed.is_none(), "a mid-sweep call carries no removal set");
}

#[sqlx::test]
async fn map_near_delta_anchor_sends_content_upsert_and_tombstone(pool: PgPool) {
    let user = seed_user(&pool).await;
    let live = insert_post(
        &pool,
        user,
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
    let gone = insert_post(
        &pool,
        user,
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
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Anchor, no movement (prev == new): inner = 150, outer = readable radius.
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        150.0,
        READABLE_RADIUS_M,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    assert!(
        upserts.iter().any(|p| p.id == live),
        "content-changed live post is an upsert"
    );
    let removed = removed.expect("anchor call carries a removal set");
    assert!(
        removed.contains(&gone),
        "soft-deleted post is a content tombstone"
    );
}

#[sqlx::test]
async fn map_near_delta_single_shot_merges_movement_and_content(pool: PgPool) {
    let user = seed_user(&pool).await;
    let new_lat = LAT + 600.0 / 111_320.0;
    // Movement: a live post at the prev position, out of the new disc.
    let moved_away = insert_post(
        &pool,
        user,
        "moved",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    // Content: a post in the prev disc that was soft-deleted (a tombstone — not readable now).
    let gone = insert_post(
        &pool,
        user,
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
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    // Single shot: inner = 0 (first) AND outer = readable radius (anchor).
    let (_upserts, removed, _) = get_map_near_delta(
        &pool,
        new_lat,
        LNG,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    let removed = removed.expect("single-shot carries removals");
    assert!(removed.contains(&moved_away), "movement removal present");
    assert!(removed.contains(&gone), "content tombstone present");
}

#[sqlx::test]
async fn map_near_delta_vote_is_not_a_content_change(pool: PgPool) {
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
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
    backdate_access_at(&pool, post).await;
    // A vote bumps engagement_at, not access_at — so it must not surface in the near delta.
    apply_vote(&pool, post, user, "up").await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    assert!(
        !upserts.iter().any(|p| p.id == post),
        "a vote is not a content upsert"
    );
    assert!(
        !removed.unwrap_or_default().contains(&post),
        "a vote is not a removal"
    );
}

#[sqlx::test]
async fn map_near_delta_visibility_change_is_a_tombstone(pool: PgPool) {
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    let post = insert_post(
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
    backdate_access_at(&pool, post).await;
    // Author makes it private — the caller can no longer read it, so it tombstones.
    edit_post(
        &pool,
        post,
        author,
        &EditPostRequest {
            body: None,
            visibility: Some(Visibility::Private),
        },
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        ts(PAST),
        Caller::User(caller),
        &friends,
    )
    .await
    .unwrap();
    let removed = removed.expect("anchor call carries removals");
    assert!(removed.contains(&post), "a now-hidden post is tombstoned");
    assert!(!upserts.iter().any(|p| p.id == post));
}

#[sqlx::test]
async fn map_near_delta_restore_is_an_upsert(pool: PgPool) {
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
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
    soft_delete_post(&pool, post, user).await.unwrap();
    backdate_access_at(&pool, post).await;
    restore_post(&pool, post, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (upserts, removed, _) = get_map_near_delta(
        &pool,
        LAT,
        LNG,
        LAT,
        LNG,
        0.0,
        READABLE_RADIUS_M,
        ts(PAST),
        Caller::User(user),
        &friends,
    )
    .await
    .unwrap();
    assert!(
        upserts.iter().any(|p| p.id == post),
        "a restored post is a content upsert"
    );
    assert!(!removed.unwrap_or_default().contains(&post));
}

// ── /map/delta far layer (get_map_far_delta) ──────────────────────────────

#[sqlx::test]
async fn map_far_delta_content_appeared_loads_cell(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    // A lone post floors patina to 0 by design (raw <= 1 quantises to 0), so seed a second post
    // to give patina genuine build-up to register.
    insert_post(
        &pool,
        user,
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
    insert_post(
        &pool,
        user,
        "p2",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    // No movement (prev == new): the cell sits in the overlap and its content changed since `since`.
    let (far_cells, removed) = get_map_far_delta(&pool, LAT, LNG, LAT, LNG, ts(PAST), &friends)
        .await
        .unwrap();
    assert!(
        far_cells.iter().any(|c| c.cell_id == cell && c.patina > 0),
        "appeared cell is loaded with a signal"
    );
    assert!(!removed.contains(&cell), "a live cell is not removed");
}

#[sqlx::test]
async fn map_far_delta_movement_enters_and_exits(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let new_lat = LAT + 0.1; // ~11km north — beyond twice the 5km far radius, so the covers are disjoint.
    insert_post(
        &pool,
        user,
        "new",
        new_lat,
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
        user,
        "prev",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let new_cell = cell_id_to_u64(&h3_cells(new_lat, LNG).unwrap()).unwrap();
    let prev_cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let (far_cells, removed) = get_map_far_delta(&pool, new_lat, LNG, LAT, LNG, ts(PAST), &friends)
        .await
        .unwrap();
    assert!(
        far_cells.iter().any(|c| c.cell_id == new_cell),
        "entered cell with a post is loaded"
    );
    assert!(removed.contains(&prev_cell), "exited cell is removed");
}

#[sqlx::test]
async fn map_far_delta_emptied_cell_removed(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let gone = insert_post(
        &pool,
        user,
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
    soft_delete_post(&pool, gone, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let (far_cells, removed) = get_map_far_delta(&pool, LAT, LNG, LAT, LNG, ts(PAST), &friends)
        .await
        .unwrap();
    assert!(removed.contains(&cell), "emptied cell is removed");
    assert!(
        far_cells.iter().all(|c| c.cell_id != cell),
        "emptied cell is not loaded"
    );
}
