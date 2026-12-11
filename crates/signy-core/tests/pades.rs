//! PAdES signing and checking. The offline tests use a throwaway certificate in
//! `fixtures/`. The tests marked `ignore` need a timestamp server and revocation
//! list: see `pki.py`, then run
//! `SIGNY_TEST_PKI=<dir> cargo test -p signy-core --test pades -- --include-ignored`.

use chrono::Utc;
use lopdf::{dictionary, Document, Object, Stream};
use signy_core::fields::{Field, FieldKind, FieldValue, Values};
use signy_core::pades::{self, Digital, Level};
use signy_core::wincrypt::Identity;
use signy_core::{seal, sign_document, SignRequest};
use std::path::PathBuf;

const PASSWORD: &str = "signy-test";
const TSA: &str = "http://127.0.0.1:8971/tsa";

fn fixture() -> Identity {
    Identity::from_pkcs12(include_bytes!("fixtures/test-only.p12"), PASSWORD).unwrap()
}

fn plain_pdf(xref_stream: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content = doc.add_object(Stream::new(dictionary! {}, b"BT /F1 24 Tf 72 700 Td (Agreement) Tj ET".to_vec()));
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    if xref_stream {
        let options = lopdf::SaveOptions::builder().use_xref_streams(true).use_object_streams(true).build();
        doc.save_with_options(&mut out, options).unwrap();
    } else {
        doc.save_to(&mut out).unwrap();
    }
    out
}

fn text_field(id: &str) -> (Vec<Field>, Values) {
    let field = Field {
        id: id.into(), kind: FieldKind::Text, page: 0, x: 0.1, y: 0.5, w: 0.4, h: 0.04,
        signer: "Second Person".into(), required: false, data_key: None, default_value: None,
    };
    let values = Values::from([(id.to_string(), FieldValue::Text { value: "Countersigned 山田".into() })]);
    (vec![field], values)
}

fn sign(pdf: &[u8], digital: &Digital, fields: &[Field], values: &Values) -> Result<signy_core::SignedDocument, signy_core::Error> {
    let signers = vec!["Alice".to_string()];
    let request = SignRequest {
        pdf, file_name: "agreement.pdf", fields, values, signers: &signers,
        append_certificate: true, signed_at: Utc::now(), digital: Some(digital),
    };
    sign_document(&request, &seal::key_from_seed([7u8; 32]))
}

fn basic(identity: &Identity) -> Digital<'_> {
    Digital { identity, level: Level::B, timestamp_url: None }
}

#[test]
fn wrong_password_is_explained() {
    let error = Identity::from_pkcs12(include_bytes!("fixtures/test-only.p12"), "nope").err().unwrap();
    assert!(error.to_string().contains("wrong password"), "{error}");
}

#[test]
fn signs_at_level_b_and_verifies() {
    let identity = fixture();
    for xref_stream in [false, true] {
        let signed = sign(&plain_pdf(xref_stream), &basic(&identity), &[], &Values::new()).unwrap();
        let reports = pades::verify(&signed.pdf).unwrap();
        assert_eq!(reports.len(), 1);
        let r = &reports[0];
        assert!(r.intact && r.covers_document, "{r:?}");
        assert_eq!((r.format.as_str(), r.level.as_str()), ("ETSI.CAdES.detached", "B-B"));
        assert_eq!(r.signer, "Signy Test Only");
        // The Signy seal underneath still holds with a certificate signature on top.
        let sealed = seal::verify_embedded(&signed.pdf).unwrap().expect("a seal");
        assert!(sealed.hash_matches && sealed.signature_valid && sealed.certificate_added, "{xref_stream}: {sealed:?}");
        // A self-made certificate must never be reported as trusted.
        assert!(!r.trusted && !r.trust_problems.is_empty(), "{r:?}");
        assert_eq!(Document::load_mem(&signed.pdf).unwrap().get_pages().len(), 2);
    }
}

#[test]
fn a_changed_byte_breaks_the_signature() {
    let identity = fixture();
    let mut pdf = sign(&plain_pdf(false), &basic(&identity), &[], &Values::new()).unwrap().pdf;
    let at = pdf.windows(5).position(|w| w == b"%PDF-").unwrap() + 7;
    pdf[at] = if pdf[at] == b'7' { b'6' } else { b'7' };
    let reports = pades::verify(&pdf).unwrap();
    assert!(!reports[0].intact, "{:?}", reports[0]);
}

#[test]
fn a_second_signing_keeps_the_first_signature_valid() {
    let identity = fixture();
    let first = sign(&plain_pdf(false), &basic(&identity), &[], &Values::new()).unwrap().pdf;
    let (fields, values) = text_field("t1");
    let second = sign(&first, &basic(&identity), &fields, &values).unwrap();
    assert!(second.pdf.starts_with(&first), "earlier bytes must not change");
    assert!(second.notes.iter().any(|n| n.contains("No certificate page")), "{:?}", second.notes);
    let reports = pades::verify(&second.pdf).unwrap();
    assert_eq!(reports.len(), 2);
    assert!(reports.iter().all(|r| r.intact), "{reports:?}");
    assert!(!reports[0].covers_document && reports[1].covers_document, "{reports:?}");
    let doc = Document::load_mem(&second.pdf).unwrap();
    assert_eq!(doc.get_pages().len(), 2);
}

#[test]
fn stamping_a_signed_pdf_without_a_certificate_also_only_appends() {
    let identity = fixture();
    let first = sign(&plain_pdf(true), &basic(&identity), &[], &Values::new()).unwrap().pdf;
    let (fields, values) = text_field("t2");
    let signers = vec!["Bob".to_string()];
    let request = SignRequest {
        pdf: &first, file_name: "agreement.pdf", fields: &fields, values: &values, signers: &signers,
        append_certificate: false, signed_at: Utc::now(), digital: None,
    };
    let out = sign_document(&request, &seal::key_from_seed([7u8; 32])).unwrap().pdf;
    assert!(out.starts_with(&first));
    let reports = pades::verify(&out).unwrap();
    // The first signature still holds, but something was added that no signature covers.
    assert!(reports[0].intact && !reports[0].covers_document, "{reports:?}");
}

/// The path a smart card or USB token takes. Needs the fixture imported into a
/// scratch store first: `certutil -user -p signy-test -importpfx SignyTest fixtures/test-only.p12 NoRoot`.
#[test]
#[ignore = "needs a scratch Windows certificate store"]
fn signs_with_a_certificate_from_a_windows_store() {
    let Ok(store) = std::env::var("SIGNY_TEST_STORE") else { return };
    let listed = signy_core::wincrypt::list_store(&store).unwrap();
    let ours = listed.iter().find(|c| c.subject == "Signy Test Only").expect("fixture not in the store");
    let identity = Identity::from_store(&store, &ours.thumbprint).unwrap();
    let signed = sign(&plain_pdf(false), &basic(&identity), &[], &Values::new()).unwrap();
    let reports = pades::verify(&signed.pdf).unwrap();
    assert!(reports[0].intact && reports[0].signer == "Signy Test Only", "{reports:?}");
}

#[test]
fn rewriting_page_content_after_signing_is_reported() {
    let identity = fixture();
    let signed = sign(&plain_pdf(false), &basic(&identity), &[], &Values::new()).unwrap().pdf;
    for hide_in_security_store in [false, true] {
        let tampered = signy_core::incremental::append(&signed, |doc| {
            let page = doc.get_pages()[&1];
            let content = doc.get_page_contents(page)[0];
            let text = b"BT /F1 24 Tf 72 700 Td (Something else) Tj ET".to_vec();
            doc.objects.insert(content, Object::Stream(Stream::new(dictionary! {}, text)));
            if hide_in_security_store {
                // Claim the page content is part of the security store.
                let store = doc.add_object(dictionary! { "CRLs" => content });
                let catalog = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
                doc.get_dictionary_mut(catalog).unwrap().set("DSS", store);
            }
            Ok(())
        })
        .unwrap();
        let reports = pades::verify(&tampered).unwrap();
        assert!(reports[0].intact && !reports[0].covers_document, "{hide_in_security_store}: {reports:?}");
        assert!(!seal::verify_embedded(&tampered).unwrap().expect("a seal").hash_matches);
    }
}

// ---------- levels that need a server ----------

fn pki() -> PathBuf {
    PathBuf::from(std::env::var("SIGNY_TEST_PKI").expect("set SIGNY_TEST_PKI to the folder made by pki.py"))
}

fn from_pki(name: &str) -> Identity {
    Identity::from_pkcs12(&std::fs::read(pki().join(name)).unwrap(), PASSWORD).unwrap()
}

#[test]
#[ignore = "needs pki.py serve"]
fn reaches_each_level_with_rsa_and_ecdsa() {
    for (file, name) in [("signer.p12", "rsa"), ("ec.p12", "ec")] {
        let identity = from_pki(file);
        for level in [Level::B, Level::T, Level::Lt, Level::Lta] {
            let digital = Digital { identity: &identity, level, timestamp_url: Some(TSA) };
            let signed = sign(&plain_pdf(level == Level::Lta), &digital, &[], &Values::new())
                .unwrap_or_else(|e| panic!("{name} {}: {e}", level.name()));
            std::fs::write(pki().join(format!("out-{name}-{}.pdf", level.name())), &signed.pdf).unwrap();
            let reports = pades::verify(&signed.pdf).unwrap();
            assert!(reports.iter().all(|r| r.intact), "{name} {reports:?}");
            assert_eq!(reports[0].level, level.name(), "{name} {reports:?}");
            let sealed = seal::verify_embedded(&signed.pdf).unwrap().expect("a seal");
            assert!(sealed.hash_matches && sealed.signature_valid, "{name} {}: {sealed:?}", level.name());
            // The archive timestamp of B-LTA does not count as changing the document.
            assert!(reports.iter().all(|r| r.covers_document), "{name} {reports:?}");
            assert_eq!(reports.len(), if level == Level::Lta { 2 } else { 1 });
            assert_eq!(reports[0].timestamped, level >= Level::T);
            // Elliptic-curve signatures must be labelled ecdsa-with-SHA256 (RFC 5753).
            let labelled = signed.pdf.windows(20).any(|w| w == b"06082A8648CE3D040302");
            assert_eq!(labelled, name == "ec", "{name} {}", level.name());
        }
    }
}

#[test]
#[ignore = "needs pki.py serve"]
fn unreachable_timestamp_server_is_an_error_not_a_weaker_signature() {
    let identity = from_pki("signer.p12");
    let digital = Digital { identity: &identity, level: Level::T, timestamp_url: Some("http://127.0.0.1:9/tsa") };
    let error = sign(&plain_pdf(false), &digital, &[], &Values::new()).err().unwrap();
    assert!(error.to_string().contains("timestamp"), "{error}");
}

#[test]
#[ignore = "needs pki.py serve and pki.py revoke"]
fn a_revoked_certificate_cannot_reach_long_term() {
    if std::env::var("SIGNY_TEST_REVOKED").is_err() {
        return;
    }
    let identity = from_pki("signer.p12");
    let digital = Digital { identity: &identity, level: Level::Lt, timestamp_url: Some(TSA) };
    let error = sign(&plain_pdf(false), &digital, &[], &Values::new()).err().unwrap();
    assert!(error.to_string().contains("revoked"), "{error}");
}
