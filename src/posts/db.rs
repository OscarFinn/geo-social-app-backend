use sqlx::{PgPool, QueryBuilder, Row};
use uuid::Uuid;
use h3o::{CellIndex, LatLng, Resolution};
use crate::{common::forbidden_or_not_found, error::AppError};
use super::models::{DeletedPostSummary, DiscoveryCluster, EditPostRequest, FeedChangedResult, FeedCursor, MapPost, Post, PostFilter, PostStats, PostType, SortOrder, Visibility};

pub const READABLE_RADIUS_M: f64 = 500.0;
pub const DISCOVERY_RADIUS_M: f64 = 5000.0;
pub const SOFT_DELETE_DAYS: i32 = 30;

// ── H3 helpers ────────────────────────────────────────────────────────────────

fn lat_lng_to_cells(lat: f64, lng: f64, resolution: Resolution, radius_m: f64) -> Result<Vec<String>, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    let center = ll.to_cell(resolution);
    let cell_size_m = center.area_m2().sqrt();
    let k = (radius_m / cell_size_m).ceil() as u32;
    Ok(center
        .grid_disk::<Vec<_>>(k)
        .into_iter()
        .map(|c: CellIndex| c.to_string())
        .collect())
}

/// Returns H3 cell IDs within `radius_m` metres of the given point at `resolution`.
/// Used by route handlers for viewport culling before hitting the DB.
pub fn cells_within_radius(lat: f64, lng: f64, resolution: u8, radius_m: f64) -> Result<Vec<String>, AppError> {
    let res = Resolution::try_from(resolution)
        .map_err(|_| AppError::BadRequest("resolution must be 9–14".into()))?;
    lat_lng_to_cells(lat, lng, res, radius_m)
}

fn resolution_to_column(resolution: u8) -> Result<&'static str, AppError> {
    match resolution {
        9  => Ok("h3_r9"),
        10 => Ok("h3_r10"),
        11 => Ok("h3_r11"),
        12 => Ok("h3_r12"),
        13 => Ok("h3_r13"),
        14 => Ok("h3_r14"),
        _ => Err(AppError::BadRequest("resolution must be 9–14".into())),
    }
}

// ── Shared query builder helpers ──────────────────────────────────────────────

fn push_filter_conditions(qb: &mut QueryBuilder<sqlx::Postgres>, filter: &PostFilter) {
    if let Some(from) = filter.from {
        qb.push(" AND p.pinned_at >= ").push_bind(from);
    }
    if let Some(to) = filter.to {
        qb.push(" AND p.pinned_at <= ").push_bind(to);
    }
    if let Some(months) = &filter.months {
        qb.push(" AND EXTRACT(MONTH FROM p.pinned_at)::int = ANY(").push_bind(months.clone()).push(")");
    }
}

fn push_visibility_filter(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(" AND p.deleted_at IS NULL AND p.published_at IS NOT NULL AND (p.visibility = 'public' OR p.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" OR (p.visibility = 'friends' AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" AND f.friend_id = p.user_id)))");
}

fn push_st_dwithin(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, radius_m: f64) {
    qb.push(" AND ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {radius_m})"));
}

fn push_post_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(
        "SELECT p.id, p.user_id, u.username, u.display_name, u.avatar_url, p.body,
                ST_X(p.location) AS lng, ST_Y(p.location) AS lat,
                p.image_url, p.post_type, p.visibility,
                p.upvotes, p.downvotes, p.pinned_at, p.published_at,
                (SELECT direction FROM votes WHERE post_id = p.id AND user_id = "
    );
    qb.push_bind(caller_id);
    qb.push(
        ") AS user_vote,
                (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count,
                EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = "
    );
    qb.push_bind(caller_id);
    qb.push(
        " AND f.friend_id = p.user_id) AS is_friend
         FROM posts p
         JOIN users u ON u.id = p.user_id"
    );
}

// ── Visibility check ──────────────────────────────────────────────────────────

pub async fn post_visible_to(
    executor: impl sqlx::PgExecutor<'_>,
    post_id: Uuid,
    caller_id: Uuid,
) -> Result<bool, AppError> {
    let visible: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM posts
            WHERE id = $1
              AND published_at IS NOT NULL
              AND deleted_at IS NULL
              AND (
                visibility = 'public'
                OR user_id = $2
                OR (visibility = 'friends' AND EXISTS (
                    SELECT 1 FROM friendships f
                    WHERE f.user_id = $2 AND f.friend_id = posts.user_id
                ))
              )
        )",
    )
    .bind(post_id)
    .bind(caller_id)
    .fetch_one(executor)
    .await?;
    Ok(visible)
}

// ── Insert ────────────────────────────────────────────────────────────────────

pub async fn insert_post(
    pool: &PgPool,
    user_id: Uuid,
    body: &str,
    lat: f64,
    lng: f64,
    image_url: Option<&str>,
    post_type: PostType,
    visibility: Visibility,
    publish: bool,
) -> Result<Uuid, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;

    let h3_r9  = ll.to_cell(Resolution::Nine).to_string();
    let h3_r10 = ll.to_cell(Resolution::Ten).to_string();
    let h3_r11 = ll.to_cell(Resolution::Eleven).to_string();
    let h3_r12 = ll.to_cell(Resolution::Twelve).to_string();
    let h3_r13 = ll.to_cell(Resolution::Thirteen).to_string();
    let h3_r14 = ll.to_cell(Resolution::Fourteen).to_string();
    let wkt = format!("POINT({lng} {lat})");

    let post_id: Uuid = sqlx::query_scalar(
        "INSERT INTO posts (user_id, body, location, h3_r9, h3_r10, h3_r11, h3_r12, h3_r13, h3_r14, image_url, post_type, visibility, published_at)
         VALUES ($1, $2, ST_GeomFromText($3, 4326), $4, $5, $6, $7, $8, $9, $10, $11, $12, CASE WHEN $13 THEN now() ELSE NULL END)
         RETURNING id",
    )
    .bind(user_id).bind(body).bind(&wkt)
    .bind(&h3_r9).bind(&h3_r10).bind(&h3_r11).bind(&h3_r12).bind(&h3_r13).bind(&h3_r14)
    .bind(image_url).bind(post_type).bind(visibility).bind(publish)
    .fetch_one(pool)
    .await?;

    Ok(post_id)
}

// ── Map view ──────────────────────────────────────────────────────────────────

/// Returns one slim tile per H3 cell. The tile includes a count of in-range posts
/// (via window function) and the top post's thumbnail image (ST_DWithin enforces
/// the 500m boundary so the thumbnail is always accessible to the caller).
pub async fn get_map_posts(
    pool: &PgPool,
    resolution: u8,
    cells: &[String],
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    sort: SortOrder,
    caller_id: Uuid,
    friends_only: bool,
) -> Result<Vec<MapPost>, AppError> {
    let col = resolution_to_column(resolution)?;
    let order_expr = match sort {
        SortOrder::Score => "p.upvotes - p.downvotes DESC",
        SortOrder::New => "p.published_at DESC",
    };

    let mut qb = QueryBuilder::new(format!(
        "SELECT DISTINCT ON (p.{col})
                p.{col} AS cell_id,
                p.id AS top_post_id,
                COUNT(*) OVER (PARTITION BY p.{col}) AS post_count,
                p.image_url AS top_post_image
         FROM posts p
         WHERE p.{col} = ANY("
    ));
    qb.push_bind(cells);
    qb.push(")");
    push_visibility_filter(&mut qb, caller_id);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    if friends_only {
        qb.push(" AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
        qb.push_bind(caller_id);
        qb.push(" AND f.friend_id = p.user_id)");
    }
    qb.push(format!(" ORDER BY p.{col}, {order_expr}"));

    let mut posts: Vec<MapPost> = qb.build_query_as().fetch_all(pool).await?;
    for p in &mut posts { p.resolution = resolution; }
    Ok(posts)
}

// ── Feed (list view) ──────────────────────────────────────────────────────────

/// Returns full posts for a single H3 cell at any resolution, paginated.
/// ST_DWithin enforces the 500m boundary precisely.
pub async fn get_feed_posts(
    pool: &PgPool,
    resolution: u8,
    cell: &str,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    sort: SortOrder,
    limit: u32,
    cursor: Option<&FeedCursor>,
    caller_id: Uuid,
    friends_only: bool,
) -> Result<Vec<Post>, AppError> {
    let col = resolution_to_column(resolution)?;
    let order_expr = match sort {
        SortOrder::Score => "p.upvotes - p.downvotes DESC, p.published_at DESC, p.id DESC",
        SortOrder::New => "p.published_at DESC, p.id DESC",
    };

    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(format!(" WHERE p.{col} = "));
    qb.push_bind(cell);
    push_visibility_filter(&mut qb, caller_id);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    if friends_only {
        qb.push(" AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
        qb.push_bind(caller_id);
        qb.push(" AND f.friend_id = p.user_id)");
    }

    if let Some(c) = cursor {
        match sort {
            SortOrder::Score => {
                let score = c.score.unwrap_or(0);
                qb.push(" AND (p.upvotes - p.downvotes, p.published_at, p.id) < (");
                qb.push_bind(score);
                qb.push(", ");
                qb.push_bind(c.published_at);
                qb.push(", ");
                qb.push_bind(c.id);
                qb.push(")");
            }
            SortOrder::New => {
                qb.push(" AND (p.published_at, p.id) < (");
                qb.push_bind(c.published_at);
                qb.push(", ");
                qb.push_bind(c.id);
                qb.push(")");
            }
        }
    }

    qb.push(format!(" ORDER BY {order_expr} LIMIT "));
    qb.push_bind(limit as i64);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

// ── Single post ───────────────────────────────────────────────────────────────

pub async fn get_post_by_id(pool: &PgPool, post_id: Uuid, caller_id: Uuid) -> Result<Post, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(" WHERE p.id = ");
    qb.push_bind(post_id);
    push_visibility_filter(&mut qb, caller_id);

    qb.build_query_as().fetch_one(pool).await.map_err(|e| match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        e => AppError::Internal(e.into()),
    })
}

// ── Discovery ─────────────────────────────────────────────────────────────────

pub async fn get_discovery_clusters(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    caller_id: Uuid,
) -> Result<Vec<DiscoveryCluster>, AppError> {
    let cells = lat_lng_to_cells(lat, lng, Resolution::Nine, DISCOVERY_RADIUS_M)?;

    // post_count is the public "busy-ness" signal. Counting only public/active/published
    // posts lets this match idx_posts_discovery_public for an index-only, no-sort scan.
    let mut pub_qb = QueryBuilder::new("SELECT p.h3_r9, COUNT(*) FROM posts p WHERE p.h3_r9 = ANY(");
    pub_qb.push_bind(cells.as_slice());
    pub_qb.push(") AND p.visibility = 'public' AND p.deleted_at IS NULL AND p.published_at IS NOT NULL");
    push_filter_conditions(&mut pub_qb, filter);
    pub_qb.push(" GROUP BY p.h3_r9");
    let public: Vec<(String, i64)> = pub_qb.build_query_as().fetch_all(pool).await?;

    // friend_count is the per-caller presence overlay: friends' posts (public or friends-tier,
    // never private). Driven from the friend set via idx_posts_user_id and grouped by cell —
    // deliberately NOT filtered by `h3_r9 = ANY(cells)` in SQL. Including the cell array here
    // made the planner rebuild the ~817-cell bitmap once per friend (the discovery bottleneck:
    // ~400ms). Instead we fetch all the friends' posts (a small set) and drop out-of-range cells
    // in the merge below. Caveat: this scales with the friends' TOTAL post count, not the cell
    // count — fine while mutual-friend graphs stay bounded; revisit (cell-restricted custom plan)
    // if a power-user profile ever makes it hurt. A friend's public post counts in both numbers.
    let mut fr_qb = QueryBuilder::new(
        "SELECT p.h3_r9, COUNT(*) FROM posts p WHERE p.user_id IN (SELECT friend_id FROM friendships WHERE user_id = "
    );
    fr_qb.push_bind(caller_id);
    fr_qb.push(") AND p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility IN ('public', 'friends')");
    push_filter_conditions(&mut fr_qb, filter);
    fr_qb.push(" GROUP BY p.h3_r9");
    let friends: Vec<(String, i64)> = fr_qb.build_query_as().fetch_all(pool).await?;

    // Merge on the union of cells: a cell shows if it has public activity or friend activity.
    // The friend query returns all of the friends' cells, so restrict it to the discovery cells here.
    let cell_set: std::collections::HashSet<&str> = cells.iter().map(String::as_str).collect();
    let mut by_cell: std::collections::HashMap<String, (i64, i64)> = std::collections::HashMap::new();
    for (cell, count) in public {
        by_cell.entry(cell).or_insert((0, 0)).0 = count;
    }
    for (cell, count) in friends {
        if cell_set.contains(cell.as_str()) {
            by_cell.entry(cell).or_insert((0, 0)).1 = count;
        }
    }
    let mut clusters: Vec<DiscoveryCluster> = by_cell
        .into_iter()
        .map(|(cell_id, (post_count, friend_count))| DiscoveryCluster { cell_id, post_count, friend_count })
        .collect();
    clusters.sort_by(|a, b| b.post_count.cmp(&a.post_count));
    Ok(clusters)
}

// ── Votes ─────────────────────────────────────────────────────────────────────

pub async fn apply_vote(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    direction: &str,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    if !post_visible_to(&mut *tx, post_id, user_id).await? {
        return Err(AppError::NotFound);
    }

    sqlx::query(
        "INSERT INTO votes (user_id, post_id, direction)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id, post_id) DO UPDATE
             SET direction  = EXCLUDED.direction,
                 created_at = CASE
                     WHEN votes.direction != EXCLUDED.direction THEN now()
                     ELSE votes.created_at
                 END",
    )
    .bind(user_id).bind(post_id).bind(direction)
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("votes_post_id_fkey") => {
            AppError::NotFound
        }
        e => AppError::Internal(e.into()),
    })?;

    sqlx::query(
        "UPDATE posts SET
            upvotes     = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'up'),
            downvotes   = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'down'),
            activity_at = now()
         WHERE id = $1",
    )
    .bind(post_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn remove_vote(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    if !post_visible_to(&mut *tx, post_id, user_id).await? {
        return Err(AppError::NotFound);
    }

    sqlx::query("DELETE FROM votes WHERE user_id = $1 AND post_id = $2")
        .bind(user_id).bind(post_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "UPDATE posts SET
            upvotes     = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'up'),
            downvotes   = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'down'),
            activity_at = now()
         WHERE id = $1",
    )
    .bind(post_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

// ── Stats ─────────────────────────────────────────────────────────────────────

pub async fn get_post_stats(
    pool: &PgPool,
    post_ids: &[Uuid],
    caller_id: Uuid,
) -> Result<Vec<PostStats>, AppError> {
    if post_ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new(
        "SELECT p.id AS post_id, p.upvotes, p.downvotes,
                (SELECT direction FROM votes WHERE post_id = p.id AND user_id = "
    );
    qb.push_bind(caller_id);
    qb.push(
        ") AS user_vote,
                (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
         FROM posts p
         WHERE p.id = ANY("
    );
    qb.push_bind(post_ids);
    qb.push(")");
    push_visibility_filter(&mut qb, caller_id);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

// ── Feed changed ──────────────────────────────────────────────────────────────

pub async fn get_feed_changed(
    pool: &PgPool,
    resolution: u8,
    cell: &str,
    lat: f64,
    lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    caller_id: Uuid,
) -> Result<FeedChangedResult, AppError> {
    // Capture next_since server-side so the client never relies on its own clock.
    let next_since = chrono::Utc::now();

    let col = resolution_to_column(resolution)?;

    // Count of posts published after `since` in this cell — drives the "N new posts" banner.
    let mut added_qb = QueryBuilder::new(format!(
        "SELECT COUNT(*) FROM posts p WHERE p.{col} = "
    ));
    added_qb.push_bind(cell);
    push_visibility_filter(&mut added_qb, caller_id);
    added_qb.push(" AND p.published_at > ");
    added_qb.push_bind(since);
    push_st_dwithin(&mut added_qb, lat, lng, READABLE_RADIUS_M);

    let added_count: i64 = added_qb.build_query_scalar().fetch_one(pool).await?;

    // IDs of active posts whose engagement changed after `since` (excludes new posts).
    let mut stats_qb = QueryBuilder::new(format!(
        "SELECT p.id FROM posts p WHERE p.{col} = "
    ));
    stats_qb.push_bind(cell);
    push_visibility_filter(&mut stats_qb, caller_id);
    stats_qb.push(" AND p.published_at <= ");
    stats_qb.push_bind(since);
    stats_qb.push(" AND p.activity_at > ");
    stats_qb.push_bind(since);
    push_st_dwithin(&mut stats_qb, lat, lng, READABLE_RADIUS_M);

    let stats_changed: Vec<Uuid> = stats_qb.build().fetch_all(pool).await?
        .iter().map(|r| r.get("id")).collect();

    Ok(FeedChangedResult { added_count, stats_changed, next_since })
}

// ── Delete / restore / permanent delete ──────────────────────────────────────

/// Drafts are hard-deleted immediately; published posts are soft-deleted (30-day restore window).
pub async fn delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "DELETE FROM posts WHERE id = $1 AND user_id = $2 AND published_at IS NULL AND deleted_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() > 0 {
        return Ok(());
    }

    soft_delete_post(pool, post_id, user_id).await
}

pub async fn soft_delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    // COALESCE preserves the original deleted_at if the post was already soft-deleted,
    // making this call idempotent.
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = COALESCE(deleted_at, now()) WHERE id = $1 AND user_id = $2",
    )
    .bind(post_id).bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

pub async fn restore_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = NULL
         WHERE id = $1 AND user_id = $2
           AND deleted_at IS NOT NULL
           AND deleted_at > now() - make_interval(days => $3)",
    )
    .bind(post_id).bind(user_id).bind(SOFT_DELETE_DAYS)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

pub async fn hard_delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "DELETE FROM posts WHERE id = $1 AND user_id = $2 AND deleted_at IS NOT NULL",
    )
    .bind(post_id).bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

// ── Author's own posts ────────────────────────────────────────────────────────

pub async fn get_my_posts(
    pool: &PgPool,
    user_id: Uuid,
    limit: u32,
    offset: u32,
) -> Result<Vec<Post>, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, user_id);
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
    caller_id: Uuid,
    target_id: Uuid,
    lat: f64,
    lng: f64,
    limit: u32,
    offset: u32,
) -> Result<Vec<Post>, AppError> {
    if target_id == caller_id {
        return get_my_posts(pool, caller_id, limit, offset).await;
    }

    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(target_id);
    push_visibility_filter(&mut qb, caller_id);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    qb.push(" ORDER BY p.published_at DESC LIMIT ");
    qb.push_bind(limit as i64);
    qb.push(" OFFSET ");
    qb.push_bind(offset as i64);

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

pub async fn get_my_drafts(pool: &PgPool, user_id: Uuid) -> Result<Vec<Post>, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, user_id);
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(user_id);
    qb.push(" AND p.deleted_at IS NULL AND p.published_at IS NULL ORDER BY p.pinned_at DESC");
    Ok(qb.build_query_as().fetch_all(pool).await?)
}

pub async fn publish_draft(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<Uuid, AppError> {
    let body: Option<String> = sqlx::query_scalar(
        "SELECT body FROM posts WHERE id = $1 AND user_id = $2 AND published_at IS NULL AND deleted_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    match body {
        None => {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
                .bind(post_id).fetch_one(pool).await?;
            return Err(forbidden_or_not_found(exists));
        }
        Some(ref b) if b.trim().is_empty() => {
            return Err(AppError::BadRequest("cannot publish a post with an empty body".into()));
        }
        Some(ref b) if b.chars().count() > 1000 => {
            return Err(AppError::BadRequest("body cannot exceed 1000 characters".into()));
        }
        _ => {}
    }

    sqlx::query(
        "UPDATE posts SET published_at = now() WHERE id = $1 AND user_id = $2 AND published_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(post_id)
}

pub async fn edit_post(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    req: &EditPostRequest,
) -> Result<(), AppError> {
    let row = sqlx::query(
        "SELECT user_id, published_at FROM posts WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(post_id)
    .fetch_optional(pool)
    .await?;

    let row = row.ok_or(AppError::NotFound)?;
    let owner: Uuid = row.get("user_id");
    let published_at: Option<chrono::DateTime<chrono::Utc>> = row.get("published_at");

    if owner != user_id {
        return Err(AppError::Forbidden);
    }

    if let Some(ref b) = req.body {
        if published_at.is_some() {
            return Err(AppError::Forbidden);
        }
        if b.chars().count() > 1000 {
            return Err(AppError::BadRequest("body cannot exceed 1000 characters".into()));
        }
    }

    if req.body.is_none() && req.visibility.is_none() {
        return Ok(());
    }

    let mut qb = QueryBuilder::new("UPDATE posts SET ");
    let mut needs_comma = false;
    if let Some(ref b) = req.body {
        qb.push("body = ").push_bind(b.as_str());
        needs_comma = true;
    }
    if let Some(v) = req.visibility {
        if needs_comma { qb.push(", "); }
        qb.push("visibility = ").push_bind(v);
    }
    qb.push(" WHERE id = ").push_bind(post_id).push(" AND user_id = ").push_bind(user_id);
    qb.build().execute(pool).await?;

    Ok(())
}

pub async fn get_my_deleted_posts(pool: &PgPool, user_id: Uuid) -> Result<Vec<DeletedPostSummary>, AppError> {
    sqlx::query_as::<_, DeletedPostSummary>(
        "SELECT p.id, LEFT(p.body, 80) AS preview, p.image_url AS first_image,
                p.pinned_at, p.deleted_at
         FROM posts p
         WHERE p.user_id = $1
           AND p.deleted_at IS NOT NULL
           AND p.deleted_at > now() - make_interval(days => $2)
         ORDER BY p.deleted_at DESC",
    )
    .bind(user_id).bind(SOFT_DELETE_DAYS)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ('testuser', 'test@example.com', 'hash')
             RETURNING id",
        )
        .fetch_one(pool).await.unwrap().get("id")
    }

    async fn seed_friendship(pool: &PgPool, user_a: Uuid, user_b: Uuid) {
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(user_a).bind(user_b)
            .execute(pool).await.unwrap();
    }

    async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ($1, $2, 'hash')
             RETURNING id",
        )
        .bind(name)
        .bind(format!("{name}@example.com"))
        .fetch_one(pool).await.unwrap().get("id")
    }

    async fn seed_post_at(pool: &PgPool, user_id: Uuid, lat: f64, lng: f64, ts: DateTime<Utc>) -> Uuid {
        let ll = LatLng::new(lat, lng).unwrap();
        let h3_r9  = ll.to_cell(Resolution::Nine).to_string();
        let h3_r10 = ll.to_cell(Resolution::Ten).to_string();
        let h3_r11 = ll.to_cell(Resolution::Eleven).to_string();
        let h3_r12 = ll.to_cell(Resolution::Twelve).to_string();
        let h3_r13 = ll.to_cell(Resolution::Thirteen).to_string();
        let h3_r14 = ll.to_cell(Resolution::Fourteen).to_string();
        let wkt = format!("POINT({lng} {lat})");
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r9, h3_r10, h3_r11, h3_r12, h3_r13, h3_r14, pinned_at, published_at)
             VALUES ($1, 'test post', ST_GeomFromText($2, 4326), $3, $4, $5, $6, $7, $8, $9, $9)
             RETURNING id",
        )
        .bind(user_id).bind(&wkt)
        .bind(&h3_r9).bind(&h3_r10).bind(&h3_r11).bind(&h3_r12).bind(&h3_r13).bind(&h3_r14)
        .bind(ts)
        .fetch_one(pool).await.unwrap().get("id")
    }

    fn ts(s: &str) -> DateTime<Utc> { s.parse().unwrap() }

    const LAT: f64 = 51.5074;
    const LNG: f64 = -0.1278;
    fn no_filter() -> PostFilter { PostFilter { from: None, to: None, months: None } }

    // ── insert / get ──────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn insert_post_stores_body_and_location(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "hello world", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.body, "hello world");
        assert!((post.lat - LAT).abs() < 1e-6);
        assert!((post.lng - LNG).abs() < 1e-6);
        assert!(post.image_url.is_none());
    }

    #[sqlx::test]
    async fn insert_post_stores_image_url(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let url = "https://cdn.example.com/a.jpg";
        let post_id = insert_post(&pool, user_id, "with image", LAT, LNG, Some(url), PostType::Camera, Visibility::Public, true).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.image_url.as_deref(), Some(url));
    }

    #[sqlx::test]
    async fn get_post_by_id_not_found(pool: PgPool) {
        let err = get_post_by_id(&pool, Uuid::new_v4(), Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    // ── map ───────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_map_posts_returns_one_per_cell(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Twelve).to_string();
        let results = get_map_posts(&pool, 12, &[cell], LAT, LNG, &no_filter(), SortOrder::Score, user_id, false)
            .await.unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].post_count, 2);
        assert!(results[0].top_post_image.is_none());
    }

    #[sqlx::test]
    async fn get_map_posts_excludes_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, id_a, user_id).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Twelve).to_string();
        let results = get_map_posts(&pool, 12, &[cell], LAT, LNG, &no_filter(), SortOrder::Score, user_id, false)
            .await.unwrap();

        assert_eq!(results[0].post_count, 1);
    }

    // ── feed ──────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_feed_posts_returns_full_posts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "hello world", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 50, None, user_id, false)
            .await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].body, "hello world");
    }

    #[sqlx::test]
    async fn get_feed_posts_ordered_by_score(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let id_b = insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        apply_vote(&pool, id_b, user_id, "up").await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 50, None, user_id, false)
            .await.unwrap();

        assert_eq!(posts[0].id, id_b);
        assert_eq!(posts[1].id, id_a);
    }

    #[sqlx::test]
    async fn get_feed_posts_sort_new(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_old = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-01-01T12:00:00Z")).await;
        let id_new = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-01T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::New, 50, None, user_id, false)
            .await.unwrap();

        assert_eq!(posts[0].id, id_new);
        assert_eq!(posts[1].id, id_old);
    }

    #[sqlx::test]
    async fn get_feed_posts_month_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let june_id = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter { from: None, to: None, months: Some(vec![6]) },
            SortOrder::Score, 50, None, user_id, false,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, june_id);
    }

    #[sqlx::test]
    async fn get_feed_posts_date_range_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_2024 = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2025-06-15T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter {
                from: Some(ts("2024-01-01T00:00:00Z")),
                to:   Some(ts("2024-12-31T23:59:59Z")),
                months: None,
            },
            SortOrder::Score, 50, None, user_id, false,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, id_2024);
    }

    #[sqlx::test]
    async fn get_feed_posts_combined_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2023-06-15T12:00:00Z")).await;
        let june_2024 = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter {
                from: Some(ts("2024-01-01T00:00:00Z")),
                to:   Some(ts("2024-12-31T23:59:59Z")),
                months: Some(vec![6]),
            },
            SortOrder::Score, 50, None, user_id, false,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, june_2024);
    }

    #[sqlx::test]
    async fn get_feed_posts_pagination(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        for i in 0..5 {
            insert_post(&pool, user_id, &format!("post {i}"), LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        }
        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let page1 = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 3, None, user_id, false)
            .await.unwrap();
        assert_eq!(page1.len(), 3);

        let last = page1.last().unwrap();
        let cursor = FeedCursor {
            sort: SortOrder::Score,
            score: Some(last.upvotes - last.downvotes),
            published_at: last.published_at.expect("feed posts are published"),
            id: last.id,
        };
        let page2 = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 3, Some(&cursor), user_id, false)
            .await.unwrap();
        assert_eq!(page2.len(), 2);

        let all_ids: Vec<_> = page1.iter().chain(page2.iter()).map(|p| p.id).collect();
        let unique: std::collections::HashSet<_> = all_ids.iter().collect();
        assert_eq!(unique.len(), 5);
    }

    // ── votes ─────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn apply_vote_updates_counts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "vote me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 1);
        assert_eq!(post.downvotes, 0);
    }

    #[sqlx::test]
    async fn apply_vote_changing_direction_recalculates(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "flip me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        apply_vote(&pool, post_id, user_id, "down").await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
        assert_eq!(post.downvotes, 1);
    }

    #[sqlx::test]
    async fn remove_vote_decrements_count(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "unvote me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        remove_vote(&pool, post_id, user_id).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
    }

    #[sqlx::test]
    async fn remove_vote_is_idempotent(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "no vote", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        remove_vote(&pool, post_id, user_id).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
    }

    // ── soft delete / restore / hard delete ───────────────────────────────────

    #[sqlx::test]
    async fn soft_delete_hides_post(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        let err = get_post_by_id(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn soft_delete_is_idempotent(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
    }

    #[sqlx::test]
    async fn soft_delete_wrong_user_returns_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let err = soft_delete_post(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn soft_delete_nonexistent_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let err = soft_delete_post(&pool, Uuid::new_v4(), user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn restore_makes_post_accessible(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "restore me", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        restore_post(&pool, post_id, user_id).await.unwrap();
        get_post_by_id(&pool, post_id, user_id).await.unwrap();
    }

    #[sqlx::test]
    async fn restore_wrong_user_returns_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_a).await.unwrap();
        let err = restore_post(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn hard_delete_removes_post(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        hard_delete_post(&pool, post_id, user_id).await.unwrap();
        let err = soft_delete_post(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn hard_delete_requires_soft_delete_first(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "active", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let err = hard_delete_post(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    // ── my posts ──────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_my_posts_returns_active_posts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 2);
    }

    #[sqlx::test]
    async fn get_my_posts_excludes_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, id_a, user_id).await.unwrap();
        let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 1);
    }

    #[sqlx::test]
    async fn get_my_deleted_posts_returns_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "deleted", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        let deleted = get_my_deleted_posts(&pool, user_id).await.unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, post_id);
    }

    // ── discovery ─────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_discovery_clusters_live_query(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "discoverable", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let clusters = get_discovery_clusters(&pool, LAT, LNG, &no_filter(), user_id).await.unwrap();
        assert!(!clusters.is_empty());
        assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
        assert_eq!(clusters.iter().map(|c| c.friend_count).sum::<i64>(), 0);
    }

    #[sqlx::test]
    async fn get_discovery_clusters_month_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;
        let filter = PostFilter { from: None, to: None, months: Some(vec![6]) };
        let clusters = get_discovery_clusters(&pool, LAT, LNG, &filter, user_id).await.unwrap();
        assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
    }

    // ── get_user_posts_in_range ───────────────────────────────────────────────

    #[sqlx::test]
    async fn user_posts_self_returns_own_from_anywhere(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        // Pass coords far away — author still sees their own posts
        let posts = get_user_posts_in_range(&pool, user_id, user_id, 0.0, 0.0, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 1);
    }

    #[sqlx::test]
    async fn user_posts_other_only_returns_in_range(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let caller = seed_user_named(&pool, "caller").await;
        insert_post(&pool, author, "nearby", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        // Caller at same location — should see the post
        let posts = get_user_posts_in_range(&pool, caller, author, LAT, LNG, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 1);
    }

    #[sqlx::test]
    async fn user_posts_other_out_of_range_empty(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let caller = seed_user_named(&pool, "caller").await;
        insert_post(&pool, author, "far away", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        // Caller at 0,0 — well outside 500m
        let posts = get_user_posts_in_range(&pool, caller, author, 0.0, 0.0, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 0);
    }

    #[sqlx::test]
    async fn user_posts_other_respects_limit_offset(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let caller = seed_user_named(&pool, "caller").await;
        for i in 0..3 {
            insert_post(&pool, author, &format!("p{i}"), LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        }
        // Caller in range; count is deterministic regardless of tie ordering.
        let page1 = get_user_posts_in_range(&pool, caller, author, LAT, LNG, 2, 0).await.unwrap();
        assert_eq!(page1.len(), 2);
        let page2 = get_user_posts_in_range(&pool, caller, author, LAT, LNG, 2, 2).await.unwrap();
        assert_eq!(page2.len(), 1);
    }

    #[sqlx::test]
    async fn user_posts_self_respects_limit_not_capped_at_50(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        for i in 0..3 {
            insert_post(&pool, user_id, &format!("p{i}"), LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        }
        // Self branch forwards limit/offset to get_my_posts (no hardcoded 50 cap).
        let posts = get_user_posts_in_range(&pool, user_id, user_id, 0.0, 0.0, 1, 0).await.unwrap();
        assert_eq!(posts.len(), 1);
    }

    #[sqlx::test]
    async fn user_posts_friends_only_hidden_without_friendship(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let caller = seed_user_named(&pool, "caller").await;
        insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
        let posts = get_user_posts_in_range(&pool, caller, author, LAT, LNG, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 0);
    }

    // ── drafts ────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn insert_post_as_draft_has_null_published_at(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id).fetch_one(&pool).await.unwrap();
        assert!(published_at.is_none());
    }

    #[sqlx::test]
    async fn insert_post_as_published_has_published_at(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id).fetch_one(&pool).await.unwrap();
        assert!(published_at.is_some());
    }

    #[sqlx::test]
    async fn get_my_drafts_returns_only_drafts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "published", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let draft_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let drafts = get_my_drafts(&pool, user_id).await.unwrap();
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].id, draft_id);
        assert!(drafts[0].published_at.is_none());
    }

    #[sqlx::test]
    async fn get_my_drafts_excludes_other_users(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        insert_post(&pool, user_a, "alice draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let drafts = get_my_drafts(&pool, user_b).await.unwrap();
        assert_eq!(drafts.len(), 0);
    }

    #[sqlx::test]
    async fn draft_not_visible_in_feed(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 50, None, user_id, false).await.unwrap();
        assert_eq!(posts.len(), 0);
    }

    // ── publish_draft ─────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn publish_draft_sets_published_at(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        publish_draft(&pool, post_id, user_id).await.unwrap();
        let published_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT published_at FROM posts WHERE id = $1")
            .bind(post_id).fetch_one(&pool).await.unwrap();
        assert!(published_at.is_some());
    }

    #[sqlx::test]
    async fn publish_draft_multibyte_body_at_limit_succeeds(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        // 1000 emoji = 1000 chars but 4000 bytes — must pass the char limit
        let body: String = "😀".repeat(1000);
        let post_id = insert_post(&pool, user_id, &body, LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        publish_draft(&pool, post_id, user_id).await.unwrap();
    }

    #[sqlx::test]
    async fn publish_draft_body_over_char_limit_rejected(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let body: String = "a".repeat(1001);
        let post_id = insert_post(&pool, user_id, &body, LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[sqlx::test]
    async fn publish_draft_empty_body_rejected(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[sqlx::test]
    async fn publish_draft_wrong_user_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = publish_draft(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn publish_draft_nonexistent_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let err = publish_draft(&pool, Uuid::new_v4(), user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn publish_draft_already_published_forbidden(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "hello", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let err = publish_draft(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    // ── edit_post ─────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn edit_post_body_updates_draft(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "original", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        edit_post(&pool, post_id, user_id, &EditPostRequest { body: Some("updated".into()), visibility: None }).await.unwrap();
        let body: String = sqlx::query_scalar("SELECT body FROM posts WHERE id = $1").bind(post_id).fetch_one(&pool).await.unwrap();
        assert_eq!(body, "updated");
    }

    #[sqlx::test]
    async fn edit_post_body_on_published_forbidden(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let err = edit_post(&pool, post_id, user_id, &EditPostRequest { body: Some("nope".into()), visibility: None }).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn edit_post_visibility_works_on_published(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        edit_post(&pool, post_id, user_id, &EditPostRequest { body: None, visibility: Some(Visibility::Friends) }).await.unwrap();
        let vis: String = sqlx::query_scalar("SELECT visibility::text FROM posts WHERE id = $1").bind(post_id).fetch_one(&pool).await.unwrap();
        assert_eq!(vis, "friends");
    }

    #[sqlx::test]
    async fn edit_post_wrong_user_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = edit_post(&pool, post_id, user_b, &EditPostRequest { body: Some("hacked".into()), visibility: None }).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn edit_post_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let err = edit_post(&pool, Uuid::new_v4(), user_id, &EditPostRequest { body: Some("x".into()), visibility: None }).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    // ── delete_post ───────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn delete_draft_hard_deletes_immediately(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        delete_post(&pool, post_id, user_id).await.unwrap();
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id).fetch_one(&pool).await.unwrap();
        assert!(!exists);
    }

    #[sqlx::test]
    async fn delete_published_soft_deletes(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "live", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        delete_post(&pool, post_id, user_id).await.unwrap();
        let deleted_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT deleted_at FROM posts WHERE id = $1")
            .bind(post_id).fetch_one(&pool).await.unwrap();
        assert!(deleted_at.is_some());
    }

    #[sqlx::test]
    async fn delete_post_wrong_user_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, None, PostType::TextOnly, Visibility::Public, true).await.unwrap();
        let err = delete_post(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    // ── interaction guards ────────────────────────────────────────────────────

    #[sqlx::test]
    async fn vote_on_draft_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = apply_vote(&pool, post_id, user_id, "up").await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn remove_vote_on_draft_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "draft", LAT, LNG, None, PostType::TextOnly, Visibility::Public, false).await.unwrap();
        let err = remove_vote(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn vote_on_private_post_of_other_user_returns_not_found(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let voter  = seed_user_named(&pool, "voter").await;
        let post_id = insert_post(&pool, author, "private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
        let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn vote_on_friends_only_post_without_friendship_returns_not_found(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let voter  = seed_user_named(&pool, "voter").await;
        let post_id = insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
        let err = apply_vote(&pool, post_id, voter, "up").await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn vote_on_friends_only_post_with_friendship_succeeds(pool: PgPool) {
        let author = seed_user_named(&pool, "author").await;
        let voter  = seed_user_named(&pool, "voter").await;
        let post_id = insert_post(&pool, author, "friends only", LAT, LNG, None, PostType::TextOnly, Visibility::Friends, true).await.unwrap();
        seed_friendship(&pool, author, voter).await;
        apply_vote(&pool, post_id, voter, "up").await.unwrap();
    }

    #[sqlx::test]
    async fn vote_on_own_private_post_succeeds(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "my private", LAT, LNG, None, PostType::TextOnly, Visibility::Private, true).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
    }
}
