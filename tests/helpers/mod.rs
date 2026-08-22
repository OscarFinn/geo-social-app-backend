#![allow(dead_code)]

use axum::{Router, body::Body, http::Request};
use backend::{
    config::{Config, DbKind},
    state::AppState,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

pub fn test_state(pool: PgPool) -> AppState {
    let database_url = String::new();
    AppState::new(
        pool,
        Config {
            db_kind: DbKind::from_database_url(&database_url),
            database_url,
            jwt_secret: "test-secret".to_string(),
            port: 0,
            r2_account_endpoint: "https://test.r2.cloudflarestorage.com".to_string(),
            r2_bucket: "test-bucket".to_string(),
            r2_access_key_id: "test-key-id".to_string(),
            r2_secret_access_key: "test-secret-key".to_string(),
            media_signing_secret: "test-signing-secret".to_string(),
        },
    )
}

pub fn post_json(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

pub fn authed_post(uri: &str, body: Value, token: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap()
}

pub fn authed_delete(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

pub fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

pub async fn response_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

pub fn authed_get(uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

pub async fn register(app: &Router, username: &str, email: &str, password: &str) -> String {
    let resp = app
        .clone()
        .oneshot(post_json(
            "/auth/register",
            json!({
                "username": username,
                "email": email,
                "password": password,
            }),
        ))
        .await
        .unwrap();
    response_json(resp).await["access_token"]
        .as_str()
        .unwrap()
        .to_string()
}

pub async fn create_post(app: &Router, token: &str, lat: f64, lng: f64) -> String {
    let resp = app
        .clone()
        .oneshot(authed_post(
            "/posts",
            json!({
                "body": "a test post",
                "lat": lat,
                "lng": lng,
                "post_type": "text_only",
            }),
            token,
        ))
        .await
        .unwrap();
    response_json(resp).await["id"]
        .as_str()
        .unwrap()
        .to_string()
}
