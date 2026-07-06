use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::map::db::get_map_far;
use crate::posts::db::insert_post;
use crate::posts::models::{PostType, Visibility};
use crate::social::db::fetch_friend_ids;
use crate::test_support::{seed_friendship, seed_user, seed_user_named};
use sqlx::PgPool;

// ── /map far layer (get_map_far) ──────────────────────────────────────────

#[sqlx::test]
async fn map_far_public_signal_with_empty_guest_overlay(pool: PgPool) {
    let author = seed_user(&pool).await;
    // A lone post floors patina to 0 by design (raw <= 1 quantises to 0), so seed a second post
    // to give patina genuine build-up to register.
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
    insert_post(
        &pool,
        author,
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
    let cell = crate::geo::h3_cells(LAT, LNG).unwrap();
    // A guest passes an empty friend list: public pulse/patina still shows, the friend overlay is empty.
    let by_cell = get_map_far(&pool, std::slice::from_ref(&cell), &[])
        .await
        .unwrap();
    let agg = by_cell.get(&cell).expect("public post registers the cell");
    assert!(agg.patina > 0, "public posts should register patina");
    assert!(agg.pulse > 0, "recent public post should register pulse");
    assert!(
        agg.friend_ids.is_empty(),
        "a guest (no friends) gets no overlay"
    );
}

#[sqlx::test]
async fn map_far_includes_friend_overlay(pool: PgPool) {
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    seed_friendship(&pool, caller, friend).await;
    // A friends-tier post: invisible to the public pulse/patina count, but present in the overlay.
    insert_post(
        &pool,
        friend,
        "p",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Friends,
        true,
    )
    .await
    .unwrap();
    let cell = crate::geo::h3_cells(LAT, LNG).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let by_cell = get_map_far(&pool, std::slice::from_ref(&cell), &friends)
        .await
        .unwrap();
    let agg = by_cell.get(&cell).expect("friend post registers the cell");
    assert!(
        agg.friend_ids.contains(&friend),
        "a friend who posted here appears in the overlay"
    );
}
