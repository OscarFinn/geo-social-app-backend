use super::{
    db::{
        accept_friend_request, delete_friend_request, list_friends, list_incoming_requests,
        list_outgoing_requests, send_friend_request, unfriend,
    },
    models::{FriendRequestBody, FriendRequestResult, FriendRequestView},
};
use crate::{
    auth::middleware::AuthUser, error::AppError, state::AppState, users::models::UserCard,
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
        .routes(routes!(send_request))
        .routes(routes!(incoming_requests))
        .routes(routes!(outgoing_requests))
        .routes(routes!(accept_request))
        .routes(routes!(decline_or_cancel))
        .routes(routes!(friends_list))
        .routes(routes!(unfriend_handler))
}

/// Send a friend request to another user. Requires bearer token.
#[utoipa::path(
    post,
    path = "/friend-requests",
    tag = "Social",
    request_body = FriendRequestBody,
    responses(
        (status = 200, description = "Request sent; returns new relationship state", body = FriendRequestResult),
        (status = 400, description = "Invalid input"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn send_request(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<FriendRequestBody>,
) -> Result<Json<FriendRequestResult>, AppError> {
    let result = send_friend_request(&state.pool, auth.user_id, body.addressee_id).await?;
    Ok(Json(result))
}

/// List incoming (pending) friend requests. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/friend-requests/incoming",
    tag = "Social",
    responses(
        (status = 200, description = "Incoming requests", body = Vec<FriendRequestView>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn incoming_requests(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<FriendRequestView>>, AppError> {
    let mut requests = list_incoming_requests(&state.pool, auth.user_id).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    requests.iter_mut().for_each(|r| r.sign_media(secret));
    Ok(Json(requests))
}

/// List outgoing (pending) friend requests. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/friend-requests/outgoing",
    tag = "Social",
    responses(
        (status = 200, description = "Outgoing requests", body = Vec<FriendRequestView>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn outgoing_requests(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<FriendRequestView>>, AppError> {
    let mut requests = list_outgoing_requests(&state.pool, auth.user_id).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    requests.iter_mut().for_each(|r| r.sign_media(secret));
    Ok(Json(requests))
}

/// Accept a pending friend request. Requires bearer token.
#[utoipa::path(
    post,
    path = "/friend-requests/{id}/accept",
    tag = "Social",
    params(("id" = Uuid, Path, description = "Friend request ID")),
    responses(
        (status = 204, description = "Accepted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Request not found"),
    )
)]
async fn accept_request(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    accept_friend_request(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Decline an incoming request or cancel an outgoing one. Requires bearer token.
#[utoipa::path(
    delete,
    path = "/friend-requests/{id}",
    tag = "Social",
    params(("id" = Uuid, Path, description = "Friend request ID")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Request not found"),
    )
)]
async fn decline_or_cancel(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_friend_request(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List the caller's current friends. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/friends",
    tag = "Social",
    responses(
        (status = 200, description = "Friends list", body = Vec<UserCard>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn friends_list(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<UserCard>>, AppError> {
    let mut friends = list_friends(&state.pool, auth.user_id).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    friends.iter_mut().for_each(|f| f.sign_media(secret));
    Ok(Json(friends))
}

/// Remove a friend. Requires bearer token.
#[utoipa::path(
    delete,
    path = "/me/friends/{user_id}",
    tag = "Social",
    params(("user_id" = Uuid, Path, description = "User ID to unfriend")),
    responses(
        (status = 204, description = "Unfriended"),
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Not friends"),
    )
)]
async fn unfriend_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(friend_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    unfriend(&state.pool, auth.user_id, friend_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
