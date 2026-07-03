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
    pub avatar_url: Option<String>,
}

/// The caller's own profile.
#[derive(Debug, Serialize, sqlx::FromRow, ToSchema)]
pub struct MeProfile {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub post_count: i64,
    pub friend_count: i64,
}

/// Another user's profile as seen by the caller.
#[derive(Debug, Serialize, ToSchema)]
pub struct UserProfile {
    pub id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub post_count: i64,
    pub friend_count: i64,
    pub relationship: Relationship,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateMeRequest {
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_url: Option<String>,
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
