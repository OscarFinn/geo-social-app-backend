use axum::{
    extract::{Path, State},
    routing::{delete, get},
    Json, Router,
};
use uuid::Uuid;
use crate::{
    auth::middleware::AuthUser,
    error::AppError,
    state::AppState,
};
use super::{
    db::{delete_comment, get_comments_for_post, insert_comment},
    models::CreateCommentRequest,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/posts/{id}/comments", get(list_comments).post(create_comment))
        .route("/comments/{id}", delete(delete_comment_handler))
}

async fn list_comments(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(post_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    let comments = get_comments_for_post(&state.pool, post_id).await?;
    Ok(Json(serde_json::json!(comments)))
}

async fn create_comment(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(post_id): Path<Uuid>,
    Json(body): Json<CreateCommentRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let comment_id = insert_comment(&state.pool, post_id, auth.user_id, &body.body).await?;
    Ok(Json(serde_json::json!({ "id": comment_id })))
}

async fn delete_comment_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(comment_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, AppError> {
    delete_comment(&state.pool, comment_id, auth.user_id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}
