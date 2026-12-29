//! Native `SubtleCrypto` & CSPRNG backend built on `ring` + pure-Rust `RustCrypto`
//! (`aes`, `cbc`, `ctr`, `rsa`, `sha2`) with zero CMake/NASM dependencies.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit, StreamCipher};
use rand::rngs::OsRng;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING};
use ring::{digest, hkdf, hmac, pbkdf2};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use rsa::{Oaep, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::error::EngineError;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;
type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;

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

/// Compute SHA-1 / SHA-256 / SHA-384 / SHA-512 digest (`crypto.subtle.digest`).
pub fn subtle_digest(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, EngineError> {
    let alg = match algorithm.to_ascii_uppercase().as_str() {
        "SHA-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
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

/// AES-GCM encrypt (128 or 256 bit key, 96-bit IV).
pub fn subtle_aes_gcm_encrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, EngineError> {
    let alg = match key.len() {
        16 => &AES_128_GCM,
        32 => &AES_256_GCM,
        n => {
            return Err(EngineError::InvalidArgument(format!(
                "AES-GCM key length must be 16 or 32 bytes, got {n}"
            )))
        }
    };
    if iv.len() != 12 {
        return Err(EngineError::InvalidArgument(
            "AES-GCM IV must be 12 bytes".to_string(),
        ));
    }
    let unbound = UnboundKey::new(alg, key)
        .map_err(|_| EngineError::InvalidArgument("Invalid AES-GCM key".to_string()))?;
    let less_safe = LessSafeKey::new(unbound);
    let nonce = Nonce::try_assume_unique_for_key(iv)
        .map_err(|_| EngineError::InvalidArgument("Invalid AES-GCM IV".to_string()))?;
    let mut in_out = plaintext.to_vec();
    less_safe
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| EngineError::Internal("AES-GCM seal failed".to_string()))?;
    Ok(in_out)
}

/// AES-GCM decrypt (128 or 256 bit key, 96-bit IV).
pub fn subtle_aes_gcm_decrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, EngineError> {
    let alg = match key.len() {
        16 => &AES_128_GCM,
        32 => &AES_256_GCM,
        n => {
            return Err(EngineError::InvalidArgument(format!(
                "AES-GCM key length must be 16 or 32 bytes, got {n}"
            )))
        }
    };
    if iv.len() != 12 {
        return Err(EngineError::InvalidArgument(
            "AES-GCM IV must be 12 bytes".to_string(),
        ));
    }
    let unbound = UnboundKey::new(alg, key)
        .map_err(|_| EngineError::InvalidArgument("Invalid AES-GCM key".to_string()))?;
    let less_safe = LessSafeKey::new(unbound);
    let nonce = Nonce::try_assume_unique_for_key(iv)
        .map_err(|_| EngineError::InvalidArgument("Invalid AES-GCM IV".to_string()))?;
    let mut in_out = ciphertext_and_tag.to_vec();
    let plain = less_safe
        .open_in_place(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| EngineError::InvalidArgument("AES-GCM authentication failed".to_string()))?;
    Ok(plain.to_vec())
}

/// AES-CBC encrypt with PKCS#7 padding (128 or 256 bit key, 16-byte IV).
pub fn subtle_aes_cbc_encrypt(
    key: &[u8],
    iv: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, EngineError> {
    if iv.len() != 16 {
        return Err(EngineError::InvalidArgument(
            "AES-CBC IV must be 16 bytes".to_string(),
        ));
    }
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let out = match key.len() {
        16 => Aes128CbcEnc::new_from_slices(key, iv)
            .map_err(|_| EngineError::InvalidArgument("Invalid AES-128-CBC key/iv".into()))?
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
            .map_err(|_| EngineError::Internal("AES-CBC padding error".into()))?,
        32 => Aes256CbcEnc::new_from_slices(key, iv)
            .map_err(|_| EngineError::InvalidArgument("Invalid AES-256-CBC key/iv".into()))?
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
            .map_err(|_| EngineError::Internal("AES-CBC padding error".into()))?,
        n => {
            return Err(EngineError::InvalidArgument(format!(
                "AES-CBC key length must be 16 or 32 bytes, got {n}"
            )))
        }
    };
    Ok(out.to_vec())
}

/// AES-CBC decrypt with PKCS#7 unpadding (128 or 256 bit key, 16-byte IV).
pub fn subtle_aes_cbc_decrypt(
    key: &[u8],
    iv: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, EngineError> {
    if iv.len() != 16 {
        return Err(EngineError::InvalidArgument(
            "AES-CBC IV must be 16 bytes".to_string(),
        ));
    }
    let mut buf = ciphertext.to_vec();
    let out = match key.len() {
        16 => Aes128CbcDec::new_from_slices(key, iv)
            .map_err(|_| EngineError::InvalidArgument("Invalid AES-128-CBC key/iv".into()))?
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|_| EngineError::InvalidArgument("AES-CBC unpadding failed".into()))?,
        32 => Aes256CbcDec::new_from_slices(key, iv)
            .map_err(|_| EngineError::InvalidArgument("Invalid AES-256-CBC key/iv".into()))?
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|_| EngineError::InvalidArgument("AES-CBC unpadding failed".into()))?,
        n => {
            return Err(EngineError::InvalidArgument(format!(
                "AES-CBC key length must be 16 or 32 bytes, got {n}"
            )))
        }
    };
    Ok(out.to_vec())
}

/// AES-CTR encrypt/decrypt (128 or 256 bit key, 16-byte counter block).
pub fn subtle_aes_ctr_crypt(key: &[u8], counter: &[u8], data: &[u8]) -> Result<Vec<u8>, EngineError> {
    if counter.len() != 16 {
        return Err(EngineError::InvalidArgument(
            "AES-CTR counter block must be 16 bytes".to_string(),
        ));
    }
    let mut buf = data.to_vec();
    match key.len() {
        16 => {
            let mut cipher = Aes128Ctr::new_from_slices(key, counter)
                .map_err(|_| EngineError::InvalidArgument("Invalid AES-128-CTR key/counter".into()))?;
            cipher.apply_keystream(&mut buf);
        }
        32 => {
            let mut cipher = Aes256Ctr::new_from_slices(key, counter)
                .map_err(|_| EngineError::InvalidArgument("Invalid AES-256-CTR key/counter".into()))?;
            cipher.apply_keystream(&mut buf);
        }
        n => {
            return Err(EngineError::InvalidArgument(format!(
                "AES-CTR key length must be 16 or 32 bytes, got {n}"
            )))
        }
    }
    Ok(buf)
}

/// PBKDF2-HMAC-SHA256 key derivation (`crypto.subtle.deriveBits`).
pub fn subtle_pbkdf2_sha256(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    output_bytes: usize,
) -> Result<Vec<u8>, EngineError> {
    let iters = std::num::NonZeroU32::new(iterations)
        .ok_or_else(|| EngineError::InvalidArgument("PBKDF2 iterations must be >= 1".into()))?;
    let mut out = vec![0u8; output_bytes];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, iters, salt, password, &mut out);
    Ok(out)
}

/// HKDF-SHA256 key derivation (`crypto.subtle.deriveBits`).
pub fn subtle_hkdf_sha256(
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    output_bytes: usize,
) -> Result<Vec<u8>, EngineError> {
    let s = hkdf::Salt::new(hkdf::HKDF_SHA256, salt);
    let prk = s.extract(ikm);
    let info_slices = [info];
    let okm = prk
        .expand(&info_slices, HkdfLen(output_bytes))
        .map_err(|_| EngineError::InvalidArgument("HKDF output length too large".into()))?;
    let mut out = vec![0u8; output_bytes];
    okm.fill(&mut out)
        .map_err(|_| EngineError::Internal("HKDF fill failed".into()))?;
    Ok(out)
}

struct HkdfLen(usize);
impl hkdf::KeyType for HkdfLen {
    fn len(&self) -> usize {
        self.0
    }
}

/// Generate an ECDSA P-256 keypair (returns `(pkcs8_der, public_key_spki_or_raw)`).
pub fn subtle_ecdsa_p256_generate() -> Result<(Vec<u8>, Vec<u8>), EngineError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| EngineError::Internal("ECDSA keygen failed".into()))?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| EngineError::Internal("ECDSA parse failed".into()))?;
    Ok((pkcs8.as_ref().to_vec(), kp.public_key().as_ref().to_vec()))
}

/// Sign data with an ECDSA P-256 PKCS#8 DER key.
pub fn subtle_ecdsa_p256_sign(pkcs8_der: &[u8], data: &[u8]) -> Result<Vec<u8>, EngineError> {
    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8_der, &rng)
        .map_err(|_| EngineError::InvalidArgument("Invalid ECDSA PKCS#8 key".into()))?;
    let sig = kp
        .sign(&rng, data)
        .map_err(|_| EngineError::Internal("ECDSA sign failed".into()))?;
    Ok(sig.as_ref().to_vec())
}

/// Verify an ECDSA P-256 ASN.1 signature.
pub fn subtle_ecdsa_p256_verify(public_key_raw: &[u8], data: &[u8], sig: &[u8]) -> bool {
    let pk = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, public_key_raw);
    pk.verify(data, sig).is_ok()
}

/// Generate an RSA keypair (returns `(pkcs8_der, spki_der)`).
pub fn subtle_rsa_generate(bits: usize) -> Result<(Vec<u8>, Vec<u8>), EngineError> {
    if !(1024..=4096).contains(&bits) {
        return Err(EngineError::InvalidArgument(
            "RSA modulus bits must be between 1024 and 4096".into(),
        ));
    }
    let mut rng = OsRng;
    let priv_key = RsaPrivateKey::new(&mut rng, bits)
        .map_err(|e| EngineError::Internal(format!("RSA keygen failed: {e}")))?;
    let pub_key = RsaPublicKey::from(&priv_key);
    let priv_der = priv_key
        .to_pkcs8_der()
        .map_err(|e| EngineError::Internal(format!("RSA PKCS8 encode failed: {e}")))?;
    let pub_der = pub_key
        .to_public_key_der()
        .map_err(|e| EngineError::Internal(format!("RSA SPKI encode failed: {e}")))?;
    Ok((priv_der.as_bytes().to_vec(), pub_der.as_bytes().to_vec()))
}

/// RSA-OAEP (SHA-256) encrypt using SPKI DER public key.
pub fn subtle_rsa_oaep_encrypt(spki_der: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, EngineError> {
    let pub_key = RsaPublicKey::from_public_key_der(spki_der)
        .map_err(|e| EngineError::InvalidArgument(format!("Invalid RSA SPKI key: {e}")))?;
    let mut rng = OsRng;
    let padding = Oaep::new::<Sha256>();
    pub_key
        .encrypt(&mut rng, padding, plaintext)
        .map_err(|e| EngineError::InvalidArgument(format!("RSA-OAEP encrypt failed: {e}")))
}

/// RSA-OAEP (SHA-256) decrypt using PKCS#8 DER private key.
pub fn subtle_rsa_oaep_decrypt(
    pkcs8_der: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, EngineError> {
    let priv_key = RsaPrivateKey::from_pkcs8_der(pkcs8_der)
        .map_err(|e| EngineError::InvalidArgument(format!("Invalid RSA PKCS8 key: {e}")))?;
    let padding = Oaep::new::<Sha256>();
    priv_key
        .decrypt(padding, ciphertext)
        .map_err(|e| EngineError::InvalidArgument(format!("RSA-OAEP decrypt failed: {e}")))
}

/// RSASSA-PKCS1-v1_5 sign with SHA-256 / SHA-384 / SHA-512.
pub fn subtle_rsa_pkcs1_sign(
    pkcs8_der: &[u8],
    hash_alg: &str,
    data: &[u8],
) -> Result<Vec<u8>, EngineError> {
    let priv_key = RsaPrivateKey::from_pkcs8_der(pkcs8_der)
        .map_err(|e| EngineError::InvalidArgument(format!("Invalid RSA PKCS8 key: {e}")))?;
    match hash_alg.to_ascii_uppercase().as_str() {
        "SHA-256" => {
            let hashed = Sha256::digest(data);
            priv_key
                .sign(Pkcs1v15Sign::new::<Sha256>(), &hashed)
                .map_err(|e| EngineError::Internal(format!("RSA sign failed: {e}")))
        }
        "SHA-384" => {
            let hashed = Sha384::digest(data);
            priv_key
                .sign(Pkcs1v15Sign::new::<Sha384>(), &hashed)
                .map_err(|e| EngineError::Internal(format!("RSA sign failed: {e}")))
        }
        "SHA-512" => {
            let hashed = Sha512::digest(data);
            priv_key
                .sign(Pkcs1v15Sign::new::<Sha512>(), &hashed)
                .map_err(|e| EngineError::Internal(format!("RSA sign failed: {e}")))
        }
        other => Err(EngineError::InvalidArgument(format!(
            "Unsupported RSA hash algorithm: {other}"
        ))),
    }
}

/// RSASSA-PKCS1-v1_5 verify with SHA-256 / SHA-384 / SHA-512.
pub fn subtle_rsa_pkcs1_verify(
    spki_der: &[u8],
    hash_alg: &str,
    data: &[u8],
    sig: &[u8],
) -> Result<bool, EngineError> {
    let pub_key = RsaPublicKey::from_public_key_der(spki_der)
        .map_err(|e| EngineError::InvalidArgument(format!("Invalid RSA SPKI key: {e}")))?;
    let res = match hash_alg.to_ascii_uppercase().as_str() {
        "SHA-256" => {
            let hashed = Sha256::digest(data);
            pub_key.verify(Pkcs1v15Sign::new::<Sha256>(), &hashed, sig)
        }
        "SHA-384" => {
            let hashed = Sha384::digest(data);
            pub_key.verify(Pkcs1v15Sign::new::<Sha384>(), &hashed, sig)
        }
        "SHA-512" => {
            let hashed = Sha512::digest(data);
            pub_key.verify(Pkcs1v15Sign::new::<Sha512>(), &hashed, sig)
        }
        other => {
            return Err(EngineError::InvalidArgument(format!(
                "Unsupported RSA hash algorithm: {other}"
            )))
        }
    };
    Ok(res.is_ok())
}
