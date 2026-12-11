//! The seal: an Ed25519 signature over the document hashes, stored inside the
//! signed PDF. It proves the PDF has not changed since Signy sealed it and that
//! this installation's key sealed it. It is not a PAdES / qualified electronic
//! signature. Signy 0.1 builds before this wrote it to `<name>.pdf.seal.json`.

use crate::error::SignyError;
use crate::{incremental, pades};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use lopdf::{Dictionary, Document, Object, StringFormat};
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
    /// A certificate signature was added on top of the sealed file.
    pub certificate_added: bool,
}

/// What is stored in the PDF. The seal covers the first `length` bytes of the
/// file, taken with the digits of this record set to zero.
#[derive(Serialize, Deserialize)]
struct Embedded {
    length: usize,
    seal: Seal,
}

const TYPE: &[u8] = b"SignySeal";

fn pdf_error(e: impl std::fmt::Display) -> SignyError {
    SignyError::Pdf(e.to_string())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Seals `pdf` and returns it with the seal inside. The seal is appended as an
/// object nothing refers to, so no existing byte or object changes.
pub fn embed(
    pdf: &[u8],
    key: &SigningKey,
    file_name: &str,
    original_sha256: String,
    signed_at: String,
    signers: Vec<String>,
) -> Result<Vec<u8>, SignyError> {
    let record = |length: usize, sealed: &[u8]| -> Result<Vec<u8>, SignyError> {
        let seal = create(key, file_name, original_sha256.clone(), sealed, signed_at.clone(), signers.clone())?;
        serde_json::to_vec(&Embedded { length, seal }).map_err(|e| SignyError::Seal(e.to_string()))
    };
    // Hashes and signatures have a fixed length, so this is the most room the record can need.
    let room = record(usize::MAX, &[])?.len();

    let mut out = incremental::append(pdf, |doc| {
        let mut dict = Dictionary::new();
        dict.set("Type", Object::Name(TYPE.to_vec()));
        dict.set("Value", Object::String(vec![0; room], StringFormat::Hexadecimal));
        doc.add_object(dict);
        Ok(())
    })?;
    let blank: Vec<u8> = std::iter::once(b'<').chain(std::iter::repeat_n(b'0', room * 2)).chain([b'>']).collect();
    let at = pdf.len()
        + find_bytes(&out[pdf.len()..], &blank).ok_or_else(|| SignyError::Seal("could not place the seal in the PDF".into()))?;

    let mut value = record(out.len(), &out)?;
    value.resize(room, b' ');
    out[at + 1..at + 1 + room * 2].copy_from_slice(hex::encode_upper(value).as_bytes());
    Ok(out)
}

/// Checks the newest seal inside a PDF. `Ok(None)` when it has none.
pub fn verify_embedded(pdf: &[u8]) -> Result<Option<VerifyReport>, SignyError> {
    let doc = Document::load_mem(pdf).map_err(pdf_error)?;
    let newest = doc
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok().filter(|d| d.get(b"Type").and_then(Object::as_name).is_ok_and(|t| t == TYPE)))
        .filter_map(|d| {
            let value = d.get(b"Value").and_then(Object::as_str).ok()?;
            let record: Embedded = serde_json::from_slice(value).ok()?;
            Some((record, value))
        })
        .max_by_key(|(record, _)| record.length);
    let Some((record, value)) = newest else { return Ok(None) };

    let damaged = || SignyError::Seal("the seal inside this PDF is damaged".into());
    let mut sealed = pdf.get(..record.length).ok_or_else(damaged)?.to_vec();
    let digits = hex::encode_upper(value);
    let at = find_bytes(&sealed, digits.as_bytes()).ok_or_else(damaged)?;
    sealed[at..at + digits.len()].fill(b'0');

    let mut report = verify(&sealed, &record.seal)?;
    report.certificate_added = pdf.len() > record.length;
    // Only a certificate signature and its validation data may follow the sealed bytes.
    report.hash_matches &= pades::only_signing_after(pdf, record.length, &doc);
    Ok(Some(report))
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
        certificate_added: false,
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
