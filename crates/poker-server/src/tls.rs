//! Self-signed TLS material for the server.
//!
//! The server generates an ephemeral self-signed certificate at startup using
//! `rcgen`. We compute its SHA-256 fingerprint and log it so operators (and tests)
//! can pin it. Production deployments will load a real cert+key from disk —
//! [`server_config_from_pem`] is provided for that path.
//!
//! ## Threat model
//!
//! With self-signed certs + a "trust everything" client, TLS gives us encryption
//! and integrity over the wire but **not** authentication: a MITM could swap their
//! own cert and the client would accept it. For play-money development this is
//! acceptable; for production we'll move to proper CA-issued certs (Let's Encrypt
//! or similar) and fingerprint-pinning, both small changes from here.

use std::sync::Arc;

use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use sha2::{Digest, Sha256};

/// Lower-case hex SHA-256 fingerprint of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Generate an ephemeral self-signed certificate.
///
/// The cert is valid for `localhost` and the loopback IP. Returns the parsed
/// rustls `ServerConfig` ready to be wrapped in a `TlsAcceptor`, plus the cert's
/// SHA-256 fingerprint as a lowercase hex string for logging / pinning.
pub fn generate_self_signed_server_config() -> Result<(Arc<ServerConfig>, String), TlsSetupError> {
    let subjects = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    let CertifiedKey { cert, key_pair } =
        generate_simple_self_signed(subjects).map_err(|e| TlsSetupError::CertGen(e.to_string()))?;
    let cert_der_bytes: Vec<u8> = cert.der().to_vec();
    let fingerprint = sha256_hex(&cert_der_bytes);
    let cert_chain = vec![CertificateDer::from(cert_der_bytes)];
    let key_bytes = key_pair.serialize_der();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_bytes));

    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(cert_chain, key)
        .map_err(|e| TlsSetupError::Rustls(e.to_string()))?;
    Ok((Arc::new(config), fingerprint))
}

/// Errors when building TLS material.
#[derive(Debug, thiserror::Error)]
pub enum TlsSetupError {
    /// `rcgen` could not generate a self-signed cert.
    #[error("certificate generation: {0}")]
    CertGen(String),
    /// `rustls` rejected the resulting config.
    #[error("rustls: {0}")]
    Rustls(String),
}
