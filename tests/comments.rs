mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{
    authed_delete, authed_get, authed_post, create_post, register, response_json, test_state,
};

const LONDON_LAT: f64 = 51.5074;
const LONDON_LNG: f64 = -0.1278;

async fn add_comment(app: &axum::Router, post_id: &str, token: &str, body: &str) -> String {
    let resp = app
        .clone()
        .oneshot(authed_post(
            &format!("/posts/{post_id}/comments"),
            json!({ "body": body }),
            token,
        ))
        .await
        .unwrap();
    response_json(resp).await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

// ── List comments ─────────────────────────────────────────────────────────────

/// Listing comments is open to logged-out guests for public posts (Reddit-style read access).
#[sqlx::test]
async fn get_comments_public_post_open_to_guest(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    add_comment(&app, &post_id, &token, "hello").await;
    let resp = app
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri(format!("/posts/{post_id}/comments"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 1);
}

/// A present-but-broken token is rejected (401), not silently treated as a guest.
#[sqlx::test]
async fn get_comments_malformed_token_rejected(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri(format!("/posts/{post_id}/comments"))
                .header("Authorization", "Bearer not-a-real-jwt")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn get_comments_empty(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_get(&format!("/posts/{post_id}/comments"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn get_comments_returns_comments_in_order(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    for body in ["first", "second", "third"] {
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
        .oneshot(authed_get(&format!("/posts/{post_id}/comments"), &token))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let comments = response_json(resp).await;
    let comments = comments.as_array().unwrap();
    assert_eq!(comments.len(), 3);
    assert_eq!(comments[0]["body"], "first");
    assert_eq!(comments[2]["body"], "third");
}

// ── Create comment ────────────────────────────────────────────────────────────

#[sqlx::test]
async fn create_comment_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_post(
            &format!("/posts/{post_id}/comments"),
            json!({ "body": "hello" }),
            "bad-token",
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn create_comment_returns_id(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let resp = app
        .oneshot(authed_post(
            &format!("/posts/{post_id}/comments"),
            json!({ "body": "great post" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(response_json(resp).await["id"].is_string());
}

#[sqlx::test]
async fn create_comment_on_nonexistent_post_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/posts/00000000-0000-0000-0000-000000000000/comments",
            json!({ "body": "oops" }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ── Delete comment ────────────────────────────────────────────────────────────

#[sqlx::test]
async fn delete_comment_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let comment_id = add_comment(&app, &post_id, &token, "hi").await;
    let resp = app
        .oneshot(authed_delete(
            &format!("/comments/{comment_id}"),
            "bad-token",
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn comment_author_can_delete_own_comment(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let post_id = create_post(&app, &token, LONDON_LAT, LONDON_LNG).await;
    let comment_id = add_comment(&app, &post_id, &token, "my comment").await;
    let del = app
        .clone()
        .oneshot(authed_delete(&format!("/comments/{comment_id}"), &token))
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    // Comment should no longer appear in the list.
    let resp = app
        .oneshot(authed_get(&format!("/posts/{post_id}/comments"), &token))
        .await
        .unwrap();
    assert_eq!(response_json(resp).await.as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn post_author_can_delete_any_comment(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    // Alice owns the post; Bob leaves a comment.
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    let comment_id = add_comment(&app, &post_id, &bob, "bob's comment").await;
    // Alice (post author, not comment author) deletes it.
    let resp = app
        .oneshot(authed_delete(&format!("/comments/{comment_id}"), &alice))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn unrelated_user_cannot_delete_comment(pool: PgPool) {
    let app = build_app(test_state(pool));
    let alice = register(&app, "alice", "alice@example.com", "secret123").await;
    let bob = register(&app, "bob", "bob@example.com", "secret123").await;
    let charlie = register(&app, "charlie", "charlie@example.com", "secret123").await;
    let post_id = create_post(&app, &alice, LONDON_LAT, LONDON_LNG).await;
    let comment_id = add_comment(&app, &post_id, &bob, "bob's comment").await;
    // Charlie is neither the comment author nor the post author.
    let resp = app
        .oneshot(authed_delete(&format!("/comments/{comment_id}"), &charlie))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn delete_nonexistent_comment_returns_404(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_delete(
            "/comments/00000000-0000-0000-0000-000000000000",
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
