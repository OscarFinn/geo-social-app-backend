pub mod auth;
pub mod comments;
pub mod common;
pub mod config;
pub mod error;
pub mod media;
pub mod posts;
pub mod social;
pub mod state;
pub mod users;

use axum::{http::{header, Method}, routing::get, Json, Router};
use state::AppState;
use tower_http::cors::{Any, CorsLayer};
use utoipa_axum::router::OpenApiRouter;
use utoipa_scalar::{Scalar, Servable};

pub fn build_app(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS, Method::PATCH])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let (router, api) = OpenApiRouter::new()
        .merge(auth::routes::routes())
        .merge(posts::routes::routes())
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
}
