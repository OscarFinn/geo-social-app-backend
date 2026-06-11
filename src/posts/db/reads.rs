use sqlx::{PgPool, QueryBuilder, Row};
use uuid::Uuid;
use h3o::Resolution;
use crate::error::AppError;
use super::{
    push_filter_conditions, push_friends_only_filter, push_post_select,
    push_st_dwithin, push_visibility_filter,
    DISCOVERY_RADIUS_M, READABLE_RADIUS_M, SOFT_DELETE_DAYS,
};
use super::super::geo::{lat_lng_to_cells, resolution_to_column};
use super::super::models::{
    DeletedPostSummary, DiscoveryCluster, FeedChangedResult, FeedCursor,
    MapPost, PointStats, Post, PostFilter, PostPoint, PostStats, SortOrder,
};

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
    if friends_only { push_friends_only_filter(&mut qb, caller_id); }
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
    if friends_only { push_friends_only_filter(&mut qb, caller_id); }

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

pub async fn get_post_by_id(pool: &PgPool, post_id: Uuid, caller_id: Uuid, lat: f64, lng: f64) -> Result<Post, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(" WHERE p.id = ");
    qb.push_bind(post_id);
    push_visibility_filter(&mut qb, caller_id);
    qb.push(" AND (p.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" OR ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {}))", READABLE_RADIUS_M));

    qb.build_query_as().fetch_one(pool).await.map_err(|e| match e {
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
    caller_id: Uuid,
) -> Result<Vec<Post>, AppError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(" WHERE p.id = ANY(");
    qb.push_bind(ids);
    qb.push(")");
    push_visibility_filter(&mut qb, caller_id);
    qb.push(" AND (p.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" OR ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {}))", READABLE_RADIUS_M));

    Ok(qb.build_query_as().fetch_all(pool).await?)
}

// ── Discovery ─────────────────────────────────────────────────────────────────

/// Public + friend per-cell aggregation over a given cell set. Single source of truth
/// for both /posts/discovery (full) and /posts/discovery/changed (delta) so the two
/// can't diverge. Returns only non-empty cells.
async fn aggregate_discovery_cells(
    pool: &PgPool,
    cells: &[String],
    filter: &PostFilter,
    caller_id: Uuid,
) -> Result<std::collections::HashMap<String, (i64, i64)>, AppError> {
    if cells.is_empty() {
        return Ok(std::collections::HashMap::new());
    }

    // post_count is the public "busy-ness" signal. Counting only public/active/published
    // posts lets this match idx_posts_discovery_public for an index-only, no-sort scan.
    let mut pub_qb = QueryBuilder::new("SELECT p.h3_r9, COUNT(*) FROM posts p WHERE p.h3_r9 = ANY(");
    pub_qb.push_bind(cells);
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
    // The friend query returns all of the friends' cells, so restrict it to the given cells here.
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
    Ok(by_cell)
}

pub async fn get_discovery_clusters(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    caller_id: Uuid,
) -> Result<(Vec<DiscoveryCluster>, chrono::DateTime<chrono::Utc>), AppError> {
    // Captured before reading rows so it's a safe `since` for the first /changed call.
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let cells = lat_lng_to_cells(lat, lng, Resolution::Nine, DISCOVERY_RADIUS_M)?;
    let by_cell = aggregate_discovery_cells(pool, &cells, filter, caller_id).await?;
    let mut clusters: Vec<DiscoveryCluster> = by_cell
        .into_iter()
        .map(|(cell_id, (post_count, friend_count))| DiscoveryCluster { cell_id, post_count, friend_count })
        .collect();
    clusters.sort_by(|a, b| b.post_count.cmp(&a.post_count));
    Ok((clusters, snapshot_at))
}

/// Movement + content delta for the discovery grid. Returns counts for cells newly in
/// range (the caller moved) or whose count changed since `since` (a post was
/// published/deleted/hidden/restored — all bump access_at), plus the ids of cells that
/// dropped out of range. Discovery counts are position-independent per cell, so an
/// in-range cell only needs recounting when its content changed — keeping this far
/// cheaper than re-tallying the whole ~800-cell disc on every move.
pub async fn get_discovery_changed(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    prev_lat: f64,
    prev_lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    filter: &PostFilter,
    caller_id: Uuid,
) -> Result<(Vec<DiscoveryCluster>, Vec<String>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let new_cells = lat_lng_to_cells(lat, lng, Resolution::Nine, DISCOVERY_RADIUS_M)?;
    let prev_cells = lat_lng_to_cells(prev_lat, prev_lng, Resolution::Nine, DISCOVERY_RADIUS_M)?;
    let new_set: std::collections::HashSet<&str> = new_cells.iter().map(String::as_str).collect();
    let prev_set: std::collections::HashSet<&str> = prev_cells.iter().map(String::as_str).collect();

    // Cells newly in range (movement), cells that dropped out, and the overlap.
    let entered: Vec<String> = new_cells.iter().filter(|c| !prev_set.contains(c.as_str())).cloned().collect();
    let removed_cell_ids: Vec<String> = prev_cells.iter().filter(|c| !new_set.contains(c.as_str())).cloned().collect();
    let overlap: Vec<String> = new_cells.iter().filter(|c| prev_set.contains(c.as_str())).cloned().collect();

    // Overlap cells whose content changed since `since` — any access event (publish / delete /
    // visibility / restore) bumps access_at, so this catches every count-affecting change.
    let mut det_qb = QueryBuilder::new("SELECT DISTINCT p.h3_r9 FROM posts p WHERE p.h3_r9 = ANY(");
    det_qb.push_bind(overlap.as_slice());
    det_qb.push(") AND p.access_at > ");
    det_qb.push_bind(since);
    push_filter_conditions(&mut det_qb, filter);
    let changed_overlap: Vec<String> = det_qb.build().fetch_all(pool).await?
        .iter().map(|r| r.get("h3_r9")).collect();

    // Count the union of entered + content-changed cells (the two sets are disjoint).
    let mut cells_to_count: Vec<String> = entered.clone();
    cells_to_count.extend(changed_overlap.iter().cloned());
    let by_cell = aggregate_discovery_cells(pool, &cells_to_count, filter, caller_id).await?;

    let mut changed: Vec<DiscoveryCluster> = Vec::new();
    // Entered cells: include only if non-empty (matches full discovery, which omits empty cells).
    for cell in entered {
        if let Some(&(post_count, friend_count)) = by_cell.get(&cell) {
            changed.push(DiscoveryCluster { cell_id: cell, post_count, friend_count });
        }
    }
    // Content-changed cells: include even at 0/0 so the client zeroes out a cell whose last post left.
    for cell in changed_overlap {
        let (post_count, friend_count) = by_cell.get(&cell).copied().unwrap_or((0, 0));
        changed.push(DiscoveryCluster { cell_id: cell, post_count, friend_count });
    }
    changed.sort_by(|a, b| b.post_count.cmp(&a.post_count));

    Ok((changed, removed_cell_ids, snapshot_at))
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
    stats_qb.push(" AND p.engagement_at > ");
    stats_qb.push_bind(since);
    push_st_dwithin(&mut stats_qb, lat, lng, READABLE_RADIUS_M);

    let stats_changed: Vec<Uuid> = stats_qb.build().fetch_all(pool).await?
        .iter().map(|r| r.get("id")).collect();

    Ok(FeedChangedResult { added_count, stats_changed, next_since })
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

// ── Points feed ───────────────────────────────────────────────────────────────

const POINTS_SELECT: &str =
    "SELECT p.id, ST_Y(p.location) AS lat, ST_X(p.location) AS lng,
            p.h3_r9 AS cell, p.upvotes - p.downvotes AS score,
            p.published_at, p.visibility, p.post_type, p.image_url,
            EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ";

fn push_points_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(POINTS_SELECT);
    qb.push_bind(caller_id);
    qb.push(" AND f.friend_id = p.user_id) AS is_friend, (p.user_id = ");
    qb.push_bind(caller_id);
    qb.push(") AS is_own FROM posts p WHERE true");
}

fn push_prev_dwithin(qb: &mut QueryBuilder<sqlx::Postgres>, prev_lat: f64, prev_lng: f64) {
    qb.push(" ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(prev_lng);
    qb.push(", ");
    qb.push_bind(prev_lat);
    qb.push(format!("), 4326)::geography, {})", READABLE_RADIUS_M));
}

pub async fn get_post_points_full(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    friends_only: bool,
    caller_id: Uuid,
) -> Result<(Vec<PostPoint>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let mut qb = QueryBuilder::new("");
    push_points_select(&mut qb, caller_id);
    push_visibility_filter(&mut qb, caller_id);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    if friends_only { push_friends_only_filter(&mut qb, caller_id); }

    let points = qb.build_query_as::<PostPoint>().fetch_all(pool).await?;
    Ok((points, snapshot_at))
}

pub async fn get_post_points_delta(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    prev_lat: f64,
    prev_lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    filter: &PostFilter,
    friends_only: bool,
    caller_id: Uuid,
) -> Result<(Vec<PostPoint>, Vec<Uuid>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    // Upserts: readable + in new disc + (walked into range OR access changed)
    let mut upsert_qb = QueryBuilder::new("");
    push_points_select(&mut upsert_qb, caller_id);
    push_visibility_filter(&mut upsert_qb, caller_id);
    push_st_dwithin(&mut upsert_qb, lat, lng, READABLE_RADIUS_M);
    upsert_qb.push(" AND (NOT");
    push_prev_dwithin(&mut upsert_qb, prev_lat, prev_lng);
    upsert_qb.push(" OR p.access_at > ");
    upsert_qb.push_bind(since);
    upsert_qb.push(")");
    push_filter_conditions(&mut upsert_qb, filter);
    if friends_only { push_friends_only_filter(&mut upsert_qb, caller_id); }

    let upserts = upsert_qb.build_query_as::<PostPoint>().fetch_all(pool).await?;

    // Tombstones: was in prev disc + changed since + no longer readable or in-range
    let mut remove_qb = QueryBuilder::new("SELECT p.id FROM posts p WHERE");
    push_prev_dwithin(&mut remove_qb, prev_lat, prev_lng);
    remove_qb.push(" AND p.access_at > ");
    remove_qb.push_bind(since);
    remove_qb.push(" AND NOT (p.deleted_at IS NULL AND p.published_at IS NOT NULL AND \
                    (p.visibility = 'public' OR p.user_id = ");
    remove_qb.push_bind(caller_id);
    remove_qb.push(" OR (p.visibility = 'friends' AND EXISTS \
                    (SELECT 1 FROM friendships f WHERE f.user_id = ");
    remove_qb.push_bind(caller_id);
    remove_qb.push(" AND f.friend_id = p.user_id)))");
    push_st_dwithin(&mut remove_qb, lat, lng, READABLE_RADIUS_M);
    remove_qb.push(")");

    let removed_ids: Vec<Uuid> = remove_qb.build().fetch_all(pool).await?
        .iter().map(|r| r.get("id")).collect();

    Ok((upserts, removed_ids, snapshot_at))
}

/// Score changes for in-range readable posts since `since`. Pairs with the points feed:
/// membership rides /posts/points{,/changed}; the score that moves under a held marker
/// rides here, keyed on engagement (votes/comments) rather than access.
pub async fn get_post_points_stats(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    filter: &PostFilter,
    friends_only: bool,
    caller_id: Uuid,
) -> Result<(Vec<PointStats>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let mut qb = QueryBuilder::new(
        "SELECT p.id, p.upvotes - p.downvotes AS score FROM posts p WHERE true",
    );
    push_visibility_filter(&mut qb, caller_id);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    qb.push(" AND p.engagement_at > ").push_bind(since);
    push_filter_conditions(&mut qb, filter);
    if friends_only { push_friends_only_filter(&mut qb, caller_id); }

    let stats = qb.build_query_as::<PointStats>().fetch_all(pool).await?;
    Ok((stats, snapshot_at))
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
