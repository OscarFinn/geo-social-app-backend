use super::{LAT, LNG, PAST};
use crate::auth::middleware::Caller;
use crate::geo::{cell_id_to_u64, h3_cells};
use crate::map::db::get_map_friend_resync;
use crate::posts::db::{READABLE_RADIUS_M, insert_post};
use crate::posts::models::{PostType, Visibility};
use crate::social::db::{fetch_friend_ids, unfriend};
use crate::test_support::{seed_friendship, seed_user_named, ts};
use sqlx::PgPool;

// ── /map/friend resync (get_map_friend_resync) ─────────────────────────────

#[sqlx::test]
async fn friend_resync_surfaces_friends_tier_post_after_accept(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    let post = insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert!(near.iter().any(|p| p.id == post && p.is_friend));
    assert!(removed.is_none(), "no tombstone, no removal section");
}

#[sqlx::test]
async fn friend_resync_resends_public_post_with_is_friend_set(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    let post = insert_post(
        &pool,
        subject,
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
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    let row = near
        .iter()
        .find(|p| p.id == post)
        .expect("public post re-sent");
    assert!(
        row.is_friend,
        "is_friend flips true now that they're friends"
    );
}

#[sqlx::test]
async fn friend_resync_unfriend_removes_friends_tier_and_clears_public_is_friend(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    let ftier = insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let public = insert_post(
        &pool,
        subject,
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
    unfriend(&pool, caller, subject).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert!(
        near.iter().all(|p| p.id != ftier),
        "friends-tier post no longer an add"
    );
    let public_row = near
        .iter()
        .find(|p| p.id == public)
        .expect("public post still sent");
    assert!(
        !public_row.is_friend,
        "is_friend clears now that they're not friends"
    );
    let removed = removed.expect("tombstone gates removals in");
    assert!(
        removed.contains(&ftier),
        "friends-tier post id surfaces as a removal"
    );
}

#[sqlx::test]
async fn friend_resync_probe_stranger_has_no_removals(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    // Never friends. subject's friends-tier post must never surface; the public one is additive.
    insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let public = insert_post(
        &pool,
        subject,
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
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert_eq!(near.iter().map(|p| p.id).collect::<Vec<_>>(), vec![public]);
    assert!(removed.is_none(), "no tombstone, removal section absent");
}

#[sqlx::test]
async fn friend_resync_noop_unfriend_against_stranger_still_no_removals(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    // Never friends — no tombstone exists, so the resync must expose no removal gate.
    unfriend(&pool, caller, subject).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert!(removed.is_none());
}

#[sqlx::test]
async fn friend_resync_refriend_after_unfriend_has_no_removals(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    let ftier = insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    unfriend(&pool, caller, subject).await.unwrap();
    seed_friendship(&pool, caller, subject).await; // re-friend
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert!(
        near.iter().any(|p| p.id == ftier),
        "post readable again as an add"
    );
    let removed = removed.expect("stale tombstone still gates the section in");
    assert!(
        removed.is_empty(),
        "but the readability check makes the query empty"
    );
}

#[sqlx::test]
async fn friend_resync_far_cell_gains_subject_on_accept(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let cell_id = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, _, far, removed_cells, _) =
        get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
            .await
            .unwrap();
    let agg = far
        .iter()
        .find(|c| c.cell_id == cell_id)
        .expect("cell recomputed with subject as friend");
    assert!(agg.friend_ids.contains(&subject));
    assert!(!removed_cells.contains(&cell_id));
}

#[sqlx::test]
async fn friend_resync_far_cell_only_for_subject_removed_on_unfriend(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    // The only post in this cell is subject's friends-tier post — the cell exists purely
    // because of the (about to be revoked) friend overlay.
    insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    unfriend(&pool, caller, subject).await.unwrap();
    let cell_id = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, _, far, removed_cells, _) =
        get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
            .await
            .unwrap();
    assert!(
        far.iter().all(|c| c.cell_id != cell_id),
        "cell recomputes empty"
    );
    assert!(
        removed_cells.contains(&cell_id),
        "subject-only cell reported as removed"
    );
}

#[sqlx::test]
async fn friend_resync_geofence_excludes_out_of_range_post(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    // Outside the readable radius by a margin.
    let far_lat = LAT + (READABLE_RADIUS_M + 100.0) / 111_320.0;
    let post = insert_post(
        &pool,
        subject,
        "far friends-only",
        far_lat,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    unfriend(&pool, caller, subject).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (near, removed, ..) = get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
        .await
        .unwrap();
    assert!(
        near.iter().all(|p| p.id != post),
        "out-of-range post is not an add"
    );
    assert!(
        !removed.unwrap_or_default().contains(&post),
        "out-of-range post is not a removal"
    );
}

#[sqlx::test]
async fn friend_resync_ex_friend_post_cap_excludes_new_post_from_every_section(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    seed_friendship(&pool, caller, subject).await;
    unfriend(&pool, caller, subject).await.unwrap();
    sqlx::query(
        "UPDATE friendship_removals SET removed_at = $1 WHERE user_id = $2 AND other_id = $3",
    )
    .bind(ts(PAST))
    .bind(caller)
    .bind(subject)
    .execute(&pool)
    .await
    .unwrap();
    // Published after the (backdated) tombstone — the tombstone is no evidence about later
    // content, so it must surface nowhere: not as a point removal, far cell, or removed cell.
    let post = insert_post(
        &pool,
        subject,
        "posted after unfriend",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let cell_id = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, removed, far, removed_cells, _) =
        get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
            .await
            .unwrap();
    assert!(!removed.unwrap_or_default().contains(&post));
    assert!(far.iter().all(|c| c.cell_id != cell_id), "not a far cell");
    assert!(
        !removed_cells.contains(&cell_id),
        "not a removed cell either"
    );
}

#[sqlx::test]
async fn friend_resync_stranger_far_probe_sees_no_cell(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let subject = seed_user_named(&pool, "subject").await;
    // Never friends, no tombstone — subject's only post in this cell is friends-tier.
    insert_post(
        &pool,
        subject,
        "friends-only",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let cell_id = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, _, far, removed_cells, _) =
        get_map_friend_resync(&pool, LAT, LNG, caller, subject, &friends)
            .await
            .unwrap();
    assert!(
        far.iter().all(|c| c.cell_id != cell_id),
        "a friends-only cell must never surface as a far cell for an ungated stranger"
    );
    assert!(
        !removed_cells.contains(&cell_id),
        "and must never surface as a removal either — that still leaks the cell's existence"
    );
}
