#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anki;
mod collection;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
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
            anki::backup_settings,
            anki::set_backup_dir,
            anki::reset_backup_dir,
            anki::open_backup_dir,
            anki::logs,
            anki::retention_settings,
            anki::set_retention_days,
            anki::clear_all_backups_and_logs,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
