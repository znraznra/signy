//! Tauri commands: the bridge between the web UI and the Rust engine.

use crate::library::{Library, SavedSignature, SavedSignatureView, SigKind, MAX_UPLOAD_BYTES};
use serde::{Deserialize, Serialize};
use signy_core::batch::{self, Row};
use signy_core::fields::{Field, Values};
use signy_core::pades::{self, Digital, Level, SignatureReport};
use signy_core::seal::{self, Seal};
use signy_core::wincrypt::{self, CertInfo, Identity};
use signy_core::{decode_base64, sign_document, SignRequest};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};

pub struct AppState {
    pub library: Mutex<Library>,
}

type CmdResult<T> = Result<T, String>;

fn lock<'a>(state: &'a State<'_, AppState>) -> CmdResult<std::sync::MutexGuard<'a, Library>> {
    state.library.lock().map_err(|_| "library is busy".to_string())
}

// ---------- signature library ----------

#[tauri::command]
pub fn sig_list(state: State<'_, AppState>) -> CmdResult<Vec<SavedSignatureView>> {
    let lib = lock(&state)?;
    lib.list()?.into_iter().map(|m| lib.get_view(&m.id)).collect()
}

/// Saves a signature drawn or typed in the app (a PNG data URL).
#[tauri::command]
pub fn sig_create(
    state: State<'_, AppState>,
    name: String,
    kind: SigKind,
    source: String,
    data_url: String,
) -> CmdResult<SavedSignatureView> {
    let bytes = decode_base64(&data_url).map_err(|e| e.to_string())?;
    lock(&state)?.add(&name, kind, &source, &bytes, false)
}

/// Uploads a PNG or JPEG signature from disk. `remove_white` makes the white background transparent.
#[tauri::command]
pub fn sig_upload(
    state: State<'_, AppState>,
    path: String,
    name: String,
    kind: SigKind,
    remove_white: bool,
) -> CmdResult<SavedSignatureView> {
    let p = Path::new(&path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
        return Err("upload a PNG or JPEG image".into());
    }
    let meta = std::fs::metadata(p).map_err(|e| e.to_string())?;
    if meta.len() as usize > MAX_UPLOAD_BYTES {
        return Err("image is larger than 8 MB".into());
    }
    let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
    lock(&state)?.add(&name, kind, "uploaded", &bytes, remove_white)
}

#[tauri::command]
pub fn sig_rename(state: State<'_, AppState>, id: String, name: String) -> CmdResult<()> {
    lock(&state)?.rename(&id, &name)
}

#[tauri::command]
pub fn sig_delete(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    lock(&state)?.delete(&id)
}

#[tauri::command]
pub fn sig_set_default(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    lock(&state)?.set_default(&id)
}

/// The signatures the user reaches for most, for a quick-access row.
#[tauri::command]
pub fn sig_frequent(state: State<'_, AppState>, limit: usize) -> CmdResult<Vec<SavedSignature>> {
    Ok(lock(&state)?.list()?.into_iter().filter(|s| s.use_count > 0).take(limit).collect())
}

// ---------- templates ----------

#[tauri::command]
pub fn tpl_list(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    lock(&state)?.list_templates()
}

#[tauri::command]
pub fn tpl_save(state: State<'_, AppState>, name: String, json: String) -> CmdResult<()> {
    lock(&state)?.save_template(&name, &json)
}

#[tauri::command]
pub fn tpl_load(state: State<'_, AppState>, name: String) -> CmdResult<String> {
    lock(&state)?.load_template(&name)
}

#[tauri::command]
pub fn tpl_delete(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    lock(&state)?.delete_template(&name)
}

// ---------- files ----------

/// Returns the raw bytes of a PDF so the viewer can render it.
#[tauri::command]
pub fn read_pdf(path: String) -> CmdResult<tauri::ipc::Response> {
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub fn list_pdfs(folder: String) -> CmdResult<Vec<String>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&folder).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let is_pdf = path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("pdf")).unwrap_or(false);
        if is_pdf && path.is_file() {
            out.push(path.to_string_lossy().into_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// Turns what was dropped on the window into files: a folder becomes the PDFs
/// directly inside it, anything else is passed through for the UI to sort by type.
#[tauri::command]
pub fn expand_dropped(paths: Vec<String>) -> CmdResult<Vec<String>> {
    let mut out = Vec::new();
    for path in paths {
        if std::path::Path::new(&path).is_dir() {
            out.extend(list_pdfs(path)?);
        } else {
            out.push(path);
        }
    }
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CsvData {
    pub headers: Vec<String>,
    pub rows: Vec<Row>,
}

#[tauri::command]
pub fn read_csv(path: String) -> CmdResult<CsvData> {
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let (headers, rows) = batch::parse_csv(&text).map_err(|e| e.to_string())?;
    Ok(CsvData { headers, rows })
}

#[tauri::command]
pub fn reveal_path(path: String) -> CmdResult<()> {
    let mut explorer = std::process::Command::new("explorer");
    // Explorer parses its own command line: only the path may be quoted, not the whole argument.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut explorer, format!("/select,\"{path}\""));
    #[cfg(not(windows))]
    explorer.arg(&path);
    explorer
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ---------- certificates ----------

/// Certificates in the Windows personal store that can sign, including smart cards and USB tokens.
#[tauri::command]
pub fn cert_list() -> CmdResult<Vec<CertInfo>> {
    wincrypt::list_store("MY").map_err(|e| e.to_string())
}

/// The certificate chosen for a digital signature. Deliberately not `Debug`: it carries a password.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DigitalRequest {
    /// "file" for a .p12 / .pfx file, "store" for the Windows certificate store.
    source: String,
    path: Option<String>,
    password: Option<String>,
    thumbprint: Option<String>,
    level: Level,
    tsa_url: Option<String>,
}

impl DigitalRequest {
    fn identity(&self) -> CmdResult<Identity> {
        match self.source.as_str() {
            "file" => {
                let path = self.path.as_deref().ok_or("choose a certificate file")?;
                let bytes = std::fs::read(path).map_err(|e| format!("cannot read the certificate file: {e}"))?;
                Identity::from_pkcs12(&bytes, self.password.as_deref().unwrap_or(""))
            }
            "store" => Identity::from_store("MY", self.thumbprint.as_deref().ok_or("choose a certificate")?),
            _ => return Err("unknown certificate source".into()),
        }
        .map_err(|e| e.to_string())
    }
}

// ---------- signing ----------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocJob {
    pub input: String,
    pub fields: Vec<Field>,
    pub values: Values,
    /// Library signatures used on this document, counted when it is signed.
    #[serde(default)]
    pub signature_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignDocsRequest {
    pub documents: Vec<DocJob>,
    pub signers: Vec<String>,
    pub output_dir: String,
    pub append_certificate: bool,
    #[serde(default)]
    pub digital: Option<DigitalRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
    pub inputs: Vec<String>,
    pub template: Vec<Field>,
    pub base: Values,
    #[serde(default)]
    pub rows: Vec<Row>,
    pub signers: Vec<String>,
    pub output_dir: String,
    pub append_certificate: bool,
    #[serde(default)]
    pub signature_ids: Vec<String>,
    #[serde(default)]
    pub digital: Option<DigitalRequest>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct JobResult {
    pub input: String,
    pub output: Option<String>,
    pub error: Option<String>,
    /// Something to know about a file that was signed.
    pub note: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Progress {
    done: usize,
    total: usize,
    current: String,
}

/// Picks `<stem>_signed.pdf` in `dir`, adding a number rather than overwriting.
fn unique_output(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}_signed.pdf"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem}_signed ({n}).pdf"))).find(|p| !p.exists()).expect("unbounded")
}

/// One document: read, sign and write the sealed PDF.
fn run_one(
    input: &str,
    fields: &[Field],
    values: &Values,
    signers: &[String],
    output_dir: &Path,
    append_certificate: bool,
    digital: Option<&Digital>,
    key: &ed25519_dalek::SigningKey,
) -> Result<(PathBuf, Vec<String>), String> {
    let pdf = std::fs::read(input).map_err(|e| format!("cannot read file: {e}"))?;
    let file_name = Path::new(input).file_name().and_then(|n| n.to_str()).unwrap_or("document.pdf").to_string();
    let stem = Path::new(input).file_stem().and_then(|n| n.to_str()).unwrap_or("document").to_string();
    let req = SignRequest {
        pdf: &pdf,
        file_name: &file_name,
        fields,
        values,
        signers,
        append_certificate,
        signed_at: chrono::Utc::now(),
        digital,
    };
    let signed = sign_document(&req, key).map_err(|e| e.to_string())?;
    let out = unique_output(output_dir, &stem);
    std::fs::write(&out, &signed.pdf).map_err(|e| format!("cannot write output: {e}"))?;
    Ok((out, signed.notes))
}

/// Input path, fields, values and the library signatures used.
type Job = (String, Vec<Field>, Values, Vec<String>);

fn run_jobs(
    app: &AppHandle,
    jobs: Vec<Job>,
    signers: Vec<String>,
    output_dir: String,
    append_certificate: bool,
    digital: Option<DigitalRequest>,
) -> CmdResult<Vec<JobResult>> {
    // Loaded once, before any file is touched, so a wrong password stops everything.
    let identity = digital.as_ref().map(DigitalRequest::identity).transpose()?;
    let digital = digital.as_ref().zip(identity.as_ref()).map(|(request, identity)| Digital {
        identity,
        level: request.level,
        timestamp_url: request.tsa_url.as_deref(),
    });
    let signers = match &digital {
        Some(d) if signers.is_empty() => vec![d.identity.info().subject],
        _ => signers,
    };
    let key = app.state::<AppState>().library.lock().map_err(|_| "library is busy")?.sealing_key()?;
    std::fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    let total = jobs.len();
    let mut results = Vec::with_capacity(total);
    for (i, (input, fields, values, signature_ids)) in jobs.into_iter().enumerate() {
        let _ = app.emit("sign-progress", Progress { done: i, total, current: input.clone() });
        let dir = Path::new(&output_dir);
        let outcome = run_one(&input, &fields, &values, &signers, dir, append_certificate, digital.as_ref(), &key);
        match outcome {
            Ok((out, notes)) => {
                if let Ok(lib) = app.state::<AppState>().library.lock() {
                    for id in &signature_ids {
                        let _ = lib.record_use(id);
                    }
                }
                results.push(JobResult {
                    input,
                    output: Some(out.to_string_lossy().into_owned()),
                    error: None,
                    note: (!notes.is_empty()).then(|| notes.join(" ")),
                });
            }
            Err(e) => results.push(JobResult { input, output: None, error: Some(e), note: None }),
        }
    }
    let _ = app.emit("sign-progress", Progress { done: total, total, current: String::new() });
    Ok(results)
}

/// Single and multiple signing: each document has its own fields and values.
#[tauri::command]
pub async fn sign_documents(app: AppHandle, req: SignDocsRequest) -> CmdResult<Vec<JobResult>> {
    if req.documents.is_empty() {
        return Err("add at least one document".into());
    }
    let jobs = req.documents.into_iter().map(|d| (d.input, d.fields, d.values, d.signature_ids)).collect();
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        run_jobs(&app2, jobs, req.signers, req.output_dir, req.append_certificate, req.digital)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Batch: one template applied to many documents, optionally with one CSV row per document.
#[tauri::command]
pub async fn batch_sign(app: AppHandle, req: BatchRequest) -> CmdResult<Vec<JobResult>> {
    let plan = batch::plan(req.inputs.len(), req.rows.len()).map_err(|e| e.to_string())?;
    let jobs: Vec<Job> = plan
        .iter()
        .map(|j| {
            let row = j.row.and_then(|r| req.rows.get(r));
            let values = batch::values_for_job(&req.template, &req.base, row);
            (req.inputs[j.input].clone(), req.template.clone(), values, req.signature_ids.clone())
        })
        .collect();
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        run_jobs(&app2, jobs, req.signers, req.output_dir, req.append_certificate, req.digital)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- verification ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SealResult {
    pub hash_matches: bool,
    pub signature_valid: bool,
    /// True when the seal was made by this installation's key.
    pub trusted: bool,
    pub certificate_added: bool,
    pub public_key: String,
    pub signed_at: String,
    pub signers: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResult {
    /// The Signy seal, when there is one.
    pub seal: Option<SealResult>,
    pub seal_error: Option<String>,
    /// Digital signatures inside the PDF, oldest first.
    pub signatures: Vec<SignatureReport>,
    pub signature_error: Option<String>,
}

/// The seal inside the PDF, or the `.seal.json` file earlier builds wrote beside it.
fn find_seal(pdf: &[u8], pdf_path: &str) -> CmdResult<Option<seal::VerifyReport>> {
    if let Some(report) = seal::verify_embedded(pdf).map_err(|e| e.to_string())? {
        return Ok(Some(report));
    }
    let Ok(text) = std::fs::read_to_string(format!("{pdf_path}.seal.json")) else { return Ok(None) };
    let seal: Seal = serde_json::from_str(&text).map_err(|e| format!("seal file is damaged: {e}"))?;
    seal::verify(pdf, &seal).map(Some).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn verify_pdf(state: State<'_, AppState>, pdf_path: String) -> CmdResult<VerifyResult> {
    let pdf = std::fs::read(&pdf_path).map_err(|e| e.to_string())?;
    let mut result = VerifyResult { seal: None, seal_error: None, signatures: Vec::new(), signature_error: None };
    match pades::verify(&pdf) {
        Ok(found) => result.signatures = found,
        Err(e) => result.signature_error = Some(e.to_string()),
    }
    match find_seal(&pdf, &pdf_path) {
        Ok(Some(report)) => {
            let ours = hex::encode(lock(&state)?.sealing_key()?.verifying_key().to_bytes());
            result.seal = Some(SealResult {
                hash_matches: report.hash_matches,
                signature_valid: report.signature_valid,
                trusted: report.public_key == ours,
                certificate_added: report.certificate_added,
                public_key: report.public_key,
                signed_at: report.signed_at,
                signers: report.signers,
            });
        }
        Ok(None) => {}
        Err(e) => result.seal_error = Some(e),
    }
    Ok(result)
}

#[tauri::command]
pub fn seal_public_key(state: State<'_, AppState>) -> CmdResult<String> {
    Ok(hex::encode(lock(&state)?.sealing_key()?.verifying_key().to_bytes()))
}

const REPOSITORY: &str = "https://github.com/znraznra/signy";

/// Opens one of the project's own pages in the default browser. The UI names a
/// page, never a URL, so nothing else can be launched through this.
#[tauri::command]
pub fn open_project_page(page: String) -> CmdResult<()> {
    let url = match page.as_str() {
        "source" => REPOSITORY.to_string(),
        "issue" => format!("{REPOSITORY}/issues/new"),
        _ => return Err("unknown page".into()),
    };
    std::process::Command::new("explorer").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Full licence texts for the About window, built into the program.
#[tauri::command]
pub fn license_text(which: String) -> CmdResult<&'static str> {
    match which.as_str() {
        "gpl" => Ok(include_str!("../../LICENSE")),
        "ofl" => Ok(include_str!("../../crates/signy-core/assets/fonts/OFL.txt")),
        "pdfjs" => Ok(include_str!("../../ui/vendor/PDFJS-LICENSE.txt")),
        _ => Err("unknown licence".into()),
    }
}

pub fn data_dir(app: &AppHandle) -> CmdResult<PathBuf> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

/// Characters the embedded font cannot draw. The UI refuses to render a typed
/// signature that contains any of them.
#[tauri::command]
pub fn text_check(text: String) -> CmdResult<Vec<String>> {
    Ok(signy_core::font::missing_chars(&text)
        .into_iter()
        .map(|c| format!("{c} (U+{:04X})", c as u32))
        .collect())
}

/// A typed signature as a PNG data URL, drawn with the bundled fonts.
#[tauri::command]
pub fn text_signature(text: String) -> CmdResult<String> {
    use base64::Engine as _;
    let png = signy_core::font::render_text_png(&text, 120.0).map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_folders_become_their_pdfs_and_files_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.PDF", "a.pdf", "notes.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("nested.pdf")).unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        let csv = "C:/somewhere/names.csv".to_string();

        let got = expand_dropped(vec![folder, csv.clone()]).unwrap();

        let names: Vec<_> = got.iter().map(|p| std::path::Path::new(p).file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["a.pdf", "b.PDF", "names.csv"]);
    }
}
