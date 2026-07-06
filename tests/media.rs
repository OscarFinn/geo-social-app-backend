mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{authed_post, post_json, register, response_json, test_state};

// The presigned upload endpoint never touches image bytes and never calls R2 —
// presigning is local computation — so these tests assert the *shape* of what's
// returned using the dummy R2 config baked into `test_state`.

#[sqlx::test]
async fn upload_url_requires_auth(pool: PgPool) {
    let app = build_app(test_state(pool));
    let resp = app
        .oneshot(post_json(
            "/media/upload-url",
            json!({ "kind": "post", "content_type": "image/webp", "content_length": 1024 }),
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn upload_url_returns_presigned_put_for_post(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/media/upload-url",
            json!({ "kind": "post", "content_type": "image/webp", "content_length": 1_048_576 }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;

    let key = body["key"].as_str().unwrap();
    assert!(key.starts_with("posts/"), "key under posts/: {key}");
    assert!(key.ends_with(".webp"), "webp extension: {key}");

    let upload_url = body["upload_url"].as_str().unwrap();
    assert!(
        upload_url.contains("test-bucket"),
        "targets the bucket: {upload_url}"
    );
    assert!(
        upload_url.contains(key),
        "signs the generated key: {upload_url}"
    );
    assert!(
        upload_url.contains("X-Amz-Signature"),
        "is a signed URL: {upload_url}"
    );

    // No public URL: the bucket is private and reads go through the media Worker instead.
    assert!(body.get("public_url").is_none());
}

#[sqlx::test]
async fn post_rejects_non_webp(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/media/upload-url",
            json!({ "kind": "post", "content_type": "image/jpeg", "content_length": 1024 }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn avatar_accepts_jpeg(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/media/upload-url",
            json!({ "kind": "avatar", "content_type": "image/jpeg", "content_length": 1024 }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let key = body["key"].as_str().unwrap();
    assert!(key.starts_with("avatars/"), "key under avatars/: {key}");
    assert!(key.ends_with(".jpg"), "jpg extension: {key}");
}

#[sqlx::test]
async fn rejects_unsupported_content_type(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/media/upload-url",
            json!({ "kind": "avatar", "content_type": "application/pdf", "content_length": 1024 }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn rejects_oversized_upload(pool: PgPool) {
    let app = build_app(test_state(pool));
    let token = register(&app, "alice", "alice@example.com", "secret123").await;
    let resp = app
        .oneshot(authed_post(
            "/media/upload-url",
            // 26 MiB — over the 25 MiB sanity ceiling.
            json!({ "kind": "post", "content_type": "image/webp", "content_length": 27_262_976u64 }),
            &token,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}
