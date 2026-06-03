use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get},
    Json, Router,
};
use uuid::Uuid;
use crate::{
    auth::middleware::AuthUser,
    common::IdResponse,
    error::AppError,
    state::AppState,
};
use super::{
    db::{delete_comment, get_comments_for_post, insert_comment},
    models::{Comment, CreateCommentRequest},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/posts/{id}/comments", get(list_comments).post(create_comment))
        .route("/comments/{id}", delete(delete_comment_handler))
}

async fn list_comments(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(post_id): Path<Uuid>,
) -> Result<Json<Vec<Comment>>, AppError> {
    let comments = get_comments_for_post(&state.pool, post_id, auth.user_id).await?;
    Ok(Json(comments))
}

async fn create_comment(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(post_id): Path<Uuid>,
    Json(body): Json<CreateCommentRequest>,
) -> Result<Json<IdResponse>, AppError> {
    if body.body.is_empty() {
        return Err(AppError::BadRequest("body cannot be empty".into()));
    }
    if body.body.chars().count() > 500 {
        return Err(AppError::BadRequest("body cannot exceed 500 characters".into()));
    }
    let comment_id = insert_comment(&state.pool, post_id, auth.user_id, &body.body).await?;
    Ok(Json(IdResponse { id: comment_id }))
}

async fn delete_comment_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(comment_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_comment(&state.pool, comment_id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
