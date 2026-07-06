//! Capability tokens for media access. Each token authorises fetching ONE object
//! key for a short window; the media Worker verifies it statelessly.
//!
//! **Wire format — the Worker must reproduce this byte-for-byte:**
//! `"{expiry_unix}.{mac}"`, where `mac = base64url-nopad(HMAC-SHA256(secret, "{key}:{expiry}"))`.
//! The client sends it in the `X-Media-Token` header (keeps the fetch URL stable
//! across refreshes).
//!
//! - `key` is signed but never transmitted: the Worker takes it from the request
//!   path. `expiry` is both transmitted (so the Worker can read it) and signed (so
//!   it can't be forged).
//! - The separators are unambiguous only because base64url excludes `.`, `expiry`
//!   is digits, and keys never contain `:` (guaranteed by the key-shape validators).
//!   A change to the key format could break this silently.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::time::Duration;

/// Grant-time revocation window: a token stays valid this long after issue, so a
/// caller who just left the geofence can still fetch for up to one TTL.
pub const MEDIA_TOKEN_TTL: Duration = Duration::from_secs(10 * 60);

/// Mint a per-key capability token, valid for [`MEDIA_TOKEN_TTL`]. Infallible —
/// given a secret and key it always yields a token (format in the module docs).
pub fn mint(secret: &[u8], key: &str) -> String {
    let date_now = chrono::Utc::now().timestamp();
    let expiry = date_now + MEDIA_TOKEN_TTL.as_secs() as i64;

    sign(secret, key, expiry)
}

fn sign(secret: &[u8], key: &str, expiry: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC can take key of any size");

    mac.update(format!("{}:{}", key, expiry).as_bytes());
    let result = mac.finalize().into_bytes();
    format!("{}.{}", expiry, URL_SAFE_NO_PAD.encode(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sign_wire_format_matches_spec() {
        let secret = b"test-secret";
        let key = "posts/aaaaaaaa.webp";
        let expiry = 1_700_000_000;

        let token = sign(secret, key, expiry);

        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], "1700000000");
        assert_eq!(parts[1].len(), 43);

        assert_eq!(
            token,
            "1700000000.InN6a8bfZvjdfRPUunZK-WAPGyMfKryT-vs3j2tt5M4"
        );
    }
    #[test]
    fn test_mint_produces_valid_token() {
        let secret = b"test-secret";
        let key = "posts/aaaaaaaa.webp";
        let token = mint(secret, key);
        let now = chrono::Utc::now().timestamp();

        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 2);

        let expiry = parts[0]
            .parse::<i64>()
            .expect("expiry should be a valid integer");
        assert!(expiry > now);

        assert_eq!(parts[1].len(), 43);
    }
}
