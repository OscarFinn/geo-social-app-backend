mod helpers;

use axum::http::StatusCode;
use backend::build_app;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{get, test_state};

#[sqlx::test]
async fn health_returns_200(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app.oneshot(get("/health")).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
}

/// `/map` responses carry the `Server-Timing` header the client uses to separate
/// server work from network time.
#[sqlx::test]
async fn map_carries_server_timing(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app.oneshot(get("/map?lat=51.5&lng=-0.1")).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let timing = resp
        .headers()
        .get("server-timing")
        .expect("server-timing header present on /map")
        .to_str()
        .unwrap();
    assert!(
        timing.starts_with("total;dur="),
        "unexpected server-timing value: {timing}"
    );
}

/// The timer is scoped to `/map`: non-map responses must not broadcast a clean
/// server-side timer, which would sharpen a timing probe against auth or any
/// secret-dependent path.
#[sqlx::test]
async fn non_map_omits_server_timing(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app.oneshot(get("/health")).await.unwrap();

    assert!(
        resp.headers().get("server-timing").is_none(),
        "server-timing must not appear off the /map family"
    );
}
