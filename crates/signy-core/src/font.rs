//! Text for PDFs: a bundled family of Noto fonts with per-character fallback,
//! bidirectional ordering, real shaping (rustybuzz), and per-document subsetting.
//!
//! The font chain, in order: Noto Sans (Latin, Greek, Cyrillic, Vietnamese and
//! more), then Arabic, Hebrew, Thai, Devanagari, the four CJK fonts (Simplified,
//! Traditional, Japanese, Korean), Symbols 2 and Emoji. Each character is drawn
//! with the first font in that chain that has it. A character none of them has
//! is an error: it is never replaced with a placeholder.
//!
//! Every font is embedded as a CIDFontType2 with Identity-H encoding and a
//! ToUnicode map. Only the glyphs a document uses are written, so a CJK name
//! costs a few kilobytes, not the full 10 MB font.

use crate::error::SignyError;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use rustybuzz::{Direction, UnicodeBuffer};
use std::collections::{BTreeMap, BTreeSet};
use unicode_bidi::BidiInfo;

/// One bundled font. `name` is the PostScript name used in the PDF.
pub struct Source {
    pub name: &'static str,
    pub data: &'static [u8],
}

pub static SOURCES: &[Source] = &[
    Source { name: "NotoSans-Regular", data: include_bytes!("../assets/fonts/NotoSans-Regular.ttf") },
    Source { name: "NotoSansArabic-Regular", data: include_bytes!("../assets/fonts/NotoSansArabic-Regular.ttf") },
    Source { name: "NotoSansHebrew-Regular", data: include_bytes!("../assets/fonts/NotoSansHebrew-Regular.ttf") },
    Source { name: "NotoSansThai-Regular", data: include_bytes!("../assets/fonts/NotoSansThai-Regular.ttf") },
    Source { name: "NotoSansDevanagari-Regular", data: include_bytes!("../assets/fonts/NotoSansDevanagari-Regular.ttf") },
    Source { name: "NotoSansSC-Regular", data: include_bytes!("../assets/fonts/NotoSansSC-Regular.ttf") },
    Source { name: "NotoSansTC-Regular", data: include_bytes!("../assets/fonts/NotoSansTC-Regular.ttf") },
    Source { name: "NotoSansJP-Regular", data: include_bytes!("../assets/fonts/NotoSansJP-Regular.ttf") },
    Source { name: "NotoSansKR-Regular", data: include_bytes!("../assets/fonts/NotoSansKR-Regular.ttf") },
    Source { name: "NotoSansSymbols2-Regular", data: include_bytes!("../assets/fonts/NotoSansSymbols2-Regular.ttf") },
    Source { name: "NotoEmoji-Regular", data: include_bytes!("../assets/fonts/NotoEmoji-Regular.ttf") },
];

/// Resource name of a source's font on a page.
pub fn resource_name(src: usize) -> String {
    format!("SgyF{}", src)
}

/// Characters with no visible form that are dropped when no font has them
/// (zero-width spaces and joiners, bidi marks, variation selectors, BOM).
fn is_ignorable(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF)
}

/// Newlines and tabs become spaces. Other control characters are dropped.
fn normalise(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Index of the first bundled font that has `c`, if any.
fn first_source_with(faces: &mut [Option<Loaded>], c: char) -> Option<usize> {
    for (i, slot) in faces.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(Loaded::new(i));
        }
        let face = &slot.as_ref().expect("loaded above").ttf;
        if face.glyph_index(c).filter(|g| g.0 != 0).is_some() {
            return Some(i);
        }
    }
    None
}

struct Loaded {
    ttf: ttf_parser::Face<'static>,
    hb: rustybuzz::Face<'static>,
    /// glyph id -> the text it draws, for ToUnicode.
    used: BTreeMap<u16, String>,
}

impl Loaded {
    fn new(index: usize) -> Self {
        let data = SOURCES[index].data;
        Self {
            ttf: ttf_parser::Face::parse(data, 0).expect("bundled font parses"),
            hb: rustybuzz::Face::from_slice(data, 0).expect("bundled font shapes"),
            used: BTreeMap::new(),
        }
    }
}

/// One drawn glyph. Positions are in em, relative to the start of the text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub src: usize,
    pub gid: u16,
    pub x: f64,
    pub y: f64,
}

/// Shaped text ready to draw.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub glyphs: Vec<Glyph>,
    /// Advance width in em.
    pub width: f64,
}

impl Layout {
    /// Which bundled fonts this layout uses.
    pub fn sources(&self) -> BTreeSet<usize> {
        self.glyphs.iter().map(|g| g.src).collect()
    }
}

/// Per-document font state. Create once per PDF, then `finish` after all text is laid out.
pub struct Fonts {
    faces: Vec<Option<Loaded>>,
    ids: Vec<ObjectId>,
}

impl Fonts {
    /// Reserves one font object per bundled font in `doc`.
    pub fn new(doc: &mut Document) -> Self {
        let ids = SOURCES.iter().map(|_| doc.new_object_id()).collect();
        Self { faces: SOURCES.iter().map(|_| None).collect(), ids }
    }

    /// Object id of bundled font `src`, for a page's /Font resources.
    pub fn id(&self, src: usize) -> ObjectId {
        self.ids[src]
    }

    fn loaded(&mut self, src: usize) -> &mut Loaded {
        if self.faces[src].is_none() {
            self.faces[src] = Some(Loaded::new(src));
        }
        self.faces[src].as_mut().expect("loaded above")
    }

    /// Characters that no bundled font can draw. Empty when the text is covered.
    pub fn missing(&mut self, text: &str) -> Vec<char> {
        let mut seen = BTreeSet::new();
        for c in normalise(text).chars() {
            if !is_ignorable(c) && first_source_with(&mut self.faces, c).is_none() {
                seen.insert(c);
            }
        }
        seen.into_iter().collect()
    }

    /// Width of `text` in em. Used for fitting text into a field.
    pub fn width_em(&mut self, text: &str) -> f64 {
        self.layout(text).map(|l| l.width).unwrap_or(0.0)
    }

    /// Shapes `text`: bidi order, per-character font fallback, and OpenType shaping
    /// (ligatures, Arabic joining, Indic reordering, mark placement). Fails on any
    /// character that no bundled font can draw.
    pub fn layout(&mut self, text: &str) -> Result<Layout, SignyError> {
        let clean: String = {
            let norm = normalise(text);
            let mut keep = String::new();
            for c in norm.chars() {
                if is_ignorable(c) && first_source_with(&mut self.faces, c).is_none() {
                    continue;
                }
                keep.push(c);
            }
            keep
        };
        if clean.trim().is_empty() {
            return Ok(Layout::default());
        }
        let missing = self.missing(&clean);
        if !missing.is_empty() {
            return Err(SignyError::MissingGlyphs(missing));
        }

        // Visual order of the bidi runs. Each run is split into font segments.
        let bidi = BidiInfo::new(&clean, None);
        let mut layout = Layout::default();
        let mut cursor = 0.0_f64;
        for para in &bidi.paragraphs {
            let (_levels, runs) = bidi.visual_runs(para, para.range.clone());
            for run in runs {
                let rtl = bidi.levels[run.start].is_rtl();
                let segments = self.segments(&clean, run.clone());
                let ordered: Vec<_> = if rtl { segments.into_iter().rev().collect() } else { segments };
                for (src, range) in ordered {
                    cursor = self.shape_segment(&clean, src, range, rtl, cursor, &mut layout.glyphs);
                }
            }
        }
        layout.width = cursor;
        Ok(layout)
    }

    /// Splits a byte range of `text` into runs drawn by the same font.
    fn segments(&mut self, text: &str, run: std::ops::Range<usize>) -> Vec<(usize, std::ops::Range<usize>)> {
        let mut out: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
        for (offset, c) in text[run.clone()].char_indices() {
            let at = run.start + offset;
            let src = first_source_with(&mut self.faces, c).unwrap_or(0);
            let end = at + c.len_utf8();
            match out.last_mut() {
                Some((s, r)) if *s == src && r.end == at => r.end = end,
                _ => out.push((src, at..end)),
            }
        }
        out
    }

    /// Shapes one font segment and appends its glyphs. Returns the new cursor in em.
    fn shape_segment(
        &mut self,
        text: &str,
        src: usize,
        range: std::ops::Range<usize>,
        rtl: bool,
        mut cursor: f64,
        out: &mut Vec<Glyph>,
    ) -> f64 {
        let piece = &text[range.clone()];
        let loaded = self.loaded(src);
        let upem = loaded.hb.units_per_em() as f64;
        let mut buf = UnicodeBuffer::new();
        buf.push_str(piece);
        buf.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
        buf.guess_segment_properties();
        let shaped = rustybuzz::shape(&loaded.hb, &[], buf);
        let infos = shaped.glyph_infos();
        let positions = shaped.glyph_positions();

        // Text each cluster stands for, so the ToUnicode map copies back correctly.
        let clusters: Vec<usize> = infos.iter().map(|i| i.cluster as usize).collect();
        for (i, info) in infos.iter().enumerate() {
            let start = clusters[i];
            let end = clusters
                .iter()
                .copied()
                .filter(|c| *c > start)
                .min()
                .unwrap_or(piece.len());
            let gid = info.glyph_id as u16;
            let pos = positions[i];
            if gid != 0 {
                let s = piece.get(start..end).unwrap_or("").to_string();
                loaded.used.entry(gid).or_insert(s);
                out.push(Glyph {
                    src,
                    gid,
                    x: cursor + pos.x_offset as f64 / upem,
                    y: pos.y_offset as f64 / upem,
                });
            }
            cursor += pos.x_advance as f64 / upem;
        }
        cursor
    }

    /// Writes the font objects for every bundled font that was used.
    pub fn finish(mut self, doc: &mut Document) -> Result<(), SignyError> {
        for src in 0..SOURCES.len() {
            if let Some(loaded) = self.faces[src].take() {
                if !loaded.used.is_empty() {
                    write_font(doc, src, self.ids[src], loaded)?;
                }
            }
        }
        Ok(())
    }
}

/// Embeds one subset font as a Type0 font under the reserved object `id`.
fn write_font(doc: &mut Document, src: usize, id: ObjectId, loaded: Loaded) -> Result<(), SignyError> {
    let name = SOURCES[src].name;
    let upem = loaded.ttf.units_per_em() as f64;
    let scale = |v: f64| (v * 1000.0 / upem).round() as i64;

    // Subset: keep .notdef at 0, then every glyph drawn.
    let mut mapper = subsetter::GlyphRemapper::new();
    mapper.remap(0);
    let gids: Vec<u16> = loaded.used.keys().copied().collect();
    for g in &gids {
        mapper.remap(*g);
    }
    let subset = subsetter::subset(SOURCES[src].data, 0, &mapper)
        .map_err(|e| SignyError::Font(format!("{name}: {e:?}")))?;

    let mut file_dict = Dictionary::new();
    file_dict.set("Length1", subset.len() as i64);
    let mut file = Stream::new(file_dict, subset);
    let _ = file.compress();
    let file_id = doc.add_object(Object::Stream(file));

    let bbox = loaded.ttf.global_bounding_box();
    let descriptor_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => Object::Name(name.as_bytes().to_vec()),
        "Flags" => 32i64,
        "FontBBox" => Object::Array(vec![
            scale(bbox.x_min as f64).into(),
            scale(bbox.y_min as f64).into(),
            scale(bbox.x_max as f64).into(),
            scale(bbox.y_max as f64).into(),
        ]),
        "ItalicAngle" => 0i64,
        "Ascent" => scale(loaded.ttf.ascender() as f64),
        "Descent" => scale(loaded.ttf.descender() as f64),
        "CapHeight" => scale(loaded.ttf.capital_height().unwrap_or(700) as f64),
        "StemV" => 80i64,
        "FontFile2" => file_id,
    }));

    // Our character codes are the original glyph ids. CIDToGIDMap sends each to its subset id.
    let max_gid = gids.iter().copied().max().unwrap_or(0) as usize;
    let mut cid_to_gid = vec![0u8; (max_gid + 1) * 2];
    for g in &gids {
        let new = mapper.get(*g).unwrap_or(0);
        cid_to_gid[*g as usize * 2..*g as usize * 2 + 2].copy_from_slice(&new.to_be_bytes());
    }
    let mut map_stream = Stream::new(Dictionary::new(), cid_to_gid);
    let _ = map_stream.compress();
    let map_id = doc.add_object(Object::Stream(map_stream));

    let mut w = Vec::new();
    for g in &gids {
        let advance = loaded.ttf.glyph_hor_advance(ttf_parser::GlyphId(*g)).unwrap_or(0) as f64;
        w.push(Object::Integer(*g as i64));
        w.push(Object::Array(vec![Object::Integer(scale(advance))]));
    }

    let cid_id = doc.add_object(Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => Object::Name(name.as_bytes().to_vec()),
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0i64,
        },
        "FontDescriptor" => descriptor_id,
        "DW" => 1000i64,
        "W" => Object::Array(w),
        "CIDToGIDMap" => map_id,
    }));

    let mut cmap_file = Stream::new(Dictionary::new(), to_unicode_cmap(&loaded.used).into_bytes());
    let _ = cmap_file.compress();
    let to_unicode_id = doc.add_object(Object::Stream(cmap_file));

    doc.set_object(
        id,
        Object::Dictionary(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(name.as_bytes().to_vec()),
            "Encoding" => Object::Name(b"Identity-H".to_vec()),
            "DescendantFonts" => Object::Array(vec![Object::Reference(cid_id)]),
            "ToUnicode" => to_unicode_id,
        }),
    );
    Ok(())
}

/// A ToUnicode CMap so copied and searched text is the original characters.
fn to_unicode_cmap(used: &BTreeMap<u16, String>) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<(&u16, &String)> = used.iter().collect();
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (gid, text) in chunk {
            let hex: String = text.encode_utf16().map(|u| format!("{:04X}", u)).collect();
            s.push_str(&format!("<{:04X}> <{}>\n", gid, hex));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

/// Characters in `text` that no bundled font can draw. The UI uses this before it
/// renders a typed signature.
pub fn missing_chars(text: &str) -> Vec<char> {
    let mut faces: Vec<Option<Loaded>> = SOURCES.iter().map(|_| None).collect();
    let mut seen = BTreeSet::new();
    for c in normalise(text).chars() {
        if !is_ignorable(c) && first_source_with(&mut faces, c).is_none() {
            seen.insert(c);
        }
    }
    seen.into_iter().collect()
}

/// Outline sink that maps font units into a pixel space with the baseline at y = 0.
struct PathSink<'a> {
    pb: &'a mut tiny_skia::PathBuilder,
    k: f32,
    ox: f32,
    oy: f32,
}

impl PathSink<'_> {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (self.ox + x * self.k, self.oy - y * self.k)
    }
}

impl ttf_parser::OutlineBuilder for PathSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.pb.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.pb.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x1, y1) = self.p(x1, y1);
        let (x, y) = self.p(x, y);
        self.pb.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x1, y1) = self.p(x1, y1);
        let (x2, y2) = self.p(x2, y2);
        let (x, y) = self.p(x, y);
        self.pb.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// Renders `text` as a black PNG with the same fonts, fallback and shaping as a PDF.
/// Typed signatures use this, so the preview and the signed document show the same glyphs.
/// `em_px` is the font size in pixels. The image is cropped to the ink with a small margin.
pub fn render_text_png(text: &str, em_px: f32) -> Result<Vec<u8>, SignyError> {
    let mut fonts = Fonts { faces: SOURCES.iter().map(|_| None).collect(), ids: Vec::new() };
    let layout = fonts.layout(text)?;
    if layout.glyphs.is_empty() {
        return Err(SignyError::Font("there is no text to draw".into()));
    }

    let mut pb = tiny_skia::PathBuilder::new();
    let mut faces: Vec<Option<ttf_parser::Face<'static>>> = SOURCES.iter().map(|_| None).collect();
    for g in &layout.glyphs {
        if faces[g.src].is_none() {
            faces[g.src] = ttf_parser::Face::parse(SOURCES[g.src].data, 0).ok();
        }
        let Some(face) = faces[g.src].as_ref() else { continue };
        let k = em_px / face.units_per_em() as f32;
        let mut sink = PathSink { pb: &mut pb, k, ox: g.x as f32 * em_px, oy: -(g.y as f32) * em_px };
        face.outline_glyph(ttf_parser::GlyphId(g.gid), &mut sink);
    }
    let path = pb
        .finish()
        .ok_or_else(|| SignyError::Font("the text has no visible strokes".into()))?;

    let bounds = path.bounds();
    let pad = 4.0_f32;
    let w = (bounds.width() + 2.0 * pad).ceil().max(1.0) as u32;
    let h = (bounds.height() + 2.0 * pad).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| SignyError::Font("the signature image is too large".into()))?;
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(tiny_skia::Color::BLACK);
    paint.anti_alias = true;
    let t = tiny_skia::Transform::from_translate(pad - bounds.left(), pad - bounds.top());
    pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, t, None);
    pixmap
        .encode_png()
        .map_err(|e| SignyError::Font(format!("PNG encoding failed: {e}")))
}
