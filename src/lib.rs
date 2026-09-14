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
    extract::{Request, State},
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use map::MapPhaseTimings;
use serde::Serialize;
use state::AppState;
use std::fmt::Write as _;
use std::time::Instant;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use utoipa_axum::router::OpenApiRouter;
use utoipa_scalar::{Scalar, Servable};

pub fn build_app(state: AppState) -> Router {
    // The only browser client is the Scalar docs page, which is same-origin and
    // never preflights. This list exists to refuse every other site.
    let cors = CorsLayer::new()
        .allow_origin([HeaderValue::from_static("https://api.joinpatina.app")])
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
        // Liveness probe: 200 with {"db":"prod"|"dev"}, no auth, no DB query — the
        // kind is derived once from DATABASE_URL at startup and read back off
        // state. Cheap enough for a client to use its round-trip time as a
        // network-floor baseline.
        .route("/health", get(health))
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

#[derive(Serialize)]
struct HealthResponse {
    db: &'static str,
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        db: state.config.db_kind.as_str(),
    })
}

/// Stamp `/map` responses with a `Server-Timing` header. `total;dur=<ms>` is the
/// wall-clock time the server held the request, from arrival through to the
/// fully-compressed response — this layer sits outside `CompressionLayer` so gzip
/// counts as server work rather than leaking into the client's transfer estimate.
///
/// When a handler attaches [`MapPhaseTimings`] it also emits the per-phase split
/// ahead of `total`: `friends` (friend prefetch) and `near` (near-disc query) on
/// every call, plus `far` (far-grid aggregation) on the initial `inner == 0` call
/// that carries the far layer. The client bands off `near` — the cost that repeats
/// on each expansion — and treats `far` as the one-time tax the first call pays.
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
        let mut header = String::new();
        if let Some(t) = res.extensions().get::<MapPhaseTimings>().copied() {
            let _ = write!(
                header,
                "friends;dur={:.1}, near;dur={:.1}, ",
                t.friends_ms, t.near_ms
            );
            if let Some(far_ms) = t.far_ms {
                let _ = write!(header, "far;dur={far_ms:.1}, ");
            }
        }
        let _ = write!(header, "total;dur={ms:.1}");
        if let Ok(value) = header.parse() {
            res.headers_mut().insert("server-timing", value);
        }
    }
    res
}
