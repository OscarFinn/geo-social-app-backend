mod helpers;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use backend::build_app;
use sqlx::PgPool;
use tower::ServiceExt;

use helpers::{get, response_json, test_state};

#[sqlx::test]
async fn health_returns_200(pool: PgPool) {
    let state = test_state(pool);
    let expected_db = state.config.db_kind.as_str();
    let app = build_app(state);

    let resp = app.oneshot(get("/health")).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["db"].as_str(), Some(expected_db));
}

/// `/map` responses carry the `Server-Timing` header the client uses to separate
/// server work from network time. The initial (`inner == 0`) call emits every
/// phase — `friends`, `near`, `far` — ahead of `total`.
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
    for metric in ["friends;dur=", "near;dur=", "far;dur=", "total;dur="] {
        assert!(
            timing.contains(metric),
            "expected {metric} in server-timing: {timing}"
        );
    }
}

/// Per-phase timings must survive the `CompressionLayer` between the handler that
/// attaches them and the middleware that reads them back out of the response
/// extensions — so a gzip-negotiated request still gets the full split.
#[sqlx::test]
async fn map_server_timing_survives_gzip(pool: PgPool) {
    let app = build_app(test_state(pool));

    let req = Request::builder()
        .method("GET")
        .uri("/map?lat=51.5&lng=-0.1")
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let timing = resp
        .headers()
        .get("server-timing")
        .expect("server-timing header present on gzip /map")
        .to_str()
        .unwrap();
    assert!(
        timing.contains("near;dur="),
        "phase timings lost across compression: {timing}"
    );
}

/// Band calls (`inner > 0`) skip the far grid, so they omit the `far` metric while
/// still reporting `friends`, `near`, and `total`.
#[sqlx::test]
async fn map_band_call_omits_far_timing(pool: PgPool) {
    let app = build_app(test_state(pool));

    let resp = app
        .oneshot(get("/map?lat=51.5&lng=-0.1&inner=100"))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let timing = resp
        .headers()
        .get("server-timing")
        .expect("server-timing header present on band /map")
        .to_str()
        .unwrap();
    assert!(
        !timing.contains("far;dur="),
        "band call must not report far timing: {timing}"
    );
    assert!(timing.contains("near;dur=") && timing.contains("total;dur="));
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
