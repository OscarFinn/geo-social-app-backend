use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
    Json, Router,
};
use uuid::Uuid;
use crate::{
    auth::middleware::AuthUser,
    error::AppError,
    state::AppState,
    users::models::UserCard,
};
use super::{
    db::{
        accept_friend_request, delete_friend_request, list_friends, list_incoming_requests,
        list_outgoing_requests, send_friend_request, unfriend,
    },
    models::{FriendRequestBody, FriendRequestResult, FriendRequestView},
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/friend-requests", post(send_request))
        .route("/me/friend-requests/incoming", get(incoming_requests))
        .route("/me/friend-requests/outgoing", get(outgoing_requests))
        .route("/friend-requests/{id}/accept", post(accept_request))
        .route("/friend-requests/{id}", delete(decline_or_cancel))
        .route("/me/friends", get(friends_list))
        .route("/me/friends/{user_id}", delete(unfriend_handler))
}

async fn send_request(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<FriendRequestBody>,
) -> Result<Json<FriendRequestResult>, AppError> {
    let result = send_friend_request(&state.pool, auth.user_id, body.addressee_id).await?;
    Ok(Json(result))
}

async fn incoming_requests(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<FriendRequestView>>, AppError> {
    Ok(Json(list_incoming_requests(&state.pool, auth.user_id).await?))
}

async fn outgoing_requests(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<FriendRequestView>>, AppError> {
    Ok(Json(list_outgoing_requests(&state.pool, auth.user_id).await?))
}

async fn accept_request(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    accept_friend_request(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decline_or_cancel(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_friend_request(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn friends_list(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<UserCard>>, AppError> {
    Ok(Json(list_friends(&state.pool, auth.user_id).await?))
}

async fn unfriend_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(friend_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    unfriend(&state.pool, auth.user_id, friend_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
