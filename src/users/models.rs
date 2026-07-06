use crate::media::models::SignedMedia;
use crate::social::models::Relationship;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

/// Minimal identity projection — search results, friends list, request lists.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct UserCard {
    pub id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    #[serde(skip_serializing)]
    pub avatar_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(skip)]
    pub avatar: Option<SignedMedia>,
}

impl UserCard {
    /// Populate the signed-media field from the raw key. Call once after loading, before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.avatar = self.avatar_key.take().map(|k| SignedMedia::sign(k, secret));
    }
}

/// The caller's own profile.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct MeProfile {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    #[serde(skip_serializing)]
    pub avatar_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(skip)]
    pub avatar: Option<SignedMedia>,
    pub created_at: DateTime<Utc>,
    pub post_count: i64,
    pub friend_count: i64,
}

impl MeProfile {
    /// Populate the signed-media field from the raw key. Call once after loading, before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.avatar = self.avatar_key.take().map(|k| SignedMedia::sign(k, secret));
    }
}

/// Another user's profile as seen by the caller.
#[derive(Debug, Serialize, ToSchema)]
pub struct UserProfile {
    pub id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    #[serde(skip_serializing)]
    pub avatar_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<SignedMedia>,
    pub created_at: DateTime<Utc>,
    pub post_count: i64,
    pub friend_count: i64,
    pub relationship: Relationship,
}

impl UserProfile {
    /// Populate the signed-media field from the raw key. Call once after loading, before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.avatar = self.avatar_key.take().map(|k| SignedMedia::sign(k, secret));
    }
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateMeRequest {
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_key: Option<String>,
}

#[derive(Deserialize, IntoParams)]
pub struct UserSearchQuery {
    pub q: String,
}

fn default_limit() -> u32 {
    50
}
fn default_offset() -> u32 {
    0
}

#[derive(Deserialize, IntoParams)]
pub struct UserPostsQuery {
    pub lat: f64,
    pub lng: f64,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default = "default_offset")]
    pub offset: u32,
}
