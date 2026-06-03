use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post},
    Json, Router,
};
use uuid::Uuid;
use crate::{
    auth::middleware::AuthUser,
    error::AppError,
    state::AppState,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use super::{
    db::{
        apply_vote, delete_post, edit_post, get_discovery_clusters, get_feed_changed,
        get_feed_posts, get_map_posts, get_my_deleted_posts, get_my_drafts, get_my_posts,
        get_post_by_id, get_post_stats, hard_delete_post, insert_post, publish_draft, remove_vote,
        restore_post, READABLE_RADIUS_M,
    },
    models::{
        CreatePostRequest, DeletedPostSummary, DiscoveryCluster, DiscoveryQuery, EditPostRequest,
        FeedChangedQuery, FeedChangedResult, FeedCursor, FeedQuery, FeedResponse, GetPostQuery,
        IdResponse, MapPost, MapQuery, MyPostsQuery, Post, PostFilter, PostStats, SortOrder,
        StatsQuery, VoteRequest,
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

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/posts", post(create_post))
        .route("/posts/map", get(map_posts))
        .route("/posts/feed", get(feed))
        .route("/posts/feed/changed", get(feed_changed))
        .route("/posts/stats", get(stats))
        .route("/posts/discovery", get(discovery))
        .route("/posts/{id}", get(get_post).delete(delete_post_handler).patch(edit_post_handler))
        .route("/posts/{id}/vote", post(vote).delete(unvote))
        .route("/posts/{id}/publish", post(publish_draft_handler))
        .route("/posts/{id}/restore", post(restore_post_handler))
        .route("/posts/{id}/permanent", delete(permanent_delete_post))
        .route("/me/posts", get(my_posts))
        .route("/me/posts/deleted", get(my_deleted_posts))
        .route("/me/drafts", get(my_drafts))
}

fn validate_coords(lat: f64, lng: f64) -> Result<(), AppError> {
    if lat < -90.0 || lat > 90.0 {
        return Err(AppError::BadRequest("lat must be between -90 and 90".into()));
    }
    if lng < -180.0 || lng > 180.0 {
        return Err(AppError::BadRequest("lng must be between -180 and 180".into()));
    }
    Ok(())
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

/// Haversine distance in metres between two lat/lng points.
fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlng / 2.0).sin().powi(2);
    R * 2.0 * a.sqrt().asin()
}

async fn create_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreatePostRequest>,
) -> Result<Json<IdResponse>, AppError> {
    validate_coords(body.lat, body.lng)?;
    if body.publish && body.body.is_empty() {
        return Err(AppError::BadRequest("body cannot be empty".into()));
    }
    if body.body.len() > 1000 {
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

async fn discovery(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<DiscoveryQuery>,
) -> Result<Json<Vec<DiscoveryCluster>>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let filter = build_filter(params.from, params.to, params.months)?;
    let clusters = get_discovery_clusters(&state.pool, params.lat, params.lng, &filter, auth.user_id).await?;
    Ok(Json(clusters))
}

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

async fn get_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(params): Query<GetPostQuery>,
) -> Result<Json<Post>, AppError> {
    validate_coords(params.lat, params.lng)?;
    let post = get_post_by_id(&state.pool, id, auth.user_id).await?;
    // Post authors can read their own post from anywhere.
    if auth.user_id != post.user_id {
        if haversine_m(params.lat, params.lng, post.lat, post.lng) > READABLE_RADIUS_M {
            return Err(AppError::Forbidden);
        }
    }
    Ok(Json(post))
}

async fn delete_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    delete_post(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn restore_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    restore_post(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn permanent_delete_post(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    hard_delete_post(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn vote(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<VoteRequest>,
) -> Result<StatusCode, AppError> {
    apply_vote(&state.pool, id, auth.user_id, body.direction.as_str()).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unvote(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    remove_vote(&state.pool, id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn my_posts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<MyPostsQuery>,
) -> Result<Json<Vec<Post>>, AppError> {
    let posts = get_my_posts(&state.pool, auth.user_id, params.limit, params.offset).await?;
    Ok(Json(posts))
}

async fn my_deleted_posts(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<DeletedPostSummary>>, AppError> {
    let posts = get_my_deleted_posts(&state.pool, auth.user_id).await?;
    Ok(Json(posts))
}

async fn my_drafts(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<Post>>, AppError> {
    Ok(Json(get_my_drafts(&state.pool, auth.user_id).await?))
}

async fn publish_draft_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<IdResponse>, AppError> {
    let post_id = publish_draft(&state.pool, id, auth.user_id).await?;
    Ok(Json(IdResponse { id: post_id }))
}

async fn edit_post_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<EditPostRequest>,
) -> Result<StatusCode, AppError> {
    edit_post(&state.pool, id, auth.user_id, &body).await?;
    Ok(StatusCode::NO_CONTENT)
}
