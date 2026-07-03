use std::time::Duration;

use aws_sdk_s3::presigning::PresigningConfig;
use axum::{Json, extract::State};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::models::{MediaKind, UploadUrlRequest, UploadUrlResponse};
use crate::{auth::middleware::AuthUser, error::AppError, state::AppState};

/// Absurd ceiling for a phone image (a WebP is a few MB). This only catches
/// honest oversize — a lying client can under-declare, so true size enforcement
/// has to live at the storage boundary, not here.
const MAX_UPLOAD_BYTES: u64 = 25 * 1024 * 1024;

/// Presigned URLs are meant to be used immediately; a short window limits the
/// damage if one leaks.
const PRESIGN_EXPIRY: Duration = Duration::from_secs(300);

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(request_upload_url))
}

/// Issue a presigned URL for uploading one image directly to R2. Requires a
/// bearer token. The backend never receives the image bytes.
#[utoipa::path(
    post,
    path = "/media/upload-url",
    tag = "Media",
    request_body = UploadUrlRequest,
    responses(
        (status = 200, description = "Presigned upload URL", body = UploadUrlResponse),
        (status = 400, description = "Disallowed content type or oversize"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn request_upload_url(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<UploadUrlRequest>,
) -> Result<Json<UploadUrlResponse>, AppError> {
    if req.content_length > MAX_UPLOAD_BYTES {
        return Err(AppError::BadRequest(format!(
            "upload exceeds {MAX_UPLOAD_BYTES}-byte limit"
        )));
    }

    // Validate the content type against the per-kind allowlist and derive the
    // file extension for the object key.
    let ext = extension_for(req.kind, &req.content_type)?;
    let prefix = match req.kind {
        MediaKind::Post => "posts",
        MediaKind::Avatar => "avatars",
    };
    // The random uuid is the unguessable component that gates access.
    let key = format!("{prefix}/{}.{ext}", Uuid::new_v4());

    // Sign a PUT to exactly this key with the content type pinned. Computed
    // locally — no network call to R2.
    let presigned = state
        .s3
        .put_object()
        .bucket(&state.config.r2_bucket)
        .key(&key)
        .content_type(&req.content_type)
        .presigned(
            PresigningConfig::expires_in(PRESIGN_EXPIRY)
                .map_err(|e| AppError::Internal(anyhow::anyhow!("presign config: {e}")))?,
        )
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("presign: {e}")))?;

    let public_url = format!(
        "{}/{key}",
        state.config.media_public_base_url.trim_end_matches('/')
    );

    Ok(Json(UploadUrlResponse {
        upload_url: presigned.uri().to_string(),
        public_url,
        key,
    }))
}

/// Resolve the file extension for an allowed (kind, content-type) pair, or a
/// `BadRequest` if the content type isn't permitted for that kind.
fn extension_for(kind: MediaKind, content_type: &str) -> Result<&'static str, AppError> {
    let allowed: &[(&str, &str)] = match kind {
        MediaKind::Post => &[("image/webp", "webp")],
        MediaKind::Avatar => &[
            ("image/webp", "webp"),
            ("image/jpeg", "jpg"),
            ("image/png", "png"),
        ],
    };
    allowed
        .iter()
        .find(|(ct, _)| *ct == content_type)
        .map(|(_, ext)| *ext)
        .ok_or_else(|| {
            AppError::BadRequest(format!(
                "content type '{content_type}' not allowed for this upload kind"
            ))
        })
}
