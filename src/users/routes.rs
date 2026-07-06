use super::{
    db::{get_me, get_user_profile, search_users, update_me},
    models::{MeProfile, UpdateMeRequest, UserCard, UserPostsQuery, UserProfile, UserSearchQuery},
};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::validate_coords,
    error::AppError,
    media::models::validate_avatar_key,
    posts::{db::get_user_posts_in_range, models::Post},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(me, patch_me))
        .routes(routes!(search))
        .routes(routes!(profile))
        .routes(routes!(user_posts))
}

/// Get the authenticated user's own profile. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me",
    tag = "Users",
    responses(
        (status = 200, description = "Own profile", body = MeProfile),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn me(State(state): State<AppState>, auth: AuthUser) -> Result<Json<MeProfile>, AppError> {
    let mut profile = get_me(&state.pool, auth.user_id).await?;
    profile.sign_media(state.config.media_signing_secret.as_bytes());
    Ok(Json(profile))
}

/// Update the authenticated user's profile fields. Requires bearer token.
#[utoipa::path(
    patch,
    path = "/me",
    tag = "Users",
    request_body = UpdateMeRequest,
    responses(
        (status = 200, description = "Updated profile", body = MeProfile),
        (status = 400, description = "Invalid input"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn patch_me(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<UpdateMeRequest>,
) -> Result<Json<MeProfile>, AppError> {
    if let Some(dn) = body.display_name.as_deref()
        && dn.trim().chars().count() > 50
    {
        return Err(AppError::BadRequest(
            "display_name cannot exceed 50 characters".into(),
        ));
    }
    if let Some(b) = body.bio.as_deref()
        && b.trim().chars().count() > 300
    {
        return Err(AppError::BadRequest(
            "bio cannot exceed 300 characters".into(),
        ));
    }
    if let Some(key) = body.avatar_key.as_deref() {
        validate_avatar_key(key)?;
    }

    // Capture the previous avatar key before mutating, but only when the request actually
    // touches the avatar field — an absent field leaves it unchanged, so there's nothing
    // to clean up. Read before signing so this stays the raw key, not a signed token.
    let previous_avatar_key = if body.avatar_key.is_some() {
        get_me(&state.pool, auth.user_id).await?.avatar_key
    } else {
        None
    };

    let mut profile = update_me(&state.pool, auth.user_id, &body).await?;

    // If the avatar was replaced or cleared, delete the now-unreferenced object
    // (best-effort; no-op if unchanged).
    if previous_avatar_key.as_deref() != profile.avatar_key.as_deref() {
        crate::media::delete::delete_media_by_key(&state, previous_avatar_key.as_deref()).await;
    }

    profile.sign_media(state.config.media_signing_secret.as_bytes());
    Ok(Json(profile))
}

/// Search users by username prefix. Open to guests (a guest's own row is not excluded, since
/// there is none).
#[utoipa::path(
    get,
    path = "/users/search",
    tag = "Users",
    params(UserSearchQuery),
    responses(
        (status = 200, description = "Matching users (max 20)", body = Vec<UserCard>),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn search(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<UserSearchQuery>,
) -> Result<Json<Vec<UserCard>>, AppError> {
    let mut users = search_users(&state.pool, caller, &params.q, 20).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    users.iter_mut().for_each(|u| u.sign_media(secret));
    Ok(Json(users))
}

/// Get another user's public profile. Open to guests, who always see `relationship: none`.
#[utoipa::path(
    get,
    path = "/users/{id}",
    tag = "Users",
    params(("id" = Uuid, Path, description = "User ID")),
    responses(
        (status = 200, description = "User profile", body = UserProfile),
        (status = 401, description = "Malformed or expired token"),
        (status = 404, description = "User not found"),
    )
)]
async fn profile(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> Result<Json<UserProfile>, AppError> {
    let mut profile = get_user_profile(&state.pool, caller, id).await?;
    profile.sign_media(state.config.media_signing_secret.as_bytes());
    Ok(Json(profile))
}

/// List a user's posts visible to the caller within 500 m of the caller's position. Open to
/// guests, who see the target's public posts in range only (no own-post exception).
#[utoipa::path(
    get,
    path = "/users/{id}/posts",
    tag = "Users",
    params(
        ("id" = Uuid, Path, description = "User ID"),
        UserPostsQuery,
    ),
    responses(
        (status = 200, description = "Visible posts", body = Vec<Post>),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn user_posts(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
    Query(params): Query<UserPostsQuery>,
) -> Result<Json<Vec<Post>>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let mut posts = get_user_posts_in_range(
        &state.pool,
        caller,
        id,
        params.lat,
        params.lng,
        params.limit,
        params.offset,
    )
    .await?;
    let secret = state.config.media_signing_secret.as_bytes();
    posts.iter_mut().for_each(|p| p.sign_media(secret));
    Ok(Json(posts))
}
