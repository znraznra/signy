//! Batch planning: pairing input documents with CSV rows, and building the
//! values for each job from a template.

use crate::error::SignyError;
use crate::fields::{Field, FieldKind, FieldValue, Values};
use std::collections::HashMap;

pub type Row = HashMap<String, String>;

/// Parses CSV text. The first line must be a header row.
pub fn parse_csv(text: &str) -> Result<(Vec<String>, Vec<Row>), SignyError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|e| SignyError::Csv(e.to_string()))?
        .iter()
        .map(|h| h.to_string())
        .collect();
    let mut rows = Vec::new();
    for rec in reader.records() {
        let rec = rec.map_err(|e| SignyError::Csv(e.to_string()))?;
        let row: Row = headers.iter().cloned().zip(rec.iter().map(|s| s.to_string())).collect();
        if row.values().all(|v| v.is_empty()) {
            continue;
        }
        rows.push(row);
    }
    Ok((headers, rows))
}

/// One planned job: which input document, and which CSV row (if any) fills it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    pub input: usize,
    pub row: Option<usize>,
}

/// Pairs inputs with rows:
/// - no rows: one job per input;
/// - one input: one job per row, all from that input (bulk send);
/// - otherwise the counts must match, and row i fills input i.
pub fn plan(inputs: usize, rows: usize) -> Result<Vec<Job>, SignyError> {
    if inputs == 0 {
        return Err(SignyError::Batch("no input documents".into()));
    }
    if rows == 0 {
        return Ok((0..inputs).map(|i| Job { input: i, row: None }).collect());
    }
    if inputs == 1 {
        return Ok((0..rows).map(|r| Job { input: 0, row: Some(r) }).collect());
    }
    if inputs == rows {
        return Ok((0..rows).map(|i| Job { input: i, row: Some(i) }).collect());
    }
    Err(SignyError::Batch(format!(
        "{} documents but {} CSV rows: use one document, or one row per document",
        inputs, rows
    )))
}

/// Builds the values for one job. `base` holds the captured signature, initials and
/// checkbox values. Text and date fields take the CSV column named by `data_key`, falling
/// back to `default_value`.
pub fn values_for_job(template: &[Field], base: &Values, row: Option<&Row>) -> Values {
    let mut out = base.clone();
    for f in template {
        if matches!(f.kind, FieldKind::Text | FieldKind::Date) {
            let from_row = match (row, &f.data_key) {
                (Some(r), Some(key)) => r.get(key).cloned(),
                _ => None,
            };
            let text = from_row.or_else(|| f.default_value.clone()).unwrap_or_default();
            if !text.is_empty() {
                out.insert(f.id.clone(), FieldValue::Text { value: text });
            }
        }
    }
    out
}
