use crate::users::models::UserCard;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, PartialEq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Relationship {
    None,
    RequestSent,
    RequestReceived,
    Friends,
}

#[derive(Deserialize, ToSchema)]
pub struct FriendRequestBody {
    pub addressee_id: Uuid,
}

/// Returned when sending a friend request — tells the client what state the relationship is now in.
#[derive(Debug, Serialize, ToSchema)]
pub struct FriendRequestResult {
    pub relationship: Relationship,
}

/// A pending request with the other party's identity card.
#[derive(Serialize, ToSchema)]
pub struct FriendRequestView {
    pub request_id: Uuid,
    pub user: UserCard,
    pub created_at: DateTime<Utc>,
}

impl FriendRequestView {
    /// Populate the nested [`UserCard`]'s signed-media field. Call once after loading,
    /// before serialising.
    pub fn sign_media(&mut self, secret: &[u8]) {
        self.user.sign_media(secret);
    }
}
