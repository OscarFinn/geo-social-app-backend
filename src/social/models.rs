use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use utoipa::ToSchema;
use crate::users::models::UserCard;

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
