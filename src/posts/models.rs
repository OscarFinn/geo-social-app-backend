use crate::media::models::SignedMedia;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

fn default_limit() -> u32 {
    50
}
fn default_offset() -> u32 {
    0
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, sqlx::Type, ToSchema)]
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

fn default_public() -> Visibility {
    Visibility::Public
}

/// Full post — returned by /posts/{id}, /me/posts, /posts/by-ids, /me/drafts,
/// /users/{id}/posts.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct Post {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    #[serde(skip_serializing)]
    pub avatar_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(skip)]
    pub avatar: Option<SignedMedia>,
    pub body: String,
    pub lat: f64,
    pub lng: f64,
    #[serde(skip_serializing)]
    pub image_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(skip)]
    pub image: Option<SignedMedia>,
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

impl Post {
    /// Populate signed-media fields from the raw keys. Call once after loading, before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.avatar = self.avatar_key.take().map(|k| SignedMedia::sign(k, secret));
        self.image = self.image_key.take().map(|k| SignedMedia::sign(k, secret));
    }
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
    #[serde(skip_serializing)]
    pub image_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(skip)]
    pub first_image: Option<SignedMedia>,
    pub pinned_at: DateTime<Utc>,
    pub deleted_at: DateTime<Utc>,
}

impl DeletedPostSummary {
    /// Populate the signed-media field from the raw key. Call once after loading, before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.first_image = self.image_key.take().map(|k| SignedMedia::sign(k, secret));
    }
}

// ── Request bodies ────────────────────────────────────────────────────────────

fn default_true() -> bool {
    true
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePostRequest {
    pub body: String,
    pub lat: f64,
    pub lng: f64,
    pub image_key: Option<String>,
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
/// (id + key) and the client fetches one per visible cluster leader.
pub const MAX_POINT_IMAGES: usize = 200;

#[derive(Deserialize, ToSchema)]
pub struct PostImagesRequest {
    pub lat: f64,
    pub lng: f64,
    pub ids: Vec<Uuid>,
}

/// id → signed image for an image post the caller can read. Posts without an image,
/// or outside the readable disc, are omitted from the response. Every returned row
/// has an image, so unlike [`Post`] this carries `image` directly rather than as an
/// `Option` — the caller builds it straight from the fetched `(id, key)` row.
#[derive(Serialize, ToSchema)]
pub struct PostImage {
    pub id: Uuid,
    pub image: SignedMedia,
}

#[derive(Serialize, ToSchema)]
pub struct PostImagesResponse {
    pub images: Vec<PostImage>,
}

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
