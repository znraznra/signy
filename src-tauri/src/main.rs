#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod library;

use commands::AppState;
use library::Library;
use std::sync::Mutex;
use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = commands::data_dir(app.handle()).map_err(|e| e.to_string())?;
            let library = Library::open(&dir)?;
            app.manage(AppState { library: Mutex::new(library) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::sig_list,
            commands::sig_create,
            commands::sig_upload,
            commands::sig_rename,
            commands::sig_delete,
            commands::sig_set_default,
            commands::sig_frequent,
            commands::tpl_list,
            commands::tpl_save,
            commands::tpl_load,
            commands::tpl_delete,
            commands::read_pdf,
            commands::list_pdfs,
            commands::read_csv,
            commands::reveal_path,
            commands::cert_list,
            commands::sign_documents,
            commands::batch_sign,
            commands::verify_pdf,
            commands::seal_public_key,
            commands::text_check,
            commands::text_signature,
            commands::license_text,
            commands::open_project_page,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Signy");
}
