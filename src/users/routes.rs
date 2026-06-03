use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use uuid::Uuid;
use crate::{
    auth::middleware::AuthUser,
    error::AppError,
    posts::{db::get_user_posts_in_range, models::Post},
    state::AppState,
};
use super::{
    db::{get_me, get_user_profile, search_users, update_me},
    models::{MeProfile, UpdateMeRequest, UserCard, UserPostsQuery, UserProfile, UserSearchQuery},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/me", get(me).patch(patch_me))
        .route("/users/search", get(search))
        .route("/users/{id}", get(profile))
        .route("/users/{id}/posts", get(user_posts))
}

async fn me(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<MeProfile>, AppError> {
    Ok(Json(get_me(&state.pool, auth.user_id).await?))
}

async fn patch_me(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<UpdateMeRequest>,
) -> Result<Json<MeProfile>, AppError> {
    if let Some(dn) = body.display_name.as_deref() {
        if dn.trim().len() > 50 {
            return Err(AppError::BadRequest("display_name cannot exceed 50 characters".into()));
        }
    }
    if let Some(b) = body.bio.as_deref() {
        if b.trim().len() > 300 {
            return Err(AppError::BadRequest("bio cannot exceed 300 characters".into()));
        }
    }
    if let Some(url) = body.avatar_url.as_deref() {
        if url.len() > 500 {
            return Err(AppError::BadRequest("avatar_url cannot exceed 500 characters".into()));
        }
        // TODO: validate avatar_url origin once media flow lands
    }
    Ok(Json(update_me(&state.pool, auth.user_id, &body).await?))
}

async fn search(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<UserSearchQuery>,
) -> Result<Json<Vec<UserCard>>, AppError> {
    Ok(Json(search_users(&state.pool, auth.user_id, &params.q, 20).await?))
}

async fn profile(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<UserProfile>, AppError> {
    Ok(Json(get_user_profile(&state.pool, auth.user_id, id).await?))
}

async fn user_posts(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(params): Query<UserPostsQuery>,
) -> Result<Json<Vec<Post>>, AppError> {
    if params.lat < -90.0 || params.lat > 90.0 {
        return Err(AppError::BadRequest("lat must be between -90 and 90".into()));
    }
    if params.lng < -180.0 || params.lng > 180.0 {
        return Err(AppError::BadRequest("lng must be between -180 and 180".into()));
    }
    Ok(Json(get_user_posts_in_range(
        &state.pool, auth.user_id, id, params.lat, params.lng, params.limit, params.offset,
    ).await?))
}
