//! Drawing onto existing PDF pages: page geometry, image XObjects, text through
//! the embedded font, and the content-stream plumbing that places them.

use crate::error::SignyError;
use crate::fields::{Field, FieldValue, Values};
use crate::font::{resource_name, Fonts, Layout};
use std::collections::BTreeSet;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use std::collections::BTreeMap;

/// Geometry of a page as the viewer shows it.
#[derive(Debug, Clone, Copy)]
pub struct PageGeom {
    /// Origin and size of the visible box in user space.
    pub x0: f64,
    pub y0: f64,
    pub w: f64,
    pub h: f64,
    /// Clockwise /Rotate, normalised to 0, 90, 180 or 270.
    pub rotate: i64,
}

impl PageGeom {
    /// Size of the page as displayed (swapped for 90/270).
    pub fn display_size(&self) -> (f64, f64) {
        if self.rotate == 90 || self.rotate == 270 {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        }
    }

    /// Maps a point in display space (origin bottom-left, as in PDF) to user space.
    pub fn display_to_user(&self, x: f64, y: f64) -> (f64, f64) {
        let (w, h) = (self.w, self.h);
        let (rx, ry) = match self.rotate {
            90 => (w - y, x),
            180 => (w - x, h - y),
            270 => (y, h - x),
            _ => (x, y),
        };
        (self.x0 + rx, self.y0 + ry)
    }

    /// Affine matrix [a b c d e f] that maps display space to user space.
    pub fn display_matrix(&self) -> [f64; 6] {
        let o = self.display_to_user(0.0, 0.0);
        let ex = self.display_to_user(1.0, 0.0);
        let ey = self.display_to_user(0.0, 1.0);
        [ex.0 - o.0, ex.1 - o.1, ey.0 - o.0, ey.1 - o.1, o.0, o.1]
    }
}

fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = page;
    for _ in 0..64 {
        let dict = doc.get_dictionary(node).ok()?;
        if let Ok(obj) = dict.get(key) {
            return Some(obj);
        }
        node = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

fn number(obj: &Object) -> Option<f64> {
    match obj {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

/// Reads an inherited page box as [x0, y0, x1, y1] with ordered corners.
fn page_box(doc: &Document, page: ObjectId, key: &[u8]) -> Option<[f64; 4]> {
    let resolve = |o| doc.dereference(o).ok().map(|(_, o)| o);
    let arr = resolve(inherited(doc, page, key)?)?.as_array().ok()?;
    let v: Vec<f64> = arr.iter().filter_map(|o| resolve(o).and_then(number)).collect();
    (v.len() == 4).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
}

/// Reads the visible box and Rotate for a page, following the page tree for inherited values.
/// Viewers show the CropBox clipped to the MediaBox, so fields are placed against that.
pub fn page_geometry(doc: &Document, page: ObjectId) -> Result<PageGeom, SignyError> {
    let media = page_box(doc, page, b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let visible = page_box(doc, page, b"CropBox")
        .map(|c| [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])])
        .filter(|c| c[2] > c[0] && c[3] > c[1])
        .unwrap_or(media);
    let rotate = inherited(doc, page, b"Rotate").and_then(number).unwrap_or(0.0) as i64;
    let rotate = rotate.rem_euclid(360) / 90 * 90;
    let (x0, y0) = (visible[0], visible[1]);
    let (w, h) = (visible[2] - visible[0], visible[3] - visible[1]);
    if w <= 0.0 || h <= 0.0 {
        return Err(SignyError::Pdf("page has an empty MediaBox".into()));
    }
    Ok(PageGeom { x0, y0, w, h, rotate })
}

/// A decoded image split into RGB and alpha planes.
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

pub fn decode_image(bytes: &[u8]) -> Result<DecodedImage, SignyError> {
    let img = image::load_from_memory(bytes).map_err(|e| SignyError::Image(e.to_string()))?.to_rgba8();
    let (width, height) = img.dimensions();
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    let mut alpha = Vec::with_capacity((width * height) as usize);
    let mut opaque = true;
    for px in img.pixels() {
        rgb.extend_from_slice(&px.0[..3]);
        alpha.push(px.0[3]);
        opaque &= px.0[3] == 255;
    }
    Ok(DecodedImage { width, height, rgb, alpha: if opaque { None } else { Some(alpha) } })
}

/// Embeds a decoded image as an image XObject (with SMask when it has transparency).
pub fn add_image(doc: &mut Document, img: DecodedImage) -> ObjectId {
    let smask = img.alpha.map(|alpha| {
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"XObject".to_vec()));
        d.set("Subtype", Object::Name(b"Image".to_vec()));
        d.set("Width", img.width as i64);
        d.set("Height", img.height as i64);
        d.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
        d.set("BitsPerComponent", 8i64);
        let mut s = Stream::new(d, alpha);
        let _ = s.compress();
        doc.add_object(Object::Stream(s))
    });
    let mut d = Dictionary::new();
    d.set("Type", Object::Name(b"XObject".to_vec()));
    d.set("Subtype", Object::Name(b"Image".to_vec()));
    d.set("Width", img.width as i64);
    d.set("Height", img.height as i64);
    d.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
    d.set("BitsPerComponent", 8i64);
    if let Some(id) = smask {
        d.set("SMask", Object::Reference(id));
    }
    let mut s = Stream::new(d, img.rgb);
    let _ = s.compress();
    doc.add_object(Object::Stream(s))
}

fn resolve_dict(doc: &Document, obj: Option<&Object>) -> Dictionary {
    match obj {
        Some(Object::Reference(id)) => doc.get_dictionary(*id).cloned().unwrap_or_default(),
        Some(Object::Dictionary(d)) => d.clone(),
        _ => Dictionary::new(),
    }
}

fn new_stream(doc: &mut Document, ops: Vec<u8>) -> ObjectId {
    let mut s = Stream::new(Dictionary::new(), ops);
    let _ = s.compress();
    doc.add_object(Object::Stream(s))
}

/// Appends `ops` to a page's content, wrapped so the page's own graphics state
/// is restored first, and merges the given resources into the page.
pub fn append_content(
    doc: &mut Document,
    page: ObjectId,
    ops: Vec<u8>,
    xobjects: &[(String, ObjectId)],
    fonts: &[(String, ObjectId)],
) -> Result<(), SignyError> {
    let old = doc.get_page_contents(page);
    let mut res = {
        let (dict, ids) = doc.get_page_resources(page).map_err(|e| SignyError::Pdf(e.to_string()))?;
        match dict {
            Some(d) => d.clone(),
            None => ids.first().and_then(|id| doc.get_dictionary(*id).ok()).cloned().unwrap_or_default(),
        }
    };
    let mut xo = resolve_dict(doc, res.get(b"XObject").ok());
    for (name, id) in xobjects {
        xo.set(name.as_bytes().to_vec(), Object::Reference(*id));
    }
    let mut fo = resolve_dict(doc, res.get(b"Font").ok());
    for (name, id) in fonts {
        fo.set(name.as_bytes().to_vec(), Object::Reference(*id));
    }
    res.set("XObject", Object::Dictionary(xo));
    res.set("Font", Object::Dictionary(fo));

    let q_id = new_stream(doc, b"q\n".to_vec());
    let big_q_id = new_stream(doc, b"\nQ\n".to_vec());
    let ours_id = new_stream(doc, ops);

    let mut contents = vec![Object::Reference(q_id)];
    contents.extend(old.into_iter().map(Object::Reference));
    contents.push(Object::Reference(big_q_id));
    contents.push(Object::Reference(ours_id));

    let page_dict = doc.get_dictionary_mut(page).map_err(|e| SignyError::Pdf(e.to_string()))?;
    page_dict.set("Contents", Object::Array(contents));
    page_dict.set("Resources", Object::Dictionary(res));
    Ok(())
}

/// Writes shaped glyphs with absolute positions. `x`, `y` is the layout origin in display space.
pub fn glyph_ops(out: &mut Vec<u8>, layout: &Layout, x: f64, y: f64, size: f64) {
    let mut current: Option<usize> = None;
    for g in &layout.glyphs {
        if current != Some(g.src) {
            if current.is_some() {
                out.extend_from_slice(b"ET\n");
            }
            out.extend_from_slice(format!("BT /{} {:.2} Tf\n", resource_name(g.src), size).as_bytes());
            current = Some(g.src);
        }
        out.extend_from_slice(format!("1 0 0 1 {:.3} {:.3} Tm <{:04X}> Tj\n", x + g.x * size, y + g.y * size, g.gid).as_bytes());
    }
    if current.is_some() {
        out.extend_from_slice(b"ET\n");
    }
}

/// Draws one field in display space. `image_name` and `image_size` are set for signature images.
fn draw_field(
    out: &mut Vec<u8>,
    fonts: &mut Fonts,
    rect: (f64, f64, f64, f64),
    value: &FieldValue,
    image: Option<(&str, f64, f64)>,
    sources: &mut BTreeSet<usize>,
) -> Result<(), SignyError> {
    let (x0, y0, x1, y1) = rect;
    let (w, h) = (x1 - x0, y1 - y0);
    match value {
        FieldValue::Image { .. } => {
            if let Some((name, iw, ih)) = image {
                // Fit the image to the box, keeping its aspect ratio, and centre it.
                let pad = 2.0;
                let scale = ((w - 2.0 * pad) / iw).min((h - 2.0 * pad) / ih).max(0.0);
                let (dw, dh) = (iw * scale, ih * scale);
                let (dx, dy) = (x0 + (w - dw) / 2.0, y0 + (h - dh) / 2.0);
                out.extend_from_slice(format!("q {:.3} 0 0 {:.3} {:.3} {:.3} cm /{} Do Q\n", dw, dh, dx, dy, name).as_bytes());
            }
        }
        FieldValue::Text { value } => {
            let layout = fonts.layout(value)?;
            if layout.glyphs.is_empty() {
                return Ok(());
            }
            let em = layout.width.max(0.01);
            let size = (h * 0.6).min(14.0).min((w - 4.0) / em).max(4.0);
            let baseline = y0 + h / 2.0 - size * 0.36;
            glyph_ops(out, &layout, x0 + 2.0, baseline, size);
            sources.extend(layout.sources());
        }
        FieldValue::Checkbox { checked } => {
            out.extend_from_slice(format!("q 0.8 w {:.3} {:.3} {:.3} {:.3} re S Q\n", x0 + 1.0, y0 + 1.0, w - 2.0, h - 2.0).as_bytes());
            if *checked {
                let i = 3.0_f64.min(w / 4.0).min(h / 4.0);
                out.extend_from_slice(
                    format!(
                        "q 1.5 w {:.3} {:.3} m {:.3} {:.3} l S {:.3} {:.3} m {:.3} {:.3} l S Q\n",
                        x0 + i, y0 + i, x1 - i, y1 - i, x0 + i, y1 - i, x1 - i, y0 + i
                    )
                    .as_bytes(),
                );
            }
        }
    }
    Ok(())
}

/// Where a field sits in display space: (left, bottom, right, top).
fn display_rect(f: &Field, geom: &PageGeom) -> (f64, f64, f64, f64) {
    let (wd, hd) = geom.display_size();
    (f.x * wd, (1.0 - f.y - f.h) * hd, (f.x + f.w) * wd, (1.0 - f.y) * hd)
}

/// Draws one value, embedding its image if it has one under the name `image_name`.
#[allow(clippy::too_many_arguments)]
fn draw_value(
    doc: &mut Document,
    out: &mut Vec<u8>,
    fonts: &mut Fonts,
    rect: (f64, f64, f64, f64),
    value: &FieldValue,
    image_name: String,
    xobjects: &mut Vec<(String, ObjectId)>,
    sources: &mut BTreeSet<usize>,
) -> Result<(), SignyError> {
    let mut image = None;
    if let FieldValue::Image { data } = value {
        let img = decode_image(&crate::decode_base64(data)?)?;
        let (iw, ih) = (img.width as f64, img.height as f64);
        xobjects.push((image_name.clone(), add_image(doc, img)));
        image = Some((image_name, iw, ih));
    }
    draw_field(out, fonts, rect, value, image.as_ref().map(|(n, w, h)| (n.as_str(), *w, *h)), sources)
}

fn page_id(doc: &Document, index: u32) -> Result<ObjectId, SignyError> {
    doc.get_pages().get(&(index + 1)).copied().ok_or_else(|| SignyError::Pdf(format!("page {} not found", index)))
}

/// Places every filled field onto its page. Fields without a value are left blank.
pub fn place_fields(doc: &mut Document, fields: &[Field], values: &Values, fonts: &mut Fonts) -> Result<(), SignyError> {
    let mut by_page: BTreeMap<u32, Vec<&Field>> = BTreeMap::new();
    for f in fields {
        if values.contains_key(&f.id) {
            by_page.entry(f.page).or_default().push(f);
        }
    }
    for (page_index, page_fields) in by_page {
        let page = page_id(doc, page_index)?;
        let geom = page_geometry(doc, page)?;
        let m = geom.display_matrix();

        let mut ops = Vec::new();
        ops.extend_from_slice(format!("q {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} cm\n", m[0], m[1], m[2], m[3], m[4], m[5]).as_bytes());
        let mut xobjects = Vec::new();
        let mut sources = BTreeSet::new();
        for (i, f) in page_fields.iter().enumerate() {
            let rect = display_rect(f, &geom);
            draw_value(doc, &mut ops, fonts, rect, &values[&f.id], format!("SgyI{i}"), &mut xobjects, &mut sources)?;
        }
        ops.extend_from_slice(b"Q\n");
        let fonts_used: Vec<(String, ObjectId)> = sources.iter().map(|s| (resource_name(*s), fonts.id(*s))).collect();
        append_content(doc, page, ops, &xobjects, &fonts_used)?;
    }
    Ok(())
}

/// The same drawing as `place_fields`, as locked annotations that leave page content
/// untouched. Needed for PDFs that already carry a digital signature.
pub fn stamp_annotations(doc: &mut Document, fields: &[Field], values: &Values, fonts: &mut Fonts) -> Result<(), SignyError> {
    for (i, f) in fields.iter().enumerate() {
        let Some(value) = values.get(&f.id) else { continue };
        let page = page_id(doc, f.page)?;
        let geom = page_geometry(doc, page)?;
        let rect = display_rect(f, &geom);

        let mut ops = Vec::new();
        let mut xobjects = Vec::new();
        let mut sources = BTreeSet::new();
        draw_value(doc, &mut ops, fonts, rect, value, format!("SgyI{i}"), &mut xobjects, &mut sources)?;

        let mut images = Dictionary::new();
        for (name, id) in xobjects {
            images.set(name.into_bytes(), Object::Reference(id));
        }
        let mut faces = Dictionary::new();
        for s in sources {
            faces.set(resource_name(s).into_bytes(), Object::Reference(fonts.id(s)));
        }
        let mut resources = Dictionary::new();
        resources.set("XObject", Object::Dictionary(images));
        resources.set("Font", Object::Dictionary(faces));

        let real = |v: f64| Object::Real(v as _);
        let mut form = Dictionary::new();
        form.set("Type", Object::Name(b"XObject".to_vec()));
        form.set("Subtype", Object::Name(b"Form".to_vec()));
        form.set("BBox", vec![real(rect.0), real(rect.1), real(rect.2), real(rect.3)]);
        form.set("Matrix", geom.display_matrix().into_iter().map(real).collect::<Vec<_>>());
        form.set("Resources", Object::Dictionary(resources));
        let form = doc.add_object(Object::Stream(Stream::new(form, ops)));

        let a = geom.display_to_user(rect.0, rect.1);
        let b = geom.display_to_user(rect.2, rect.3);
        let mut appearance = Dictionary::new();
        appearance.set("N", Object::Reference(form));
        let mut annot = Dictionary::new();
        annot.set("Type", Object::Name(b"Annot".to_vec()));
        annot.set("Subtype", Object::Name(b"Stamp".to_vec()));
        annot.set("Rect", vec![real(a.0.min(b.0)), real(a.1.min(b.1)), real(a.0.max(b.0)), real(a.1.max(b.1))]);
        annot.set("AP", Object::Dictionary(appearance));
        annot.set("F", 132i64); // print, locked
        annot.set("P", Object::Reference(page));
        annot.set("T", crate::pades::text_string(&f.signer));
        let annot = doc.add_object(annot);
        crate::pades::push_ref(doc, page, "Annots", annot)?;
    }
    Ok(())
}
