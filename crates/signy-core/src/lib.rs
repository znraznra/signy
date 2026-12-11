//! Signy core: places field values on PDF pages, appends a certificate of
//! completion, and seals the result with an Ed25519 key.

pub mod batch;
pub mod certificate;
pub mod error;
pub mod font;
pub mod fields;
pub mod render;
pub mod seal;

use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use ed25519_dalek::SigningKey;
use error::SignyError;
use fields::{Field, FieldKind, FieldValue, Values};
use lopdf::Document;
use seal::Seal;

pub use error::SignyError as Error;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Decodes base64, accepting an optional `data:...;base64,` prefix.
pub fn decode_base64(data: &str) -> Result<Vec<u8>, SignyError> {
    let payload = match data.find(";base64,") {
        Some(i) => &data[i + 8..],
        None => data,
    };
    base64::engine::general_purpose::STANDARD.decode(payload.trim()).map_err(|_| SignyError::Base64)
}

pub struct SignRequest<'a> {
    pub pdf: &'a [u8],
    pub file_name: &'a str,
    pub fields: &'a [Field],
    pub values: &'a Values,
    /// Names of everyone who signed, in order.
    pub signers: &'a [String],
    pub append_certificate: bool,
    pub signed_at: DateTime<Utc>,
}

pub struct SignedDocument {
    pub pdf: Vec<u8>,
    pub seal: Seal,
}

fn describe(field: &Field, value: &FieldValue) -> String {
    let v = match value {
        FieldValue::Image { .. } => "signature image".to_string(),
        FieldValue::Text { value } => value.clone(),
        FieldValue::Checkbox { checked } => (if *checked { "checked" } else { "not checked" }).to_string(),
    };
    let kind = match field.kind {
        FieldKind::Signature => "Signature",
        FieldKind::Initials => "Initials",
        FieldKind::Date => "Date",
        FieldKind::Text => "Text",
        FieldKind::Checkbox => "Checkbox",
    };
    format!("Page {} · {} · {} · {}", field.page + 1, kind, field.signer, v)
}

/// Fills the fields, optionally appends the certificate, and seals the result.
pub fn sign_document(req: &SignRequest, key: &SigningKey) -> Result<SignedDocument, SignyError> {
    let mut doc = Document::load_mem(req.pdf).map_err(|e| SignyError::Pdf(e.to_string()))?;
    let pages = doc.get_pages().len() as u32;
    fields::validate(req.fields, req.values, pages)?;
    let original_sha256 = seal::sha256_hex(req.pdf);
    let signed_at = req.signed_at.to_rfc3339_opts(SecondsFormat::Secs, true);

    let mut fonts = font::Fonts::new(&mut doc);
    render::place_fields(&mut doc, req.fields, req.values, &mut fonts)?;

    if req.append_certificate {
        let mut items = vec![
            (certificate::Style::Title, "Certificate of Completion".to_string()),
            (
                certificate::Style::Body,
                format!("Document: {}\nDocument SHA-256 (before signing): {}", req.file_name, original_sha256),
            ),
            (certificate::Style::Heading, "Signers".to_string()),
        ];
        for s in req.signers {
            items.push((certificate::Style::Body, format!("• {}", s)));
        }
        items.push((certificate::Style::Body, format!("Completed: {}", signed_at)));
        items.push((certificate::Style::Heading, "Fields".to_string()));
        for f in req.fields {
            if let Some(v) = req.values.get(&f.id) {
                items.push((certificate::Style::Body, describe(f, v)));
            }
        }
        items.push((
            certificate::Style::Body,
            format!(
                "Sealed by Signy {} with Ed25519 key {}. The seal file next to this PDF records the hash of the signed file. This is an electronic signature record, not a qualified or PAdES digital signature.",
                APP_VERSION,
                hex::encode(key.verifying_key().to_bytes())
            ),
        ));
        certificate::append(&mut doc, &mut fonts, &items)?;
    }
    fonts.finish(&mut doc)?;

    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| SignyError::Pdf(e.to_string()))?;
    let seal = seal::create(key, req.file_name, original_sha256, &out, signed_at, req.signers.to_vec())?;
    Ok(SignedDocument { pdf: out, seal })
}

/// Validates image bytes and returns their pixel size.
pub fn image_size(bytes: &[u8]) -> Result<(u32, u32), SignyError> {
    let img = render::decode_image(bytes)?;
    Ok((img.width, img.height))
}
