use crate::fields::FieldError;

#[derive(Debug, thiserror::Error)]
pub enum SignyError {
    #[error("PDF error: {0}")]
    Pdf(String),
    #[error("image error: {0}")]
    Image(String),
    #[error("invalid field setup: {0}")]
    Field(#[from] FieldError),
    #[error("could not decode base64 data")]
    Base64,
    #[error("CSV error: {0}")]
    Csv(String),
    #[error("batch error: {0}")]
    Batch(String),
    #[error("font error: {0}")]
    Font(String),
    #[error("{}", missing_glyphs_message(.0))]
    MissingGlyphs(Vec<char>),
    #[error("seal error: {0}")]
    Seal(String),
    #[error("{0}")]
    Certificate(String),
}

fn missing_glyphs_message(chars: &[char]) -> String {
    let list: Vec<String> = chars.iter().map(|c| format!("'{}' (U+{:04X})", c, *c as u32)).collect();
    format!(
        "the document font (Noto Sans) cannot draw {}. Replace those characters, or the text is not signed",
        list.join(", ")
    )
}
