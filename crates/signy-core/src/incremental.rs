//! Adds to a PDF without touching the bytes already in it (ISO 32000-1, 7.5.6).
//! Existing digital signatures cover those bytes, so they stay valid.

use crate::error::SignyError;
use lopdf::{Document, IncrementalDocument};

fn pdf_error(e: impl std::fmt::Display) -> SignyError {
    SignyError::Pdf(e.to_string())
}

/// Runs `edit` on a copy of the document, then appends only what it added or changed.
/// `edit` must not delete objects.
pub fn append(
    original: &[u8],
    edit: impl FnOnce(&mut Document) -> Result<(), SignyError>,
) -> Result<Vec<u8>, SignyError> {
    // `IncrementalDocument::load_mem` returns a plain `Document`, so build it from the parts.
    let before = Document::load_mem(original).map_err(pdf_error)?;
    let mut update = IncrementalDocument::create_from(original.to_vec(), before.clone());
    if before.is_encrypted() || before.encryption_state.is_some() {
        return Err(SignyError::Pdf("encrypted PDFs cannot be signed this way".into()));
    }
    if before.xref_start == 0 {
        return Err(SignyError::Pdf(
            "this PDF has a damaged cross-reference table, so nothing can be appended to it safely".into(),
        ));
    }
    let mut after = before.clone();
    edit(&mut after)?;
    for (id, object) in &after.objects {
        if before.objects.get(id) != Some(object) {
            update.new_document.objects.insert(*id, object.clone());
        }
    }
    update.new_document.max_id = after.max_id;
    let mut out = Vec::new();
    update.save_to(&mut out).map_err(pdf_error)?;
    Ok(out)
}
