use sqlx::QueryBuilder;
use uuid::Uuid;
use crate::auth::middleware::Caller;
use crate::error::AppError;
use super::models::PostFilter;

pub const READABLE_RADIUS_M: f64 = 500.0;
pub const DISCOVERY_RADIUS_M: f64 = 5000.0;
pub const SOFT_DELETE_DAYS: i32 = 30;
/// Far-layer settling radius for `/map` — deliberately far short of [`DISCOVERY_RADIUS_M`].
/// Provisional: the far layer is a near-edge glow, not the old wide discovery disc, and this
/// value is expected to move as that rendering distance gets tuned.
pub const MAP_FAR_RADIUS_M: f64 = 1500.0;

// ── Shared query builder helpers ──────────────────────────────────────────────

pub(super) fn push_filter_conditions(qb: &mut QueryBuilder<sqlx::Postgres>, filter: &PostFilter) {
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

/// Emits the boolean predicate for "this `posts p` row is readable by `caller`": not deleted,
/// published, and visible. For a [`Caller::User`] that means public, the caller's own, or a
/// friend's `friends`-tier post; for a [`Caller::Guest`] it collapses to public-only (no own or
/// friends branch — a guest has no identity to satisfy them). Written with no leading `AND` and
/// fully parenthesised so callers can use it positively (`AND <pred>`) or negatively
/// (`AND NOT <pred>`). This is the single source of truth for the visibility rule — every read
/// path and the write-time permission check route through it so they cannot diverge.
pub(super) fn push_readable_predicate(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    match caller {
        Caller::Guest => {
            qb.push("(p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility = 'public')");
        }
        Caller::User(id) => {
            qb.push("(p.deleted_at IS NULL AND p.published_at IS NOT NULL AND (p.visibility = 'public' OR p.user_id = ");
            qb.push_bind(id);
            qb.push(" OR (p.visibility = 'friends' AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
            qb.push_bind(id);
            qb.push(" AND f.friend_id = p.user_id))))");
        }
    }
}

pub(super) fn push_visibility_filter(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    qb.push(" AND ");
    push_readable_predicate(qb, caller);
}

/// Bare `ST_DWithin(...)` distance predicate (no leading `AND`), so it can sit inside an `OR`.
fn push_dwithin_expr(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, radius_m: f64) {
    qb.push("ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {radius_m})"));
}

pub(super) fn push_st_dwithin(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, radius_m: f64) {
    qb.push(" AND ");
    push_dwithin_expr(qb, lat, lng, radius_m);
}

/// Restricts to posts in the `(inner, outer]` metre band around the point. `inner = 0` is the full
/// disc out to `outer`.
pub(super) fn push_annulus(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, inner: f64, outer: f64) {
    push_st_dwithin(qb, lat, lng, outer);
    if inner > 0.0 {
        qb.push(" AND NOT ");
        push_dwithin_expr(qb, lat, lng, inner);
    }
}

/// The single-post geofence rule: the caller's own posts are readable from anywhere, everyone
/// else's only within `radius_m`. A guest has no own posts, so this collapses to in-range only —
/// which keeps the geofence absolute (only an author escapes it).
pub(super) fn push_own_or_in_range(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller, lat: f64, lng: f64, radius_m: f64) {
    match caller {
        Caller::User(id) => {
            qb.push(" AND (p.user_id = ");
            qb.push_bind(id);
            qb.push(" OR ");
            push_dwithin_expr(qb, lat, lng, radius_m);
            qb.push(")");
        }
        Caller::Guest => push_st_dwithin(qb, lat, lng, radius_m),
    }
}

/// `user_vote` projection — the caller's own vote direction on the row, or NULL for a guest.
pub(super) fn push_user_vote_col(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    match caller {
        Caller::User(id) => {
            qb.push("(SELECT direction FROM votes WHERE post_id = p.id AND user_id = ");
            qb.push_bind(id);
            qb.push(") AS user_vote");
        }
        Caller::Guest => { qb.push("NULL::text AS user_vote"); }
    }
}

/// `is_friend` projection — whether the row's author is the caller's friend; always false for a guest.
pub(super) fn push_is_friend_col(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    match caller {
        Caller::User(id) => {
            qb.push("EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
            qb.push_bind(id);
            qb.push(" AND f.friend_id = p.user_id) AS is_friend");
        }
        Caller::Guest => { qb.push("false AS is_friend"); }
    }
}

/// `is_own` projection — whether the caller authored the row; always false for a guest.
pub(super) fn push_is_own_col(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    match caller {
        Caller::User(id) => {
            qb.push("(p.user_id = ");
            qb.push_bind(id);
            qb.push(") AS is_own");
        }
        Caller::Guest => { qb.push("false AS is_own"); }
    }
}

pub(super) fn push_post_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    qb.push(
        "SELECT p.id, p.user_id, u.username, u.display_name, u.avatar_url, p.body,
                ST_X(p.location) AS lng, ST_Y(p.location) AS lat,
                p.image_url, p.post_type, p.visibility,
                p.upvotes, p.downvotes, p.pinned_at, p.published_at, "
    );
    push_user_vote_col(qb, caller);
    qb.push(", (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count, ");
    push_is_friend_col(qb, caller);
    qb.push(" FROM posts p JOIN users u ON u.id = p.user_id");
}

/// Restricts a points/map query to the caller's friends' posts. A guest has no friends, so the
/// filter is unsatisfiable (`AND false`) — a guest who passes `friends_only` gets an empty set.
pub(super) fn push_friends_only_filter(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller) {
    match caller {
        Caller::User(id) => {
            qb.push(" AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
            qb.push_bind(id);
            qb.push(" AND f.friend_id = p.user_id)");
        }
        Caller::Guest => { qb.push(" AND false"); }
    }
}

// ── Array-bound friend predicates ─────────────────────────────────────────────
// Siblings of the `EXISTS`-over-`friendships` builders above, taking a friend-id list the caller
// has already fetched once. They turn a per-row subquery into a single array membership test. An
// empty list (a guest, or a user with no friends) makes every `= ANY` false, matching the guest
// behaviour of the originals.

/// `is_friend` projection against a prefetched friend list.
pub(super) fn push_is_friend_col_arr(qb: &mut QueryBuilder<sqlx::Postgres>, friends: &[Uuid]) {
    qb.push("(p.user_id = ANY(");
    qb.push_bind(friends);
    qb.push(")) AS is_friend");
}

/// Readable-row predicate against a prefetched friend list. Mirrors [`push_readable_predicate`]
/// with the `friends`-tier branch resolved by array membership instead of a subquery.
pub(super) fn push_readable_predicate_arr(qb: &mut QueryBuilder<sqlx::Postgres>, caller: Caller, friends: &[Uuid]) {
    match caller {
        Caller::Guest => {
            qb.push("(p.deleted_at IS NULL AND p.published_at IS NOT NULL AND p.visibility = 'public')");
        }
        Caller::User(id) => {
            qb.push("(p.deleted_at IS NULL AND p.published_at IS NOT NULL AND (p.visibility = 'public' OR p.user_id = ");
            qb.push_bind(id);
            qb.push(" OR (p.visibility = 'friends' AND p.user_id = ANY(");
            qb.push_bind(friends);
            qb.push("))))");
        }
    }
}

/// Restricts a query to a prefetched friend list; an empty list yields no rows.
pub(super) fn push_friends_only_filter_arr(qb: &mut QueryBuilder<sqlx::Postgres>, friends: &[Uuid]) {
    qb.push(" AND p.user_id = ANY(");
    qb.push_bind(friends);
    qb.push(")");
}

// ── Visibility check ──────────────────────────────────────────────────────────

pub async fn post_visible_to(
    executor: impl sqlx::PgExecutor<'_>,
    post_id: Uuid,
    caller: Caller,
) -> Result<bool, AppError> {
    let mut qb = QueryBuilder::new("SELECT EXISTS(SELECT 1 FROM posts p WHERE p.id = ");
    qb.push_bind(post_id);
    qb.push(" AND ");
    push_readable_predicate(&mut qb, caller);
    qb.push(")");
    let visible: bool = qb.build_query_scalar().fetch_one(executor).await?;
    Ok(visible)
}

// ── Vote-count helper (used by writes) ────────────────────────────────────────

pub(super) async fn recalculate_vote_counts(
    executor: impl sqlx::PgExecutor<'_>,
    post_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE posts SET
            upvotes     = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'up'),
            downvotes   = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'down'),
            engagement_at = now()
         WHERE id = $1",
    )
    .bind(post_id)
    .execute(executor)
    .await?;
    Ok(())
}

// ── Submodules ────────────────────────────────────────────────────────────────

mod reads;
mod writes;

pub use reads::*;
pub use writes::*;

#[cfg(test)]
mod tests;
