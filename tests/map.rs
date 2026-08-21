mod helpers;

use axum::Router;
use axum::http::StatusCode;
use backend::build_app;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use helpers::{authed_get, get, post_json, response_json, test_state};

const LONDON_LAT: f64 = 51.5074;
const LONDON_LNG: f64 = -0.1278;

/// Like `helpers::register`, but also returns the user id.
async fn register_with_id(app: &Router, username: &str, email: &str) -> (String, Uuid) {
    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({ "username": username, "email": email, "password": "secret123" }),
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    (
        body["access_token"].as_str().unwrap().to_string(),
        body["user_id"].as_str().unwrap().parse().unwrap(),
    )
}

// ── /map/friend ───────────────────────────────────────────────────────────────

#[sqlx::test]
async fn map_friend_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let other = Uuid::new_v4();
    let uri = format!("/map/friend?user_id={other}&lat={LONDON_LAT}&lng={LONDON_LNG}");
    let resp = app.oneshot(get(&uri)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn map_friend_self_resync_rejected(pool: PgPool) {
    let app = build_app(test_state(pool));
    let (token, user_id) = register_with_id(&app, "alice", "alice@example.com").await;
    let uri = format!("/map/friend?user_id={user_id}&lat={LONDON_LAT}&lng={LONDON_LNG}");
    let resp = app.oneshot(authed_get(&uri, &token)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}
