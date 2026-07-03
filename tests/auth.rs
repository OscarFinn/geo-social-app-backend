mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use serde_json::json;
use sqlx::{PgPool, Row};
use tower::ServiceExt;

use helpers::{post_json, register, response_json, test_state};

#[sqlx::test]
async fn register_returns_token_pair(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert!(body["access_token"].is_string());
    assert!(body["refresh_token"].is_string());
    assert!(body["user_id"].is_string());
    assert_eq!(body["expires_in"], 900);
}

#[sqlx::test]
async fn register_duplicate_username_returns_400(pool: PgPool) {
    let app = build_app(test_state(pool));

    app.clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    let resp = app
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "other@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = response_json(resp).await;
    assert!(body["error"].as_str().unwrap().contains("username"));
}

#[sqlx::test]
async fn login_returns_token_pair(pool: PgPool) {
    let app = build_app(test_state(pool));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json(
            "/auth/login",
            json!({
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert!(body["access_token"].is_string());
    assert!(body["refresh_token"].is_string());
    assert_eq!(body["expires_in"], 900);
}

#[sqlx::test]
async fn login_shared_device_creates_capped_session(pool: PgPool) {
    let app = build_app(test_state(pool.clone()));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json(
            "/auth/login",
            json!({
                "email": "alice@example.com",
                "password": "secret123",
                "shared_device": true,
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let user_id: uuid::Uuid = body["user_id"].as_str().unwrap().parse().unwrap();

    let row = sqlx::query(
        "SELECT absolute_expiry_at FROM sessions WHERE user_id = $1 ORDER BY issued_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let cap: Option<chrono::DateTime<chrono::Utc>> = row.get("absolute_expiry_at");
    assert!(
        cap.is_some(),
        "shared_device session should have an absolute cap"
    );
}

#[sqlx::test]
async fn login_persistent_has_no_absolute_cap(pool: PgPool) {
    let app = build_app(test_state(pool.clone()));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json(
            "/auth/login",
            json!({
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    let body = response_json(resp).await;
    let user_id: uuid::Uuid = body["user_id"].as_str().unwrap().parse().unwrap();

    let row = sqlx::query(
        "SELECT absolute_expiry_at FROM sessions WHERE user_id = $1 ORDER BY issued_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let cap: Option<chrono::DateTime<chrono::Utc>> = row.get("absolute_expiry_at");
    assert!(
        cap.is_none(),
        "persistent session should have no absolute cap"
    );
}

#[sqlx::test]
async fn refresh_returns_new_token_pair(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let refresh_token = body["refresh_token"].as_str().unwrap().to_string();

    let resp = app
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": refresh_token }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert!(body["access_token"].is_string());
    assert!(body["refresh_token"].is_string());
    assert_eq!(body["expires_in"], 900);
}

#[sqlx::test]
async fn refreshed_access_token_authenticates(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let refresh_token = body["refresh_token"].as_str().unwrap().to_string();

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": refresh_token }),
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let new_access_token = body["access_token"].as_str().unwrap().to_string();

    let resp = app
        .oneshot(helpers::authed_get("/me", &new_access_token))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
}

#[sqlx::test]
async fn refresh_replayed_token_after_advance_returns_401(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();
    let token_a = response_json(resp).await["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();

    // Advance the chain twice (A → B → C) so A's child is itself spent.
    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": token_a.clone() }),
        ))
        .await
        .unwrap();
    let token_b = response_json(resp).await["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();
    app.clone()
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": token_b }),
        ))
        .await
        .unwrap();

    // Replaying A now signals theft — the chain advanced without this caller.
    let resp = app
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": token_a }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn refresh_benign_retry_within_grace_returns_200(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();
    let token_a = response_json(resp).await["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();

    // First refresh succeeds (A → B); imagine its response was lost in transit.
    app.clone()
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": token_a.clone() }),
        ))
        .await
        .unwrap();

    // The client retries A within the grace window — benign, returns a fresh pair.
    let resp = app
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": token_a }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(response_json(resp).await["refresh_token"].is_string());
}

#[sqlx::test]
async fn refresh_unknown_token_returns_401(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": "not-a-real-token" }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn logout_then_refresh_returns_401(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();
    let body = response_json(resp).await;
    let refresh_token = body["refresh_token"].as_str().unwrap().to_string();

    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/logout",
            json!({ "refresh_token": refresh_token.clone() }),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .oneshot(post_json(
            "/auth/refresh",
            json!({ "refresh_token": refresh_token }),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn logout_unknown_token_is_idempotent_200(pool: PgPool) {
    let app = build_app(test_state(pool));

    // Logout must not leak whether a token exists: an unknown token still 200s.
    let resp = app
        .oneshot(post_json(
            "/auth/logout",
            json!({ "refresh_token": "not-a-real-token" }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
}

#[sqlx::test]
async fn login_wrong_password_returns_401(pool: PgPool) {
    let app = build_app(test_state(pool));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json(
            "/auth/login",
            json!({
                "email": "alice@example.com",
                "password": "wrongpassword",
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn login_unknown_email_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .oneshot(post_json(
            "/auth/login",
            json!({
                "email": "nobody@example.com",
                "password": "secret123",
            }),
        ))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
