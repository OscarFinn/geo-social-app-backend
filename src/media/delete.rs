//! Cloud object deletion — the upload flow run in reverse. When a post or avatar that
//! owns an R2 object goes away, the backend deletes the backing object so we don't
//! accumulate (and keep paying for, and keep exposing) data we claim is gone.
//!
//! Deletion is **best-effort**: the database state has already been committed by the
//! time we get here, and the deferred reconciliation cleanup pass will sweep up
//! anything a transient failure leaves behind, so a failed object delete must never
//! fail the user's request.

use crate::state::AppState;

/// Derive the R2 object key from a stored media URL, returning `None` when the URL is
/// not one of ours (e.g. an externally-hosted avatar). This is the guard that stops us
/// ever issuing a delete against an object we don't own: only URLs sitting under our
/// configured media base resolve to a key.
pub fn object_key_from_url(media_public_base_url: &str, url: &str) -> Option<String> {
    let base = media_public_base_url.trim_end_matches('/');
    // Strip the base, then the separating slash; the remainder is the object key. A URL
    // that doesn't start with our base — or has nothing after it — yields `None`.
    let key = url.strip_prefix(base)?.strip_prefix('/')?;
    (!key.is_empty()).then(|| key.to_owned())
}

/// Best-effort delete of the R2 object behind a stored media URL. No-op for `None`,
/// empty, or externally-hosted URLs. Failures are logged and swallowed (see module docs).
pub async fn delete_media_by_url(state: &AppState, url: Option<&str>) {
    let Some(url) = url else { return };
    let Some(key) = object_key_from_url(&state.config.media_public_base_url, url) else {
        return;
    };

    // `delete_object` is idempotent in S3/R2 — deleting a missing key still succeeds — so
    // this is safe to fire even if the object is already gone or a retry runs.
    if let Err(e) = state
        .s3
        .delete_object()
        .bucket(&state.config.r2_bucket)
        .key(&key)
        .send()
        .await
    {
        tracing::warn!(key, error = %e, "failed to delete R2 object; leaving for cleanup pass");
    }
}

#[cfg(test)]
mod tests {
    use super::object_key_from_url;

    const BASE: &str = "https://media.example.com";

    #[test]
    fn extracts_key_for_our_urls() {
        assert_eq!(
            object_key_from_url(BASE, "https://media.example.com/posts/abc.webp").as_deref(),
            Some("posts/abc.webp"),
        );
        assert_eq!(
            object_key_from_url(BASE, "https://media.example.com/avatars/x.jpg").as_deref(),
            Some("avatars/x.jpg"),
        );
    }

    #[test]
    fn tolerates_trailing_slash_on_base() {
        assert_eq!(
            object_key_from_url(
                "https://media.example.com/",
                "https://media.example.com/posts/a.webp",
            )
            .as_deref(),
            Some("posts/a.webp"),
        );
    }

    #[test]
    fn rejects_foreign_urls() {
        // An externally-hosted avatar must never resolve to a key we'd delete.
        assert_eq!(
            object_key_from_url(BASE, "https://evil.example.net/posts/a.webp"),
            None
        );
        assert_eq!(
            object_key_from_url(BASE, "https://cdn.example.com/a.jpg"),
            None
        );
    }

    #[test]
    fn rejects_prefix_lookalike_host() {
        // A different host that merely begins with our base as a string prefix.
        assert_eq!(
            object_key_from_url(BASE, "https://media.example.com.evil.net/a.webp"),
            None,
        );
    }

    #[test]
    fn rejects_base_with_no_key() {
        assert_eq!(object_key_from_url(BASE, "https://media.example.com"), None);
        assert_eq!(
            object_key_from_url(BASE, "https://media.example.com/"),
            None
        );
    }
}
