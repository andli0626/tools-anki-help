#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "512"]

mod abnormal;
mod anki;
mod note_batch;
mod builtin_sync;
mod classify;
mod collection;
mod optimize;
mod styles;
mod sync_server;
mod sync_targets;
mod winproc;

fn main() {
    // 首次安装 / 老版本升级：补齐三方自建内置默认配置并写回 settings.json（只执行一次）
    if let Err(e) = builtin_sync::ensure_builtin_profiles() {
        eprintln!("补齐三方自建默认配置失败：{e}");
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            abnormal::abnormal_notes_scan,
            abnormal::abnormal_notes_fix,
            abnormal::abnormal_notes_delete,
            note_batch::note_batch_options,
            note_batch::note_batch_preview,
            note_batch::note_batch_delete,
            anki::health,
            anki::ankiconnect_ping,
            anki::anki_sync_now,
            anki::deck_tree,
            anki::run_easy,
            anki::find_today_added_count,
            anki::find_today_added_spread_preview,
            anki::mark_future_today_added_spread,
            anki::clear_today_added_spread_ledger,
            anki::draw_today,
            anki::move_cards,
            anki::mount_deck,
            anki::merge_group,
            anki::delete_decks,
            anki::rename_online,
            anki::rename_offline,
            anki::make_backup,
            anki::backups,
            anki::backup_root_path,
            anki::backup_dir_info,
            anki::set_backup_dir,
            anki::open_backup_dir,
            anki::logs,
            anki::retention_settings,
            anki::set_retention_days,
            anki::set_backup_keep_count,
            anki::clear_all_backups_and_logs,
            classify::classify_rule_sets,
            classify::classify_rule_set_save,
            classify::classify_rule_set_delete,
            classify::classify_rule_set_import,
            classify::classify_rule_set_export,
            classify::classify_rule_set_import_file,
            classify::classify_rule_set_export_file,
            classify::classify_preview,
            classify::classify_job_rows,
            classify::classify_job_entries,
            classify::classify_rule_set_restore_builtin,
            classify::classify_export_plan,
            classify::classify_export_plan_approved,
            classify::classify_execute,
            classify::classify_cancel,
            classify::classify_verify,
            classify::classify_rollback,
            classify::classify_history,
            classify::classify_ledger_stats,
            classify::classify_ledger_snapshot_baseline,
            classify::classify_ledger_clear,
            classify::classify_config_get,
            classify::classify_config_set,
            classify::classify_ledger_list,
            classify::classify_ledger_unlock,
            classify::classify_ledger_lock_external,
            classify::classify_ledger_export_locked,
            classify::classify_history_relink,
            classify::classify_cleanup_preview,
            classify::classify_cleanup_run,
            classify::classify_rule_test,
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
            styles::commands::style_catalog,
            styles::commands::style_set_default_asset,
            styles::commands::style_compat_get,
            styles::commands::style_compat_set,
            styles::commands::style_legacy_scan,
            styles::commands::style_read_css,
            styles::commands::style_get_tweak,
            styles::commands::style_set_tweak,
            styles::commands::style_reset_tweak,
            styles::commands::style_inventory,
            styles::commands::style_simulate,
            styles::commands::style_real_card_sample,
            styles::commands::style_kind_card_samples,
            styles::commands::style_apply,
            styles::commands::style_backups,
            styles::commands::style_rollback_preview,
            styles::commands::style_rollback,
            styles::commands::style_set_keep_count,
            styles::commands::style_tweak_fingerprint,
            styles::commands::style_audit,
            styles::commands::style_template_plan,
            styles::commands::style_template_apply,
            styles::commands::style_template_backups,
            styles::commands::style_template_rollback_preview,
            styles::commands::style_template_rollback,
            styles::commands::style_quick_delete_status,
            styles::commands::style_quick_delete_install,
            styles::skill_publish::style_skill_status,
            styles::skill_publish::style_skill_publish,
            sync_server::sync_server_status,
            sync_server::sync_server_enable,
            sync_server::sync_server_disable,
            sync_server::sync_server_restart,
            sync_server::sync_server_set_expose,
            sync_server::sync_server_set_port,
            sync_server::sync_server_sync_now,
            sync_server::sync_server_logs,
            sync_server::sync_server_open_dir,
            sync_server::local_service_stop,
            sync_targets::sync_switch_target,
            sync_targets::third_party_save,
            sync_targets::third_party_delete,
            sync_targets::third_party_test,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}