//! "Certificate of Completion" pages appended to a signed document.

use crate::error::SignyError;
use crate::font::{resource_name, Fonts, Layout};
use crate::render::glyph_ops;
use std::collections::BTreeSet;
use lopdf::{dictionary, Dictionary, Document, Object, Stream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Title,
    Heading,
    Body,
}

const PAGE_W: f64 = 595.0;
const PAGE_H: f64 = 842.0;
const MARGIN: f64 = 56.0;

/// Wraps `text` to `width` points at `size` points, measuring with the embedded fonts.
fn wrap(fonts: &mut Fonts, text: &str, size: f64, width: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{} {}", line, word) };
            if fonts.width_em(&candidate) * size <= width || line.is_empty() {
                line = candidate;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        lines.push(line);
    }
    lines
}

/// Appends certificate pages to the end of the document.
pub fn append(doc: &mut Document, fonts: &mut Fonts, items: &[(Style, String)]) -> Result<(), SignyError> {
    let pages_id = doc
        .catalog()
        .and_then(|c| c.get(b"Pages").and_then(Object::as_reference))
        .map_err(|e| SignyError::Pdf(e.to_string()))?;

    // Lay out every line first, then paginate.
    let mut laid: Vec<(f64, String)> = Vec::new();
    for (style, text) in items {
        let size = match style {
            Style::Title => 18.0,
            Style::Heading => 12.0,
            Style::Body => 9.5,
        };
        for line in wrap(fonts, text, size, PAGE_W - 2.0 * MARGIN) {
            laid.push((size, line));
        }
        laid.push((0.0, String::new())); // gap between items
    }

    // Each page: its drawing operators and the bundled fonts it uses.
    let mut pages: Vec<(Vec<u8>, BTreeSet<usize>)> = vec![(Vec::new(), BTreeSet::new())];
    let mut y = PAGE_H - MARGIN;
    for (size, line) in laid {
        if size == 0.0 {
            y -= 6.0;
            continue;
        }
        let line_h = size * 1.35;
        if y - line_h < MARGIN {
            pages.push((Vec::new(), BTreeSet::new()));
            y = PAGE_H - MARGIN;
        }
        let layout: Layout = fonts.layout(&line)?;
        let (ops, used) = pages.last_mut().expect("at least one page");
        glyph_ops(ops, &layout, MARGIN, y - size, size);
        used.extend(layout.sources());
        y -= line_h;
    }

    for (ops, used) in pages {
        let mut stream = Stream::new(Dictionary::new(), ops);
        let _ = stream.compress();
        let content_id = doc.add_object(Object::Stream(stream));
        let mut font_dict = Dictionary::new();
        for src in &used {
            font_dict.set(resource_name(*src).as_bytes().to_vec(), Object::Reference(fonts.id(*src)));
        }
        let page_id = doc.add_object(Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => Object::Array(vec![0.into(), 0.into(), Object::Real(PAGE_W as _), Object::Real(PAGE_H as _)]),
            "Resources" => dictionary! { "Font" => font_dict },
            "Contents" => content_id,
        }));

        let root = doc.get_dictionary_mut(pages_id).map_err(|e| SignyError::Pdf(e.to_string()))?;
        if let Ok(Object::Array(kids)) = root.get_mut(b"Kids") {
            kids.push(Object::Reference(page_id));
        }
        let count = root.get(b"Count").and_then(Object::as_i64).unwrap_or(0);
        root.set("Count", count + 1);
    }
    Ok(())
}
