use super::{
    db::{
        MAP_FAR_RADIUS_M, READABLE_RADIUS_M, apply_vote, delete_post, edit_post, fetch_friend_ids,
        get_map_far, get_map_far_delta, get_map_near, get_map_near_delta, get_map_stats,
        get_my_deleted_posts, get_my_drafts, get_my_posts, get_post_by_id, get_post_images_by_ids,
        get_post_stats, get_posts_by_ids, hard_delete_post, insert_post, publish_draft,
        remove_vote, restore_post,
    },
    geo::{cell_id_to_u64, lat_lng_to_cells},
    models::{
        CreatePostRequest, DeletedPostSummary, EditPostRequest, GetPostQuery, MAX_BY_IDS,
        MAX_POINT_IMAGES, MapDeltaQuery, MapQuery, MapStatsQuery, MyPostsQuery, Post, PostImage,
        PostImagesRequest, PostImagesResponse, PostStats, PostsByIdsRequest, PostsByIdsResponse,
        StatsQuery, VoteRequest,
    },
    points_codec::{FarCell, encode_map, encode_map_delta, encode_map_stats},
};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::{IdResponse, validate_coords},
    error::AppError,
    media::models::{SignedMedia, validate_post_image_key},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(create_post))
        .routes(routes!(stats))
        .routes(routes!(map))
        .routes(routes!(map_delta))
        .routes(routes!(map_stats))
        .routes(routes!(posts_by_ids))
        .routes(routes!(point_images))
        .routes(routes!(get_post, delete_post_handler, edit_post_handler))
        .routes(routes!(vote, unvote))
        .routes(routes!(publish_draft_handler))
        .routes(routes!(restore_post_handler))
        .routes(routes!(permanent_delete_post))
        .routes(routes!(my_posts))
        .routes(routes!(my_deleted_posts))
        .routes(routes!(my_drafts))
}

/// Create a new post (or save as draft). Requires bearer token.
#[utoipa::path(
    post,
    path = "/posts",
    tag = "Posts",
    request_body = CreatePostRequest,
    responses(
        (status = 200, description = "Post created", body = IdResponse),
        (status = 400, description = "Invalid input"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn create_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreatePostRequest>,
) -> Result<Json<IdResponse>, AppError> {
    validate_coords(body.lat, body.lng)?;
    if body.publish && body.body.trim().is_empty() {
        return Err(AppError::BadRequest("body cannot be empty".into()));
    }
    if body.body.chars().count() > 1000 {
        return Err(AppError::BadRequest(
            "body cannot exceed 1000 characters".into(),
        ));
    }
    if let Some(key) = body.image_key.as_deref() {
        validate_post_image_key(key)?;
    }
    let post_id = insert_post(
        &state.pool,
        auth.user_id,
        &body.body,
        body.lat,
        body.lng,
        body.image_key.as_deref(),
        body.post_type,
        body.visibility,
        body.publish,
    )
    .await?;
    Ok(Json(IdResponse { id: post_id }))
}

/// Bulk engagement stats for a set of posts (votes, comment counts). Open to guests; a guest's
/// `user_vote` is always null.
#[utoipa::path(
    get,
    path = "/posts/stats",
    tag = "Posts",
    params(StatsQuery),
    responses(
        (status = 200, description = "Stats per post", body = Vec<PostStats>),
        (status = 400, description = "Invalid post IDs"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn stats(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<StatsQuery>,
) -> Result<Json<Vec<PostStats>>, AppError> {
    let ids: Vec<uuid::Uuid> = params
        .ids
        .split(',')
        .map(|s| {
            s.trim()
                .parse()
                .map_err(|_| AppError::BadRequest(format!("invalid id '{s}'")))
        })
        .collect::<Result<_, _>>()?;
    let result = get_post_stats(&state.pool, &ids, caller).await?;
    Ok(Json(result))
}

/// Get a single post by ID (caller must be within 500 m, or be the author). Open to guests, who
/// can read public posts within range only.
#[utoipa::path(
    get,
    path = "/posts/{id}",
    tag = "Posts",
    params(
        ("id" = Uuid, Path, description = "Post ID"),
        GetPostQuery,
    ),
    responses(
        (status = 200, description = "Post", body = Post),
        (status = 401, description = "Malformed or expired token"),
        (status = 404, description = "Not found or outside readable radius"),
    )
)]
async fn get_post(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<Uuid>,
    Query(params): Query<GetPostQuery>,
) -> Result<Json<Post>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let mut post = get_post_by_id(&state.pool, id, caller, params.lat, params.lng).await?;
    post.sign_media(state.config.media_signing_secret.as_bytes());
    Ok(Json(post))
}

/// Soft-delete a post (recoverable within 30 days). Requires bearer token; caller must own the post.
#[utoipa::path(
    delete,
    path = "/posts/{id}",
    tag = "Posts",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 204, description = "Soft-deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn delete_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_post(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Edit a post's body or visibility. Requires bearer token; caller must own the post.
#[utoipa::path(
    patch,
    path = "/posts/{id}",
    tag = "Posts",
    params(("id" = Uuid, Path, description = "Post ID")),
    request_body = EditPostRequest,
    responses(
        (status = 204, description = "Updated"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn edit_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<EditPostRequest>,
) -> Result<StatusCode, AppError> {
    edit_post(&state.pool, id, auth.user_id, &body).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Cast an up or down vote on a post. Requires bearer token.
#[utoipa::path(
    post,
    path = "/posts/{id}/vote",
    tag = "Votes",
    params(("id" = Uuid, Path, description = "Post ID")),
    request_body = VoteRequest,
    responses(
        (status = 204, description = "Vote recorded"),
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Not found"),
    )
)]
async fn vote(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<VoteRequest>,
) -> Result<StatusCode, AppError> {
    apply_vote(&state.pool, id, auth.user_id, body.direction.as_str()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the caller's vote from a post. Requires bearer token.
#[utoipa::path(
    delete,
    path = "/posts/{id}/vote",
    tag = "Votes",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 204, description = "Vote removed"),
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Not found"),
    )
)]
async fn unvote(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    remove_vote(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Restore a soft-deleted post within the 30-day window. Requires bearer token; caller must own the post.
#[utoipa::path(
    post,
    path = "/posts/{id}/restore",
    tag = "Posts",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 204, description = "Restored"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn restore_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    restore_post(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Permanently delete a post (irreversible). Requires bearer token; caller must own the post.
#[utoipa::path(
    delete,
    path = "/posts/{id}/permanent",
    tag = "Posts",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 204, description = "Permanently deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn permanent_delete_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let image_key = hard_delete_post(&state.pool, id, auth.user_id).await?;
    // The row is gone regardless; deleting the backing object is best-effort and a
    // failure is reconciled by the cleanup pass rather than failing the request.
    crate::media::delete::delete_media_by_key(&state, image_key.as_deref()).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Publish a draft post, making it live. Requires bearer token; caller must own the post.
#[utoipa::path(
    post,
    path = "/posts/{id}/publish",
    tag = "Posts",
    params(("id" = Uuid, Path, description = "Post ID")),
    responses(
        (status = 200, description = "Published", body = IdResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found"),
    )
)]
async fn publish_draft_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<IdResponse>, AppError> {
    let post_id = publish_draft(&state.pool, id, auth.user_id).await?;
    Ok(Json(IdResponse { id: post_id }))
}

/// List the caller's own published posts. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/posts",
    tag = "Posts",
    params(MyPostsQuery),
    responses(
        (status = 200, description = "Own posts", body = Vec<Post>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn my_posts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<MyPostsQuery>,
) -> Result<Json<Vec<Post>>, AppError> {
    let mut posts = get_my_posts(&state.pool, auth.user_id, params.limit, params.offset).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    posts.iter_mut().for_each(|p| p.sign_media(secret));
    Ok(Json(posts))
}

/// List the caller's soft-deleted posts still within the restore window. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/posts/deleted",
    tag = "Posts",
    responses(
        (status = 200, description = "Deleted post summaries", body = Vec<DeletedPostSummary>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn my_deleted_posts(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<DeletedPostSummary>>, AppError> {
    let mut posts = get_my_deleted_posts(&state.pool, auth.user_id).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    posts.iter_mut().for_each(|p| p.sign_media(secret));
    Ok(Json(posts))
}

/// List the caller's draft posts. Requires bearer token.
#[utoipa::path(
    get,
    path = "/me/drafts",
    tag = "Posts",
    responses(
        (status = 200, description = "Draft posts", body = Vec<Post>),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn my_drafts(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<Post>>, AppError> {
    let mut posts = get_my_drafts(&state.pool, auth.user_id).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    posts.iter_mut().for_each(|p| p.sign_media(secret));
    Ok(Json(posts))
}

/// Hydrate a client-chosen page of post IDs into full posts. Enforces the 500 m geofence;
/// own posts are returned regardless of distance. IDs that are no longer readable are
/// silently dropped. Open to guests (public posts in range only).
#[utoipa::path(
    post,
    path = "/posts/by-ids",
    tag = "Posts",
    request_body = PostsByIdsRequest,
    responses(
        (status = 200, description = "Readable posts for the given IDs", body = PostsByIdsResponse),
        (status = 400, description = "Too many IDs or invalid coords"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn posts_by_ids(
    State(state): State<AppState>,
    caller: Caller,
    Json(mut body): Json<PostsByIdsRequest>,
) -> Result<Json<PostsByIdsResponse>, AppError> {
    validate_coords(body.lat, body.lng)?;
    if body.ids.len() > MAX_BY_IDS {
        return Err(AppError::BadRequest(format!(
            "ids must not exceed {MAX_BY_IDS}"
        )));
    }
    body.ids.sort_unstable();
    body.ids.dedup();
    let mut posts = get_posts_by_ids(&state.pool, &body.ids, body.lat, body.lng, caller).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    posts.iter_mut().for_each(|p| p.sign_media(secret));
    Ok(Json(PostsByIdsResponse { posts }))
}

/// Batch signed images for a set of point ids — the cluster-leader thumbnails. Enforces
/// the same 500 m geofence + visibility as /posts/by-ids (own posts regardless of
/// distance); ids without an image or no longer readable are silently dropped. Open
/// to guests (public posts in range only).
#[utoipa::path(
    post,
    path = "/posts/images",
    tag = "Posts",
    request_body = PostImagesRequest,
    responses(
        (status = 200, description = "Signed images for readable image posts", body = PostImagesResponse),
        (status = 400, description = "Too many ids or invalid coords"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn point_images(
    State(state): State<AppState>,
    caller: Caller,
    Json(mut body): Json<PostImagesRequest>,
) -> Result<Json<PostImagesResponse>, AppError> {
    validate_coords(body.lat, body.lng)?;
    if body.ids.len() > MAX_POINT_IMAGES {
        return Err(AppError::BadRequest(format!(
            "ids must not exceed {MAX_POINT_IMAGES}"
        )));
    }
    body.ids.sort_unstable();
    body.ids.dedup();
    let rows = get_post_images_by_ids(&state.pool, &body.ids, body.lat, body.lng, caller).await?;
    let secret = state.config.media_signing_secret.as_bytes();
    let images = rows
        .into_iter()
        .map(|(id, key)| PostImage {
            id,
            image: SignedMedia::sign(key, secret),
        })
        .collect();
    Ok(Json(PostImagesResponse { images }))
}

/// Unified map-state full load: the near (readable-disc) point layer plus the far (abstract
/// pulse/patina) cell layer, from one position and one snapshot. Encoded as a tagged-section
/// binary payload (version 4) — see [`encode_map`]. Open to guests.
///
/// Filtering (`from`/`to`/months`/`friends_only`) is deliberately out of scope here — `MapQuery`
/// carries none of it, so both the near query and the far aggregation always run unfiltered.
///
/// `inner == 0` (the initial call) fetches and sends the full far grid — the plain `MAP_FAR_RADIUS_M`
/// covering, with no server-side dedup against the near disc. `inner > 0` (an expansion call) sends
/// near points only, no far section; the client owns masking the near/far seam itself.
#[utoipa::path(
    get,
    path = "/map",
    tag = "Posts",
    params(MapQuery),
    responses(
        (status = 200, description = "Near points + far cells (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    let outer = params
        .outer
        .unwrap_or(READABLE_RADIUS_M)
        .min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest(
            "inner must be >= 0 and < outer".into(),
        ));
    }

    // One friend prefetch shared across both layers — get_map_near and get_map_far each take the
    // id list instead of re-deriving it from the caller. Filtering is parked: the near query and
    // far aggregation are always unfiltered.
    let friends = fetch_friend_ids(&state.pool, caller).await?;

    let (mut near, snapshot_at) = get_map_near(
        &state.pool,
        params.lat,
        params.lng,
        inner,
        outer,
        caller,
        &friends,
    )
    .await?;

    let far = if inner == 0.0 {
        let far_cell_strs = lat_lng_to_cells(
            params.lat,
            params.lng,
            h3o::Resolution::Nine,
            MAP_FAR_RADIUS_M,
        )?;

        let by_cell = get_map_far(&state.pool, &far_cell_strs, &friends).await?;
        let cells = by_cell
            .into_iter()
            .map(|(cell, agg)| {
                Ok(FarCell {
                    cell_id: cell_id_to_u64(&cell)?,
                    pulse: agg.pulse,
                    patina: agg.patina,
                    friend_ids: agg.friend_ids,
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;
        Some(cells)
    } else {
        None
    };

    let bytes = encode_map(params.lat, params.lng, snapshot_at, &mut near, far);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

/// Unified map-state delta: near-point and far-cell changes since the client's last snapshot,
/// encoded as a tagged-section binary payload (version 5) — see [`encode_map_delta`]. Open to guests.
///
/// A refresh is a banded sweep. The first call (`inner == 0`) carries the movement removals plus the
/// far reconciliation (`FAR_CELLS` + `REMOVED_CELLS`); mid-sweep band calls carry near additions
/// only; the anchor call (`outer` at the readable radius) carries the content upserts and tombstones.
/// Filtering is parked, matching `/map`. The client keeps the first call's `base_time` as its next
/// `since`.
#[utoipa::path(
    get,
    path = "/map/delta",
    tag = "Posts",
    params(MapDeltaQuery),
    responses(
        (status = 200, description = "Near + far delta (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map_delta(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapDeltaQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    validate_coords(params.prev_lat, params.prev_lng)?;
    let outer = params
        .outer
        .unwrap_or(READABLE_RADIUS_M)
        .min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest(
            "inner must be >= 0 and < outer".into(),
        ));
    }

    // One friend prefetch shared by both layers.
    let friends = fetch_friend_ids(&state.pool, caller).await?;

    let (mut upserts, mut removed, snapshot_at) = get_map_near_delta(
        &state.pool,
        params.lat,
        params.lng,
        params.prev_lat,
        params.prev_lng,
        inner,
        outer,
        params.since,
        caller,
        &friends,
    )
    .await?;

    // Far reconciliation rides the first (inner == 0) call only.
    let (far, removed_cells) = if inner == 0.0 {
        let (cells, removed_cells) = get_map_far_delta(
            &state.pool,
            params.lat,
            params.lng,
            params.prev_lat,
            params.prev_lng,
            params.since,
            &friends,
        )
        .await?;
        (Some(cells), Some(removed_cells))
    } else {
        (None, None)
    };

    let bytes = encode_map_delta(
        params.lat,
        params.lng,
        snapshot_at,
        &mut upserts,
        removed.as_deref_mut(),
        far,
        removed_cells,
    );
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

/// Unified map-state value-update poll: near score changes plus far pulse/patina/friend
/// reconciliation since the client's last poll, encoded as a tagged-section binary payload
/// (version 6) — see [`encode_map_stats`]. Open to guests.
///
/// This is the frequent stationary poll — it changes *values* under content the client already
/// holds, never *membership* (that's `/map/delta`'s job). Every section is omitted when there's
/// nothing to report, so the common empty poll is a near-minimal response.
#[utoipa::path(
    get,
    path = "/map/stats",
    tag = "Posts",
    params(MapStatsQuery),
    responses(
        (status = 200, description = "Near + far value updates (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map_stats(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapStatsQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;

    let friends = fetch_friend_ids(&state.pool, caller).await?;
    let (mut near, far, removed_cells, snapshot_at) = get_map_stats(
        &state.pool,
        params.lat,
        params.lng,
        params.since,
        caller,
        &friends,
    )
    .await?;

    let bytes = encode_map_stats(&mut near, far, removed_cells, snapshot_at);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}
