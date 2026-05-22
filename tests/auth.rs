mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{post_json, register, response_json, test_state};

#[sqlx::test]
async fn register_returns_token(pool: PgPool) {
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
    assert!(body["token"].is_string());
    assert!(body["user_id"].is_string());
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
async fn login_returns_token(pool: PgPool) {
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
    assert!(body["token"].is_string());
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

