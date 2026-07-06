use super::{
    db::{delete_comment, get_comments_for_post, insert_comment},
    models::{Comment, CreateCommentRequest},
};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::IdResponse,
    error::AppError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_comments, create_comment))
        .routes(routes!(delete_comment_handler))
}

/// List all comments on a post. Open to guests, gated by post visibility — a guest gets the
/// comments only if the post is public (otherwise 404, same as for an out-of-scope user).
#[utoipa::path(
    get,
    path = "/posts/{id}/comments",
    tag = "Comments",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 200, description = "Comment list", body = Vec<Comment>),
        (status = 401, description = "Malformed or expired token"),
        (status = 404, description = "Post not found or not visible"),
    )
)]
async fn list_comments(
    State(state): State<AppState>,
    caller: Caller,
    Path(post_id): Path<Uuid>,
) -> Result<Json<Vec<Comment>>, AppError> {
    let comments = get_comments_for_post(&state.pool, post_id, caller).await?;
    Ok(Json(comments))
}

/// Add a comment to a post. Requires bearer token.
#[utoipa::path(
    post,
    path = "/posts/{id}/comments",
    tag = "Comments",
    params(("id" = Uuid, Path, description = "Post ID")),
    request_body = CreateCommentRequest,
    responses(
        (status = 200, description = "Comment created", body = IdResponse),
        (status = 400, description = "Invalid input"),
        (status = 401, description = "Unauthorized"),
    )
)]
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
        return Err(AppError::BadRequest(
            "body cannot exceed 500 characters".into(),
        ));
    }
    let comment_id = insert_comment(&state.pool, post_id, auth.user_id, &body.body).await?;
    Ok(Json(IdResponse { id: comment_id }))
}

/// Delete a comment. Requires bearer token; caller must own the comment.
#[utoipa::path(
    delete,
    path = "/comments/{id}",
    tag = "Comments",
    params(("id" = Uuid, Path, description = "Comment ID")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn delete_comment_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(comment_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_comment(&state.pool, comment_id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
