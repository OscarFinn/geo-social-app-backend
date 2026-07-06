use super::{LAT, LNG};
use crate::auth::middleware::Caller;
use crate::map::db::get_map_near;
use crate::posts::db::{READABLE_RADIUS_M, insert_post};
use crate::posts::models::{PostType, Visibility};
use crate::social::db::fetch_friend_ids;
use crate::test_support::seed_user;
use sqlx::PgPool;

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
    let friends = fetch_friend_ids(&pool, Caller::Guest).await.unwrap();
    let (points, _) = get_map_near(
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
    assert!(points.iter().any(|p| p.id == post_id));
    assert!(points.iter().all(|p| !p.is_own && !p.is_friend));
}
