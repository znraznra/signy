//! Local stores kept in the app data folder: the signature library, saved
//! templates and the sealing key. Nothing here is sent anywhere.

use base64::Engine;
use serde::{Deserialize, Serialize};
use signy_core::seal::key_from_seed;
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
const MAX_SIGNATURE_WIDTH: u32 = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SigKind {
    Signature,
    Initials,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSignature {
    pub id: String,
    pub name: String,
    pub kind: SigKind,
    pub created_at: String,
    pub width: u32,
    pub height: u32,
    pub is_default: bool,
    /// How it was made: "drawn", "typed" or "uploaded".
    pub source: String,
    /// How many signing jobs have used this signature.
    #[serde(default)]
    pub use_count: u32,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSignatureView {
    #[serde(flatten)]
    pub meta: SavedSignature,
    pub data_url: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    items: Vec<SavedSignature>,
}

pub struct Library {
    root: PathBuf,
}

impl Library {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let root = data_dir.to_path_buf();
        for sub in ["signatures", "templates", "keys"] {
            std::fs::create_dir_all(root.join(sub)).map_err(|e| e.to_string())?;
        }
        Ok(Self { root })
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("signatures").join("index.json")
    }

    fn read_index(&self) -> Result<Index, String> {
        match std::fs::read(self.index_path()) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("signature index is damaged: {e}")),
            // Only a missing file means an empty library. Anything else must not
            // be overwritten by the next save.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
            Err(e) => Err(format!("cannot read the signature index: {e}")),
        }
    }

    fn write_index(&self, index: &Index) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(index).map_err(|e| e.to_string())?;
        std::fs::write(self.index_path(), json).map_err(|e| e.to_string())
    }

    fn image_path(&self, id: &str) -> PathBuf {
        self.root.join("signatures").join(format!("{id}.png"))
    }

    /// All signatures, most frequently used first (then most recently used).
    pub fn list(&self) -> Result<Vec<SavedSignature>, String> {
        let mut items = self.read_index()?.items;
        items.sort_by(|a, b| {
            b.use_count
                .cmp(&a.use_count)
                .then_with(|| b.last_used_at.cmp(&a.last_used_at))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(items)
    }

    /// Counts one use of a signature. Called each time it is applied to a document.
    pub fn record_use(&self, id: &str) -> Result<(), String> {
        let mut index = self.read_index()?;
        if let Some(item) = index.items.iter_mut().find(|s| s.id == id) {
            item.use_count = item.use_count.saturating_add(1);
            item.last_used_at = Some(chrono::Utc::now().to_rfc3339());
            self.write_index(&index)?;
        }
        Ok(())
    }

    pub fn get_view(&self, id: &str) -> Result<SavedSignatureView, String> {
        let meta = self
            .read_index()?
            .items
            .into_iter()
            .find(|s| s.id == id)
            .ok_or("signature not found")?;
        let bytes = std::fs::read(self.image_path(id)).map_err(|e| e.to_string())?;
        Ok(SavedSignatureView { meta, data_url: png_data_url(&bytes) })
    }

    /// Stores a signature image. The bytes are cleaned up and re-encoded as PNG first.
    pub fn add(
        &self,
        name: &str,
        kind: SigKind,
        source: &str,
        input: &[u8],
        remove_white: bool,
    ) -> Result<SavedSignatureView, String> {
        let name = clean_name(name)?;
        let (png, width, height) = normalize(input, remove_white)?;
        let mut index = self.read_index()?;
        let id = uuid::Uuid::new_v4().to_string();
        let is_default = !index.items.iter().any(|s| s.kind == kind && s.is_default);
        let meta = SavedSignature {
            id: id.clone(),
            name,
            kind,
            created_at: chrono::Utc::now().to_rfc3339(),
            width,
            height,
            is_default,
            source: source.to_string(),
            use_count: 0,
            last_used_at: None,
        };
        std::fs::write(self.image_path(&id), &png).map_err(|e| e.to_string())?;
        index.items.push(meta.clone());
        self.write_index(&index)?;
        Ok(SavedSignatureView { meta, data_url: png_data_url(&png) })
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        let name = clean_name(name)?;
        let mut index = self.read_index()?;
        let item = index.items.iter_mut().find(|s| s.id == id).ok_or("signature not found")?;
        item.name = name;
        self.write_index(&index)
    }

    /// Makes `id` the default for its kind (the one pre-selected when signing).
    pub fn set_default(&self, id: &str) -> Result<(), String> {
        let mut index = self.read_index()?;
        let kind = index.items.iter().find(|s| s.id == id).ok_or("signature not found")?.kind;
        for s in index.items.iter_mut().filter(|s| s.kind == kind) {
            s.is_default = s.id == id;
        }
        self.write_index(&index)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let mut index = self.read_index()?;
        let pos = index.items.iter().position(|s| s.id == id).ok_or("signature not found")?;
        let removed = index.items.remove(pos);
        // If the default went away, promote the most recent remaining one of that kind.
        if removed.is_default {
            if let Some(next) = index.items.iter_mut().rev().find(|s| s.kind == removed.kind) {
                next.is_default = true;
            }
        }
        self.write_index(&index)?;
        let _ = std::fs::remove_file(self.image_path(id));
        Ok(())
    }

    // ----- templates -----

    fn template_path(&self, name: &str) -> Result<PathBuf, String> {
        // Keep the name as typed, in any script. Replace only what Windows cannot store.
        let slug: String = name
            .trim()
            .chars()
            .take(80)
            .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
            .collect();
        let slug = slug.trim_end_matches(['.', ' ']);
        if slug.trim_matches(['_', '.', ' ']).is_empty() {
            return Err("template name is empty".into());
        }
        Ok(self.root.join("templates").join(format!("{slug}.json")))
    }

    pub fn list_templates(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.root.join("templates")).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn save_template(&self, name: &str, json: &str) -> Result<(), String> {
        serde_json::from_str::<serde_json::Value>(json).map_err(|e| format!("template is not valid JSON: {e}"))?;
        std::fs::write(self.template_path(name)?, json).map_err(|e| e.to_string())
    }

    pub fn load_template(&self, name: &str) -> Result<String, String> {
        std::fs::read_to_string(self.template_path(name)?).map_err(|e| e.to_string())
    }

    pub fn delete_template(&self, name: &str) -> Result<(), String> {
        std::fs::remove_file(self.template_path(name)?).map_err(|e| e.to_string())
    }

    // ----- sealing key -----

    /// Loads the local Ed25519 sealing key, creating it on first use.
    pub fn sealing_key(&self) -> Result<ed25519_dalek_key::Key, String> {
        let path = self.root.join("keys").join("seal.key");
        let seed = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let bytes = hex::decode(text.trim()).map_err(|_| "sealing key file is damaged")?;
                <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| "sealing key file is damaged")?
            }
            // Replacing an unreadable key would orphan every seal made with it.
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("cannot read the sealing key: {e}")),
            Err(_) => {
                let seed = signy_core::seal::generate_seed().map_err(|e| e.to_string())?;
                std::fs::write(&path, hex::encode(seed)).map_err(|e| e.to_string())?;
                seed
            }
        };
        Ok(key_from_seed(seed))
    }
}

/// The sealing key type, re-exported so commands do not depend on the dalek crate directly.
pub mod ed25519_dalek_key {
    pub use ed25519_dalek::SigningKey as Key;
}

fn clean_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("give the signature a name".into());
    }
    Ok(n.chars().take(80).collect())
}

pub fn png_data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

/// Cleans an image for use as a signature: optionally drops near-white
/// background, crops to the ink, limits the width, and returns PNG bytes.
pub fn normalize(input: &[u8], remove_white: bool) -> Result<(Vec<u8>, u32, u32), String> {
    if input.len() > MAX_UPLOAD_BYTES {
        return Err("image is larger than 8 MB".into());
    }
    let mut img = image::load_from_memory(input).map_err(|e| format!("not a readable image: {e}"))?.to_rgba8();
    if remove_white {
        for px in img.pixels_mut() {
            if px[0] >= 235 && px[1] >= 235 && px[2] >= 235 {
                px[3] = 0;
            }
        }
    }
    let (w, h) = img.dimensions();
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if img.get_pixel(x, y)[3] > 8 {
                any = true;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if !any {
        return Err("the image has no visible ink".into());
    }
    let pad = 4;
    let x0 = x0.saturating_sub(pad);
    let y0 = y0.saturating_sub(pad);
    let x1 = (x1 + pad).min(w - 1);
    let y1 = (y1 + pad).min(h - 1);
    let mut out = image::imageops::crop_imm(&img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();
    if out.width() > MAX_SIGNATURE_WIDTH {
        let nh = (out.height() as u64 * MAX_SIGNATURE_WIDTH as u64 / out.width() as u64).max(1) as u32;
        out = image::imageops::resize(&out, MAX_SIGNATURE_WIDTH, nh, image::imageops::FilterType::Lanczos3);
    }
    let (ow, oh) = out.dimensions();
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(out)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok((buf.into_inner(), ow, oh))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transparent PNG with a black stroke in the middle (like a drawn signature).
    fn stroke_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            if x > w / 4 && x < 3 * w / 4 && y == h / 2 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn normalize_crops_to_ink() {
        let (png, w, h) = normalize(&stroke_png(400, 200), false).unwrap();
        assert!(w < 400 && h < 200, "trimmed to the stroke, got {w}x{h}");
        assert!(!png.is_empty());
    }

    #[test]
    fn frequently_used_signatures_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path()).unwrap();
        let a = lib.add("Full", SigKind::Signature, "drawn", &stroke_png(300, 120), false).unwrap();
        let b = lib.add("Short", SigKind::Signature, "drawn", &stroke_png(300, 120), false).unwrap();
        assert!(a.meta.is_default, "first of a kind becomes the default");
        assert!(!b.meta.is_default);

        lib.record_use(&b.meta.id).unwrap();
        lib.record_use(&b.meta.id).unwrap();
        lib.record_use(&a.meta.id).unwrap();
        let listed = lib.list().unwrap();
        assert_eq!(listed[0].id, b.meta.id, "most used is first");
        assert_eq!(listed[0].use_count, 2);
    }

    #[test]
    fn deleting_the_default_promotes_another() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path()).unwrap();
        let a = lib.add("A", SigKind::Initials, "drawn", &stroke_png(200, 100), false).unwrap();
        let b = lib.add("B", SigKind::Initials, "drawn", &stroke_png(200, 100), false).unwrap();
        lib.delete(&a.meta.id).unwrap();
        let rest = lib.list().unwrap();
        assert_eq!(rest.len(), 1);
        assert!(rest[0].is_default && rest[0].id == b.meta.id);
    }

    #[test]
    fn rejects_blank_name_and_bad_template_json() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path()).unwrap();
        assert!(lib.add("  ", SigKind::Signature, "drawn", &stroke_png(50, 50), false).is_err());
        assert!(lib.save_template("x", "{not json").is_err());
        lib.save_template("Client NDA", r#"{"fields":[]}"#).unwrap();
        lib.save_template("契約書", r#"{"fields":[]}"#).unwrap();
        lib.save_template("../escape", r#"{"fields":[]}"#).unwrap();
        assert!(lib.save_template("..", r#"{"fields":[]}"#).is_err());
        assert_eq!(lib.list_templates().unwrap(), vec![".._escape", "Client NDA", "契約書"]);
        assert!(lib.load_template("契約書").is_ok());
    }
}
