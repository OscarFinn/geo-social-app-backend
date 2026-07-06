//! Refresh-token generation and hashing primitives.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};

/// Generates a cryptographically random 256-bit refresh token.
///
/// Returns the raw token as a URL-safe base64 string (no padding). The raw
/// token is never stored; callers pass it to [`hash_refresh_token`] before
/// writing to the database and return the raw value to the client once.
pub fn generate_refresh_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// SHA-256 hashes a refresh token for binary storage.
///
/// Refresh tokens are 256-bit random values — not guessable — so a fast hash
/// is sufficient. Storing the hash means a DB leak exposes no live sessions.
pub fn hash_refresh_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique() {
        assert_ne!(generate_refresh_token(), generate_refresh_token());
    }

    #[test]
    fn hash_is_deterministic() {
        let token = generate_refresh_token();
        assert_eq!(hash_refresh_token(&token), hash_refresh_token(&token));
    }

    #[test]
    fn different_tokens_produce_different_hashes() {
        let a = generate_refresh_token();
        let b = generate_refresh_token();
        assert_ne!(hash_refresh_token(&a), hash_refresh_token(&b));
    }

    #[test]
    fn hash_is_32_bytes() {
        assert_eq!(hash_refresh_token(&generate_refresh_token()).len(), 32);
    }
}
