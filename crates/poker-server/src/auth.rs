//! Authentication primitives: password hashing (Argon2id) and session tokens (JWT/HS256).
//!
//! ## What's here
//!
//! - [`hash_password`] / [`verify_password`]: Argon2id with a fresh per-password salt.
//! - [`mint_token`] / [`verify_token`]: HS256 JWTs with a configurable signing key.
//! - [`TokenConfig`]: server-side config (signing key + token lifetime).
//!
//! ## What's NOT here
//!
//! - A user database. See `ops/migrations/0001_initial.sql` for the schema; wiring
//!   it through `sqlx` is a follow-up phase that needs a live `DATABASE_URL`.
//! - A signup / signin protocol. The current [`crate::connection`] flow accepts
//!   a `token` on `ClientMsg::Hello` and falls back to dev-mode (interpret the
//!   token as a literal `player_id`) when the server has no signing key
//!   configured. Once accounts persist, signup/signin become two new
//!   `ClientMsg` variants that mint a token via [`mint_token`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use poker_engine::state::PlayerId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Server-side token configuration.
///
/// Holds the HMAC signing key (used for both encoding and decoding) and the
/// token lifetime. `EncodingKey` / `DecodingKey` are opaque rustls/jsonwebtoken
/// types; we hide them from `Debug` to avoid leaking the secret.
#[derive(Clone)]
pub struct TokenConfig {
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    /// How long a freshly-minted token is valid.
    pub lifetime: Duration,
}

impl std::fmt::Debug for TokenConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenConfig").field("lifetime", &self.lifetime).finish_non_exhaustive()
    }
}

impl TokenConfig {
    /// Build a config from a shared HMAC secret. Production secrets should come
    /// from an env var (`PP_JWT_SECRET`) backed by a secret manager.
    #[must_use]
    pub fn from_hmac_secret(secret: &[u8], lifetime: Duration) -> Self {
        Self {
            encoding_key: EncodingKey::from_secret(secret),
            decoding_key: DecodingKey::from_secret(secret),
            lifetime,
        }
    }
}

/// JWT payload carried in a session token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionClaims {
    /// `sub`: the player this token authorises.
    pub sub: u64,
    /// `exp`: Unix-seconds expiration.
    pub exp: u64,
    /// `iat`: Unix-seconds issuance time.
    pub iat: u64,
}

/// Auth-side errors.
#[derive(Debug, Error)]
pub enum AuthError {
    /// Password could not be hashed.
    #[error("hash: {0}")]
    Hash(String),
    /// Password did not verify.
    #[error("password mismatch")]
    PasswordMismatch,
    /// Token could not be minted.
    #[error("mint: {0}")]
    Mint(String),
    /// Token failed validation (signature, expiry, or structure).
    #[error("token: {0}")]
    Token(String),
    /// System time went backwards (or otherwise broken).
    #[error("clock: {0}")]
    Clock(String),
}

/// Hash a plaintext password using Argon2id with a fresh OS-CSPRNG salt.
/// Returns the encoded `$argon2id$...` string for storage.
pub fn hash_password(plaintext: &str) -> Result<String, AuthError> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(plaintext.as_bytes(), &salt)
        .map_err(|e| AuthError::Hash(e.to_string()))?;
    Ok(hash.to_string())
}

/// Verify a plaintext password against a stored Argon2 hash.
pub fn verify_password(stored_hash: &str, plaintext: &str) -> Result<(), AuthError> {
    let parsed = PasswordHash::new(stored_hash).map_err(|e| AuthError::Hash(e.to_string()))?;
    Argon2::default()
        .verify_password(plaintext.as_bytes(), &parsed)
        .map_err(|_| AuthError::PasswordMismatch)
}

/// Mint a JWT for `player_id`, valid for [`TokenConfig::lifetime`] from now.
pub fn mint_token(config: &TokenConfig, player_id: PlayerId) -> Result<String, AuthError> {
    let now = unix_now()?;
    let claims = SessionClaims { sub: player_id.0, iat: now, exp: now + config.lifetime.as_secs() };
    encode(&Header::default(), &claims, &config.encoding_key)
        .map_err(|e| AuthError::Mint(e.to_string()))
}

/// Verify a JWT and return the player it authorises.
pub fn verify_token(config: &TokenConfig, token: &str) -> Result<PlayerId, AuthError> {
    let mut validation = Validation::default();
    validation.leeway = 30; // 30 seconds clock-skew tolerance
    let data = decode::<SessionClaims>(token, &config.decoding_key, &validation)
        .map_err(|e| AuthError::Token(e.to_string()))?;
    Ok(PlayerId(data.claims.sub))
}

fn unix_now() -> Result<u64, AuthError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| AuthError::Clock(e.to_string()))
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::duration_suboptimal_units,
    clippy::mixed_attributes_style
)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_verifies_against_itself() {
        let h = hash_password("correct horse battery staple").unwrap();
        verify_password(&h, "correct horse battery staple").unwrap();
    }

    #[test]
    fn password_hash_rejects_wrong_password() {
        let h = hash_password("hunter2").unwrap();
        let err = verify_password(&h, "wrong").unwrap_err();
        assert!(matches!(err, AuthError::PasswordMismatch));
    }

    #[test]
    fn password_hash_changes_per_call() {
        // Salt randomization means identical passwords produce different hashes.
        let h1 = hash_password("same").unwrap();
        let h2 = hash_password("same").unwrap();
        assert_ne!(h1, h2);
        verify_password(&h1, "same").unwrap();
        verify_password(&h2, "same").unwrap();
    }

    #[test]
    fn token_roundtrip() {
        let cfg = TokenConfig::from_hmac_secret(
            b"test-secret-32-bytes-long-yes-yes",
            Duration::from_secs(60),
        );
        let token = mint_token(&cfg, PlayerId(42)).unwrap();
        let pid = verify_token(&cfg, &token).unwrap();
        assert_eq!(pid, PlayerId(42));
    }

    #[test]
    fn token_rejects_wrong_signing_key() {
        let cfg_a = TokenConfig::from_hmac_secret(b"key-a", Duration::from_secs(60));
        let cfg_b = TokenConfig::from_hmac_secret(b"key-b", Duration::from_secs(60));
        let token = mint_token(&cfg_a, PlayerId(7)).unwrap();
        assert!(verify_token(&cfg_b, &token).is_err());
    }

    #[test]
    fn token_rejects_expired() {
        // Craft a claim with exp clearly in the past (1970-01-01 + 1s) and
        // verify against a fresh config — the validator should reject it.
        let claims = SessionClaims { sub: 1, iat: 0, exp: 1 };
        let bad = encode(&Header::default(), &claims, &EncodingKey::from_secret(b"k")).unwrap();
        let cfg = TokenConfig::from_hmac_secret(b"k", Duration::from_secs(60));
        let err = verify_token(&cfg, &bad);
        assert!(err.is_err(), "expired token should fail verification");
    }
}
