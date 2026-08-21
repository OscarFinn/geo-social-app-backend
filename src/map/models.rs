use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

// ── Point stats ───────────────────────────────────────────────────────────────

/// Score-only update for a held marker — the `POINT_STATS` row in `/map/stats`.
#[derive(Debug, Clone, Serialize, sqlx::FromRow, ToSchema)]
pub struct PointStats {
    pub id: Uuid,
    /// upvotes - downvotes.
    pub score: i32,
}

// ── /map ──────────────────────────────────────────────────────────────────────

/// Query params for the unified `/map` endpoint (full load).
#[derive(Deserialize, IntoParams)]
pub struct MapQuery {
    pub lat: f64,
    pub lng: f64,
    /// Inner radius (m) of the requested near band; 0 (default) starts at the disc centre and
    /// also selects the `FAR_CELLS` full-grid section. `inner > 0` carries near points only, no
    /// far section.
    pub inner: Option<f64>,
    /// Outer radius (m) of the requested near band; clamped to the readable radius (the default).
    pub outer: Option<f64>,
}

/// Query params for the unified `/map/delta` endpoint (movement + content delta).
#[derive(Deserialize, IntoParams)]
pub struct MapDeltaQuery {
    pub lat: f64,
    pub lng: f64,
    pub prev_lat: f64,
    pub prev_lng: f64,
    pub since: DateTime<Utc>,
    /// Inner radius (m) of the requested near band; 0 (default) is the first call — it also carries
    /// the movement removals and the far reconciliation (`FAR_CELLS` + `REMOVED_CELLS`).
    pub inner: Option<f64>,
    /// Outer radius (m) of the requested near band; clamped to the readable radius (the default).
    /// The anchor call (outer at the readable radius) carries the content upserts and tombstones.
    pub outer: Option<f64>,
}

/// Query params for the unified `/map/stats` endpoint (value-update poll). `since` is the cursor —
/// the client echoes back the previous response's `base_time`.
#[derive(Deserialize, IntoParams)]
pub struct MapStatsQuery {
    pub lat: f64,
    pub lng: f64,
    pub since: DateTime<Utc>,
}

/// Query params for `/map/friend` — one-author resync against the caller's current friend
/// list; no `since`, no previous position.
#[derive(Deserialize, IntoParams)]
pub struct MapFriendQuery {
    /// The author whose posts to resync.
    pub user_id: Uuid,
    pub lat: f64,
    pub lng: f64,
}
