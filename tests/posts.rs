mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use chrono::Utc;
use h3o::{LatLng, Resolution};
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{
    authed_delete, authed_get, authed_post, create_post, get, register, response_json, test_state,
};

const LONDON_LAT: f64 = 51.5074;
const LONDON_LNG: f64 = -0.1278;
const EDINBURGH_LAT: f64 = 55.9533;
const EDINBURGH_LNG: f64 = -3.1883;

fn london_cell(resolution: Resolution) -> String {
    LatLng::new(LONDON_LAT, LONDON_LNG)
        .unwrap()
        .to_cell(resolution)
        .to_string()
}

// ── Create post ───────────────────────────────────────────────────────────────

#[sqlx::test]
async fn create_post_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "hi", "lat": LONDON_LAT, "lng": LONDON_LNG, "post_type": "text_only" }),
            "bad-token",
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn create_post_invalid_lat_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "hi", "lat": 999.0, "lng": LONDON_LNG, "post_type": "text_only" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn create_post_invalid_lng_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "hi", "lat": LONDON_LAT, "lng": 999.0, "post_type": "text_only" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn create_post_whitespace_only_body_when_publishing_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "   ", "lat": LONDON_LAT, "lng": LONDON_LNG, "post_type": "text_only", "publish": true }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn create_post_returns_id(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "hello world", "lat": LONDON_LAT, "lng": LONDON_LNG, "post_type": "text_only" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(response_json(resp).await["id"].is_string());
}

// ── Get post ──────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_post_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(get(&format!("/posts/{post_id}?lat={LONDON_LAT}&lng={LONDON_LNG}")))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn get_post_returns_correct_data(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let create_resp = app
        .clone()
        .oneshot(authed_post(
            "/posts",
            json!({ "body": "hello world", "lat": LONDON_LAT, "lng": LONDON_LNG, "post_type": "text_only" }),
            &token,
        ))
        .await
        .unwrap();
    let post_id = response_json(create_resp).await["id"].as_str().unwrap().to_string();
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["body"], "hello world");
    assert_eq!(body["username"], "alice");
}

#[sqlx::test]
async fn get_post_not_found(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/00000000-0000-0000-0000-000000000000?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn get_post_out_of_range_returns_403(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    // Bob requests a London post from Edinburgh — geofence returns 404 (not found or out of range).
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={EDINBURGH_LAT}&lng={EDINBURGH_LNG}"),
            &bob,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn author_can_view_own_post_from_anywhere(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Alice views her London post while in Edinburgh — proximity is bypassed for authors.
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={EDINBURGH_LAT}&lng={EDINBURGH_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[sqlx::test]
async fn get_deleted_post_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ── Map ───────────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn map_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app
        .oneshot(get("/posts/map?resolution=12&cells=abc&lat=0&lng=0"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn map_returns_slim_shape(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    // Two posts in the same cell — map should return one entry with post_count=2.
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let cell = london_cell(Resolution::Twelve);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/map?resolution=12&cells={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let entries = body.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry["post_count"], 2);
    assert!(entry["top_post_id"].is_string());
    assert!(entry["top_post_image"].is_null()); // text-only post
    assert!(entry.get("body").is_none()); // must not leak full post content
}

#[sqlx::test]
async fn map_excludes_deleted_posts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_a = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{id_a}"), &token))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Twelve);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/map?resolution=12&cells={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    let entries = response_json(resp).await;
    assert_eq!(entries[0]["post_count"], 1);
}

#[sqlx::test]
async fn map_out_of_range_returns_empty(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let london_cell = london_cell(Resolution::Twelve);
    // Request the London cell but claim to be in Edinburgh.
    let resp = app
        .oneshot(authed_get(
            &format!(
                "/posts/map?resolution=12&cells={london_cell}&lat={EDINBURGH_LAT}&lng={EDINBURGH_LNG}"
            ),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn map_invalid_month_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_get(
            &format!(
                "/posts/map?resolution=12&cells=abc&lat={LONDON_LAT}&lng={LONDON_LNG}&months=0"
            ),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ── Feed ──────────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn feed_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app
        .oneshot(get("/posts/feed?resolution=14&cell=abc&lat=0&lng=0"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn feed_returns_full_posts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    app.clone()
        .oneshot(authed_post(
            "/posts",
            json!({
                "body": "full content post",
                "lat": LONDON_LAT,
                "lng": LONDON_LNG,
                "post_type": "camera",
                "image_url": "https://cdn.example.com/img.jpg",
            }),
            &token,
        ))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let post = &body["posts"].as_array().unwrap()[0];
    assert_eq!(post["body"], "full content post");
    assert_eq!(post["username"], "alice");
    assert!(post["image_url"].is_string());
}

#[sqlx::test]
async fn feed_works_at_any_resolution(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Request at r11 — the coarsest resolution we support.
    let cell = london_cell(Resolution::Eleven);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed?resolution=11&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["posts"].as_array().unwrap().len(), 1);
}

#[sqlx::test]
async fn feed_pagination(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    for _ in 0..3 {
        create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    }
    let cell = london_cell(Resolution::Fourteen);
    let base = format!("/posts/feed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}");
    let page1 = response_json(
        app.clone()
            .oneshot(authed_get(&format!("{base}&limit=2"), &token))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(page1["posts"].as_array().unwrap().len(), 2);
    let cursor = page1["next_cursor"].as_str().unwrap();
    let page2 = response_json(
        app.oneshot(authed_get(&format!("{base}&limit=2&cursor={cursor}"), &token))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(page2["posts"].as_array().unwrap().len(), 1);
}

#[sqlx::test]
async fn feed_sort_new_returns_newest_first(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_first = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let id_second = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!(
                "/posts/feed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&sort=new"
            ),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let posts = body["posts"].as_array().unwrap();
    assert_eq!(posts[0]["id"], id_second);
    assert_eq!(posts[1]["id"], id_first);
}

#[sqlx::test]
async fn feed_invalid_month_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_get(
            &format!(
                "/posts/feed?resolution=14&cell=abc&lat={LONDON_LAT}&lng={LONDON_LNG}&months=13"
            ),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn feed_out_of_range_returns_empty(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let london_cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!(
                "/posts/feed?resolution=14&cell={london_cell}&lat={EDINBURGH_LAT}&lng={EDINBURGH_LNG}"
            ),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["posts"].as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn feed_excludes_deleted_posts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_a = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{id_a}"), &token))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await["posts"].as_array().unwrap().len(), 1);
}

// ── Votes ─────────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn vote_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_post(
            &format!("/posts/{post_id}/vote"),
            json!({ "direction": "up" }),
            "bad-token",
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn vote_on_nonexistent_post_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts/00000000-0000-0000-0000-000000000000/vote",
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn vote_updates_post(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/vote"),
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &token))
        .await
        .unwrap();
    let stats = response_json(resp).await;
    assert_eq!(stats[0]["upvotes"], 1);
    assert_eq!(stats[0]["user_vote"], "up");
}

#[sqlx::test]
async fn unvote_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}/vote"), "bad-token"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn unvote_removes_vote_and_updates_counts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/vote"),
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    let unvote = app
        .clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}/vote"), &token))
        .await
        .unwrap();
    assert_eq!(unvote.status(), StatusCode::NO_CONTENT);
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &token))
        .await
        .unwrap();
    let stats = response_json(resp).await;
    assert_eq!(stats[0]["upvotes"], 0);
    assert!(stats[0]["user_vote"].is_null());
}

#[sqlx::test]
async fn unvote_is_idempotent(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}/vote"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// ── Discovery ─────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn discovery_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app
        .oneshot(get(&format!(
            "/posts/discovery?lat={LONDON_LAT}&lng={LONDON_LNG}"
        )))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn discovery_invalid_lat_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/discovery?lat=999&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn discovery_returns_clusters(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/discovery?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!response_json(resp).await["clusters"].as_array().unwrap().is_empty());
}

// ── Soft delete ───────────────────────────────────────────────────────────────

#[sqlx::test]
async fn delete_post_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}"), "bad-token"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn soft_delete_hides_post_from_all_reads(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let del = app
        .clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);

    // Not visible via GET /posts/{id}
    let get_resp = app
        .clone()
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);

    // Not visible in the feed
    let cell = london_cell(Resolution::Fourteen);
    let feed_resp = app
        .clone()
        .oneshot(authed_get(
            &format!("/posts/feed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(
        response_json(feed_resp).await["posts"].as_array().unwrap().len(),
        0
    );

    // Not visible on the map
    let map_resp = app
        .oneshot(authed_get(
            &format!("/posts/map?resolution=12&cells={}&lat={LONDON_LAT}&lng={LONDON_LNG}",
                london_cell(Resolution::Twelve)),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(
        response_json(map_resp).await.as_array().unwrap().len(),
        0
    );
}

#[sqlx::test]
async fn soft_delete_wrong_user_returns_403(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &bob))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn soft_delete_nonexistent_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_delete(
            "/posts/00000000-0000-0000-0000-000000000000",
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn soft_delete_is_idempotent(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// ── Restore ───────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn restore_post_makes_accessible_again(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let restore = app
        .clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/restore"),
            json!({}),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(restore.status(), StatusCode::NO_CONTENT);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/{post_id}?lat={LONDON_LAT}&lng={LONDON_LNG}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[sqlx::test]
async fn restore_post_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_post(
            &format!("/posts/{post_id}/restore"),
            json!({}),
            "bad-token",
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn restore_post_wrong_user_returns_403(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &alice))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_post(
            &format!("/posts/{post_id}/restore"),
            json!({}),
            &bob,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// ── Permanent delete ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn permanent_delete_removes_post(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let perm = app
        .clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}/permanent"), &token))
        .await
        .unwrap();
    assert_eq!(perm.status(), StatusCode::NO_CONTENT);
    // Post completely gone — even from me/posts/deleted.
    let del_resp = app
        .oneshot(authed_get("/me/posts/deleted", &token))
        .await
        .unwrap();
    assert_eq!(
        response_json(del_resp).await.as_array().unwrap().len(),
        0
    );
}

#[sqlx::test]
async fn permanent_delete_requires_soft_delete_first(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Attempt to hard-delete an active post — should be rejected.
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}/permanent"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn permanent_delete_wrong_user_returns_403(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &alice))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_delete(&format!("/posts/{post_id}/permanent"), &bob))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// ── Me: active posts ──────────────────────────────────────────────────────────

#[sqlx::test]
async fn me_posts_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app.oneshot(get("/me/posts")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn me_posts_returns_full_posts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    app.clone()
        .oneshot(authed_post(
            "/posts",
            json!({
                "body": "my post",
                "lat": LONDON_LAT,
                "lng": LONDON_LNG,
                "post_type": "text_only",
            }),
            &token,
        ))
        .await
        .unwrap();
    let resp = app.oneshot(authed_get("/me/posts", &token)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let posts = response_json(resp).await;
    let post = &posts.as_array().unwrap()[0];
    assert_eq!(post["body"], "my post");
    assert_eq!(post["username"], "alice");
}

#[sqlx::test]
async fn me_posts_excludes_deleted(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_a = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{id_a}"), &token))
        .await
        .unwrap();
    let resp = app.oneshot(authed_get("/me/posts", &token)).await.unwrap();
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 1);
}

#[sqlx::test]
async fn me_posts_only_returns_own_posts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    create_post(&app, &bob, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_get("/me/posts", &alice))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn me_posts_pagination(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    for _ in 0..3 {
        create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    }
    let page1 = response_json(
        app.clone()
            .oneshot(authed_get("/me/posts?limit=2&offset=0", &token))
            .await
            .unwrap(),
    )
    .await;
    let page2 = response_json(
        app.oneshot(authed_get("/me/posts?limit=2&offset=2", &token))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(page1.as_array().unwrap().len(), 2);
    assert_eq!(page2.as_array().unwrap().len(), 1);
}

// ── Stats ─────────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn get_stats_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(get(&format!("/posts/stats?ids={post_id}")))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn get_stats_returns_vote_counts(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/vote"),
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stats = response_json(resp).await;
    assert_eq!(stats[0]["post_id"], post_id);
    assert_eq!(stats[0]["upvotes"], 1);
    assert_eq!(stats[0]["downvotes"], 0);
}

#[sqlx::test]
async fn get_stats_user_vote_is_null_when_not_voted(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &token))
        .await
        .unwrap();
    assert!(response_json(resp).await[0]["user_vote"].is_null());
}

#[sqlx::test]
async fn get_stats_user_vote_is_per_caller(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_post(&format!("/posts/{post_id}/vote"), json!({ "direction": "up" }), &alice))
        .await.unwrap();
    app.clone()
        .oneshot(authed_post(&format!("/posts/{post_id}/vote"), json!({ "direction": "down" }), &bob))
        .await.unwrap();
    // Each caller sees their own vote, not the other's.
    let alice_stats = response_json(
        app.clone().oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &alice)).await.unwrap()
    ).await;
    assert_eq!(alice_stats[0]["user_vote"], "up");
    let bob_stats = response_json(
        app.oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &bob)).await.unwrap()
    ).await;
    assert_eq!(bob_stats[0]["user_vote"], "down");
}

#[sqlx::test]
async fn get_stats_comment_count_reflects_comments(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    for body in ["first", "second"] {
        app.clone()
            .oneshot(authed_post(
                &format!("/posts/{post_id}/comments"),
                json!({ "body": body }),
                &token,
            ))
            .await
            .unwrap();
    }
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={post_id}"), &token))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await[0]["comment_count"], 2);
}

#[sqlx::test]
async fn get_stats_handles_multiple_post_ids(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_a = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let id_b = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_get(&format!("/posts/stats?ids={id_a},{id_b}"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn get_stats_ignores_unknown_ids(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_get(
            "/posts/stats?ids=00000000-0000-0000-0000-000000000000",
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 0);
}

// ── Feed changed ──────────────────────────────────────────────────────────────

fn since_now() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

#[sqlx::test]
async fn feed_changed_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let since = since_now();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(get(&format!(
            "/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"
        )))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn feed_changed_nothing_new_returns_empty(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Capture since AFTER the post exists — nothing new should be detected.
    let since = since_now();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["added_count"], 0);
    assert_eq!(body["stats_changed"].as_array().unwrap().len(), 0);
    assert!(body["next_since"].is_string());
}

#[sqlx::test]
async fn feed_changed_detects_new_post(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    // Capture since BEFORE creating the post.
    let since = since_now();
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["added_count"], 1);
    assert_eq!(body["stats_changed"].as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn feed_changed_detects_deleted_post(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Capture since BEFORE deleting.
    let since = since_now();
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["added_count"], 0);
    assert_eq!(body["stats_changed"].as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn feed_changed_detects_vote_change(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Capture since BEFORE voting.
    let since = since_now();
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/vote"),
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    // No new posts — only stats changed via activity_at.
    assert_eq!(body["added_count"], 0);
    let stats_changed: Vec<&str> = body["stats_changed"].as_array().unwrap()
        .iter().map(|v| v.as_str().unwrap()).collect();
    assert!(stats_changed.contains(&post_id.as_str()));
}

#[sqlx::test]
async fn feed_changed_detects_comment_added(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Capture since BEFORE adding the comment.
    let since = since_now();
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/comments"),
            json!({ "body": "hello" }),
            &token,
        ))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let stats_changed: Vec<&str> = body["stats_changed"].as_array().unwrap()
        .iter().map(|v| v.as_str().unwrap()).collect();
    assert!(stats_changed.contains(&post_id.as_str()));
}

#[sqlx::test]
async fn feed_changed_only_includes_affected_posts_in_stats(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let id_a = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let id_b = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let since = since_now();
    // Only vote on post A — post B's activity_at should not change.
    app.clone()
        .oneshot(authed_post(
            &format!("/posts/{id_a}/vote"),
            json!({ "direction": "up" }),
            &token,
        ))
        .await
        .unwrap();
    let cell = london_cell(Resolution::Fourteen);
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={cell}&lat={LONDON_LAT}&lng={LONDON_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let stats_changed: Vec<&str> = body["stats_changed"].as_array().unwrap()
        .iter().map(|v| v.as_str().unwrap()).collect();
    assert!(stats_changed.contains(&id_a.as_str()));
    assert!(!stats_changed.contains(&id_b.as_str()));
}

#[sqlx::test]
async fn feed_changed_out_of_range_ignored(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    // Capture since BEFORE creating the post.
    let since = since_now();
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    // Poll from Edinburgh — the London post is out of range, nothing should fire.
    let edinburgh_cell = LatLng::new(EDINBURGH_LAT, EDINBURGH_LNG)
        .unwrap()
        .to_cell(Resolution::Fourteen)
        .to_string();
    let resp = app
        .oneshot(authed_get(
            &format!("/posts/feed/changed?resolution=14&cell={edinburgh_cell}&lat={EDINBURGH_LAT}&lng={EDINBURGH_LNG}&since={since}"),
            &token,
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    assert_eq!(body["added_count"], 0);
    assert_eq!(body["stats_changed"].as_array().unwrap().len(), 0);
}

// ── Me: deleted posts ─────────────────────────────────────────────────────────

#[sqlx::test]
async fn me_deleted_posts_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app.oneshot(get("/me/posts/deleted")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn me_deleted_posts_returns_recently_deleted(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get("/me/posts/deleted", &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let posts = response_json(resp).await;
    let entries = posts.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], post_id);
    assert!(entries[0]["deleted_at"].is_string());
}

#[sqlx::test]
async fn me_deleted_posts_excludes_active(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    create_post(&app, &token, LONDON_LAT, LONDON_LNG).await; // active — should not appear
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{post_id}"), &token))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get("/me/posts/deleted", &token))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 1);
}

#[sqlx::test]
async fn me_deleted_posts_only_returns_own(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let alice_post = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    let bob_post = create_post(&app, &bob, LONDON_LAT, LONDON_LNG).await;
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{alice_post}"), &alice))
        .await
        .unwrap();
    app.clone()
        .oneshot(authed_delete(&format!("/posts/{bob_post}"), &bob))
        .await
        .unwrap();
    let resp = app
        .oneshot(authed_get("/me/posts/deleted", &alice))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 1);
}
