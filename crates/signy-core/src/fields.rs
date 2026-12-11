//! Field definitions and the values that fill them.
//!
//! Positions are normalised to the *displayed* page (after /Rotate), with the
//! origin at the top-left, so one template can be applied to documents whose
//! page sizes differ.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Signature,
    Initials,
    Date,
    Text,
    Checkbox,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub id: String,
    pub kind: FieldKind,
    /// Zero-based page index.
    pub page: u32,
    /// Normalised rectangle on the displayed page, 0..=1, top-left origin.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Who must fill this field. Used to group fields per signer.
    #[serde(default = "default_signer")]
    pub signer: String,
    #[serde(default)]
    pub required: bool,
    /// Column name in a CSV used to fill this field in batch mode.
    #[serde(default)]
    pub data_key: Option<String>,
    /// Text used when no value is supplied.
    #[serde(default)]
    pub default_value: Option<String>,
}

fn default_signer() -> String {
    "Signer 1".to_string()
}

/// A value supplied for a field. The variant must match the field kind:
/// signature/initials take `Image`, date/text take `Text`, checkbox takes `Checkbox`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FieldValue {
    /// PNG or JPEG bytes, base64 encoded (a `data:` URL prefix is accepted).
    Image { data: String },
    Text { value: String },
    Checkbox { checked: bool },
}

pub type Values = HashMap<String, FieldValue>;

#[derive(Debug, thiserror::Error)]
pub enum FieldError {
    #[error("field '{0}' is defined more than once")]
    Duplicate(String),
    #[error("field '{0}' has an invalid rectangle")]
    BadRect(String),
    #[error("field '{id}' is on page {page}, but the document has {pages} pages")]
    PageOutOfRange { id: String, page: u32, pages: u32 },
    #[error("required field '{0}' has no value")]
    MissingRequired(String),
    #[error("field '{0}' has a value of the wrong type for its kind")]
    WrongValueType(String),
    #[error("value for unknown field '{0}'")]
    UnknownField(String),
}

/// Checks field geometry and value types. `pages` is the page count of the target document.
pub fn validate(fields: &[Field], values: &Values, pages: u32) -> Result<(), FieldError> {
    let mut seen = std::collections::HashSet::new();
    for f in fields {
        if !seen.insert(f.id.as_str()) {
            return Err(FieldError::Duplicate(f.id.clone()));
        }
        let ok = f.w > 0.0 && f.h > 0.0 && f.x >= 0.0 && f.y >= 0.0 && f.x + f.w <= 1.0001 && f.y + f.h <= 1.0001;
        if !ok {
            return Err(FieldError::BadRect(f.id.clone()));
        }
        if f.page >= pages {
            return Err(FieldError::PageOutOfRange { id: f.id.clone(), page: f.page, pages });
        }
    }
    for id in values.keys() {
        if !fields.iter().any(|f| &f.id == id) {
            return Err(FieldError::UnknownField(id.clone()));
        }
    }
    for f in fields {
        match values.get(&f.id) {
            None if f.required => return Err(FieldError::MissingRequired(f.id.clone())),
            None => {}
            Some(v) => {
                let matches = match (f.kind, v) {
                    (FieldKind::Signature | FieldKind::Initials, FieldValue::Image { .. }) => true,
                    (FieldKind::Date | FieldKind::Text, FieldValue::Text { .. }) => true,
                    (FieldKind::Checkbox, FieldValue::Checkbox { .. }) => true,
                    _ => false,
                };
                if !matches {
                    return Err(FieldError::WrongValueType(f.id.clone()));
                }
            }
        }
    }
    Ok(())
}
