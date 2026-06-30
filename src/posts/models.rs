use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use utoipa::{IntoParams, ToSchema};

fn default_limit() -> u32 { 50 }
fn default_offset() -> u32 { 0 }


#[derive(Debug, Clone, Serialize, Deserialize, sqlx::Type, ToSchema)]
#[sqlx(type_name = "post_type", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PostType {
    Camera,
    Album,
    TextOnly,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, sqlx::Type, ToSchema)]
#[sqlx(type_name = "visibility", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Public,
    Friends,
    Private,
}

fn default_public() -> Visibility { Visibility::Public }

/// Full post — returned by /posts/{id}, /me/posts, /posts/by-ids.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct Post {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub body: String,
    pub lat: f64,
    pub lng: f64,
    pub image_url: Option<String>,
    pub post_type: PostType,
    pub visibility: Visibility,
    pub upvotes: i32,
    pub downvotes: i32,
    pub pinned_at: DateTime<Utc>,
    pub published_at: Option<DateTime<Utc>>,
    pub user_vote: Option<String>,
    pub comment_count: i64,
    pub is_friend: bool,
}

/// Aggregate cluster — returned by /posts/discovery.
#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub struct DiscoveryCluster {
    pub cell_id: String,
    pub post_count: i64,
    pub friend_count: i64,
}

/// Full response from /posts/discovery.
#[derive(Serialize, ToSchema)]
pub struct DiscoveryResponse {
    pub clusters: Vec<DiscoveryCluster>,
    /// Server snapshot time — send back as `since` for the first /changed call.
    pub snapshot_at: DateTime<Utc>,
}

/// Delta response from /posts/discovery/changed.
#[derive(Serialize, ToSchema)]
pub struct DiscoveryChangedResponse {
    /// Cells newly in range, or in-range cells whose count changed since `since`
    /// (count may be 0 — the client zeroes/hides those). Client replaces by cell_id.
    pub changed: Vec<DiscoveryCluster>,
    /// Cells that dropped out of range — client drops them.
    pub removed_cell_ids: Vec<String>,
    /// Server snapshot time — send back as `since` for the next poll.
    pub snapshot_at: DateTime<Utc>,
}

/// Engagement stats only — returned by /posts/stats for incremental refresh.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct PostStats {
    pub post_id: Uuid,
    pub upvotes: i32,
    pub downvotes: i32,
    pub user_vote: Option<String>,
    pub comment_count: i64,
}

/// Slim deleted-post entry — returned by /me/posts/deleted.
#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub struct DeletedPostSummary {
    pub id: Uuid,
    pub preview: String,
    pub first_image: Option<String>,
    pub pinned_at: DateTime<Utc>,
    pub deleted_at: DateTime<Utc>,
}

// ── Filtering ─────────────────────────────────────────────────────────────────

/// Additive time filter passed to DB functions.
/// - months only  → those calendar months across all years
/// - range only   → everything within the date range
/// - both         → those months within the date range
pub struct PostFilter {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub months: Option<Vec<i32>>,
}

// ── Request bodies ────────────────────────────────────────────────────────────

fn default_true() -> bool { true }

#[derive(Deserialize, ToSchema)]
pub struct CreatePostRequest {
    pub body: String,
    pub lat: f64,
    pub lng: f64,
    pub image_url: Option<String>,
    pub post_type: PostType,
    #[serde(default = "default_public")]
    pub visibility: Visibility,
    #[serde(default = "default_true")]
    pub publish: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct EditPostRequest {
    pub body: Option<String>,
    pub visibility: Option<Visibility>,
}

#[derive(Deserialize, ToSchema)]
pub struct VoteRequest {
    pub direction: VoteDirection,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum VoteDirection {
    Up,
    Down,
}

impl VoteDirection {
    pub fn as_str(&self) -> &str {
        match self {
            VoteDirection::Up => "up",
            VoteDirection::Down => "down",
        }
    }
}

// ── Query param structs ───────────────────────────────────────────────────────

#[derive(Deserialize, IntoParams)]
pub struct GetPostQuery {
    pub lat: f64,
    pub lng: f64,
}

#[derive(Deserialize, IntoParams)]
pub struct DiscoveryQuery {
    pub lat: f64,
    pub lng: f64,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub months: Option<String>,
}

#[derive(Deserialize, IntoParams)]
pub struct DiscoveryChangedQuery {
    pub lat: f64,
    pub lng: f64,
    pub prev_lat: f64,
    pub prev_lng: f64,
    pub since: DateTime<Utc>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Comma-separated month numbers 1–12.
    pub months: Option<String>,
}

#[derive(Deserialize, IntoParams)]
pub struct MyPostsQuery {
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default = "default_offset")]
    pub offset: u32,
}

#[derive(Deserialize, IntoParams)]
pub struct StatsQuery {
    /// Comma-separated post UUIDs.
    pub ids: String,
}

// ── /posts/points ─────────────────────────────────────────────────────────────

/// Round a coordinate to 7 decimal places (~1.1cm) at serialization. A raw f64
/// serialises with its full ~17-digit tail, which is noise below ~1cm and bloats
/// the points payload; 7dp keeps marker precision while trimming that tail.
fn round7<S: serde::Serializer>(x: &f64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64((x * 1e7).round() / 1e7)
}

/// Slim point for client-side clustering — returned by /posts/points. Carries no
/// image_url: thumbnails are fetched on demand for cluster leaders via
/// /posts/images, keeping this per-point payload as small as possible.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct PostPoint {
    pub id: Uuid,
    #[serde(serialize_with = "round7")]
    pub lat: f64,
    #[serde(serialize_with = "round7")]
    pub lng: f64,
    /// h3_r9 cell — discovery dedup key; client does no H3 computation.
    pub cell: String,
    /// upvotes - downvotes; refreshed via /posts/stats, not this feed.
    pub score: i32,
    pub published_at: DateTime<Utc>,
    pub visibility: Visibility,
    pub is_friend: bool,
    pub is_own: bool,
    pub post_type: PostType,
}

#[derive(Deserialize, IntoParams)]
pub struct PointsQuery {
    pub lat: f64,
    pub lng: f64,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Comma-separated month numbers 1–12.
    pub months: Option<String>,
    #[serde(default)]
    pub friends_only: bool,
    /// Inner radius (m) of the requested band; 0 (default) starts at the disc centre.
    pub inner: Option<f64>,
    /// Outer radius (m) of the requested band; clamped to the readable radius (the default).
    pub outer: Option<f64>,
}

#[derive(Deserialize, IntoParams)]
pub struct PointsChangedQuery {
    pub lat: f64,
    pub lng: f64,
    pub prev_lat: f64,
    pub prev_lng: f64,
    pub since: DateTime<Utc>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub months: Option<String>,
    #[serde(default)]
    pub friends_only: bool,
}

/// Full-mode response from /posts/points.
#[derive(Serialize, ToSchema)]
pub struct PointsFullResponse {
    pub points: Vec<PostPoint>,
    /// Server snapshot time — send back as `since` for the next delta fetch.
    pub snapshot_at: DateTime<Utc>,
}

/// Delta-mode response from /posts/points.
#[derive(Serialize, ToSchema)]
pub struct PointsDeltaResponse {
    /// New-to-client or changed-while-present; client replaces by id.
    pub upserts: Vec<PostPoint>,
    /// Posts the client held that are now deleted or hidden.
    pub removed_ids: Vec<Uuid>,
    pub snapshot_at: DateTime<Utc>,
}

// ── /posts/by-ids ─────────────────────────────────────────────────────────────

pub const MAX_BY_IDS: usize = 50;

#[derive(Deserialize, ToSchema)]
pub struct PostsByIdsRequest {
    pub lat: f64,
    pub lng: f64,
    pub ids: Vec<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct PostsByIdsResponse {
    pub posts: Vec<Post>,
}

// ── /posts/images ──────────────────────────────────────────────────────────────

/// Max ids per /posts/images batch. Higher than MAX_BY_IDS — the rows are tiny
/// (id + url) and the client fetches one per visible cluster leader.
pub const MAX_POINT_IMAGES: usize = 200;

#[derive(Deserialize, ToSchema)]
pub struct PostImagesRequest {
    pub lat: f64,
    pub lng: f64,
    pub ids: Vec<Uuid>,
}

/// id → image_url for an image post the caller can read. Posts without an image,
/// or outside the readable disc, are omitted from the response.
#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub struct PostImage {
    pub id: Uuid,
    pub image_url: String,
}

#[derive(Serialize, ToSchema)]
pub struct PostImagesResponse {
    pub images: Vec<PostImage>,
}

// ── /posts/points/stats ───────────────────────────────────────────────────────

/// Score-only update for a held marker — returned by /posts/points/stats.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct PointStats {
    pub id: Uuid,
    /// upvotes - downvotes.
    pub score: i32,
}

#[derive(Deserialize, IntoParams)]
pub struct PointsStatsQuery {
    pub lat: f64,
    pub lng: f64,
    pub since: DateTime<Utc>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Comma-separated month numbers 1–12.
    pub months: Option<String>,
    #[serde(default)]
    pub friends_only: bool,
}

/// Response from /posts/points/stats — score changes for in-range markers.
#[derive(Serialize, ToSchema)]
pub struct PointsStatsResponse {
    /// Posts whose score changed since `since`; client replaces by id and re-sorts.
    pub stats: Vec<PointStats>,
    /// Server snapshot time — send back as `since` for the next poll.
    pub snapshot_at: DateTime<Utc>,
}
