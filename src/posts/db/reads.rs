use super::super::models::{DeletedPostSummary, Post, PostStats};
use super::{
    READABLE_RADIUS_M, SOFT_DELETE_DAYS, push_own_or_in_range, push_post_select, push_st_dwithin,
    push_user_vote_col, push_visibility_filter,
};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use sqlx::{PgPool, QueryBuilder};
use uuid::Uuid;

// ── Single post ───────────────────────────────────────────────────────────────

pub async fn get_post_by_id(
    pool: &PgPool,
    post_id: Uuid,
    caller: Caller,
    lat: f64,
    lng: f64,
) -> Result<Post, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller);
    qb.push(" WHERE p.id = ");
    qb.push_bind(post_id);
    push_visibility_filter(&mut qb, caller);
    push_own_or_in_range(&mut qb, caller, lat, lng, READABLE_RADIUS_M);

    qb.build_query_as()
        .fetch_one(pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => AppError::NotFound,
            e => AppError::Internal(e.into()),
        })
}

// ── Batch fetch by id ─────────────────────────────────────────────────────────

pub async fn get_posts_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
    lat: f64,
    lng: f64,
    caller: Caller,
) -> Result<Vec<Post>, AppError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller);
    qb.push(" WHERE p.id = ANY(");
    qb.push_bind(ids);
    qb.push(")");
    push_visibility_filter(&mut qb, caller);
    push_own_or_in_range(&mut qb, caller, lat, lng, READABLE_RADIUS_M);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

/// id → image key for a set of point ids (cluster-leader thumbnails). Same
/// geofence + visibility guard as `get_posts_by_ids`, so a caller can't harvest
/// image keys for posts they can't read; posts with no image are dropped. Returns
/// raw `(id, key)` pairs — the caller signs each key into a [`super::super::models::PostImage`].
pub async fn get_post_images_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
    lat: f64,
    lng: f64,
    caller: Caller,
) -> Result<Vec<(Uuid, String)>, AppError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new("SELECT p.id, p.image_key FROM posts p WHERE p.id = ANY(");
    qb.push_bind(ids);
    qb.push(") AND p.image_key IS NOT NULL");
    push_visibility_filter(&mut qb, caller);
    push_own_or_in_range(&mut qb, caller, lat, lng, READABLE_RADIUS_M);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

// ── Stats ─────────────────────────────────────────────────────────────────────

pub async fn get_post_stats(
    pool: &PgPool,
    post_ids: &[Uuid],
    caller: Caller,
) -> Result<Vec<PostStats>, AppError> {
    if post_ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new("SELECT p.id AS post_id, p.upvotes, p.downvotes, ");
    push_user_vote_col(&mut qb, caller);
    qb.push(
        ", (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
         FROM posts p
         WHERE p.id = ANY(",
    );
    qb.push_bind(post_ids);
    qb.push(")");
    push_visibility_filter(&mut qb, caller);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

// ── Author's own posts ────────────────────────────────────────────────────────

pub async fn get_my_posts(
    pool: &PgPool,
    user_id: Uuid,
    limit: u32,
    offset: u32,
) -> Result<Vec<Post>, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, Caller::User(user_id));
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(user_id);
    qb.push(" AND p.deleted_at IS NULL AND p.published_at IS NOT NULL ORDER BY p.published_at DESC LIMIT ");
    qb.push_bind(limit as i64);
    qb.push(" OFFSET ");
    qb.push_bind(offset as i64);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

/// Returns another user's published posts visible to and in range of the caller.
/// When target == caller, geofence is skipped (author reads their own from anywhere) by
/// delegating to `get_my_posts` — the single source of truth shared with `GET /me/posts`, so the
/// two endpoints can't diverge for the self case. Both branches honour `limit`/`offset`.
pub async fn get_user_posts_in_range(
    pool: &PgPool,
    caller: Caller,
    target_id: Uuid,
    lat: f64,
    lng: f64,
    limit: u32,
    offset: u32,
) -> Result<Vec<Post>, AppError> {
    if caller.user_id() == Some(target_id) {
        return get_my_posts(pool, target_id, limit, offset).await;
    }

    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller);
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(target_id);
    push_visibility_filter(&mut qb, caller);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    qb.push(" ORDER BY p.published_at DESC LIMIT ");
    qb.push_bind(limit as i64);
    qb.push(" OFFSET ");
    qb.push_bind(offset as i64);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

pub async fn get_my_drafts(pool: &PgPool, user_id: Uuid) -> Result<Vec<Post>, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, Caller::User(user_id));
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(user_id);
    qb.push(" AND p.deleted_at IS NULL AND p.published_at IS NULL ORDER BY p.pinned_at DESC");
    Ok(qb.build_query_as().fetch_all(pool).await?)
}

pub async fn get_my_deleted_posts(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Vec<DeletedPostSummary>, AppError> {
    sqlx::query_as::<_, DeletedPostSummary>(
        "SELECT p.id, LEFT(p.body, 80) AS preview, p.image_key,
                p.pinned_at, p.deleted_at
         FROM posts p
         WHERE p.user_id = $1
           AND p.deleted_at IS NOT NULL
           AND p.deleted_at > now() - make_interval(days => $2)
         ORDER BY p.deleted_at DESC",
    )
    .bind(user_id)
    .bind(SOFT_DELETE_DAYS)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}
