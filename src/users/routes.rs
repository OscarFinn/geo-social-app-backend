use super::{
    db::{get_me, get_user_profile, search_users, update_me},
    models::{MeProfile, UpdateMeRequest, UserCard, UserPostsQuery, UserProfile, UserSearchQuery},
};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::validate_coords,
    error::AppError,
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
    Ok(Json(get_me(&state.pool, auth.user_id).await?))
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
    // TODO: validate avatar_url origin once media flow lands
    if let Some(url) = body.avatar_url.as_deref()
        && url.chars().count() > 500
    {
        return Err(AppError::BadRequest(
            "avatar_url cannot exceed 500 characters".into(),
        ));
    }

    // Capture the previous avatar before mutating, but only when the request actually
    // touches the avatar field — an absent field leaves it unchanged, so there's nothing
    // to clean up.
    let previous_avatar = if body.avatar_url.is_some() {
        get_me(&state.pool, auth.user_id).await?.avatar_url
    } else {
        None
    };

    let profile = update_me(&state.pool, auth.user_id, &body).await?;

    // If the avatar was replaced or cleared, delete the now-unreferenced object
    // (best-effort; no-op for an externally-hosted or unchanged URL).
    if previous_avatar.as_deref() != profile.avatar_url.as_deref() {
        crate::media::delete::delete_media_by_url(&state, previous_avatar.as_deref()).await;
    }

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
    Ok(Json(
        search_users(&state.pool, caller, &params.q, 20).await?,
    ))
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
    Ok(Json(get_user_profile(&state.pool, caller, id).await?))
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
    Ok(Json(
        get_user_posts_in_range(
            &state.pool,
            caller,
            id,
            params.lat,
            params.lng,
            params.limit,
            params.offset,
        )
        .await?,
    ))
}
