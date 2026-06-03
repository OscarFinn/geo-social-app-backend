pub mod auth;
pub mod comments;
pub mod common;
pub mod config;
pub mod error;
pub mod posts;
pub mod social;
pub mod state;
pub mod users;

use axum::{http::{header, Method}, Router};
use state::AppState;
use tower_http::cors::{Any, CorsLayer};

pub fn build_app(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS, Method::PATCH])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    Router::new()
        .merge(auth::routes::routes())
        .merge(posts::routes::routes())
        .merge(comments::routes::routes())
        .merge(users::routes::routes())
        .merge(social::routes::routes())
        .layer(cors)
        .with_state(state)
}
