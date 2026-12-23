#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anki;
mod collection;
mod optimize;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            anki::health,
            anki::deck_tree,
            anki::run_easy,
            anki::move_cards,
            anki::mount_deck,
            anki::merge_group,
            anki::delete_decks,
            anki::rename_online,
            anki::rename_offline,
            anki::make_backup,
            anki::backups,
            anki::backup_root_path,
<<<<<<< HEAD
            anki::backup_dir_info,
            anki::set_backup_dir,
=======
            anki::backup_settings,
            anki::set_backup_dir,
            anki::reset_backup_dir,
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
            anki::open_backup_dir,
            anki::logs,
            anki::retention_settings,
            anki::set_retention_days,
            anki::clear_all_backups_and_logs,
            optimize::optimize_report,
            optimize::optimize_anki_status,
            optimize::optimize_close_anki,
            optimize::optimize_fold_wal,
            optimize::optimize_compress,
            optimize::optimize_cancel,
            optimize::optimize_preview_compress,
            optimize::optimize_preview_styles,
            optimize::optimize_dedupe_styles,
            optimize::optimize_preview_media,
            optimize::optimize_export_media_csv,
            optimize::optimize_dedupe_media,
            optimize::open_collection_dir,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}