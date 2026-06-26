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
        .oneshot(post_json("/auth/register", json!({
            "username": "alice",
            "email": "alice@example.com",
            "password": "secret123",
        })))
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
        .oneshot(post_json("/auth/register", json!({
            "username": "alice",
            "email": "alice@example.com",
            "password": "secret123",
        })))
        .await
        .unwrap();

    let resp = app
        .oneshot(post_json("/auth/register", json!({
            "username": "alice",
            "email": "other@example.com",
            "password": "secret123",
        })))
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
        .oneshot(post_json("/auth/login", json!({
            "email": "alice@example.com",
            "password": "secret123",
        })))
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
        .oneshot(post_json("/auth/login", json!({
            "email": "alice@example.com",
            "password": "secret123",
            "shared_device": true,
        })))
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
    assert!(cap.is_some(), "shared_device session should have an absolute cap");
}

#[sqlx::test]
async fn login_persistent_has_no_absolute_cap(pool: PgPool) {
    let app = build_app(test_state(pool.clone()));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json("/auth/login", json!({
            "email": "alice@example.com",
            "password": "secret123",
        })))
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
    assert!(cap.is_none(), "persistent session should have no absolute cap");
}

#[sqlx::test]
async fn login_wrong_password_returns_401(pool: PgPool) {
    let app = build_app(test_state(pool));

    register(&app, "alice", "alice@example.com", "secret123").await;

    let resp = app
        .oneshot(post_json("/auth/login", json!({
            "email": "alice@example.com",
            "password": "wrongpassword",
        })))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn login_unknown_email_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .oneshot(post_json("/auth/login", json!({
            "email": "nobody@example.com",
            "password": "secret123",
        })))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
