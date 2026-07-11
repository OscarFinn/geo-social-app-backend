pub mod auth;
pub mod codec;
pub mod comments;
pub mod common;
pub mod config;
pub mod error;
pub mod geo;
pub mod map;
pub mod media;
pub mod posts;
pub mod social;
pub mod state;
#[cfg(test)]
pub(crate) mod test_support;
pub mod users;

use axum::{
    Json, Router,
    extract::Request,
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use state::AppState;
use std::time::Instant;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};
use utoipa_axum::router::OpenApiRouter;
use utoipa_scalar::{Scalar, Servable};

pub fn build_app(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::DELETE,
            Method::OPTIONS,
            Method::PATCH,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let (router, api) = OpenApiRouter::new()
        .merge(auth::routes::routes())
        .merge(posts::routes::routes())
        .merge(map::routes::routes())
        .merge(comments::routes::routes())
        .merge(users::routes::routes())
        .merge(social::routes::routes())
        .merge(media::routes::routes())
        .split_for_parts();

    let api_clone = api.clone();
    router
        .route("/api.json", get(move || async move { Json(api_clone) }))
        // Bare liveness probe: empty 200, no auth, no DB. Kept deliberately
        // minimal so a client can use its round-trip time as a network-floor
        // baseline, isolated from any server-side work.
        .route("/health", get(|| async { StatusCode::OK }))
        .with_state(state)
        .merge(Scalar::with_url("/api", api))
        .layer(cors)
        // gzip responses: the Flutter client sends Accept-Encoding: gzip and
        // decodes it natively, so this shrinks the points payload with no client
        // work. Compresses the final bytes; the default predicate skips tiny
        // (<32B) and already-encoded responses.
        .layer(CompressionLayer::new())
        // Outermost so its timer wraps compression too: the client subtracts this
        // from its observed round-trip to separate server work from the network.
        .layer(middleware::from_fn(server_timing))
}

/// Stamp `/map` responses with `Server-Timing: total;dur=<ms>` — the wall-clock
/// time the server held the request, from arrival through to the fully-compressed
/// response. Sits outside `CompressionLayer` so gzip time is counted as server
/// work rather than leaking into the client's transfer estimate. The client pairs
/// this with its own observed round-trip and a `/health` baseline to tell a slow
/// server apart from a slow network, and sizes its map bands accordingly.
///
/// Only the `/map` family emits it. Those timings are meant to be client-visible
/// and branch on nothing secret; withholding it elsewhere avoids handing a clean,
/// network-noise-free server timer to a timing probe against auth or any other
/// secret-dependent path.
async fn server_timing(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let emit = path == "/map" || path.starts_with("/map/");

    let start = Instant::now();
    let mut res = next.run(req).await;
    if emit {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        if let Ok(value) = format!("total;dur={ms:.1}").parse() {
            res.headers_mut().insert("server-timing", value);
        }
    }
    res
}
