//! The seal: an Ed25519 signature over the document hashes, written beside the
//! signed PDF as `<name>.seal.json`. It proves the PDF has not changed since
//! Signy sealed it and that this installation's key sealed it. It is not a
//! PAdES / qualified electronic signature.

use crate::error::SignyError;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SEAL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seal {
    pub version: u32,
    pub tool: String,
    pub file_name: String,
    pub original_sha256: String,
    pub signed_sha256: String,
    pub signed_at: String,
    pub signers: Vec<String>,
    pub public_key: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub hash_matches: bool,
    pub signature_valid: bool,
    pub public_key: String,
    pub signed_at: String,
    pub signers: Vec<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn canonical(seal: &Seal) -> Result<Vec<u8>, SignyError> {
    serde_json::to_vec(&(
        "SIGNY-SEAL",
        seal.version,
        &seal.original_sha256,
        &seal.signed_sha256,
        &seal.signed_at,
        &seal.signers,
    ))
    .map_err(|e| SignyError::Seal(e.to_string()))
}

pub fn create(
    key: &SigningKey,
    file_name: &str,
    original_sha256: String,
    signed_pdf: &[u8],
    signed_at: String,
    signers: Vec<String>,
) -> Result<Seal, SignyError> {
    let mut seal = Seal {
        version: SEAL_VERSION,
        tool: format!("Signy {}", env!("CARGO_PKG_VERSION")),
        file_name: file_name.to_string(),
        original_sha256,
        signed_sha256: sha256_hex(signed_pdf),
        signed_at,
        signers,
        public_key: hex::encode(key.verifying_key().to_bytes()),
        signature: String::new(),
    };
    let sig = key.sign(&canonical(&seal)?);
    seal.signature = hex::encode(sig.to_bytes());
    Ok(seal)
}

/// Checks a seal against the PDF bytes. Whether the public key is one you trust is up to the caller.
pub fn verify(signed_pdf: &[u8], seal: &Seal) -> Result<VerifyReport, SignyError> {
    let hash_matches = sha256_hex(signed_pdf) == seal.signed_sha256;
    let signature_valid = (|| -> Option<bool> {
        let key_bytes: [u8; 32] = hex::decode(&seal.public_key).ok()?.try_into().ok()?;
        let key = VerifyingKey::from_bytes(&key_bytes).ok()?;
        let sig_bytes: [u8; 64] = hex::decode(&seal.signature).ok()?.try_into().ok()?;
        let sig = Signature::from_bytes(&sig_bytes);
        let msg = canonical(seal).ok()?;
        Some(key.verify(&msg, &sig).is_ok())
    })()
    .unwrap_or(false);
    Ok(VerifyReport {
        hash_matches,
        signature_valid,
        public_key: seal.public_key.clone(),
        signed_at: seal.signed_at.clone(),
        signers: seal.signers.clone(),
    })
}

/// Builds a signing key from 32 random bytes.
pub fn key_from_seed(seed: [u8; 32]) -> SigningKey {
    SigningKey::from_bytes(&seed)
}

/// Fresh random key material from the operating system.
pub fn generate_seed() -> Result<[u8; 32], SignyError> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| SignyError::Seal(e.to_string()))?;
    Ok(seed)
}
