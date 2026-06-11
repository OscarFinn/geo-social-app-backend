use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use uuid::Uuid;
use utoipa_axum::{router::OpenApiRouter, routes};
use crate::{
    auth::middleware::AuthUser,
    common::{validate_coords, IdResponse},
    error::AppError,
    state::AppState,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use super::{
    db::{
        apply_vote, delete_post, edit_post, get_discovery_changed, get_discovery_clusters, get_feed_changed,
        get_feed_posts, get_map_posts, get_my_deleted_posts, get_my_drafts, get_my_posts,
        get_post_by_id, get_post_points_delta, get_post_points_full, get_post_points_stats,
        get_post_stats, get_posts_by_ids, hard_delete_post, insert_post, publish_draft,
        remove_vote, restore_post,
    },
    models::{
        CreatePostRequest, DeletedPostSummary, DiscoveryChangedQuery, DiscoveryChangedResponse,
        DiscoveryQuery, DiscoveryResponse, EditPostRequest,
        FeedChangedQuery, FeedChangedResult, FeedCursor, FeedQuery, FeedResponse, GetPostQuery,
        MapPost, MapQuery, MyPostsQuery, Post, PostFilter, PostStats, PointsChangedQuery,
        PointsDeltaResponse, PointsFullResponse, PointsQuery, PointsStatsQuery, PointsStatsResponse,
        PostsByIdsRequest, PostsByIdsResponse, MAX_BY_IDS, SortOrder, StatsQuery, VoteRequest,
    },
};

fn encode_cursor(cursor: &FeedCursor) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(cursor).unwrap())
}

fn decode_cursor(s: &str) -> Result<FeedCursor, AppError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(s)
        .map_err(|_| AppError::BadRequest("invalid cursor".into()))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| AppError::BadRequest("invalid cursor".into()))
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(create_post))
        .routes(routes!(map_posts))
        .routes(routes!(feed))
        .routes(routes!(feed_changed))
        .routes(routes!(stats))
        .routes(routes!(discovery))
        .routes(routes!(discovery_changed))
        .routes(routes!(points))
        .routes(routes!(points_changed))
        .routes(routes!(points_stats))
        .routes(routes!(posts_by_ids))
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

/// Map tiles — post counts and top post per H3 cell within the viewport. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/map",
    tag = "Posts",
    params(MapQuery),
    responses(
        (status = 200, description = "Map tiles", body = Vec<MapPost>),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn map_posts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<MapQuery>,
) -> Result<Json<Vec<MapPost>>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let cells: Vec<String> = params.cells
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    let filter = build_filter(params.from, params.to, params.months)?;
    let posts = get_map_posts(
        &state.pool,
        params.resolution,
        &cells,
        params.lat,
        params.lng,
        &filter,
        params.sort,
        auth.user_id,
        params.friends_only,
    )
    .await?;
    Ok(Json(posts))
}

/// Paginated post feed for a single H3 cell within 500 m. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/feed",
    tag = "Posts",
    params(FeedQuery),
    responses(
        (status = 200, description = "Feed page", body = FeedResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn feed(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<FeedQuery>,
) -> Result<Json<FeedResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;

    let cursor = params.cursor.as_deref().map(decode_cursor).transpose()?;

    if let Some(ref c) = cursor {
        if c.sort != params.sort {
            return Err(AppError::BadRequest("cursor sort order does not match request".into()));
        }
    }

    let limit = params.limit;
    let posts = get_feed_posts(
        &state.pool,
        params.resolution,
        &params.cell,
        params.lat,
        params.lng,
        &filter,
        params.sort,
        limit,
        cursor.as_ref(),
        auth.user_id,
        params.friends_only,
    )
    .await?;

    let next_cursor = if posts.len() == limit as usize {
        let last = posts.last().unwrap();
        let score = match params.sort {
            SortOrder::Score => Some(last.upvotes - last.downvotes),
            SortOrder::New => None,
        };
        Some(encode_cursor(&FeedCursor {
            sort: params.sort,
            score,
            // feed rows are always published; None only possible for drafts which never appear here
            published_at: last.published_at.expect("feed posts are published"),
            id: last.id,
        }))
    } else {
        None
    };

    Ok(Json(FeedResponse { posts, next_cursor }))
}

/// Discovery clusters — aggregate public + friend post counts per H3 cell (500 m–5 km). Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/discovery",
    tag = "Discovery",
    params(DiscoveryQuery),
    responses(
        (status = 200, description = "Cluster list", body = DiscoveryResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn discovery(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<DiscoveryQuery>,
) -> Result<Json<DiscoveryResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (clusters, snapshot_at) = get_discovery_clusters(&state.pool, params.lat, params.lng, &filter, auth.user_id).await?;
    Ok(Json(DiscoveryResponse { clusters, snapshot_at }))
}

/// Discovery delta — cells newly in range or whose count changed since the last poll,
/// plus cells that dropped out. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/discovery/changed",
    tag = "Discovery",
    params(DiscoveryChangedQuery),
    responses(
        (status = 200, description = "Cluster delta", body = DiscoveryChangedResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn discovery_changed(
    State(state): State<AppState>,
    auth: AuthUser,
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
        auth.user_id,
    ).await?;
    Ok(Json(DiscoveryChangedResponse { changed, removed_cell_ids, snapshot_at }))
}

/// Bulk engagement stats for a set of posts (votes, comment counts). Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/stats",
    tag = "Posts",
    params(StatsQuery),
    responses(
        (status = 200, description = "Stats per post", body = Vec<PostStats>),
        (status = 400, description = "Invalid post IDs"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn stats(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<StatsQuery>,
) -> Result<Json<Vec<PostStats>>, AppError> {
    let ids: Vec<uuid::Uuid> = params.ids
        .split(',')
        .map(|s| s.trim().parse().map_err(|_| AppError::BadRequest(format!("invalid id '{s}'"))))
        .collect::<Result<_, _>>()?;
    let result = get_post_stats(&state.pool, &ids, auth.user_id).await?;
    Ok(Json(result))
}

/// Check whether the feed has changed since a given timestamp. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/feed/changed",
    tag = "Posts",
    params(FeedChangedQuery),
    responses(
        (status = 200, description = "Change summary", body = FeedChangedResult),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn feed_changed(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<FeedChangedQuery>,
) -> Result<Json<FeedChangedResult>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let result = get_feed_changed(
        &state.pool,
        params.resolution,
        &params.cell,
        params.lat,
        params.lng,
        params.since,
        auth.user_id,
    ).await?;
    Ok(Json(result))
}

/// Get a single post by ID (caller must be within 500 m, or be the author). Requires bearer token.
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
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Not found or outside readable radius"),
    )
)]
async fn get_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(params): Query<GetPostQuery>,
) -> Result<Json<Post>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let post = get_post_by_id(&state.pool, id, auth.user_id, params.lat, params.lng).await?;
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
    hard_delete_post(&state.pool, id, auth.user_id).await?;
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

/// Full readable-disc point set for client-side clustering. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/points",
    tag = "Posts",
    params(PointsQuery),
    responses(
        (status = 200, description = "Full point set", body = PointsFullResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn points(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<PointsQuery>,
) -> Result<Json<PointsFullResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (points, snapshot_at) = get_post_points_full(
        &state.pool, params.lat, params.lng, &filter, params.friends_only, auth.user_id,
    ).await?;
    Ok(Json(PointsFullResponse { points, snapshot_at }))
}

/// Delta update for the readable-disc point set since the last full fetch. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/points/changed",
    tag = "Posts",
    params(PointsChangedQuery),
    responses(
        (status = 200, description = "Delta update", body = PointsDeltaResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn points_changed(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<PointsChangedQuery>,
) -> Result<Json<PointsDeltaResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    validate_coords(params.prev_lat, params.prev_lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (upserts, removed_ids, snapshot_at) = get_post_points_delta(
        &state.pool,
        params.lat, params.lng,
        params.prev_lat, params.prev_lng,
        params.since,
        &filter,
        params.friends_only,
        auth.user_id,
    ).await?;
    Ok(Json(PointsDeltaResponse { upserts, removed_ids, snapshot_at }))
}

/// Hydrate a client-chosen page of post IDs into full posts. Enforces the 500 m geofence;
/// own posts are returned regardless of distance. IDs that are no longer readable are
/// silently dropped. Requires bearer token.
#[utoipa::path(
    post,
    path = "/posts/by-ids",
    tag = "Posts",
    request_body = PostsByIdsRequest,
    responses(
        (status = 200, description = "Readable posts for the given IDs", body = PostsByIdsResponse),
        (status = 400, description = "Too many IDs or invalid coords"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn posts_by_ids(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(mut body): Json<PostsByIdsRequest>,
) -> Result<Json<PostsByIdsResponse>, AppError> {
    validate_coords(body.lat, body.lng)?;
    if body.ids.len() > MAX_BY_IDS {
        return Err(AppError::BadRequest(format!("ids must not exceed {MAX_BY_IDS}")));
    }
    body.ids.sort_unstable();
    body.ids.dedup();
    let posts = get_posts_by_ids(&state.pool, &body.ids, body.lat, body.lng, auth.user_id).await?;
    Ok(Json(PostsByIdsResponse { posts }))
}

/// Score updates for in-range markers since the last poll. Requires bearer token.
#[utoipa::path(
    get,
    path = "/posts/points/stats",
    tag = "Posts",
    params(PointsStatsQuery),
    responses(
        (status = 200, description = "Score changes", body = PointsStatsResponse),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn points_stats(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<PointsStatsQuery>,
) -> Result<Json<PointsStatsResponse>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let (stats, snapshot_at) = get_post_points_stats(
        &state.pool, params.lat, params.lng, params.since, &filter, params.friends_only, auth.user_id,
    ).await?;
    Ok(Json(PointsStatsResponse { stats, snapshot_at }))
}
