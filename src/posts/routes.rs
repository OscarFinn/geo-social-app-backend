use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    Json,
    response::IntoResponse,
};
use uuid::Uuid;
use utoipa_axum::{router::OpenApiRouter, routes};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::{validate_coords, IdResponse},
    error::AppError,
    state::AppState,
};
use super::{
    db::{
        apply_vote, delete_post, edit_post, get_discovery_changed, get_discovery_clusters,
        get_map_far_cells, get_my_deleted_posts, get_my_drafts, get_my_posts,
        get_post_by_id, get_post_images_by_ids, get_post_points_delta,
        get_post_points_skeleton, get_post_points_stats, get_post_stats, get_posts_by_ids,
        hard_delete_post, insert_post, publish_draft, remove_vote, restore_post,
        MAP_FAR_RADIUS_M, READABLE_RADIUS_M,
    },
    geo::{fully_absorbed_cells, lat_lng_to_cells},
    models::{
        CreatePostRequest, DeletedPostSummary, DiscoveryChangedQuery, DiscoveryChangedResponse,
        DiscoveryQuery, DiscoveryResponse, EditPostRequest, GetPostQuery,
        MapQuery, MyPostsQuery, Post, PostFilter, PostImagesRequest, PostImagesResponse, PostStats,
        PointsChangedQuery, PointsQuery, PointsStatsQuery,
        PostsByIdsRequest, PostsByIdsResponse, MAX_BY_IDS, MAX_POINT_IMAGES,
        StatsQuery, VoteRequest,
    },
    points_codec::{encode_map, encode_points, encode_points_delta, encode_points_stats, FarCell, FarLayer},
};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(create_post))
        .routes(routes!(stats))
        .routes(routes!(discovery))
        .routes(routes!(discovery_changed))
        .routes(routes!(points))
        .routes(routes!(points_changed))
        .routes(routes!(points_stats))
        .routes(routes!(map))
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


fn parse_months(raw: &str) -> Result<Vec<i32>, AppError> {
    raw.split(',')
        .map(|s| {
            let m: i32 = s.trim().parse()
                .map_err(|_| AppError::BadRequest(format!("invalid month '{s}'")))?;
            if m < 1 || m > 12 {
                return Err(AppError::BadRequest(format!("month {m} out of range 1–12")));
            }
            Ok(m)
        })
        .collect()
}

fn build_filter(
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
    months: Option<String>,
) -> Result<PostFilter, AppError> {
    let months = months.as_deref().map(parse_months).transpose()?;
    Ok(PostFilter { from, to, months })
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
        return Err(AppError::BadRequest("body cannot exceed 1000 characters".into()));
    }
    let post_id = insert_post(
        &state.pool,
        auth.user_id,
        &body.body,
        body.lat,
        body.lng,
        body.image_url.as_deref(),
        body.post_type,
        body.visibility,
        body.publish,
    )
    .await?;
    Ok(Json(IdResponse { id: post_id }))
}

/// Discovery clusters — aggregate public + friend post counts per H3 cell (500 m–5 km). Open to
/// guests: a logged-out caller sees the public count only (no friend overlay).
#[utoipa::path(
    get,
    path = "/posts/discovery",
    tag = "Discovery",
    params(DiscoveryQuery),
    responses(
        (status = 200, description = "Cluster list", body = DiscoveryResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn discovery(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<DiscoveryQuery>,
) -> Result<Json<DiscoveryResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (clusters, snapshot_at) = get_discovery_clusters(&state.pool, params.lat, params.lng, &filter, caller).await?;
    Ok(Json(DiscoveryResponse { clusters, snapshot_at }))
}

/// Discovery delta — cells newly in range or whose count changed since the last poll,
/// plus cells that dropped out. Open to guests (public count only).
#[utoipa::path(
    get,
    path = "/posts/discovery/changed",
    tag = "Discovery",
    params(DiscoveryChangedQuery),
    responses(
        (status = 200, description = "Cluster delta", body = DiscoveryChangedResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn discovery_changed(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<DiscoveryChangedQuery>,
) -> Result<Json<DiscoveryChangedResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    validate_coords(params.prev_lat, params.prev_lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (changed, removed_cell_ids, snapshot_at) = get_discovery_changed(
        &state.pool,
        params.lat, params.lng,
        params.prev_lat, params.prev_lng,
        params.since,
        &filter,
        caller,
    ).await?;
    Ok(Json(DiscoveryChangedResponse { changed, removed_cell_ids, snapshot_at }))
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
    let ids: Vec<uuid::Uuid> = params.ids
        .split(',')
        .map(|s| s.trim().parse().map_err(|_| AppError::BadRequest(format!("invalid id '{s}'"))))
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
    let post = get_post_by_id(&state.pool, id, caller, params.lat, params.lng).await?;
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
    let image_url = hard_delete_post(&state.pool, id, auth.user_id).await?;
    // The row is gone regardless; deleting the backing object is best-effort and a
    // failure is reconciled by the cleanup pass rather than failing the request.
    crate::media::delete::delete_media_by_url(&state, image_url.as_deref()).await;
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
    let posts = get_my_posts(&state.pool, auth.user_id, params.limit, params.offset).await?;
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
    let posts = get_my_deleted_posts(&state.pool, auth.user_id).await?;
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
    Ok(Json(get_my_drafts(&state.pool, auth.user_id).await?))
}

/// Full readable-disc point set for client-side clustering, encoded as a compact binary payload.
/// Open to guests (public posts in range; `friends_only` yields an empty set for a guest).
#[utoipa::path(
    get,
    path = "/posts/points",
    tag = "Posts",
    params(PointsQuery),
    responses(
        (status = 200, description = "Full point set (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn points(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<PointsQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let outer = params.outer.unwrap_or(READABLE_RADIUS_M).min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest("inner must be >= 0 and < outer".into()));
    }
    let (mut rows, snapshot_at) = get_post_points_skeleton(
        &state.pool, params.lat, params.lng, inner, outer, &filter, params.friends_only, caller,
    ).await?;
    let bytes = encode_points(&mut rows, params.lat, params.lng, snapshot_at);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

/// Delta update for the readable-disc point set since the last full fetch, encoded as a compact
/// binary payload. Membership additions are restricted to the `(inner, outer]` band; content
/// changes and tombstones are only included on anchor calls (where `outer` reaches the full
/// readable radius). Open to guests.
#[utoipa::path(
    get,
    path = "/posts/points/changed",
    tag = "Posts",
    params(PointsChangedQuery),
    responses(
        (status = 200, description = "Delta update (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn points_changed(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<PointsChangedQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    validate_coords(params.prev_lat, params.prev_lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let outer = params.outer.unwrap_or(READABLE_RADIUS_M).min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest("inner must be >= 0 and < outer".into()));
    }
    let (mut upserts, mut removed_ids, snapshot_at) = get_post_points_delta(
        &state.pool,
        params.lat, params.lng,
        params.prev_lat, params.prev_lng,
        inner, outer,
        params.since,
        &filter,
        params.friends_only,
        caller,
    ).await?;
    let bytes = encode_points_delta(&mut upserts, &mut removed_ids, params.lat, params.lng, snapshot_at);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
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
        return Err(AppError::BadRequest(format!("ids must not exceed {MAX_BY_IDS}")));
    }
    body.ids.sort_unstable();
    body.ids.dedup();
    let posts = get_posts_by_ids(&state.pool, &body.ids, body.lat, body.lng, caller).await?;
    Ok(Json(PostsByIdsResponse { posts }))
}

/// Batch image URLs for a set of point ids — the cluster-leader thumbnails. Enforces
/// the same 500 m geofence + visibility as /posts/by-ids (own posts regardless of
/// distance); ids without an image or no longer readable are silently dropped. Open
/// to guests (public posts in range only).
#[utoipa::path(
    post,
    path = "/posts/images",
    tag = "Posts",
    request_body = PostImagesRequest,
    responses(
        (status = 200, description = "Image URLs for readable image posts", body = PostImagesResponse),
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
        return Err(AppError::BadRequest(format!("ids must not exceed {MAX_POINT_IMAGES}")));
    }
    body.ids.sort_unstable();
    body.ids.dedup();
    let images = get_post_images_by_ids(&state.pool, &body.ids, body.lat, body.lng, caller).await?;
    Ok(Json(PostImagesResponse { images }))
}

/// Score updates for in-range markers since the last poll, encoded as a compact binary payload.
/// Open to guests.
#[utoipa::path(
    get,
    path = "/posts/points/stats",
    tag = "Posts",
    params(PointsStatsQuery),
    responses(
        (status = 200, description = "Score changes (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn points_stats(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<PointsStatsQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (mut stats, snapshot_at) = get_post_points_stats(
        &state.pool, params.lat, params.lng, params.since, &filter, params.friends_only, caller,
    ).await?;
    let bytes = encode_points_stats(&mut stats, snapshot_at);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

/// Unified map-state full load: the near (readable-disc) point layer plus the far (abstract
/// heat/patina) cell layer, from one position and one snapshot. Encoded as a tagged-section
/// binary payload (version 4) — see [`encode_map`]. Open to guests.
///
/// Filtering (`from`/`to`/months`/`friends_only`) is deliberately out of scope here — the near
/// query always runs with an empty filter and `friends_only=false`, and the far aggregation is
/// always unfiltered; see `docs/map_endpoint.md`.
///
/// `inner == 0` (the initial call) fetches the far grid: the cell-set difference between the
/// `MAP_FAR_RADIUS_M` covering and the cells the near disc has already fully absorbed at `outer`.
/// `inner > 0` (an expansion call) instead sends the cells newly fully-absorbed between `inner`
/// and `outer` — pure cell-id math, no far recompute.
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
    let outer = params.outer.unwrap_or(READABLE_RADIUS_M).min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest("inner must be >= 0 and < outer".into()));
    }

    // Filtering is parked (see docs/map_endpoint.md) — always the empty filter, never
    // friends-only, for both the near query and the far aggregation below.
    let empty_filter = PostFilter { from: None, to: None, months: None };

    // Near and far each fetch friends separately for now (get_post_points_skeleton and
    // get_map_far_cells both prefetch independently) — unify into one fetch when /map/delta
    // lands and the two layers share a single handler-level friend prefetch.
    let (mut near, snapshot_at) = get_post_points_skeleton(
        &state.pool, params.lat, params.lng, inner, outer, &empty_filter, false, caller,
    ).await?;

    let cell_id = |s: &str| -> Result<u64, AppError> {
        Ok(u64::from(
            s.parse::<h3o::CellIndex>()
                .map_err(|_| AppError::Internal(anyhow::anyhow!("invalid H3 cell '{s}'")))?,
        ))
    };

    let far = if inner == 0.0 {
        let discovery_cells = lat_lng_to_cells(params.lat, params.lng, h3o::Resolution::Nine, MAP_FAR_RADIUS_M)?;
        let absorbed = fully_absorbed_cells(params.lat, params.lng, h3o::Resolution::Nine, outer)?;
        let absorbed_set: std::collections::HashSet<&str> = absorbed.iter().map(String::as_str).collect();
        let far_cell_strs: Vec<String> = discovery_cells
            .into_iter()
            .filter(|c| !absorbed_set.contains(c.as_str()))
            .collect();

        let by_cell = get_map_far_cells(&state.pool, &far_cell_strs, caller).await?;
        let cells = by_cell
            .into_iter()
            .map(|(cell, agg)| {
                Ok(FarCell { cell_id: cell_id(&cell)?, heat: agg.heat, patina: agg.patina, friend_ids: agg.friend_ids })
            })
            .collect::<Result<Vec<_>, AppError>>()?;
        FarLayer::FullGrid(cells)
    } else {
        let outer_absorbed = fully_absorbed_cells(params.lat, params.lng, h3o::Resolution::Nine, outer)?;
        let inner_absorbed = fully_absorbed_cells(params.lat, params.lng, h3o::Resolution::Nine, inner)?;
        let inner_set: std::collections::HashSet<&str> = inner_absorbed.iter().map(String::as_str).collect();
        let newly_absorbed: Vec<u64> = outer_absorbed
            .iter()
            .filter(|c| !inner_set.contains(c.as_str()))
            .map(|c| cell_id(c))
            .collect::<Result<Vec<_>, AppError>>()?;
        FarLayer::Erode(newly_absorbed)
    };

    let bytes = encode_map(params.lat, params.lng, snapshot_at, &mut near, far);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}
