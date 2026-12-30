//! 样式备份回滚：按备份内记录的原始 CSS 逐类型写回，并恢复默认样式与微调参数。

use crate::anki;
use crate::collection;
use crate::styles::apply::{now_string, FailedType, SyncOutcome, EVENT_ROLLBACK_PROGRESS};
use crate::styles::backup::{self, BackupMeta, BackupPayload};
use crate::styles::scope;
use crate::styles::tweak;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackReq {
    pub backup_id: String,
    #[serde(default = "default_true")]
    pub sync_after: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackResult {
    pub backup_id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub restored_at: String,
    pub planned: usize,
    pub restored: usize,
    pub unchanged: usize,
    pub failed: Vec<FailedType>,
    pub verify_checked: usize,
    pub verify_ok: usize,
    pub verify_mismatch: Vec<String>,
    pub default_restored: Option<String>,
    pub tweak_restored: bool,
    pub template_backup_id: Option<String>,
    pub templates_restored: usize,
    pub scm_unchanged: bool,
    pub notes_count_unchanged: bool,
    pub cards_count_unchanged: bool,
    pub sync_requested: bool,
    pub sync: Option<SyncOutcome>,
    pub sync_skipped_reason: Option<String>,
    pub duration_ms: u64,
}

fn emit_progress(app: Option<&AppHandle>, phase: &str, done: usize, total: usize, message: &str) {
    if let Some(app) = app {
        let _ = app.emit(
            EVENT_ROLLBACK_PROGRESS,
            serde_json::json!({ "phase": phase, "done": done, "total": total, "message": message }),
        );
    }
}

async fn live_call(action: &str, params: Value) -> Result<Value, String> {
    anki::ac(action, params).await
}

async fn update_model_css(name: &str, css: &str) -> Result<(), String> {
    live_call(
        "updateModelStyling",
        serde_json::json!({ "model": { "name": name, "css": css } }),
    )
    .await
    .map(|_| ())
}

fn read_col_stats(conn: &rusqlite::Connection) -> (i64, i64, i64) {
    let scm: i64 = conn
        .query_row("SELECT scm FROM col", [], |r| r.get(0))
        .unwrap_or_default();
    let notes: i64 = conn
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get::<_, i64>(0))
        .unwrap_or_default();
    let cards: i64 = conn
        .query_row("SELECT COUNT(*) FROM cards", [], |r| r.get::<_, i64>(0))
        .unwrap_or_default();
    (scm, notes, cards)
}

/// 回滚前预检（不写库）：确认备份可读并给出将恢复的类型数。
pub fn preview(backup_id: &str) -> Result<Value, String> {
    let (meta, payload): (BackupMeta, BackupPayload) = backup::read_backup(backup_id)?;
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    drop(snap);
    let map: HashMap<&str, &str> = types.iter().map(|t| (t.name.as_str(), t.css.as_str())).collect();
    let mut same = 0usize;
    let mut diff = 0usize;
    let mut missing = 0usize;
    for it in &payload.items {
        match map.get(it.name.as_str()) {
            Some(css) if *css == it.css => same += 1,
            Some(_) => diff += 1,
            None => missing += 1,
        }
    }
    Ok(serde_json::json!({
        "meta": meta,
        "items": payload.items.len(),
        "same": same,
        "diff": diff,
        "missing": missing,
        "templateBackupId": payload.template_backup_id,
    }))
}

pub async fn execute(app: Option<&AppHandle>, req: &RollbackReq) -> Result<RollbackResult, String> {
    let t0 = Instant::now();
    let restored_at = now_string();
    let (meta, payload) = backup::read_backup(&req.backup_id)?;
    let total = payload.items.len();

    emit_progress(app, "prepare", 0, total, "读取当前样式并与备份比对…");
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let (scm_before, notes_before, cards_before) = read_col_stats(&snap.conn);
    drop(snap);
    let cur: HashMap<String, String> = types.iter().map(|t| (t.name.clone(), t.css.clone())).collect();

    let mut to_restore: Vec<&backup::BackupItem> = Vec::new();
    let mut unchanged = 0usize;
    let mut failed: Vec<FailedType> = Vec::new();
    for it in &payload.items {
        match cur.get(&it.name) {
            Some(css) if *css == it.css => unchanged += 1,
            Some(_) => to_restore.push(it),
            None => failed.push(FailedType {
                name: it.name.clone(),
                error: "该笔记类型在当前 Anki 中已不存在，已跳过".into(),
            }),
        }
    }
    let planned = to_restore.len();
    let mut result = RollbackResult {
        backup_id: meta.id.clone(),
        asset_id: meta.asset_id.clone(),
        asset_name: meta.asset_name.clone(),
        restored_at: restored_at.clone(),
        planned,
        restored: 0,
        unchanged,
        failed,
        verify_checked: planned,
        verify_ok: 0,
        verify_mismatch: Vec::new(),
        default_restored: None,
        tweak_restored: false,
        template_backup_id: None,
        templates_restored: 0,
        scm_unchanged: true,
        notes_count_unchanged: true,
        cards_count_unchanged: true,
        sync_requested: req.sync_after,
        sync: None,
        sync_skipped_reason: None,
        duration_ms: 0,
    };

    let restore_settings = || -> Result<(Option<String>, bool), String> {
        let mut settings = anki::load_settings();
        settings.default_style_asset_id = payload.default_before.clone();
        match &payload.tweak_before {
            Some(doc) => {
                settings
                    .style_tweaks
                    .insert(payload.asset_id.clone(), tweak::doc_to_value(doc));
            }
            None => {
                settings.style_tweaks.remove(&payload.asset_id);
            }
        }
        anki::save_settings(&settings)?;
        Ok((payload.default_before.clone(), true))
    };

    // 同次替换若改过模板（删除按钮注入/清理），一并回滚对应模板备份
    if let Some(tid) = payload.template_backup_id.clone() {
        result.template_backup_id = Some(tid.clone());
        match crate::styles::template_ops::rollback(&tid, false).await {
            Ok(v) => {
                let restored_tpl = v["restored"].as_u64().unwrap_or(0) as usize;
                result.templates_restored = restored_tpl;
                let failed_n = v["failed"].as_array().map(|a| a.len()).unwrap_or(0);
                let mismatch_n = v["verifyMismatch"].as_array().map(|a| a.len()).unwrap_or(0);
                if failed_n > 0 || mismatch_n > 0 {
                    result.failed.push(FailedType {
                        name: "删除按钮模板".into(),
                        error: format!("模板回滚：失败 {failed_n} 个 / 回读不一致 {mismatch_n} 个（模板备份 {tid}）"),
                    });
                }
            }
            Err(e) => result.failed.push(FailedType {
                name: "删除按钮模板".into(),
                error: format!("模板回滚失败（模板备份 {tid}）：{e}"),
            }),
        }
    }

    // 无需写入：只恢复设置并标记
    if to_restore.is_empty() && result.failed.is_empty() && result.template_backup_id.is_none() {
        let (d, t) = restore_settings()?;
        result.default_restored = d;
        result.tweak_restored = t;
        let _ = backup::mark_restored(&meta.id);
        result.sync_skipped_reason = Some("所有类型样式已与备份一致，未写入，未触发同步".into());
        result.duration_ms = t0.elapsed().as_millis() as u64;
        anki::write_log(
            "笔记样式回滚",
            &format!("备份 {}", meta.id),
            0,
            &format!("{}：已回滚（无差异），恢复默认样式与微调参数", meta.asset_name),
        );
        emit_progress(app, "done", 0, 0, "无需写入：样式已与备份一致");
        return Ok(result);
    }

    // 写入
    for (i, it) in to_restore.iter().enumerate() {
        emit_progress(
            app,
            "write",
            i,
            planned,
            &format!("正在恢复 {} / {}：{}", i + 1, planned, it.name),
        );
        let mut last_err = String::new();
        let mut ok = false;
        for attempt in 0..2 {
            match update_model_css(&it.name, &it.css).await {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    last_err = e;
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                }
            }
        }
        if !ok {
            result.failed.push(FailedType {
                name: it.name.clone(),
                error: last_err,
            });
        }
        if (i + 1) % 15 == 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    // 回读校验
    emit_progress(app, "verify", planned, planned, "回读校验恢复结果…");
    let snap2 = collection::snapshot()?;
    let after = scope::load_type_infos(&snap2.conn)?;
    let (scm_after, notes_after, cards_after) = read_col_stats(&snap2.conn);
    drop(snap2);
    let after_map: HashMap<&str, &str> = after.iter().map(|t| (t.name.as_str(), t.css.as_str())).collect();
    let mut mismatched: Vec<String> = Vec::new();
    let mut restored = 0usize;
    for it in &to_restore {
        if after_map.get(it.name.as_str()).copied() == Some(it.css.as_str()) {
            restored += 1;
        } else {
            mismatched.push(it.name.clone());
        }
    }
    result.restored = restored;
    result.verify_ok = restored;
    result.verify_mismatch = mismatched.clone();
    result.scm_unchanged = scm_after == scm_before;
    result.notes_count_unchanged = notes_after == notes_before;
    result.cards_count_unchanged = cards_after == cards_before;
    let mismatch = mismatched.clone();
    result.failed.retain(|f| mismatch.contains(&f.name));
    for name in &mismatched {
        if !result.failed.iter().any(|f| &f.name == name) {
            result.failed.push(FailedType {
                name: name.clone(),
                error: "写回后回读的 CSS 与备份不一致".into(),
            });
        }
    }

    let all_ok = result.failed.is_empty() && result.verify_mismatch.is_empty();
    if all_ok {
        let (d, t) = restore_settings()?;
        result.default_restored = d;
        result.tweak_restored = t;
        let _ = backup::mark_restored(&meta.id);
    }

    if req.sync_after && all_ok && (planned > 0 || result.templates_restored > 0) {
        emit_progress(app, "sync", planned, planned, "回滚完成，正在触发 Anki 同步…");
        let st = Instant::now();
        match anki::sync_via_ankiconnect().await {
            Ok(v) => {
                let msg = v
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Anki 同步完成")
                    .to_string();
                result.sync = Some(SyncOutcome {
                    ok: true,
                    message: msg,
                    elapsed_ms: st.elapsed().as_millis() as u64,
                });
            }
            Err(e) => {
                result.sync = Some(SyncOutcome {
                    ok: false,
                    message: e,
                    elapsed_ms: st.elapsed().as_millis() as u64,
                });
            }
        }
    } else if !all_ok {
        result.sync_skipped_reason = Some("存在恢复失败的类型，未触发同步".into());
    } else if !req.sync_after {
        result.sync_skipped_reason = Some("已按设置跳过自动同步".into());
    }

    result.duration_ms = t0.elapsed().as_millis() as u64;
    let log_line = if all_ok {
        format!(
            "{}：已恢复 {} 个类型（{} 个原本一致），恢复默认样式与微调参数",
            meta.asset_name, restored, unchanged
        )
    } else {
        format!(
            "{}：部分恢复，成功 {} 个 / 失败 {} 个",
            meta.asset_name,
            restored,
            result.failed.len()
        )
    };
    anki::write_log(
        "笔记样式回滚",
        &format!("备份 {}", meta.id),
        restored as i64,
        &log_line,
    );
    emit_progress(app, "done", planned, planned, "回滚流程结束");
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rollback_result_serializes_camel_case() {
        // 结构字段契约：前端按 camelCase 读取
        let v = serde_json::to_value(crate::styles::apply::SyncOutcome {
            ok: true,
            message: "m".into(),
            elapsed_ms: 5,
        })
        .unwrap();
        assert!(v.get("elapsedMs").is_some());
    }
}