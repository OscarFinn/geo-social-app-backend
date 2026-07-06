use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::error::AppError;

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

/// Where to PUT the bytes, and the object key to persist on the post/avatar once uploaded.
/// The bucket is private — reading the image back afterwards goes through
/// [`SignedMedia`], not this response.
#[derive(Serialize, ToSchema)]
pub struct UploadUrlResponse {
    /// Presigned PUT URL (R2 S3 endpoint). Valid briefly; use immediately.
    pub upload_url: String,
    /// The object key, for the backend to validate later on post/avatar create.
    pub key: String,
}

/// A media object key paired with a short-lived capability token the client
/// sends (in the `X-Media-Token` header) to fetch it through the media Worker.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SignedMedia {
    pub key: String,
    pub token: String,
}

impl SignedMedia {
    /// Pair a key with a freshly minted token.
    pub fn sign(key: String, secret: &[u8]) -> Self {
        let token = crate::media::token::mint(secret, &key);
        Self { key, token }
    }
}

/// Validate a client-supplied post-image key: `posts/<uuid>.webp`. Post images
/// are in-app WebP only. Rejects anything else so we never store a garbage key.
pub fn validate_post_image_key(key: &str) -> Result<(), AppError> {
    let uuid_part = key
        .strip_prefix("posts/")
        .and_then(|rest| rest.strip_suffix(".webp"))
        .ok_or_else(|| AppError::BadRequest("image key must be 'posts/<uuid>.webp'".into()))?;
    Uuid::parse_str(uuid_part)
        .map_err(|_| AppError::BadRequest("image key must be 'posts/<uuid>.webp'".into()))?;
    Ok(())
}

/// Validate an avatar key: `avatars/<uuid>.(webp|jpg|png)`.
pub fn validate_avatar_key(key: &str) -> Result<(), AppError> {
    let rest = key
        .strip_prefix("avatars/")
        .ok_or_else(|| AppError::BadRequest("avatar key must be 'avatars/<uuid>.<ext>'".into()))?;
    let uuid_part = ["webp", "jpg", "png"]
        .iter()
        .find_map(|ext| rest.strip_suffix(&format!(".{ext}")))
        .ok_or_else(|| {
            AppError::BadRequest("avatar key must end in .webp, .jpg, or .png".into())
        })?;
    Uuid::parse_str(uuid_part)
        .map_err(|_| AppError::BadRequest("avatar key must be 'avatars/<uuid>.<ext>'".into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_well_formed_post_image_key() {
        let key = format!("posts/{}.webp", Uuid::new_v4());
        assert!(validate_post_image_key(&key).is_ok());
    }

    #[test]
    fn rejects_post_image_key_with_wrong_extension() {
        let key = format!("posts/{}.jpg", Uuid::new_v4());
        assert!(validate_post_image_key(&key).is_err());
    }

    #[test]
    fn rejects_post_image_key_with_bad_uuid() {
        assert!(validate_post_image_key("posts/not-a-uuid.webp").is_err());
    }

    #[test]
    fn rejects_post_image_key_under_avatars_prefix() {
        let key = format!("avatars/{}.webp", Uuid::new_v4());
        assert!(validate_post_image_key(&key).is_err());
    }

    #[test]
    fn accepts_each_allowed_avatar_extension() {
        for ext in ["webp", "jpg", "png"] {
            let key = format!("avatars/{}.{ext}", Uuid::new_v4());
            assert!(validate_avatar_key(&key).is_ok(), "extension .{ext}");
        }
    }

    #[test]
    fn rejects_avatar_key_with_disallowed_extension() {
        let key = format!("avatars/{}.gif", Uuid::new_v4());
        assert!(validate_avatar_key(&key).is_err());
    }

    #[test]
    fn rejects_avatar_key_with_bad_uuid() {
        assert!(validate_avatar_key("avatars/not-a-uuid.webp").is_err());
    }
}
