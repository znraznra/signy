//! PAdES signatures (ETSI EN 319 142-1): where they sit in the PDF, the baseline
//! levels B-B to B-LTA, and checking the signatures a file already carries.
//! The cryptography itself is done by Windows, see `wincrypt`.

use crate::error::SignyError;
use crate::incremental;
use crate::wincrypt::{self, Identity};
use chrono::{DateTime, Utc};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::{Deserialize, Serialize};

/// Bytes set aside inside the PDF for one signature, its chain and its timestamp.
const RESERVED: usize = 32 * 1024;
const UNSET: i64 = 9_999_999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    /// Signature only. Works offline.
    #[serde(rename = "B-B")]
    B,
    /// Adds a trusted timestamp.
    #[serde(rename = "B-T")]
    T,
    /// Adds the certificates and revocation lists needed to check it later.
    #[serde(rename = "B-LT")]
    Lt,
    /// Adds a timestamp over all of that, for long-term archiving.
    #[serde(rename = "B-LTA")]
    Lta,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::B => "B-B",
            Level::T => "B-T",
            Level::Lt => "B-LT",
            Level::Lta => "B-LTA",
        }
    }
}

/// How to digitally sign a finished document.
pub struct Digital<'a> {
    pub identity: &'a Identity,
    pub level: Level,
    /// RFC 3161 timestamp server. Required from B-T up. Only a hash is sent to it.
    pub timestamp_url: Option<&'a str>,
}

fn pdf_error(e: impl std::fmt::Display) -> SignyError {
    SignyError::Pdf(e.to_string())
}

impl Digital<'_> {
    fn url(&self) -> Result<&str, SignyError> {
        self.timestamp_url
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| SignyError::Certificate(format!("level {} needs a timestamp server address", self.level.name())))
    }

    /// Signs `pdf` and returns the new file. Every earlier byte is left as it was.
    pub fn apply(&self, pdf: &[u8], signed_at: DateTime<Utc>) -> Result<Vec<u8>, SignyError> {
        let url = if self.level >= Level::T { Some(self.url()?) } else { None };
        let info = self.identity.info();
        let mut cms = Vec::new();
        let spec = Spec { kind: "Sig", sub_filter: "ETSI.CAdES.detached", name: Some(&info.subject), date: Some(signed_at) };
        let mut out = append_signature(pdf, &spec, |data| {
            let mut signed = self.identity.sign_detached(data, url.is_some())?;
            if let Some(url) = url {
                signed = wincrypt::add_timestamp(&signed, url)?;
            }
            cms = signed.clone();
            Ok(signed)
        })?;
        if self.level >= Level::Lt {
            let data = wincrypt::validation_data(&cms)?;
            out = incremental::append(&out, |doc| add_validation_data(doc, &data))?;
        }
        if let (Level::Lta, Some(url)) = (self.level, url) {
            let spec = Spec { kind: "DocTimeStamp", sub_filter: "ETSI.RFC3161", name: None, date: None };
            out = append_signature(&out, &spec, |data| wincrypt::timestamp(url, data))?;
        }
        Ok(out)
    }
}

struct Spec<'a> {
    kind: &'a str,
    sub_filter: &'a str,
    name: Option<&'a str>,
    date: Option<DateTime<Utc>>,
}

/// A PDF text string: plain when ASCII, otherwise UTF-16 with a byte order mark.
pub(crate) fn text_string(s: &str) -> Object {
    let bytes = if s.is_ascii() {
        s.as_bytes().to_vec()
    } else {
        [0xFEu8, 0xFF].into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect()
    };
    Object::String(bytes, StringFormat::Literal)
}

fn name(s: &str) -> Object {
    Object::Name(s.as_bytes().to_vec())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Appends a signature dictionary with room for the signature, works out which
/// bytes it covers, and asks `sign` for the signature over exactly those bytes.
fn append_signature(
    pdf: &[u8],
    spec: &Spec,
    sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, SignyError>,
) -> Result<Vec<u8>, SignyError> {
    let mut out = incremental::append(pdf, |doc| {
        let mut sig = Dictionary::new();
        sig.set("Type", name(spec.kind));
        sig.set("Filter", name("Adobe.PPKLite"));
        sig.set("SubFilter", name(spec.sub_filter));
        sig.set("ByteRange", vec![0.into(), UNSET.into(), UNSET.into(), UNSET.into()]);
        sig.set("Contents", Object::String(vec![0; RESERVED], StringFormat::Hexadecimal));
        if let Some(n) = spec.name {
            sig.set("Name", text_string(n));
        }
        if let Some(d) = spec.date {
            let date = d.format("D:%Y%m%d%H%M%S+00'00'").to_string();
            sig.set("M", Object::string_literal(date));
        }
        let id = doc.add_object(sig);
        add_signature_field(doc, id)
    })?;

    let lost = || SignyError::Pdf("could not place the signature in the PDF".into());
    let tail = &out[pdf.len()..];
    let blank: Vec<u8> = std::iter::once(b'<').chain(std::iter::repeat_n(b'0', RESERVED * 2)).chain([b'>']).collect();
    let start = pdf.len() + find(tail, &blank).ok_or_else(lost)?;
    let end = start + blank.len();
    let marker = format!("{UNSET} {UNSET} {UNSET}");
    let at = pdf.len() + find(tail, marker.as_bytes()).ok_or_else(lost)?;
    let open = out[..at].iter().rposition(|&b| b == b'[').ok_or_else(lost)?;
    let close = at + out[at..].iter().position(|&b| b == b']').ok_or_else(lost)?;
    let width = close - open - 1;
    let range = format!("{:<width$}", format!("0 {start} {end} {}", out.len() - end));
    if range.len() != width {
        return Err(lost());
    }
    out[open + 1..close].copy_from_slice(range.as_bytes());

    let signature = sign(&[&out[..start], &out[end..]].concat())?;
    if signature.len() > RESERVED {
        return Err(SignyError::Certificate("the signature is too large for the space reserved in the PDF".into()));
    }
    let encoded = hex::encode_upper(&signature);
    out[start + 1..start + 1 + encoded.len()].copy_from_slice(encoded.as_bytes());
    Ok(out)
}

/// Appends a reference to the array at `owner[key]`, whether that array is inline,
/// indirect or missing.
pub(crate) fn push_ref(doc: &mut Document, owner: ObjectId, key: &str, item: ObjectId) -> Result<(), SignyError> {
    let indirect = doc.get_dictionary(owner).map_err(pdf_error)?.get(key.as_bytes()).ok().and_then(|o| o.as_reference().ok());
    let item = Object::Reference(item);
    if let Some(id) = indirect {
        doc.get_object_mut(id).and_then(Object::as_array_mut).map_err(pdf_error)?.push(item);
        return Ok(());
    }
    let dict = doc.get_dictionary_mut(owner).map_err(pdf_error)?;
    match dict.get_mut(key.as_bytes()).and_then(Object::as_array_mut) {
        Ok(array) => array.push(item),
        Err(_) => dict.set(key, vec![item]),
    }
    Ok(())
}

fn catalog_id(doc: &Document) -> Result<ObjectId, SignyError> {
    doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(pdf_error)
}

/// Adds an invisible signature field holding `signature` to the first page.
fn add_signature_field(doc: &mut Document, signature: ObjectId) -> Result<(), SignyError> {
    let page = *doc.get_pages().get(&1).ok_or_else(|| SignyError::Pdf("the PDF has no pages".into()))?;
    let catalog = catalog_id(doc)?;

    // The form dictionary may be missing, inline in the catalog, or its own object.
    let form = match doc.get_dictionary(catalog).map_err(pdf_error)?.get(b"AcroForm") {
        Ok(Object::Reference(id)) => *id,
        other => {
            let dict = other.ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
            let id = doc.add_object(dict);
            doc.get_dictionary_mut(catalog).map_err(pdf_error)?.set("AcroForm", Object::Reference(id));
            id
        }
    };

    let mut widget = Dictionary::new();
    widget.set("Type", name("Annot"));
    widget.set("Subtype", name("Widget"));
    widget.set("FT", name("Sig"));
    widget.set("T", Object::string_literal(format!("Signy-{}", signature.0)));
    widget.set("V", Object::Reference(signature));
    widget.set("Rect", vec![0.into(), 0.into(), 0.into(), 0.into()]);
    widget.set("F", 132i64); // print, locked
    widget.set("P", Object::Reference(page));
    let widget = doc.add_object(widget);

    push_ref(doc, page, "Annots", widget)?;
    push_ref(doc, form, "Fields", widget)?;
    doc.get_dictionary_mut(form).map_err(pdf_error)?.set("SigFlags", 3i64);
    Ok(())
}

/// Stores certificates and revocation lists in the Document Security Store.
fn add_validation_data(doc: &mut Document, data: &wincrypt::ValidationData) -> Result<(), SignyError> {
    let catalog = catalog_id(doc)?;
    let dss = match doc.get_dictionary(catalog).map_err(pdf_error)?.get(b"DSS") {
        Ok(Object::Reference(id)) => *id,
        other => {
            let dict = other.ok().and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
            let id = doc.add_object(dict);
            doc.get_dictionary_mut(catalog).map_err(pdf_error)?.set("DSS", Object::Reference(id));
            id
        }
    };
    for (key, items) in [("Certs", &data.certs), ("CRLs", &data.crls)] {
        for bytes in items {
            let id = doc.add_object(Stream::new(Dictionary::new(), bytes.clone()));
            push_ref(doc, dss, key, id)?;
        }
    }
    Ok(())
}

// ---------- what a file already carries ----------

fn signature_dictionaries(doc: &Document) -> Vec<&Dictionary> {
    doc.objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter(|d| d.has(b"ByteRange") && d.has(b"Contents"))
        .collect()
}

/// True when the PDF already holds a digital signature. Such a file may only be appended to.
pub fn is_signed(doc: &Document) -> bool {
    !signature_dictionaries(doc).is_empty()
}

/// The changes a certifying signature still allows: 1 none, 2 forms and signing,
/// 3 also annotations. `None` when the document is not certified.
pub fn permitted_changes(doc: &Document) -> Option<i64> {
    let resolve = |o: &'_ Object| doc.dereference(o).ok().map(|(_, o)| o.clone());
    signature_dictionaries(doc).iter().find_map(|sig| {
        let refs = resolve(sig.get(b"Reference").ok()?)?;
        refs.as_array().ok()?.iter().find_map(|entry| {
            let entry = resolve(entry)?;
            let entry = entry.as_dict().ok()?;
            if entry.get(b"TransformMethod").ok()?.as_name().ok()? != b"DocMDP" {
                return None;
            }
            let params = entry.get(b"TransformParams").ok().and_then(resolve);
            let p = params.and_then(|p| p.as_dict().ok()?.get(b"P").ok()?.as_i64().ok());
            Some(p.unwrap_or(2))
        })
    })
}

// ---------- verification ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureReport {
    /// "signature" or "timestamp" (a document timestamp).
    pub kind: String,
    pub format: String,
    pub signer: String,
    pub issuer: String,
    /// The signature matches the bytes it covers.
    pub intact: bool,
    /// Nothing but validation data was added to the file after this signature.
    pub covers_document: bool,
    /// When it was signed: from a timestamp when `timestamped`, otherwise as claimed.
    pub time: Option<String>,
    pub timestamped: bool,
    /// Windows trusts the issuer on this computer.
    pub trusted: bool,
    /// Why it is not trusted, empty when it is.
    pub trust_problems: Vec<String>,
    /// "revoked", "not revoked" or "not checked", from data inside the file.
    pub revocation: String,
    /// PAdES baseline level reached, empty for other formats.
    pub level: String,
    pub error: Option<String>,
}

/// The signed bytes and signature of one dictionary, if its byte range is honest:
/// it must start at the first byte and leave out exactly the signature itself.
fn covered(pdf: &[u8], sig: &Dictionary) -> Result<(Vec<u8>, Vec<u8>, usize), String> {
    let bad = "the byte range is not valid";
    let range: Vec<usize> = sig
        .get(b"ByteRange")
        .and_then(Object::as_array)
        .map_err(|_| bad)?
        .iter()
        .filter_map(|o| o.as_i64().ok().and_then(|v| usize::try_from(v).ok()))
        .collect();
    let [a, b, c, d] = range[..] else { return Err(bad.into()) };
    let end = c.checked_add(d).filter(|&e| e <= pdf.len()).ok_or(bad)?;
    if a != 0 || b >= c || c > pdf.len() || pdf.get(b) != Some(&b'<') || pdf.get(c - 1) != Some(&b'>') {
        return Err(bad.into());
    }
    let contents = sig.get(b"Contents").and_then(Object::as_str).map_err(|_| bad)?;
    if hex::decode(&pdf[b + 1..c - 1]).ok().as_deref() != Some(contents) {
        return Err("the byte range leaves out more than the signature".into());
    }
    Ok(([&pdf[..b], &pdf[c..end]].concat(), contents.to_vec(), end))
}

/// Invisible signature fields: document timestamps only, or every kind of signature.
fn hidden_fields(doc: &Document, any_signature: bool) -> Vec<ObjectId> {
    let hidden = |d: &Dictionary| {
        let rect = d.get(b"Rect").and_then(Object::as_array);
        rect.is_ok_and(|r| r.iter().all(|v| v.as_float().is_ok_and(|v| v == 0.0)))
    };
    doc.objects
        .iter()
        .filter_map(|(id, o)| {
            let widget = o.as_dict().ok().filter(|d| hidden(d))?;
            let (_, value) = doc.dereference(widget.get(b"V").ok()?).ok()?;
            let value = value.as_dict().ok().filter(|v| v.has(b"ByteRange"))?;
            let timestamp = value.get(b"SubFilter").and_then(Object::as_name).is_ok_and(|s| s == b"ETSI.RFC3161");
            (any_signature || timestamp).then_some(*id)
        })
        .collect()
}

/// An object with those fields taken out of its lists, for comparing revisions.
fn without(object: &Object, fields: &[ObjectId]) -> Object {
    let dictionary = |d: &Dictionary| {
        let mut out = Dictionary::new();
        for (key, value) in d.iter() {
            let value = without(value, fields);
            if !value.as_array().is_ok_and(|a| a.is_empty()) {
                out.set(key.clone(), value);
            }
        }
        out
    };
    match object {
        Object::Array(items) => Object::Array(
            items.iter().filter(|o| !o.as_reference().is_ok_and(|id| fields.contains(&id))).map(|o| without(o, fields)).collect(),
        ),
        Object::Dictionary(d) => Object::Dictionary(dictionary(d)),
        other => other.clone(),
    }
}

/// The security store of a revision and the lists inside it. These may grow.
fn security_store_objects(doc: &Document) -> Vec<ObjectId> {
    let mut out = Vec::new();
    let Ok(dss) = catalog_id(doc).and_then(|id| doc.get_dictionary(id).and_then(|c| c.get(b"DSS")).map_err(pdf_error)) else {
        return out;
    };
    out.extend(dss.as_reference().ok());
    if let Ok((_, Object::Dictionary(d))) = doc.dereference(dss) {
        out.extend(d.iter().filter_map(|(_, v)| v.as_reference().ok()));
    }
    out
}

/// True when all that follows byte `end` is validation data and document timestamps:
/// every object of the signed revision is still what it was.
fn only_validation_data_after(pdf: &[u8], end: usize, full: &Document) -> bool {
    unchanged_after(pdf, end, full, false)
}

/// The same, also allowing invisible certificate signatures to have been added.
pub(crate) fn only_signing_after(pdf: &[u8], end: usize, full: &Document) -> bool {
    unchanged_after(pdf, end, full, true)
}

fn unchanged_after(pdf: &[u8], end: usize, full: &Document, any_signature: bool) -> bool {
    if pdf[end..].iter().all(u8::is_ascii_whitespace) {
        return true;
    }
    let Ok(before) = Document::load_mem(&pdf[..end]) else { return false };
    let (Ok(root), Ok(new_root)) = (catalog_id(&before), catalog_id(full)) else { return false };
    if root != new_root {
        return false;
    }
    // Taken from the signed revision, so a later one cannot declare page content to be part of it.
    let store = security_store_objects(&before);
    let fields = hidden_fields(full, any_signature);
    // Signing marks the form as holding signatures.
    let unflagged = |mut object: Object| {
        if let (true, Object::Dictionary(d)) = (any_signature, &mut object) {
            d.remove(b"SigFlags");
        }
        object
    };
    let comparable = |doc: &Document, id: ObjectId, object: &Object| {
        let mut object = unflagged(without(object, &fields));
        if let (true, Object::Dictionary(d)) = (id == root, &mut object) {
            d.remove(b"DSS");
            d.remove(b"Extensions");
            if any_signature {
                // Signing may create the form, or move it into an object of its own.
                let form = d.get(b"AcroForm").and_then(|f| doc.dereference(f)).ok().map(|(_, f)| unflagged(without(f, &fields)));
                d.remove(b"AcroForm");
                if let Some(form) = form.filter(|f| f.as_dict().is_ok_and(|f| !f.is_empty())) {
                    d.set("AcroForm", form);
                }
            }
        }
        object
    };
    before.objects.iter().all(|(id, old)| {
        let bookkeeping = old.type_name().is_ok_and(|t| t == b"XRef" || t == b"ObjStm");
        match full.objects.get(id) {
            _ if bookkeeping || store.contains(id) => true,
            Some(new) => new == old || comparable(full, *id, new) == comparable(&before, *id, old),
            None => false,
        }
    })
}

fn security_store_crls(doc: &Document) -> Vec<Vec<u8>> {
    let read = || -> Option<Vec<Vec<u8>>> {
        let catalog = doc.get_dictionary(catalog_id(doc).ok()?).ok()?;
        let (_, dss) = doc.dereference(catalog.get(b"DSS").ok()?).ok()?;
        let (_, list) = doc.dereference(dss.as_dict().ok()?.get(b"CRLs").ok()?).ok()?;
        Some(
            list.as_array()
                .ok()?
                .iter()
                .filter_map(|o| {
                    let (_, o) = doc.dereference(o).ok()?;
                    let stream = o.as_stream().ok()?;
                    Some(stream.decompressed_content().unwrap_or_else(|_| stream.content.clone()))
                })
                .collect(),
        )
    };
    read().unwrap_or_default()
}

/// Checks every digital signature and document timestamp in a PDF, oldest first.
/// Uses only what is in the file and on this computer: nothing is sent anywhere.
pub fn verify(pdf: &[u8]) -> Result<Vec<SignatureReport>, SignyError> {
    let doc = Document::load_mem(pdf).map_err(pdf_error)?;
    let crls = security_store_crls(&doc);
    let mut found: Vec<(usize, SignatureReport)> = signature_dictionaries(&doc)
        .into_iter()
        .map(|sig| {
            let sub_filter = sig.get(b"SubFilter").and_then(Object::as_name).unwrap_or_default();
            let sub_filter = String::from_utf8_lossy(sub_filter).into_owned();
            let is_timestamp = sub_filter == "ETSI.RFC3161";
            let mut report = SignatureReport {
                kind: if is_timestamp { "timestamp" } else { "signature" }.into(),
                format: sub_filter.clone(),
                signer: String::new(),
                issuer: String::new(),
                intact: false,
                covers_document: false,
                time: None,
                timestamped: false,
                trusted: false,
                trust_problems: Vec::new(),
                revocation: "not checked".into(),
                level: String::new(),
                error: None,
            };
            let (data, signature, end) = match covered(pdf, sig) {
                Ok(parts) => parts,
                Err(e) => {
                    report.error = Some(e);
                    return (0, report);
                }
            };
            report.covers_document = only_validation_data_after(pdf, end, &doc);
            let checked = match sub_filter.as_str() {
                "ETSI.RFC3161" => wincrypt::check_timestamp(&signature, &data, &crls),
                "ETSI.CAdES.detached" | "adbe.pkcs7.detached" => wincrypt::check_signature(&signature, &data, &crls),
                other => Err(SignyError::Certificate(format!("Signy cannot check the {other} format"))),
            };
            match checked {
                Ok(c) => {
                    report.signer = c.signer;
                    report.issuer = c.issuer;
                    report.intact = true;
                    report.timestamped = c.timestamp.is_some();
                    report.time = c.timestamp.map(|t| t.to_rfc3339());
                    report.trusted = c.trust_problems.is_empty();
                    report.trust_problems = c.trust_problems;
                    report.revocation = c.revocation;
                }
                Err(e) => report.error = Some(e.to_string()),
            }
            if report.time.is_none() {
                let claimed = sig.get(b"M").and_then(Object::as_str).ok();
                report.time = claimed.and_then(|m| {
                    let digits: String = String::from_utf8_lossy(m).trim_start_matches("D:").chars().take(14).collect();
                    chrono::NaiveDateTime::parse_from_str(&digits, "%Y%m%d%H%M%S").ok().map(|t| t.and_utc().to_rfc3339())
                });
            }
            (end, report)
        })
        .collect();
    found.sort_by_key(|(end, _)| *end);

    // Levels depend on what else is in the file.
    let last_timestamp = found.iter().rposition(|(_, r)| r.kind == "timestamp" && r.intact);
    for (i, (_, r)) in found.iter_mut().enumerate() {
        if r.format != "ETSI.CAdES.detached" || !r.intact {
            continue;
        }
        let level = if !r.timestamped {
            Level::B
        } else if r.revocation != "not revoked" {
            Level::T
        } else if last_timestamp.is_some_and(|t| t > i) {
            Level::Lta
        } else {
            Level::Lt
        };
        r.level = level.name().into();
    }
    Ok(found.into_iter().map(|(_, r)| r).collect())
}
