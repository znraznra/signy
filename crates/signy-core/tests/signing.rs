use chrono::Utc;
use ed25519_dalek::SigningKey;
use lopdf::Document;
use signy_core::fields::{Field, FieldKind, FieldValue, Values};
use signy_core::seal;
use signy_core::{batch, decode_base64, sign_document, SignRequest};

fn key() -> SigningKey {
    seal::key_from_seed([7u8; 32])
}

fn test_pdf(pages: usize, rotate: Option<i64>) -> Vec<u8> {
    use lopdf::{dictionary, Object, Stream};
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for i in 0..pages {
        let content = format!("BT /F1 24 Tf 72 700 Td (Page {}) Tj ET", i + 1);
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        };
        if let Some(r) = rotate {
            page.set("Rotate", r);
        }
        kids.push(Object::Reference(doc.add_object(page)));
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => kids, "Count" => pages as i64,
    }));
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn png_data_url() -> String {
    let img = image::RgbaImage::from_fn(40, 20, |x, y| {
        if (x + y) % 3 == 0 { image::Rgba([0, 0, 0, 255]) } else { image::Rgba([0, 0, 0, 0]) }
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

fn sample_fields() -> Vec<Field> {
    let f = |id: &str, kind, page, x, y, w, h| Field {
        id: id.into(), kind, page, x, y, w, h,
        signer: "Alice".into(), required: false, data_key: None, default_value: None,
    };
    vec![
        f("sig", FieldKind::Signature, 0, 0.1, 0.7, 0.3, 0.08),
        f("date", FieldKind::Date, 0, 0.6, 0.7, 0.2, 0.04),
        f("box", FieldKind::Checkbox, 1, 0.1, 0.2, 0.03, 0.03),
    ]
}

fn sample_values() -> Values {
    let mut v = Values::new();
    v.insert("sig".into(), FieldValue::Image { data: png_data_url() });
    v.insert("date".into(), FieldValue::Text { value: "2026-12-11".into() });
    v.insert("box".into(), FieldValue::Checkbox { checked: true });
    v
}

#[test]
fn fields_are_placed_against_the_crop_box() {
    let mut doc = Document::load_mem(&test_pdf(1, None)).unwrap();
    let page = doc.get_pages()[&1];
    let crop = vec![100.into(), 200.into(), 500.into(), 700.into()];
    doc.get_dictionary_mut(page).unwrap().set("CropBox", lopdf::Object::Array(crop));
    let geom = signy_core::render::page_geometry(&doc, page).unwrap();
    assert_eq!((geom.x0, geom.y0, geom.w, geom.h), (100.0, 200.0, 400.0, 500.0));
}

#[test]
fn signs_document_and_seal_verifies() {
    let pdf = test_pdf(2, None);
    let fields = sample_fields();
    let values = sample_values();
    let signers = vec!["Alice".to_string()];
    let req = SignRequest {
        pdf: &pdf, file_name: "contract.pdf", fields: &fields, values: &values,
        signers: &signers, append_certificate: true, signed_at: Utc::now(), digital: None,
    };
    let out = sign_document(&req, &key()).expect("sign");
    let doc = Document::load_mem(&out.pdf).expect("output parses");
    assert_eq!(doc.get_pages().len(), 3, "two pages plus certificate");

    // The seal travels inside the PDF.
    let report = seal::verify_embedded(&out.pdf).unwrap().expect("a seal");
    assert!(report.hash_matches && report.signature_valid && !report.certificate_added);
    assert_eq!(report.signers, signers);

    // One changed byte in the sealed file.
    let mut tampered = out.pdf.clone();
    tampered[7] = if tampered[7] == b'7' { b'6' } else { b'7' };
    assert!(!seal::verify_embedded(&tampered).unwrap().expect("a seal").hash_matches);

    // A page rewritten by appending to the file.
    let appended = signy_core::incremental::append(&out.pdf, |doc| {
        let page = doc.get_pages()[&1];
        let content = doc.get_page_contents(page)[0];
        doc.objects.insert(content, lopdf::Object::Stream(lopdf::Stream::new(lopdf::Dictionary::new(), b"q Q".to_vec())));
        Ok(())
    })
    .unwrap();
    assert!(!seal::verify_embedded(&appended).unwrap().expect("a seal").hash_matches);

    assert!(seal::verify_embedded(&pdf).unwrap().is_none(), "an unsigned PDF has no seal");
}

#[test]
fn rejects_missing_required_and_bad_types() {
    let pdf = test_pdf(2, None);
    let mut fields = sample_fields();
    fields[0].required = true;
    let mut values = sample_values();
    values.remove("sig");
    let signers = vec!["Alice".to_string()];
    let req = SignRequest {
        pdf: &pdf, file_name: "c.pdf", fields: &fields, values: &values,
        signers: &signers, append_certificate: false, signed_at: Utc::now(), digital: None,
    };
    assert!(sign_document(&req, &key()).is_err());

    let mut values = sample_values();
    values.insert("date".into(), FieldValue::Checkbox { checked: true });
    let req = SignRequest { values: &values, ..req };
    assert!(sign_document(&req, &key()).is_err());
}

#[test]
fn rotated_page_is_accepted_and_signed() {
    for rot in [90i64, 180, 270] {
        let pdf = test_pdf(2, Some(rot));
        let fields = sample_fields();
        let values = sample_values();
        let signers = vec!["Alice".to_string()];
        let req = SignRequest {
            pdf: &pdf, file_name: "r.pdf", fields: &fields, values: &values,
            signers: &signers, append_certificate: false, signed_at: Utc::now(), digital: None,
        };
        let out = sign_document(&req, &key()).expect("rotated sign");
        Document::load_mem(&out.pdf).expect("parses");
    }
}

#[test]
fn batch_plans_and_fills_rows() {
    assert_eq!(batch::plan(1, 3).unwrap().len(), 3);
    assert_eq!(batch::plan(2, 0).unwrap().len(), 2);
    assert_eq!(batch::plan(2, 2).unwrap()[1].row, Some(1));
    assert!(batch::plan(2, 3).is_err());

    let (headers, rows) = batch::parse_csv("name,amount\nAda,10\n\nLin,20\n").unwrap();
    assert_eq!(headers, vec!["name", "amount"]);
    assert_eq!(rows.len(), 2);

    let mut fields = sample_fields();
    fields[1].data_key = Some("name".into());
    let values = batch::values_for_job(&fields, &sample_values(), Some(&rows[1]));
    assert_eq!(values.get("date"), Some(&FieldValue::Text { value: "Lin".into() }));
}

#[test]
fn decodes_data_urls() {
    assert_eq!(decode_base64("data:text/plain;base64,aGk=").unwrap(), b"hi");
    assert_eq!(decode_base64("aGk=").unwrap(), b"hi");
}

fn text_field(id: &str) -> Field {
    Field {
        id: id.into(), kind: FieldKind::Text, page: 0, x: 0.1, y: 0.5, w: 0.8, h: 0.05,
        signer: "Alice".into(), required: false, data_key: None, default_value: None,
    }
}

fn sign_text(name: &str) -> Result<signy_core::SignedDocument, signy_core::Error> {
    let pdf = test_pdf(1, None);
    let fields = vec![text_field("name")];
    let mut values = Values::new();
    values.insert("name".into(), FieldValue::Text { value: name.into() });
    let signers = vec!["Alice".to_string()];
    let req = SignRequest {
        pdf: &pdf, file_name: "u.pdf", fields: &fields, values: &values,
        signers: &signers, append_certificate: true, signed_at: Utc::now(), digital: None,
    };
    sign_document(&req, &key())
}

#[test]
fn unicode_text_is_drawn_with_an_embedded_unicode_font() {
    // Latin with diacritics, Greek, Cyrillic and Vietnamese: all covered by Noto Sans.
    let name = "Zoë Ångström · Δημήτρης Παπαδόπουλος · Иван Петров · Nguyễn Thị Ệ";
    let out = sign_text(name).expect("covered characters sign");
    let doc = Document::load_mem(&out.pdf).expect("parses");

    let font_is_type0 = doc.objects.values().any(|o| {
        o.as_dict().ok().and_then(|d| d.get(b"Subtype").ok()).and_then(|s| s.as_name().ok()) == Some(b"Type0".as_slice())
    });
    assert!(font_is_type0, "a Type0 Unicode font is embedded");

    let to_unicode_present = doc.objects.values().any(|o| {
        o.as_stream().ok().and_then(|s| s.decompressed_content().ok()).map(|c| String::from_utf8_lossy(&c).contains("beginbfchar")).unwrap_or(false)
    });
    assert!(to_unicode_present, "a ToUnicode map lets copied text come back as the original characters");
}

#[test]
fn characters_no_bundled_font_has_are_an_error_not_a_substitute() {
    // U+E000 is a private-use code point that no bundled font defines.
    let err = match sign_text("Yamada \u{E000}") { Ok(_) => panic!("unknown character should be rejected"), Err(e) => e };
    let msg = err.to_string();
    assert!(msg.contains("U+E000"), "names the missing character: {msg}");
}

#[test]
fn cjk_arabic_hebrew_thai_hindi_and_emoji_are_drawn() {
    for name in ["山田 太郎", "田中 さくら", "김민준", "王小明 王小明", "محمد علي", "שלום עולם", "สวัสดี", "नमस्ते", "Hi 👋 there"] {
        let out = sign_text(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        Document::load_mem(&out.pdf).unwrap_or_else(|e| panic!("{name} output does not parse: {e}"));
    }
}

#[test]
fn control_characters_are_dropped_and_layout_keeps_working() {
    let out = sign_text("Line one\tafter tab\u{0007}").expect("tab and bell are handled");
    assert!(Document::load_mem(&out.pdf).is_ok());
}

/// Reads back the text a PDF draws: each glyph code in the page content is mapped
/// through the ToUnicode tables. Requires one bundled font per test string.
fn extract_drawn_text(pdf: &[u8]) -> String {
    let doc = Document::load_mem(pdf).expect("parses");
    let mut map = std::collections::HashMap::new();
    let mut page_text = Vec::new();
    for obj in doc.objects.values() {
        let Ok(stream) = obj.as_stream() else { continue };
        let Ok(bytes) = stream.decompressed_content() else { continue };
        let text = String::from_utf8_lossy(&bytes).to_string();
        if text.contains("beginbfchar") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix('<') {
                    if let Some((gid, tail)) = rest.split_once("> <") {
                        let hex = tail.trim_end_matches('>');
                        let units: Vec<u16> = (0..hex.len() / 4)
                            .map(|i| u16::from_str_radix(&hex[i * 4..i * 4 + 4], 16).unwrap())
                            .collect();
                        map.insert(u16::from_str_radix(gid, 16).unwrap(), String::from_utf16(&units).unwrap());
                    }
                }
            }
        } else if text.contains(" Tj") && text.contains("Tm") {
            page_text.push(text);
        }
    }
    let mut out = String::new();
    for text in page_text {
        // Glyph codes appear as <HHHH> Tj after a Tm operator.
        for part in text.split("Tj").collect::<Vec<_>>().iter().take_while(|_| true) {
            if let Some(start) = part.rfind('<') {
                let code = &part[start + 1..];
                if code.len() >= 4 && code.as_bytes()[..4].iter().all(|b| b.is_ascii_hexdigit()) {
                    if let Some(s) = map.get(&u16::from_str_radix(&code[..4], 16).unwrap()) {
                        out.push_str(s);
                    }
                }
            }
        }
    }
    out
}

#[test]
fn drawn_text_reads_back_as_typed() {
    // The certificate page repeats the name, so these check that each string appears.
    assert!(extract_drawn_text(&sign_text("山田太郎").unwrap().pdf).contains("山田太郎"));
    assert!(extract_drawn_text(&sign_text("Zoë").unwrap().pdf).contains("Zoë"));
    // Right-to-left text is drawn left to right in visual order, so it reads back reversed.
    let arabic = "محمد";
    let drawn = extract_drawn_text(&sign_text(arabic).unwrap().pdf);
    let reversed: String = arabic.chars().rev().collect();
    assert!(drawn.contains(&reversed), "drawn text {drawn:?} should contain {reversed:?}");
}

#[test]
fn typed_signature_png_uses_the_bundled_fonts() {
    let png = signy_core::font::render_text_png("山田 太郎", 120.0).expect("renders");
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10], "PNG signature");
    let img = image::load_from_memory(&png).expect("decodes").to_rgba8();
    let ink = img.pixels().filter(|p| p[3] > 128).count();
    assert!(ink > 2000, "a real glyph outline is drawn, found {ink} inked pixels");
    assert!(signy_core::font::render_text_png("   ", 120.0).is_err(), "blank text is rejected");
    assert!(signy_core::font::render_text_png("\u{E000}", 120.0).is_err(), "unknown character is rejected");
}
