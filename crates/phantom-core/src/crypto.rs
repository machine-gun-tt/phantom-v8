use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac};

use crate::error::EngineError;

/// Fill `buf` with cryptographically secure random bytes (`crypto.getRandomValues`).
pub fn get_random_values(buf: &mut [u8]) -> Result<(), EngineError> {
    if buf.len() > 65_536 {
        return Err(EngineError::InvalidArgument(
            "QuotaExceededError: getRandomValues length exceeds 65536 bytes".to_string(),
        ));
    }
    let rng = SystemRandom::new();
    rng.fill(buf)
        .map_err(|_| EngineError::Internal("SystemRandom failed".to_string()))
}

/// Compute SHA-256 / SHA-384 / SHA-512 digest (`crypto.subtle.digest`).
pub fn subtle_digest(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, EngineError> {
    let alg = match algorithm.to_ascii_uppercase().as_str() {
        "SHA-256" => &digest::SHA256,
        "SHA-384" => &digest::SHA384,
        "SHA-512" => &digest::SHA512,
        other => {
            return Err(EngineError::InvalidArgument(format!(
                "NotSupportedError: unsupported digest algorithm {other}"
            )))
        }
    };
    Ok(digest::digest(alg, data).as_ref().to_vec())
}

/// Compute HMAC-SHA256 (`crypto.subtle.sign("HMAC", ...)`).
pub fn subtle_hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

/// Verify HMAC-SHA256 (`crypto.subtle.verify("HMAC", ...)`).
pub fn subtle_hmac_sha256_verify(key: &[u8], data: &[u8], sig: &[u8]) -> bool {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::verify(&k, data, sig).is_ok()
}
