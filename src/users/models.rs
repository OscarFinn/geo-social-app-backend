use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use crate::social::models::Relationship;

/// Minimal identity projection — search results, friends list, request lists.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct UserCard {
    pub id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

/// The caller's own profile.
#[derive(Debug, Serialize, sqlx::FromRow)]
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
#[derive(Debug, Serialize)]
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

#[derive(Deserialize)]
pub struct UpdateMeRequest {
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Deserialize)]
pub struct UserSearchQuery {
    pub q: String,
}

#[derive(Deserialize)]
pub struct UserPostsQuery {
    pub lat: f64,
    pub lng: f64,
}
