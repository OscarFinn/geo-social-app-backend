use sqlx::{PgPool, QueryBuilder, Row};
use uuid::Uuid;
use h3o::Resolution;
use crate::auth::middleware::Caller;
use crate::error::AppError;
use super::{
    push_annulus, push_filter_conditions, push_friends_only_filter, push_friends_only_filter_arr,
    push_is_friend_col, push_is_friend_col_arr, push_is_own_col, push_own_or_in_range,
    push_post_select, push_readable_predicate_arr, push_st_dwithin,
    push_user_vote_col, push_visibility_filter,
    DISCOVERY_RADIUS_M, READABLE_RADIUS_M, SOFT_DELETE_DAYS,
};
use std::collections::HashMap;
use super::super::geo::lat_lng_to_cells;
use super::super::points_codec::SkeletonRow;
use super::super::models::{
    DeletedPostSummary, DiscoveryCluster, PointStats, Post, PostFilter, PostImage, PostPoint,
    PostStats,
};

// ── Single post ───────────────────────────────────────────────────────────────

pub async fn get_post_by_id(pool: &PgPool, post_id: Uuid, caller: Caller, lat: f64, lng: f64) -> Result<Post, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller);
    qb.push(" WHERE p.id = ");
    qb.push_bind(post_id);
    push_visibility_filter(&mut qb, caller);
    push_own_or_in_range(&mut qb, caller, lat, lng, READABLE_RADIUS_M);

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

/// id → image_url for a set of point ids (cluster-leader thumbnails). Same
/// geofence + visibility guard as `get_posts_by_ids`, so a caller can't harvest
/// image URLs for posts they can't read; posts with no image are dropped.
pub async fn get_post_images_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
    lat: f64,
    lng: f64,
    caller: Caller,
) -> Result<Vec<PostImage>, AppError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new("SELECT p.id, p.image_url FROM posts p WHERE p.id = ANY(");
    qb.push_bind(ids);
    qb.push(") AND p.image_url IS NOT NULL");
    push_visibility_filter(&mut qb, caller);
    push_own_or_in_range(&mut qb, caller, lat, lng, READABLE_RADIUS_M);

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
    caller: Caller,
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
    // A guest has no friends, so the overlay is empty and only the public count shows.
    let friends: Vec<(String, i64)> = match caller {
        Caller::User(id) => {
            let mut fr_qb = QueryBuilder::new(
                "SELECT p.h3_r9, COUNT(*) FROM posts p WHERE p.user_id IN (SELECT friend_id FROM friendships WHERE user_id = "
            );
            fr_qb.push_bind(id);
            fr_qb.push(") AND p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility IN ('public', 'friends')");
            push_filter_conditions(&mut fr_qb, filter);
            fr_qb.push(" GROUP BY p.h3_r9");
            fr_qb.build_query_as().fetch_all(pool).await?
        }
        Caller::Guest => Vec::new(),
    };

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
    caller: Caller,
) -> Result<(Vec<DiscoveryCluster>, chrono::DateTime<chrono::Utc>), AppError> {
    // Captured before reading rows so it's a safe `since` for the first /changed call.
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let cells = lat_lng_to_cells(lat, lng, Resolution::Nine, DISCOVERY_RADIUS_M)?;
    let by_cell = aggregate_discovery_cells(pool, &cells, filter, caller).await?;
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
    caller: Caller,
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
    let by_cell = aggregate_discovery_cells(pool, &cells_to_count, filter, caller).await?;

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
         WHERE p.id = ANY("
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

// ── Points feed ───────────────────────────────────────────────────────────────

const POINTS_SELECT: &str =
    "SELECT p.id, ST_Y(p.location) AS lat, ST_X(p.location) AS lng,
            p.h3_r9 AS cell, p.upvotes - p.downvotes AS score,
            p.published_at, p.visibility, p.post_type, ";

fn push_points_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    qb.push(POINTS_SELECT);
    push_is_friend_col(qb, caller);
    qb.push(", ");
    push_is_own_col(qb, caller);
    qb.push(" FROM posts p WHERE true");
}

/// Pushes the SkeletonRow SELECT columns and `FROM posts p WHERE ` opener. Used by
/// `get_post_points_skeleton` and the spatial/temporal sub-queries inside
/// `get_post_points_delta` so the column list is the single source of truth.
fn push_skeleton_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller, friends: &[Uuid]) {
    qb.push(
        "SELECT p.id, ST_Y(p.location) AS lat, ST_X(p.location) AS lng,
                p.upvotes - p.downvotes AS score, p.published_at, p.visibility, p.post_type, ",
    );
    push_is_friend_col_arr(qb, friends);
    qb.push(", ");
    push_is_own_col(qb, caller);
    qb.push(" FROM posts p WHERE ");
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
    caller: Caller,
) -> Result<(Vec<PostPoint>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let mut qb = QueryBuilder::new("");
    push_points_select(&mut qb, caller);
    push_visibility_filter(&mut qb, caller);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    if friends_only { push_friends_only_filter(&mut qb, caller); }

    let points = qb.build_query_as::<PostPoint>().fetch_all(pool).await?;
    Ok((points, snapshot_at))
}

/// The caller's friend ids, or an empty list for a guest. Fetched once so the points query can
/// resolve friendship by array membership instead of a per-row subquery.
async fn fetch_friend_ids(pool: &PgPool, caller: Caller) -> Result<Vec<Uuid>, AppError> {
    match caller {
        Caller::User(id) => Ok(
            sqlx::query_scalar("SELECT friend_id FROM friendships WHERE user_id = $1")
                .bind(id)
                .fetch_all(pool)
                .await?,
        ),
        Caller::Guest => Ok(Vec::new()),
    }
}

/// Readable points for the binary `/posts/points` payload, optionally narrowed to the
/// `(inner, outer]` metre band for radial-cursor chunking. `outer` is clamped to the readable
/// radius — the geofence is absolute, so a client can't read past it by inflating `outer`. Same
/// visibility rule as [`get_post_points_full`]; resolves friendship via a prefetched id list.
pub async fn get_post_points_skeleton(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    inner: f64,
    outer: f64,
    filter: &PostFilter,
    friends_only: bool,
    caller: Caller,
) -> Result<(Vec<SkeletonRow>, chrono::DateTime<chrono::Utc>), AppError> {
    let outer = outer.min(READABLE_RADIUS_M);
    let inner = inner.max(0.0);
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;
    let friends = fetch_friend_ids(pool, caller).await?;

    let mut qb = QueryBuilder::new("");
    push_skeleton_select(&mut qb, caller, &friends);
    push_readable_predicate_arr(&mut qb, caller, &friends);
    push_annulus(&mut qb, lat, lng, inner, outer);
    push_filter_conditions(&mut qb, filter);
    if friends_only {
        push_friends_only_filter_arr(&mut qb, &friends);
    }

    let rows = qb.build_query_as::<SkeletonRow>().fetch_all(pool).await?;
    Ok((rows, snapshot_at))
}

/// Membership and content delta for `/posts/points/changed`.
///
/// Membership additions are restricted to the `(inner, outer]` band. An "anchor call" is one
/// where `outer >= READABLE_RADIUS_M` after clamping: only then does the function also run the
/// temporal content-change scan and tombstone scan, and treat the cursor as advancing. Non-anchor
/// (mid-sweep) calls return spatial membership additions only — empty removed list, no content
/// overlay — so they can't be mistaken for a full delta cycle.
pub async fn get_post_points_delta(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    prev_lat: f64,
    prev_lng: f64,
    inner: f64,
    outer: f64,
    since: chrono::DateTime<chrono::Utc>,
    filter: &PostFilter,
    friends_only: bool,
    caller: Caller,
) -> Result<(Vec<SkeletonRow>, Vec<Uuid>, chrono::DateTime<chrono::Utc>), AppError> {
    let outer = outer.min(READABLE_RADIUS_M);
    let inner = inner.max(0.0);
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;
    let friends = fetch_friend_ids(pool, caller).await?;
    let is_anchor = outer >= READABLE_RADIUS_M;

    // Spatial membership query: posts newly in the `(inner, outer]` band that weren't in the prev disc.
    let mut spatial_qb = QueryBuilder::new("");
    push_skeleton_select(&mut spatial_qb, caller, &friends);
    push_readable_predicate_arr(&mut spatial_qb, caller, &friends);
    push_annulus(&mut spatial_qb, lat, lng, inner, outer);
    spatial_qb.push(" AND NOT");
    push_prev_dwithin(&mut spatial_qb, prev_lat, prev_lng);
    push_filter_conditions(&mut spatial_qb, filter);
    if friends_only {
        push_friends_only_filter_arr(&mut spatial_qb, &friends);
    }
    let mut upserts: Vec<SkeletonRow> = spatial_qb.build_query_as::<SkeletonRow>().fetch_all(pool).await?;

    let mut removed_ids: Vec<Uuid> = Vec::new();

    if is_anchor {
        // Temporal content query: full disc, readable posts whose access_at changed since `since`.
        let mut temporal_qb = QueryBuilder::new("");
        push_skeleton_select(&mut temporal_qb, caller, &friends);
        push_readable_predicate_arr(&mut temporal_qb, caller, &friends);
        push_st_dwithin(&mut temporal_qb, lat, lng, READABLE_RADIUS_M);
        temporal_qb.push(" AND p.access_at > ").push_bind(since);
        push_filter_conditions(&mut temporal_qb, filter);
        if friends_only {
            push_friends_only_filter_arr(&mut temporal_qb, &friends);
        }
        let temporal: Vec<SkeletonRow> = temporal_qb.build_query_as::<SkeletonRow>().fetch_all(pool).await?;

        upserts.extend(temporal);
        upserts.sort_unstable_by_key(|r| r.id);
        upserts.dedup_by_key(|r| r.id);

        // Tombstone query: was in prev disc, changed since `since`, no longer readable or in new disc.
        let mut tomb_qb = QueryBuilder::new("SELECT p.id FROM posts p WHERE");
        push_prev_dwithin(&mut tomb_qb, prev_lat, prev_lng);
        tomb_qb.push(" AND p.access_at > ").push_bind(since);
        tomb_qb.push(" AND NOT (");
        push_readable_predicate_arr(&mut tomb_qb, caller, &friends);
        push_st_dwithin(&mut tomb_qb, lat, lng, READABLE_RADIUS_M);
        tomb_qb.push(")");

        removed_ids = tomb_qb.build().fetch_all(pool).await?
            .iter().map(|r| r.get("id")).collect();
    }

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
    caller: Caller,
) -> Result<(Vec<PointStats>, chrono::DateTime<chrono::Utc>), AppError> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;
    let friends = fetch_friend_ids(pool, caller).await?;

    let mut qb = QueryBuilder::new(
        "SELECT p.id, p.upvotes - p.downvotes AS score FROM posts p WHERE ",
    );
    push_readable_predicate_arr(&mut qb, caller, &friends);
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    qb.push(" AND p.engagement_at > ").push_bind(since);
    push_filter_conditions(&mut qb, filter);
    if friends_only { push_friends_only_filter_arr(&mut qb, &friends); }

    let stats = qb.build_query_as::<PointStats>().fetch_all(pool).await?;
    Ok((stats, snapshot_at))
}

// ── Map far layer ─────────────────────────────────────────────────────────────

/// One far cell's aggregated signals, as returned by [`get_map_far_cells`] (before the cell id is
/// resolved to its `u64` wire form).
#[derive(Default)]
pub struct FarCellAgg {
    pub heat: u8,
    pub patina: u8,
    pub friend_ids: Vec<Uuid>,
}

/// Far-layer **heat** — how lively a cell is *right now*. Placeholder: recent (last-7-day) post
/// count, log-scaled to a `u8`. Edit *this* function when tuning heat (time-decay, unique-user
/// weighting) — tracked in `docs/map_endpoint.md`.
fn heat(recent_posts: i64) -> u8 {
    log_bucket(recent_posts)
}

/// Far-layer **patina** — a cell's accumulated, age-agnostic *presence*. Placeholder: all-time post
/// count, log-scaled to a `u8`. Edit *this* function when tuning patina (unique-user weighting) —
/// tracked in `docs/map_endpoint.md`.
fn patina(total_posts: i64) -> u8 {
    log_bucket(total_posts)
}

/// Shared placeholder curve behind [`heat`] and [`patina`]: raw `count → u8`, log-scaled. Only the
/// shape the two happen to share *today* — they're expected to diverge once tuned, so edit them,
/// not this.
fn log_bucket(n: i64) -> u8 {
    (24.0 * ((1 + n.max(0)) as f64).log2()).round().min(255.0) as u8
}

/// Per-cell heat/patina + friend-post aggregation for the `/map` far layer, over a given cell
/// set. Two independent queries merged in Rust rather than one join, because they have different
/// shapes and different cost profiles:
///
/// - **Public signal** (heat/patina): counts public, active, published posts per cell — both
///   all-time (`patina`) and last-7-days (`heat`) — restricted to `cells` directly in SQL so it
///   can use a covering index and stay index-only.
/// - **Friend signal**: which friends have posted where (public or friends-tier, never private),
///   for the tap-to-see-friends list. This one is driven from the caller's friend set instead —
///   deliberately **not** filtered by the cell array in SQL. Binding a ~1000-cell array forces the
///   planner to rebuild that bitmap once per friend, which is the same query-plan trap the
///   discovery endpoint hit; fetching the friends' (small) post set unfiltered and dropping
///   out-of-cell-set rows in the Rust merge avoids it. A guest has no friends, so this half is
///   empty and only the public heat/patina shows.
///
/// No `PostFilter` here — `/map` filtering (from/to/months/friends_only) is deliberately parked
/// for a later design pass; this aggregation is always unfiltered.
///
/// Returns only non-empty cells, keyed by cell string, each mapped to a [`FarCellAgg`].
pub async fn get_map_far_cells(
    pool: &PgPool,
    cells: &[String],
    caller: Caller,
) -> Result<HashMap<String, FarCellAgg>, AppError> {
    if cells.is_empty() {
        return Ok(HashMap::new());
    }

    let mut pub_qb = QueryBuilder::new(
        "SELECT p.h3_r9,
                COUNT(*) AS total,
                COUNT(*) FILTER (WHERE p.published_at > now() - interval '7 days') AS recent
         FROM posts p WHERE p.h3_r9 = ANY(",
    );
    pub_qb.push_bind(cells);
    pub_qb.push(") AND p.visibility = 'public' AND p.deleted_at IS NULL AND p.published_at IS NOT NULL");
    pub_qb.push(" GROUP BY p.h3_r9");
    let public: Vec<(String, i64, i64)> = pub_qb.build_query_as().fetch_all(pool).await?;

    let friends: Vec<(String, Uuid)> = match caller {
        Caller::User(id) => {
            let mut fr_qb = QueryBuilder::new(
                "SELECT p.h3_r9, p.user_id FROM posts p
                 WHERE p.user_id IN (SELECT friend_id FROM friendships WHERE user_id = ",
            );
            fr_qb.push_bind(id);
            fr_qb.push(") AND p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility IN ('public', 'friends')");
            fr_qb.build_query_as().fetch_all(pool).await?
        }
        Caller::Guest => Vec::new(),
    };

    // Merge on the union of cells: a cell shows if it has public activity or a friend post.
    let cell_set: std::collections::HashSet<&str> = cells.iter().map(String::as_str).collect();
    let mut by_cell: HashMap<String, FarCellAgg> = HashMap::new();
    for (cell, total, recent) in public {
        let entry = by_cell.entry(cell).or_default();
        entry.heat = heat(recent);
        entry.patina = patina(total);
    }
    for (cell, user_id) in friends {
        if cell_set.contains(cell.as_str()) {
            let entry = by_cell.entry(cell).or_default();
            if !entry.friend_ids.contains(&user_id) {
                entry.friend_ids.push(user_id);
            }
        }
    }
    Ok(by_cell)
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
