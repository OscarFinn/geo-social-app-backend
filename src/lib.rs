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
    http::{Method, header},
    routing::get,
};
use state::AppState;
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
        .with_state(state)
        .merge(Scalar::with_url("/api", api))
        .layer(cors)
        // gzip responses: the Flutter client sends Accept-Encoding: gzip and
        // decodes it natively, so this shrinks the points payload with no client
        // work. Outermost so it compresses the final bytes; the default predicate
        // skips tiny (<32B) and already-encoded responses.
        .layer(CompressionLayer::new())
}
