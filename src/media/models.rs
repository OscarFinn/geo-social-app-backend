use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Which kind of image is being uploaded. Determines the object-key prefix and
/// which content types are accepted (posts are in-app WebP only; avatars may
/// come from the gallery, so more formats are allowed).
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Post,
    Avatar,
}

/// Client's request for an upload URL.
#[derive(Deserialize, ToSchema)]
pub struct UploadUrlRequest {
    pub kind: MediaKind,
    /// MIME type the client intends to upload; pinned into the presigned URL so
    /// the bucket rejects a mismatched body.
    pub content_type: String,
    /// Declared byte size. A cheap sanity gate only — a client can under-declare,
    /// so this is not trusted for real enforcement.
    pub content_length: u64,
}

/// Where to PUT the bytes, and the public URL to persist and read from.
#[derive(Serialize, ToSchema)]
pub struct UploadUrlResponse {
    /// Presigned PUT URL (R2 S3 endpoint). Valid briefly; use immediately.
    pub upload_url: String,
    /// Public URL the image will be served from once uploaded.
    pub public_url: String,
    /// The object key, for the backend to validate later on post/avatar create.
    pub key: String,
}
