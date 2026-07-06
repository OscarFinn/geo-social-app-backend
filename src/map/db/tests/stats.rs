use super::{LAT, LNG, PAST};
use crate::auth::middleware::Caller;
use crate::map::db::{get_map_far, get_map_stats};
use crate::posts::db::{apply_vote, edit_post, insert_post, publish_draft, soft_delete_post};
use crate::posts::models::{EditPostRequest, PostType, Visibility};
use crate::social::db::fetch_friend_ids;
use crate::test_support::{seed_friendship, seed_user, seed_user_named, ts};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

// ── /map/stats (get_map_stats) ─────────────────────────────────────────────

/// Reads `now()` from the DB clock, so a test's `since` is never skewed against the timestamps
/// the server itself just wrote (Postgres's `now()`, not the test process's wall clock).
async fn db_now(pool: &PgPool) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT now()")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Backdates `published_at`, `engagement_at`, and `access_at` together, for the drift-window
/// tests: a candidate must be nominated by `published_at` alone, so the other two stamps have to
/// be pushed out of the poll's `since` window too.
async fn backdate_all_stamps(pool: &PgPool, post_id: Uuid, ts: DateTime<Utc>) {
    sqlx::query(
        "UPDATE posts SET published_at = $1, engagement_at = $1, access_at = $1 WHERE id = $2",
    )
    .bind(ts)
    .bind(post_id)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test]
async fn map_stats_vote_updates_score_and_nominates_cell(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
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
    apply_vote(&pool, post, user, "up").await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (near, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(user), &friends)
            .await
            .unwrap();
    let entry = near
        .iter()
        .find(|s| s.id == post)
        .expect("a vote is a near score update");
    assert_eq!(entry.score, 1);
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        far.iter().any(|c| c.cell_id == cell),
        "a vote nominates the far cell via engagement_at"
    );
    assert!(!removed.contains(&cell));
}

#[sqlx::test]
async fn map_stats_comment_nominates_cell(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
        "commented",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    crate::comments::db::insert_comment(&pool, post, user, "nice")
        .await
        .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (_, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(user), &friends)
            .await
            .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        far.iter().any(|c| c.cell_id == cell),
        "a comment nominates the far cell via engagement_at"
    );
    assert!(!removed.contains(&cell));
}

#[sqlx::test]
async fn map_stats_publish_nominates_cell(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let draft = insert_post(
        &pool,
        user,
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
    publish_draft(&pool, draft, user).await.unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (_, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(user), &friends)
            .await
            .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        far.iter().any(|c| c.cell_id == cell),
        "publishing nominates the cell via access_at"
    );
    assert!(!removed.contains(&cell));
}

#[sqlx::test]
async fn map_stats_delete_of_one_among_several_recomputes_lower_patina(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    insert_post(
        &pool,
        user,
        "p1",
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
    let gone = insert_post(
        &pool,
        user,
        "p3",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let cell = h3_cells(LAT, LNG).unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let before = get_map_far(&pool, std::slice::from_ref(&cell), &friends)
        .await
        .unwrap();
    let patina_before = before
        .get(&cell)
        .expect("three public posts register the cell")
        .patina;

    soft_delete_post(&pool, gone, user).await.unwrap();
    let (_, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(user), &friends)
            .await
            .unwrap();
    let cell_u64 = cell_id_to_u64(&cell).unwrap();
    assert!(
        !removed.contains(&cell_u64),
        "two posts remain public, so the cell isn't removed"
    );
    let entry = far
        .iter()
        .find(|c| c.cell_id == cell_u64)
        .expect("the delete nominates the cell via access_at");
    assert!(
        entry.patina < patina_before,
        "patina drops once one of several posts is gone"
    );
}

#[sqlx::test]
async fn map_stats_delete_of_only_post_removes_cell(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
        "lone",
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
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (_, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(user), &friends)
            .await
            .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        removed.contains(&cell),
        "the cell's only post is gone, so it recomputes empty"
    );
    assert!(far.iter().all(|c| c.cell_id != cell));
}

#[sqlx::test]
async fn map_stats_visibility_flip_nominates_despite_no_longer_aggregating(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let author = seed_user_named(&pool, "author").await;
    let caller = seed_user_named(&pool, "caller").await;
    // A second public post keeps the cell non-empty after the flip, so the assertion below is
    // about *nomination*, not a side effect of the cell also becoming a removal.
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
    edit_post(
        &pool,
        post,
        author,
        &EditPostRequest {
            body: None,
            visibility: Some(Visibility::Friends),
        },
    )
    .await
    .unwrap();
    let friends = fetch_friend_ids(&pool, Caller::User(caller)).await.unwrap();
    let (_, far, _, _) = get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(caller), &friends)
        .await
        .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        far.iter().any(|c| c.cell_id == cell),
        "the flip nominates the cell via access_at, even though the flipped row itself no longer aggregates"
    );
}

#[sqlx::test]
async fn map_stats_friend_post_nominates_cell_with_friend_overlay(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let caller = seed_user_named(&pool, "caller").await;
    let friend = seed_user_named(&pool, "friend").await;
    seed_friendship(&pool, caller, friend).await;
    insert_post(
        &pool,
        friend,
        "friend post",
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
    let (_, far, _, _) = get_map_stats(&pool, LAT, LNG, ts(PAST), Caller::User(caller), &friends)
        .await
        .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    let entry = far
        .iter()
        .find(|c| c.cell_id == cell)
        .expect("a friend's post nominates the cell via access_at");
    assert!(
        entry.friend_ids.contains(&friend),
        "the friend overlay carries through the recompute"
    );
}

/// A post whose only public activity is already outside the trailing 7-day pulse window at
/// `since`, but was still inside it back then: nothing bumped a stamp, yet pulse silently
/// recomputes to 0 as the post ages further past the window.
#[sqlx::test]
async fn map_stats_drift_window_recomputes_pulse_to_zero_without_any_event(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
        "aged",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let ten_days_ago = db_now(&pool).await - chrono::Duration::days(10);
    backdate_all_stamps(&pool, post, ten_days_ago).await;
    // since - 7d = 15 days ago; the post (10 days old) was still within the window back then.
    let since = db_now(&pool).await - chrono::Duration::days(8);
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (_, far, removed, _) = get_map_stats(&pool, LAT, LNG, since, Caller::User(user), &friends)
        .await
        .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        !removed.contains(&cell),
        "the cell still has content, so it's a recompute, not a removal"
    );
    let entry = far
        .iter()
        .find(|c| c.cell_id == cell)
        .expect("still young-at-`since` keeps the cell a candidate");
    assert_eq!(
        entry.pulse, 0,
        "no activity in the real last 7 days ⇒ pulse recomputes to 0"
    );
}

/// A cell whose newest post was already outside the 7-day window at `since`, with no event since,
/// never becomes a candidate at all — it's absent from both `far` and `removed`.
#[sqlx::test]
async fn map_stats_stale_cell_is_not_a_candidate(pool: PgPool) {
    use crate::geo::{cell_id_to_u64, h3_cells};
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
        "ancient",
        LAT,
        LNG,
        None,
        PostType::TextOnly,
        Visibility::Public,
        true,
    )
    .await
    .unwrap();
    let twenty_days_ago = db_now(&pool).await - chrono::Duration::days(20);
    backdate_all_stamps(&pool, post, twenty_days_ago).await;
    // since - 7d = 15 days ago; the post (20 days old) was already stale back then too.
    let since = db_now(&pool).await - chrono::Duration::days(8);
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (_, far, removed, _) = get_map_stats(&pool, LAT, LNG, since, Caller::User(user), &friends)
        .await
        .unwrap();
    let cell = cell_id_to_u64(&h3_cells(LAT, LNG).unwrap()).unwrap();
    assert!(
        far.iter().all(|c| c.cell_id != cell),
        "a stale cell with no events is not a FAR_CELLS upsert"
    );
    assert!(
        !removed.contains(&cell),
        "nor a removal — it was never a candidate"
    );
}

#[sqlx::test]
async fn map_stats_empty_poll_returns_nothing(pool: PgPool) {
    let user = seed_user(&pool).await;
    let post = insert_post(
        &pool,
        user,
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
    // Backdate past the 7-day drift window so the post isn't a spurious candidate just for being
    // freshly created — an empty poll should reflect that nothing changed, not that everything
    // ever posted is still young.
    let ten_days_ago = db_now(&pool).await - chrono::Duration::days(10);
    backdate_all_stamps(&pool, post, ten_days_ago).await;
    let since = db_now(&pool).await;
    let friends = fetch_friend_ids(&pool, Caller::User(user)).await.unwrap();
    let (near, far, removed, _) =
        get_map_stats(&pool, LAT, LNG, since, Caller::User(user), &friends)
            .await
            .unwrap();
    assert!(near.is_empty(), "nothing changed since `since`");
    assert!(far.is_empty());
    assert!(removed.is_empty());
}
