//! Signy core: places field values on PDF pages, appends a certificate of
//! completion, and seals the result with an Ed25519 key.

pub mod batch;
pub mod certificate;
pub mod error;
pub mod font;
pub mod fields;
pub mod incremental;
pub mod pades;
pub mod render;
pub mod seal;
pub mod wincrypt;

use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use ed25519_dalek::SigningKey;
use error::SignyError;
use fields::{Field, FieldKind, FieldValue, Values};
use lopdf::Document;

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
    /// Also sign the finished file with a certificate (PAdES).
    pub digital: Option<&'a pades::Digital<'a>>,
}

pub struct SignedDocument {
    /// The signed file, with the Signy seal inside it.
    pub pdf: Vec<u8>,
    /// Things the user should know about how this file was signed.
    pub notes: Vec<String>,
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

fn certificate_items(req: &SignRequest, key: &SigningKey, original_sha256: &str, signed_at: &str) -> Vec<(certificate::Style, String)> {
    use certificate::Style;
    let mut items = vec![
        (Style::Title, "Certificate of Completion".to_string()),
        (Style::Body, format!("Document: {}\nDocument SHA-256 (before signing): {}", req.file_name, original_sha256)),
        (Style::Heading, "Signers".to_string()),
    ];
    for s in req.signers {
        items.push((Style::Body, format!("• {}", s)));
    }
    items.push((Style::Body, format!("Completed: {}", signed_at)));
    items.push((Style::Heading, "Fields".to_string()));
    for f in req.fields {
        if let Some(v) = req.values.get(&f.id) {
            items.push((Style::Body, describe(f, v)));
        }
    }
    let mut record = format!(
        "Sealed by Signy {} with Ed25519 key {}. The seal inside this PDF records the hash of the signed file.",
        APP_VERSION,
        hex::encode(key.verifying_key().to_bytes())
    );
    match req.digital {
        Some(d) => {
            let who = d.identity.info();
            record.push_str(&format!(
                " This PDF also carries a PAdES {} digital signature with the certificate of {}, issued by {}.",
                d.level.name(),
                who.subject,
                who.issuer
            ));
        }
        None => record.push_str(" This is an electronic signature record, not a qualified or PAdES digital signature."),
    }
    items.push((Style::Body, record));
    items
}

/// Stamps the values into a PDF that has no digital signature yet.
fn fill(mut doc: Document, req: &SignRequest, key: &SigningKey, original_sha256: &str, signed_at: &str) -> Result<Vec<u8>, SignyError> {
    let mut fonts = font::Fonts::new(&mut doc);
    render::place_fields(&mut doc, req.fields, req.values, &mut fonts)?;
    if req.append_certificate {
        let items = certificate_items(req, key, original_sha256, signed_at);
        certificate::append(&mut doc, &mut fonts, &items)?;
    }
    fonts.finish(&mut doc)?;
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| SignyError::Pdf(e.to_string()))?;
    Ok(out)
}

/// Fills the fields, optionally appends the certificate page and a digital signature,
/// and seals the result.
pub fn sign_document(req: &SignRequest, key: &SigningKey) -> Result<SignedDocument, SignyError> {
    let doc = Document::load_mem(req.pdf).map_err(|e| SignyError::Pdf(e.to_string()))?;
    let pages = doc.get_pages().len() as u32;
    fields::validate(req.fields, req.values, pages)?;
    let original_sha256 = seal::sha256_hex(req.pdf);
    let signed_at = req.signed_at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut notes = Vec::new();

    let mut out = if pades::is_signed(&doc) {
        // Earlier signatures cover the existing bytes, so only append to them.
        match pades::permitted_changes(&doc) {
            Some(1) => return Err(SignyError::Certificate("this PDF is certified as “no changes allowed”".into())),
            Some(2) if !req.values.is_empty() => {
                return Err(SignyError::Certificate(
                    "this PDF is certified: only a certificate signature may be added, not fields".into(),
                ))
            }
            _ => {}
        }
        if req.append_certificate {
            notes.push("No certificate page: adding a page would break the digital signature already in this PDF.".into());
        }
        if req.values.is_empty() {
            req.pdf.to_vec()
        } else {
            incremental::append(req.pdf, |doc| {
                let mut fonts = font::Fonts::new(doc);
                render::stamp_annotations(doc, req.fields, req.values, &mut fonts)?;
                fonts.finish(doc)
            })?
        }
    } else if req.values.is_empty() && !req.append_certificate && req.digital.is_some() {
        // Certificate signature only: leave the document exactly as it is.
        req.pdf.to_vec()
    } else {
        fill(doc, req, key, &original_sha256, &signed_at)?
    };

    let seal_into = |pdf: &[u8]| {
        seal::embed(pdf, key, req.file_name, original_sha256.clone(), signed_at.clone(), req.signers.to_vec())
    };
    out = match seal_into(&out) {
        // Some PDFs cannot be appended to as they are. Rewriting an unsigned one is harmless.
        Err(SignyError::Pdf(_)) if out == req.pdf => {
            let mut clean = Document::load_mem(req.pdf).map_err(|e| SignyError::Pdf(e.to_string()))?;
            if pades::is_signed(&clean) {
                return Err(SignyError::Pdf("this signed PDF cannot be appended to".into()));
            }
            let mut rewritten = Vec::new();
            clean.save_to(&mut rewritten).map_err(|e| SignyError::Pdf(e.to_string()))?;
            seal_into(&rewritten)?
        }
        other => other?,
    };
    // The certificate signature goes last, so that it covers the seal too.
    if let Some(digital) = req.digital {
        out = digital.apply(&out, req.signed_at)?;
    }
    Ok(SignedDocument { pdf: out, notes })
}

/// Validates image bytes and returns their pixel size.
pub fn image_size(bytes: &[u8]) -> Result<(u32, u32), SignyError> {
    let img = render::decode_image(bytes)?;
    Ok((img.width, img.height))
}
