use super::super::far_signals::{self, AuthorMarks, PatinaInputs, PulseInputs};
use super::super::geo::{cell_id_to_u64, lat_lng_to_cells};
use super::super::models::{DeletedPostSummary, PointStats, Post, PostStats};
use super::super::points_codec::{FarCell, NearPoint};
use super::{
    MAP_FAR_RADIUS_M, READABLE_RADIUS_M, SOFT_DELETE_DAYS, push_annulus, push_is_friend_col_arr,
    push_is_own_col, push_own_or_in_range, push_post_select, push_readable_predicate_arr,
    push_st_dwithin, push_user_vote_col, push_visibility_filter,
};
use crate::auth::middleware::Caller;
use crate::error::AppError;
use h3o::Resolution;
use sqlx::{PgPool, QueryBuilder, Row};
use std::collections::HashMap;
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

// ── Points feed ───────────────────────────────────────────────────────────────

/// Pushes the NearPoint SELECT columns and `FROM posts p WHERE ` opener. Used by
/// `get_map_near` and the spatial/temporal sub-queries inside
/// `get_map_near_delta` so the column list is the single source of truth.
fn push_near_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller, friends: &[Uuid]) {
    qb.push(
        "SELECT p.id, ST_Y(p.location) AS lat, ST_X(p.location) AS lng,
                p.upvotes - p.downvotes AS score, p.published_at, p.visibility, p.post_type, ",
    );
    push_is_friend_col_arr(qb, friends);
    qb.push(", ");
    push_is_own_col(qb, caller);
    qb.push(" FROM posts p WHERE ");
}

/// A bare `ST_DWithin(post, point, NEAR_RADIUS)` fragment — "is the post inside the near-zone disc
/// around `(lat, lng)`". No leading `AND`, so callers compose it after `WHERE`/`AND`/`NOT`
/// themselves. Position-agnostic: the movement delta calls it for both the prev and new positions.
fn push_within_near(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64) {
    qb.push(" ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {})", READABLE_RADIUS_M));
}

/// The caller's friend ids, or an empty list for a guest. Fetched once so the points query can
/// resolve friendship by array membership instead of a per-row subquery. `pub(crate)` so callers
/// that need to share one prefetch across multiple queries (e.g. the `/map` handler, across its
/// near and far layers) can fetch it themselves instead of going through
/// [`get_map_near`].
pub(crate) async fn fetch_friend_ids(pool: &PgPool, caller: Caller) -> Result<Vec<Uuid>, AppError> {
    match caller {
        Caller::User(id) => Ok(sqlx::query_scalar(
            "SELECT friend_id FROM friendships WHERE user_id = $1",
        )
        .bind(id)
        .fetch_all(pool)
        .await?),
        Caller::Guest => Ok(Vec::new()),
    }
}

/// Readable points for the `/map` near layer, optionally narrowed to the `(inner, outer]` metre
/// band for radial-cursor chunking. `outer` is clamped to the readable radius — the geofence is
/// absolute, so a client can't read past it by inflating `outer`. Visibility follows the readable
/// predicate (own posts plus the public/friends-tier the caller may see); friendship resolves via
/// the prefetched `friends` id list, shared with the far layer by the caller. `/map` parks
/// filtering, so this takes no date-range/month/friends-only params.
pub async fn get_map_near(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    inner: f64,
    outer: f64,
    caller: Caller,
    friends: &[Uuid],
) -> Result<(Vec<NearPoint>, chrono::DateTime<chrono::Utc>), AppError> {
    let outer = outer.min(READABLE_RADIUS_M);
    let inner = inner.max(0.0);
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    let mut qb = QueryBuilder::new("");
    push_near_select(&mut qb, caller, friends);
    push_readable_predicate_arr(&mut qb, caller, friends);
    push_annulus(&mut qb, lat, lng, inner, outer);

    let rows = qb.build_query_as::<NearPoint>().fetch_all(pool).await?;
    Ok((rows, snapshot_at))
}

/// Near-layer delta for `/map/delta` under the two-anchor model. Returns the `NEAR_POINTS` upserts,
/// an optional `REMOVED_POINTS` set, and the snapshot the client echoes as its next `since`.
///
/// - `NEAR_POINTS` (every call): readable posts newly in the `(inner, outer]` band — in the band but
///   not in the prev disc. On an anchor call (`outer >= READABLE_RADIUS_M`) the full-disc content
///   upserts (posts whose `access_at` moved since `since`) are merged in and deduped.
/// - Removals are authoritative only on the **first** call (`inner == 0`, movement removals — posts
///   in the prev disc but not the new disc) and the **anchor** call (content tombstones — posts in
///   the prev disc, changed since `since`, no longer readable/in the new disc). A mid-sweep band call
///   returns `None` so the client can't mistake an absent removal set for "nothing removed".
///
/// `/map` parks filtering, so this takes no date-range/month/friends-only params; friendship
/// resolves via the prefetched `friends` list, shared with the far layer by the handler.
#[allow(clippy::too_many_arguments)]
pub async fn get_map_near_delta(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    prev_lat: f64,
    prev_lng: f64,
    inner: f64,
    outer: f64,
    since: chrono::DateTime<chrono::Utc>,
    caller: Caller,
    friends: &[Uuid],
) -> Result<
    (
        Vec<NearPoint>,
        Option<Vec<Uuid>>,
        chrono::DateTime<chrono::Utc>,
    ),
    AppError,
> {
    let outer = outer.min(READABLE_RADIUS_M);
    let inner = inner.max(0.0);
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;
    let is_first = inner == 0.0;
    let is_anchor = outer >= READABLE_RADIUS_M;

    // Band adds: readable posts newly in the `(inner, outer]` band — in the band, not in the prev disc.
    let mut spatial_qb = QueryBuilder::new("");
    push_near_select(&mut spatial_qb, caller, friends);
    push_readable_predicate_arr(&mut spatial_qb, caller, friends);
    push_annulus(&mut spatial_qb, lat, lng, inner, outer);
    spatial_qb.push(" AND NOT");
    push_within_near(&mut spatial_qb, prev_lat, prev_lng);
    let mut upserts: Vec<NearPoint> = spatial_qb
        .build_query_as::<NearPoint>()
        .fetch_all(pool)
        .await?;

    if is_anchor {
        // Content upserts: full new disc, readable posts whose access_at moved since `since`.
        let mut temporal_qb = QueryBuilder::new("");
        push_near_select(&mut temporal_qb, caller, friends);
        push_readable_predicate_arr(&mut temporal_qb, caller, friends);
        push_st_dwithin(&mut temporal_qb, lat, lng, READABLE_RADIUS_M);
        temporal_qb.push(" AND p.access_at > ").push_bind(since);
        let temporal: Vec<NearPoint> = temporal_qb
            .build_query_as::<NearPoint>()
            .fetch_all(pool)
            .await?;
        upserts.extend(temporal);
        upserts.sort_unstable_by_key(|r| r.id);
        upserts.dedup_by_key(|r| r.id);
    }

    let removed = if is_first || is_anchor {
        let mut ids: Vec<Uuid> = Vec::new();

        if is_first {
            // Movement removals: readable posts in the prev disc but not the new disc.
            let mut mv_qb = QueryBuilder::new("SELECT p.id FROM posts p WHERE ");
            push_readable_predicate_arr(&mut mv_qb, caller, friends);
            mv_qb.push(" AND");
            push_within_near(&mut mv_qb, prev_lat, prev_lng);
            mv_qb.push(" AND NOT");
            push_within_near(&mut mv_qb, lat, lng);
            let mv: Vec<Uuid> = mv_qb
                .build()
                .fetch_all(pool)
                .await?
                .iter()
                .map(|r| r.get("id"))
                .collect();
            ids.extend(mv);
        }

        if is_anchor {
            // Content tombstones: in the prev disc, changed since `since`, no longer readable/in the new disc.
            let mut tomb_qb = QueryBuilder::new("SELECT p.id FROM posts p WHERE");
            push_within_near(&mut tomb_qb, prev_lat, prev_lng);
            tomb_qb.push(" AND p.access_at > ").push_bind(since);
            tomb_qb.push(" AND NOT (");
            push_readable_predicate_arr(&mut tomb_qb, caller, friends);
            push_st_dwithin(&mut tomb_qb, lat, lng, READABLE_RADIUS_M);
            tomb_qb.push(")");
            let tomb: Vec<Uuid> = tomb_qb
                .build()
                .fetch_all(pool)
                .await?
                .iter()
                .map(|r| r.get("id"))
                .collect();
            ids.extend(tomb);
        }

        ids.sort_unstable();
        ids.dedup();
        Some(ids)
    } else {
        None
    };

    Ok((upserts, removed, snapshot_at))
}

// ── Map far layer ─────────────────────────────────────────────────────────────

/// One far cell's aggregated signals, as returned by [`get_map_far`] (before the cell id is
/// resolved to its `u64` wire form).
#[derive(Default)]
pub struct FarCellAgg {
    pub pulse: u8,
    pub patina: u8,
    pub friend_ids: Vec<Uuid>,
}

/// Per-cell pulse/patina + friend-post aggregation for the `/map` far layer, over a given cell
/// set. Three independent queries merged in Rust rather than one join, because they have different
/// shapes and different cost profiles:
///
/// - **Cell stats**: per-cell counts (`total`, `last_24h`, `last_7d`, `active_months`,
///   `weeks_since_first`) over public, active, published posts — restricted to `cells` directly in
///   SQL so it can use a covering index and stay index-only. Computed as a two-level aggregate:
///   an inner `GROUP BY (h3_r9, month)` pre-aggregates to a hashable, few-thousand-row grain, and
///   an outer `GROUP BY h3_r9` sums/re-derives the per-cell totals from those month rows — this
///   avoids sorting every qualifying post by `(cell, month)`, which is what a single
///   `COUNT(DISTINCT date_trunc('month', published_at))` forces the planner to do. Feeds
///   [`far_signals::pulse`] via [`PulseInputs`].
/// - **Author marks**: per-(cell, author) post/upvote totals over the same post set, feeding
///   [`far_signals::patina`] via [`PatinaInputs`] — a cell's `distinct_authors` and per-author log
///   caps both come from grouping these rows by cell.
/// - **Friend signal**: which friends have posted where (public or friends-tier, never private),
///   for the tap-to-see-friends list. Driven from the prefetched `friends` id list (shared with the
///   near layer by the caller) instead of the cell array — deliberately **not** filtered by the cell
///   array in SQL. Binding a ~1000-cell array forces the planner to rebuild that bitmap once per
///   friend, which is the same query-plan trap the discovery endpoint hit; fetching the friends'
///   (small) post set unfiltered and dropping out-of-cell-set rows in the Rust merge avoids it. An
///   empty `friends` list (a guest, or a user with no friends) yields no friend rows, so this half
///   is empty and only the public pulse/patina shows.
///
/// A cell with no public rows but a friend post still surfaces (today's friend-overlay-only
/// behaviour) — its `PulseInputs`/`PatinaInputs` are simply empty, which the formulas already
/// quantise to `0` without any special-casing here.
///
/// No date-range/month/friends-only filtering here — `/map` filtering is deliberately parked for a
/// later design pass; this aggregation is always unfiltered.
///
/// Returns only non-empty cells, keyed by cell string, each mapped to a [`FarCellAgg`].
pub async fn get_map_far(
    pool: &PgPool,
    cells: &[String],
    friends: &[Uuid],
) -> Result<HashMap<String, FarCellAgg>, AppError> {
    if cells.is_empty() {
        return Ok(HashMap::new());
    }

    let mut stats_qb = QueryBuilder::new(
        "SELECT h3_r9,
                SUM(cnt)::bigint AS total,
                SUM(c24)::bigint AS last_24h,
                SUM(c7)::bigint AS last_7d,
                COUNT(*) AS active_months,
                (EXTRACT(EPOCH FROM (now() - MIN(first_at))) / 604800.0)::float8 AS weeks_since_first
         FROM (
             SELECT h3_r9,
                    COUNT(*) AS cnt,
                    COUNT(*) FILTER (WHERE published_at > now() - interval '1 day') AS c24,
                    COUNT(*) FILTER (WHERE published_at > now() - interval '7 days') AS c7,
                    MIN(published_at) AS first_at
             FROM posts WHERE h3_r9 = ANY(",
    );
    stats_qb.push_bind(cells);
    stats_qb
        .push(") AND visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL");
    stats_qb.push(
        " GROUP BY h3_r9, date_trunc('month', published_at)
         ) months
         GROUP BY h3_r9",
    );
    let cell_stats: Vec<(String, i64, i64, i64, i64, f64)> =
        stats_qb.build_query_as().fetch_all(pool).await?;

    let mut marks_qb = QueryBuilder::new(
        "SELECT h3_r9, user_id, COUNT(*) AS posts, SUM(upvotes) AS upvotes
         FROM posts WHERE h3_r9 = ANY(",
    );
    marks_qb.push_bind(cells);
    marks_qb
        .push(") AND visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL");
    marks_qb.push(" GROUP BY h3_r9, user_id");
    let author_marks: Vec<(String, Uuid, i64, i64)> =
        marks_qb.build_query_as().fetch_all(pool).await?;

    // Friend posts by cell, from the prefetched id list. An empty `friends` slice yields
    // `= ANY('{}')`, which matches no rows — the correct empty overlay for a guest.
    let mut fr_qb =
        QueryBuilder::new("SELECT p.h3_r9, p.user_id FROM posts p WHERE p.user_id = ANY(");
    fr_qb.push_bind(friends);
    fr_qb.push(") AND p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility IN ('public', 'friends')");
    let friend_posts: Vec<(String, Uuid)> = fr_qb.build_query_as().fetch_all(pool).await?;

    // Group author marks by cell so each cell's `distinct_authors` and per-author terms are ready
    // to hand to `PatinaInputs` below.
    let mut marks_by_cell: HashMap<String, Vec<AuthorMarks>> = HashMap::new();
    for (cell, _user_id, posts, upvotes) in author_marks {
        marks_by_cell
            .entry(cell)
            .or_default()
            .push(AuthorMarks { posts, upvotes });
    }

    // Merge on the union of cells: a cell shows if it has public activity or a friend post.
    let cell_set: std::collections::HashSet<&str> = cells.iter().map(String::as_str).collect();
    let mut by_cell: HashMap<String, FarCellAgg> = HashMap::new();
    for (cell, total, last_24h, last_7d, active_months, weeks_since_first) in cell_stats {
        let authors = marks_by_cell.remove(&cell).unwrap_or_default();
        let pulse_inputs = PulseInputs {
            velocity: last_24h,
            momentum: last_7d,
            distinct_authors: authors.len() as i64,
            total,
            weeks_since_first,
        };
        let patina_inputs = PatinaInputs {
            authors,
            active_months,
        };
        let entry = by_cell.entry(cell).or_default();
        entry.pulse = far_signals::pulse(&pulse_inputs);
        entry.patina = far_signals::patina(&patina_inputs);
    }
    for (cell, user_id) in friend_posts {
        if cell_set.contains(cell.as_str()) {
            let entry = by_cell.entry(cell).or_default();
            if !entry.friend_ids.contains(&user_id) {
                entry.friend_ids.push(user_id);
            }
        }
    }
    Ok(by_cell)
}

/// Far-layer delta for `/map/delta` — the set reconciliation between the prev and new far cover, run
/// on the first (`inner == 0`) call only. Returns the `FAR_CELLS` to (re)load and the `REMOVED_CELLS`
/// to drop.
///
/// - **entered** = cells newly in `MAP_FAR_RADIUS_M` cover (moved in); **exited** = cells that left
///   it; **overlap** = cells in both; **changed_overlap** = overlap cells with any post touched since
///   `since` (a cell appeared or emptied).
/// - `FAR_CELLS` = the non-empty aggregation of `entered ∪ changed_overlap`.
/// - `REMOVED_CELLS` = `exited`, plus `changed_overlap` cells that aggregate empty (emptied out).
///   `entered`/`changed_overlap` are disjoint from `exited`, so nothing is double-counted.
pub async fn get_map_far_delta(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    prev_lat: f64,
    prev_lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    friends: &[Uuid],
) -> Result<(Vec<FarCell>, Vec<u64>), AppError> {
    let new_cells = lat_lng_to_cells(lat, lng, Resolution::Nine, MAP_FAR_RADIUS_M)?;
    let prev_cells = lat_lng_to_cells(prev_lat, prev_lng, Resolution::Nine, MAP_FAR_RADIUS_M)?;
    let new_set: std::collections::HashSet<&str> = new_cells.iter().map(String::as_str).collect();
    let prev_set: std::collections::HashSet<&str> = prev_cells.iter().map(String::as_str).collect();

    let entered: Vec<String> = new_cells
        .iter()
        .filter(|c| !prev_set.contains(c.as_str()))
        .cloned()
        .collect();
    let exited: Vec<String> = prev_cells
        .iter()
        .filter(|c| !new_set.contains(c.as_str()))
        .cloned()
        .collect();
    let overlap: Vec<String> = new_cells
        .iter()
        .filter(|c| prev_set.contains(c.as_str()))
        .cloned()
        .collect();

    // Overlap cells with any post touched since `since` — a cell that appeared or emptied.
    let mut det_qb = QueryBuilder::new("SELECT DISTINCT p.h3_r9 FROM posts p WHERE p.h3_r9 = ANY(");
    det_qb.push_bind(overlap.as_slice());
    det_qb.push(") AND p.access_at > ");
    det_qb.push_bind(since);
    let changed_overlap: Vec<String> = det_qb
        .build()
        .fetch_all(pool)
        .await?
        .iter()
        .map(|r| r.get("h3_r9"))
        .collect();

    // Aggregate the cells that might now need loading: moved-in plus content-changed overlap.
    let mut candidates: Vec<String> = entered;
    candidates.extend(changed_overlap.iter().cloned());
    let by_cell = get_map_far(pool, &candidates, friends).await?;

    // REMOVED_CELLS: cells that left far range, plus changed-overlap cells that came back empty.
    let mut removed: Vec<u64> = Vec::new();
    for cell in &exited {
        removed.push(cell_id_to_u64(cell)?);
    }
    for cell in &changed_overlap {
        if !by_cell.contains_key(cell) {
            removed.push(cell_id_to_u64(cell)?);
        }
    }

    // FAR_CELLS: the non-empty aggregated candidates.
    let far_cells: Vec<FarCell> = by_cell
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

    Ok((far_cells, removed))
}

/// Value-update read for `/map/stats` — the frequent stationary poll that refreshes what the
/// client already holds without touching *which* points/cells are loaded (that's `/map/delta`'s
/// job). Two independent halves:
///
/// - **Near** — score (`upvotes - downvotes`) for in-range readable posts whose `engagement_at`
///   moved since `since`. The absorbed `get_post_points_stats` query, minus its filter params.
/// - **Far** — a candidacy scan over the viewport's far cover, then the existing [`get_map_far`]
///   recompute over that (typically small) candidate set. A candidate that recomputes non-empty is
///   a `FAR_CELLS` upsert; one that recomputes empty is a `REMOVED_CELLS` entry.
///
/// Candidacy is **deliberately unfiltered** by visibility/deleted/published — a deleted post or a
/// public→friends flip must still nominate its cell (that row no longer aggregating is exactly why
/// the cell's bytes changed), and a false-positive nomination (e.g. a private post's own event)
/// just costs a harmless recompute that reproduces the same bytes. The
/// `published_at > since - 7 days` branch catches pulse's silent drift: pulse can move with no
/// event at all as posts age out of its trailing windows, but only a cell whose newest post was
/// still inside the 7-day window at the last poll can have drifted since; a cell that was already
/// quiet then is still quiet now.
///
/// Returns the near score rows, the recomputed non-empty far cells, the cells that recomputed
/// empty, and the snapshot the client echoes as its next `since`.
pub async fn get_map_stats(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    caller: Caller,
    friends: &[Uuid],
) -> Result<
    (
        Vec<PointStats>,
        Vec<FarCell>,
        Vec<u64>,
        chrono::DateTime<chrono::Utc>,
    ),
    AppError,
> {
    let snapshot_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT now()").fetch_one(pool).await?;

    // Near: score changes for in-range readable posts since `since`.
    let mut near_qb =
        QueryBuilder::new("SELECT p.id, p.upvotes - p.downvotes AS score FROM posts p WHERE ");
    push_readable_predicate_arr(&mut near_qb, caller, friends);
    push_st_dwithin(&mut near_qb, lat, lng, READABLE_RADIUS_M);
    near_qb.push(" AND p.engagement_at > ").push_bind(since);
    let near = near_qb
        .build_query_as::<PointStats>()
        .fetch_all(pool)
        .await?;

    // Far candidacy: viewport cells with an engagement/access event since `since`, or a post
    // young enough to still be inside pulse's drifting 7-day window.
    let cells = lat_lng_to_cells(lat, lng, Resolution::Nine, MAP_FAR_RADIUS_M)?;
    let mut cand_qb = QueryBuilder::new("SELECT h3_r9 FROM posts WHERE h3_r9 = ANY(");
    cand_qb.push_bind(&cells);
    cand_qb.push(") AND (engagement_at > ");
    cand_qb.push_bind(since);
    cand_qb.push(" OR access_at > ");
    cand_qb.push_bind(since);
    cand_qb.push(" OR published_at > (");
    cand_qb.push_bind(since);
    cand_qb.push(" - interval '7 days')) GROUP BY h3_r9");
    let candidates: Vec<String> = cand_qb.build_query_scalar().fetch_all(pool).await?;

    let by_cell = get_map_far(pool, &candidates, friends).await?;

    // A candidate the recompute came back empty for is the removed set.
    let mut removed: Vec<u64> = Vec::new();
    for cell in &candidates {
        if !by_cell.contains_key(cell) {
            removed.push(cell_id_to_u64(cell)?);
        }
    }

    let far_cells: Vec<FarCell> = by_cell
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

    Ok((near, far_cells, removed, snapshot_at))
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
