use axum::{
    extract::State,
    routing::get,
    Json, Router,
};
use crate::{
    auth::middleware::AuthUser,
    error::AppError,
    state::AppState,
};
use super::{
    db::{get_me, update_me},
    models::{MeProfile, UpdateMeRequest},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/me", get(me).patch(patch_me))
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
