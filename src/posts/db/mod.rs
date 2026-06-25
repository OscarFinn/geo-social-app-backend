use sqlx::QueryBuilder;
use uuid::Uuid;
use crate::error::AppError;
use super::models::PostFilter;

pub const READABLE_RADIUS_M: f64 = 500.0;
pub const DISCOVERY_RADIUS_M: f64 = 5000.0;
pub const SOFT_DELETE_DAYS: i32 = 30;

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

/// Emits the boolean predicate for "this `posts p` row is readable by `caller_id`": not deleted,
/// published, and visible (public, the caller's own, or a friend's `friends`-tier post). Written
/// with no leading `AND` and fully parenthesised so callers can use it positively (`AND <pred>`)
/// or negatively (`AND NOT <pred>`). This is the single source of truth for the visibility rule —
/// every read path and the write-time permission check route through it so they cannot diverge.
pub(super) fn push_readable_predicate(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push("(p.deleted_at IS NULL AND p.published_at IS NOT NULL AND (p.visibility = 'public' OR p.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" OR (p.visibility = 'friends' AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" AND f.friend_id = p.user_id))))");
}

pub(super) fn push_visibility_filter(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(" AND ");
    push_readable_predicate(qb, caller_id);
}

pub(super) fn push_st_dwithin(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, radius_m: f64) {
    qb.push(" AND ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {radius_m})"));
}

pub(super) fn push_post_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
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

pub(super) fn push_friends_only_filter(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(" AND EXISTS (SELECT 1 FROM friendships f WHERE f.user_id = ");
    qb.push_bind(caller_id);
    qb.push(" AND f.friend_id = p.user_id)");
}

// ── Visibility check ──────────────────────────────────────────────────────────

pub async fn post_visible_to(
    executor: impl sqlx::PgExecutor<'_>,
    post_id: Uuid,
    caller_id: Uuid,
) -> Result<bool, AppError> {
    let mut qb = QueryBuilder::new("SELECT EXISTS(SELECT 1 FROM posts p WHERE p.id = ");
    qb.push_bind(post_id);
    qb.push(" AND ");
    push_readable_predicate(&mut qb, caller_id);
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
