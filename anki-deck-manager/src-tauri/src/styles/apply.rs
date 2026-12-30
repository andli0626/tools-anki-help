//! 样式替换执行：规划 → 备份 → 通过 AnkiConnect 写入 → 回读校验 → 设为默认 + 自动同步。

use crate::anki;
use crate::styles::backup;
use crate::styles::detect::{self, TypeInfo};
use crate::styles::scope::{self, ScopeData, ScopeReq};
use crate::styles::tweak::{self, RenderedCss};
use crate::styles::assets;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub const EVENT_PROGRESS: &str = "style://progress";
pub const EVENT_ROLLBACK_PROGRESS: &str = "style://rollback-progress";

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReq {
    pub asset_id: String,
    /// 稀疏微调参数（camelCase 键，可空）
    #[serde(default)]
    pub tweak: Value,
    #[serde(default)]
    pub scope: Option<ScopeReq>,
    #[serde(default = "default_true")]
    pub sync_after: bool,
    #[serde(default)]
    pub allow_template_risk: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    pub ok: bool,
    pub message: String,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedType {
    pub name: String,
    pub error: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub asset_id: String,
    pub asset_name: String,
    pub scope_label: String,
    pub scope_is_all: bool,
    pub scope_deck_names: Vec<String>,
    pub selected_types: usize,
    pub selected_notes: i64,
    pub changed: usize,
    /// 实际写入成功（回读一致）的类型数
    pub written: usize,
    pub changed_notes: i64,
    pub already: usize,
    pub already_notes: i64,
    pub non_paper_types: usize,
    pub non_paper_notes: i64,
    pub template_risk_types: usize,
    pub template_risk_notes: i64,
    pub backup_id: Option<String>,
    pub backup_dir: Option<String>,
    pub anki_backup: Option<String>,
    pub anki_backup_error: Option<String>,
    pub pruned: usize,
    pub default_set: bool,
    pub default_note: String,
    pub scm_before: i64,
    pub scm_after: i64,
    pub scm_unchanged: bool,
    pub notes_count_unchanged: bool,
    pub cards_count_unchanged: bool,
    pub template_backup_id: Option<String>,
    pub template_written: usize,
    pub delete_button_on: bool,
    pub verify_checked: usize,
    pub verify_ok: usize,
    pub verify_mismatch: Vec<String>,
    pub failed: Vec<FailedType>,
    pub sync_requested: bool,
    pub sync: Option<SyncOutcome>,
    pub sync_skipped_reason: Option<String>,
    pub duration_ms: u64,
    pub applied_at: String,
}

/// 单个类型的替换计划项。
#[derive(Clone, Debug)]
pub struct PlannedType {
    pub name: String,
    /// CSS 或模板任一需要变更
    pub changed: bool,
    pub css_changed: bool,
    pub template_changed: bool,
    pub delete_button_on: bool,
    /// 需要写回的模板 [(模板名, qfmt, afmt)]；None 表示模板不需要变更
    pub desired_templates: Option<Vec<(String, String, String)>>,
    pub total_notes: i64,
    pub scope_notes: i64,
    pub outside_notes: i64,
    pub outside_cards: i64,
    pub template_ok: bool,
    pub paper_family: bool,
    pub group: &'static str, // paper 家族为空串；其他类型为分组名
    pub current_css: String,
}

/// 依据范围统计与目标 CSS / 删除按钮开关，得到范围内需要替换的类型清单。
/// 口径：范围内至少有 1 条笔记的类型才纳入；`include_empty && 全库` 时额外纳入「无笔记的历史类型」
/// （total_notes == 0），让所有笔记类型都统一 CSS。CSS 与目标字节完全一致且模板无需变更 → 已应用（changed=false）。
pub fn plan_types(
    types: &[TypeInfo],
    sc: &ScopeData,
    target_css: &str,
    include_empty: bool,
    delete_button_on: bool,
) -> Vec<PlannedType> {
    let mut out = Vec::new();
    for t in types {
        let scope_notes = sc.in_scope_by_mid.get(&t.id).copied().unwrap_or(0);
        let total_notes = sc.totals_by_mid.get(&t.id).copied().unwrap_or(scope_notes);
        let include_empty_type = include_empty && sc.is_all && total_notes == 0;
        if scope_notes <= 0 && !include_empty_type {
            continue;
        }
        let outside_notes = sc.outside_notes_by_mid.get(&t.id).copied().unwrap_or(0);
        let outside_cards = sc.outside_cards_by_mid.get(&t.id).copied().unwrap_or(0);
        let paper_family = detect::is_paper_family(&t.name, t.has_sheet_template);
        let css_changed = t.css != target_css;
        let current: Vec<(String, String, String)> = t
            .templates
            .iter()
            .map(|(_, n, q, a)| (n.clone(), q.clone(), a.clone()))
            .collect();
        let (template_changed, desired_templates) = if t.templates.is_empty() {
            (false, None)
        } else if delete_button_on {
            let desired = crate::styles::quick_delete::templates_with_delete_button(&t.templates);
            (desired != current, if desired != current { Some(desired) } else { None })
        } else if crate::styles::quick_delete::templates_need_cleanup(&t.templates) {
            let desired = crate::styles::quick_delete::templates_without_delete_button(&t.templates);
            (desired != current, if desired != current { Some(desired) } else { None })
        } else {
            (false, None)
        };
        out.push(PlannedType {
            name: t.name.clone(),
            changed: css_changed || template_changed,
            css_changed,
            template_changed,
            delete_button_on,
            desired_templates,
            total_notes,
            scope_notes,
            outside_notes,
            outside_cards,
            template_ok: t.has_sheet_template,
            paper_family,
            group: if paper_family { "" } else { detect::other_group(&t.name) },
            current_css: t.css.clone(),
        });
    }
    out
}

pub fn scope_label(sc: &ScopeData) -> String {
    if sc.is_all {
        return "全库（全部牌组）".into();
    }
    let names = &sc.top_names;
    let head = if names.len() <= 3 {
        names.join("、")
    } else {
        format!("{} 等 {} 个牌组", names[0], names.len())
    };
    if sc.matched_deck_count > names.len() {
        format!("{head}（含子牌组，共 {} 个牌组）", sc.matched_deck_count)
    } else {
        head
    }
}

pub fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn emit_progress(app: Option<&AppHandle>, phase: &str, done: usize, total: usize, message: &str) {
    if let Some(app) = app {
        let _ = app.emit(
            EVENT_PROGRESS,
            serde_json::json!({ "phase": phase, "done": done, "total": total, "message": message }),
        );
    }
}

/// 实时读取运行中 Anki 的类型名 → id 映射。
pub async fn live_registry() -> Result<HashMap<String, i64>, String> {
    let v = live_call("modelNamesAndIds", serde_json::json!({})).await?;
    let obj = v
        .as_object()
        .ok_or_else(|| "AnkiConnect modelNamesAndIds 返回格式异常".to_string())?;
    let mut out = HashMap::new();
    for (k, val) in obj {
        if let Some(id) = val.as_i64() {
            out.insert(k.clone(), id);
        }
    }
    Ok(out)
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

/// 读取快照中的 (scm, notes 行数, cards 行数)。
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

/// 执行替换。`app` 用于发送进度事件（`style://progress`）；传 `None` 表示无界面调用（命令行回归测试用）。
pub async fn execute(app: Option<&AppHandle>, req: &ApplyReq) -> Result<ApplyResult, String> {
    let t0 = Instant::now();
    let applied_at = now_string();
    let asset = assets::get(&req.asset_id)?;
    let base = assets::base_css(&asset.id)?;
    let params = tweak::normalize(&req.tweak)?;
    let rendered: RenderedCss = tweak::render(&asset.id, base, &params);
    let target_css = rendered.css.clone();
    let target_md5 = rendered.md5.clone();
    let target_sha1_8 = rendered.sha1_8.clone();

    // ---------- 1) 快照与规划 ----------
    emit_progress(app, "prepare", 0, 0, "读取集合快照并统计替换范围…");
    let scope_req = req.scope.clone().unwrap_or_else(ScopeReq::all);
    let snap = crate::collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc = scope::compute_scope(&snap.conn, &scope_req)?;
    let (scm_before, notes_before, cards_before) = read_col_stats(&snap.conn);
    drop(snap);

    let delete_button_on = params.show_delete_button == Some(true);
    let plan = plan_types(&types, &sc, &target_css, scope_req.include_empty_types, delete_button_on);
    if plan.is_empty() {
        return Err(format!(
            "范围「{}」内没有任何带笔记的笔记类型（范围内笔记数 {}），无需替换",
            scope_label(&sc),
            sc.scope_notes_total
        ));
    }
    let changed: Vec<PlannedType> = plan.iter().filter(|p| p.changed).cloned().collect();
    let already: Vec<&PlannedType> = plan.iter().filter(|p| !p.changed).collect();
    let selected_notes: i64 = plan.iter().map(|p| p.scope_notes).sum();
    let changed_notes: i64 = changed.iter().map(|p| p.scope_notes).sum();
    let already_notes: i64 = already.iter().map(|p| p.scope_notes).sum();
    let non_paper: Vec<&PlannedType> = plan.iter().filter(|p| !p.paper_family).collect();
    // 仅「有笔记」的变更类型需要模板风险确认；无笔记历史类型只统一 CSS，不呈现卡片
    let risk: Vec<&PlannedType> = plan
        .iter()
        .filter(|p| p.changed && !p.template_ok && p.scope_notes > 0)
        .collect();

    // ---------- 2) 模板风险门禁 ----------
    if !risk.is_empty() && !req.allow_template_risk {
        let risk_notes: i64 = risk.iter().map(|p| p.scope_notes).sum();
        let sample: Vec<String> = risk.iter().take(5).map(|p| p.name.clone()).collect();
        return Err(format!(
            "所选范围内有 {} 个类型的模板不含 <div class=\"sheet\">（共 {} 条笔记，如 {}），替换后可能不呈现双卡版式。确认继续请传入 allowTemplateRisk=true",
            risk.len(),
            risk_notes,
            sample.join("、")
        ));
    }

    let mut result = ApplyResult {
        asset_id: asset.id.clone(),
        asset_name: asset.name.clone(),
        scope_label: scope_label(&sc),
        scope_is_all: sc.is_all,
        scope_deck_names: sc.top_names.clone(),
        selected_types: plan.len(),
        selected_notes,
        changed: changed.len(),
        written: 0,
        changed_notes,
        already: already.len(),
        already_notes,
        non_paper_types: non_paper.len(),
        non_paper_notes: non_paper.iter().map(|p| p.scope_notes).sum(),
        template_risk_types: plan.iter().filter(|p| p.changed && !p.template_ok && p.scope_notes > 0).count(),
        template_risk_notes: risk.iter().map(|p| p.scope_notes).sum(),
        backup_id: None,
        backup_dir: None,
        anki_backup: None,
        anki_backup_error: None,
        pruned: 0,
        default_set: false,
        default_note: String::new(),
        scm_before,
        scm_after: scm_before,
        scm_unchanged: true,
        notes_count_unchanged: true,
        cards_count_unchanged: true,
        template_backup_id: None,
        template_written: 0,
        delete_button_on,
        verify_checked: 0,
        verify_ok: 0,
        verify_mismatch: Vec::new(),
        failed: Vec::new(),
        sync_requested: req.sync_after,
        sync: None,
        sync_skipped_reason: None,
        duration_ms: 0,
        applied_at: applied_at.clone(),
    };

    // ---------- 3) 无需变更：只收敛默认样式与微调 ----------
    if changed.is_empty() {
        let mut settings = anki::load_settings();
        settings.default_style_asset_id = Some(asset.id.clone());
        let doc = tweak::TweakDoc {
            params: params.clone(),
            updated_at: Some(applied_at.clone()),
        };
        settings
            .style_tweaks
            .insert(asset.id.clone(), tweak::doc_to_value(&doc));
        settings.last_style_apply = Some(serde_json::json!({
            "assetId": asset.id,
            "targetMd5": target_md5,
            "appliedAt": applied_at,
            "changedTypes": 0,
            "scopeLabel": scope_label(&sc),
        }));
        anki::save_settings(&settings)?;
        result.default_set = true;
        result.default_note = format!(
            "范围内 {} 个类型已是目标样式（{} 条笔记），无需写入；已设为默认样式并记录微调参数",
            already.len(),
            already_notes
        );
        result.sync_skipped_reason = Some("笔记类型样式没有发生变更，未触发同步".into());
        result.duration_ms = t0.elapsed().as_millis() as u64;
        result.scm_after = scm_before;
        write_apply_log(&result);
        emit_progress(app, "done", 0, 0, &result.default_note);
        return Ok(result);
    }

    // ---------- 4) 与运行中的 Anki 核对类型名 ----------
    emit_progress(app, "prepare", 0, changed.len(), "与运行中的 Anki 核对笔记类型…");
    let registry = live_registry()
        .await
        .map_err(|e| format!("无法连接运行中的 Anki（AnkiConnect）：{e}。请确认 Anki 已启动并安装 AnkiConnect"))?;
    let missing: Vec<String> = changed
        .iter()
        .filter(|p| !registry.contains_key(&p.name))
        .map(|p| p.name.clone())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "以下 {} 个类型在当前 Anki 中不存在（集合快照可能已过期，请稍后重试）：{}",
            missing.len(),
            missing.iter().take(5).cloned().collect::<Vec<_>>().join("、")
        ));
    }

    // ---------- 5) 备份（App 自有样式备份 + Anki 自带备份） ----------
    emit_progress(app, "backup", 0, changed.len(), "保存替换前样式备份…");
    let mut settings = anki::load_settings();
    let default_before = settings.default_style_asset_id.clone();
    let tweak_before = settings.style_tweaks.get(&asset.id).map(tweak::doc_from_value);
    let items: Vec<(String, String)> = changed
        .iter()
        .map(|p| (p.name.clone(), p.current_css.clone()))
        .collect();
    let meta = backup::create_backup(
        &asset.id,
        &asset.name,
        default_before.clone(),
        tweak_before,
        items,
        changed_notes,
        &target_md5,
        &target_sha1_8,
    )?;
    result.backup_id = Some(meta.id.clone());
    result.backup_dir = Some(meta.dir.clone());
    let keep = settings.style_backup_keep_count.max(1) as usize;
    result.pruned = backup::prune_backups(keep);

    // 模板变更（删除按钮注入/清理）单独存一份模板备份（复用模板统一备份目录，支持回滚）
    let template_changed: Vec<&PlannedType> = changed
        .iter()
        .filter(|p| p.template_changed && p.desired_templates.is_some())
        .collect();
    if !template_changed.is_empty() {
        let mut items: Vec<crate::styles::template_ops::TplBackupItem> = Vec::new();
        for p in &template_changed {
            let Some(desired) = &p.desired_templates else { continue };
            let Some(t) = types.iter().find(|t| t.name == p.name) else { continue };
            let mut tpls: Vec<crate::styles::template_fix::AdaptedTemplate> = Vec::new();
            for (ord, (_tord, name, q, a)) in t.templates.iter().enumerate() {
                let (after_q, after_a) = desired
                    .iter()
                    .find(|(n, _, _)| n == name)
                    .map(|(_, dq, da)| (dq.clone(), da.clone()))
                    .unwrap_or((q.clone(), a.clone()));
                tpls.push(crate::styles::template_fix::AdaptedTemplate {
                    ord: ord as i64,
                    name: name.clone(),
                    before_qfmt: q.clone(),
                    before_afmt: a.clone(),
                    after_qfmt: after_q,
                    after_afmt: after_a,
                    changed: true,
                });
            }
            items.push(crate::styles::template_ops::TplBackupItem {
                name: p.name.clone(),
                templates: tpls,
            });
        }
        let tpl_notes: i64 = template_changed.iter().map(|p| p.scope_notes.max(0)).sum();
        if let Ok(meta) = crate::styles::template_ops::create_template_backup(items, tpl_notes) {
            if let Some(style_backup_id) = &result.backup_id {
                let _ = backup::attach_template_backup(style_backup_id, &meta.id);
            }
            result.template_backup_id = Some(meta.id);
        }
    }

    // Anki 自带备份：失败不阻塞（样式备份已落盘），但把原因如实返回给前端；
    // 当前 AnkiConnect 不支持 createBackup 时回退为样式备份目录内的整库快照。
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup_name = format!("AnkiHub-样式替换前-{}-{}", asset.id, stamp);
    let snapshot_dir = std::path::Path::new(&meta.dir).join("anki-collection");
    match anki::create_anki_backup(&backup_name, &snapshot_dir).await {
        Ok(s) => {
            result.anki_backup = Some(s);
        }
        Err(e) => {
            result.anki_backup_error =
                Some(format!("Anki 自带备份创建失败（不影响样式备份）：{e}"));
        }
    }

    // ---------- 6) 写入（每批最多 15 个类型，逐条 updateModelStyling） ----------
    let total = changed.len();
    let mut written = 0usize;
    let mut failed: Vec<FailedType> = Vec::new();
    for (i, p) in changed.iter().enumerate() {
        emit_progress(
            app,
            "write",
            i,
            total,
            &format!("正在替换 {} / {}：{}", i + 1, total, p.name),
        );
        let mut last_err = String::new();
        let mut css_ok = !p.css_changed;
        if p.css_changed {
            for attempt in 0..2 {
                match update_model_css(&p.name, &target_css).await {
                    Ok(()) => {
                        css_ok = true;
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
            if !css_ok {
                // 空类型模板本身不合法（多个模板完全相同）时 Anki 会拒绝写入 CSS：
                // 自动按字段适配为合法双卡模板（重复模板改为反向）后再写一次 CSS。
                if p.scope_notes == 0 && (last_err.contains("内容模板") || last_err.contains("模板")) {
                    match crate::styles::template_ops::repair_invalid_empty_template(&p.name, &target_css).await {
                        Ok(_) => {
                            css_ok = true;
                            last_err.clear();
                        }
                        Err(e) => last_err = format!("{last_err}；自动修复模板失败：{e}"),
                    }
                }
            }
        }
        // 模板变更：删除按钮注入或关闭后清理（失败按类型记录）
        let mut tpl_ok = !p.template_changed;
        if p.template_changed {
            if let Some(desired) = &p.desired_templates {
                for attempt in 0..2 {
                    match crate::styles::template_ops::update_model_templates(&p.name, desired).await {
                        Ok(()) => {
                            tpl_ok = true;
                            result.template_written += 1;
                            break;
                        }
                        Err(e) => {
                            last_err = if last_err.is_empty() {
                                format!("模板写入失败：{e}")
                            } else {
                                format!("{last_err}；模板写入失败：{e}")
                            };
                            if attempt == 0 {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            }
                        }
                    }
                }
            } else {
                tpl_ok = true;
            }
        }
        if css_ok && tpl_ok {
            written += 1;
        } else {
            failed.push(FailedType {
                name: p.name.clone(),
                error: last_err,
            });
        }
        if (i + 1) % 15 == 0 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    emit_progress(app, "write", total, total, "写入完成，回读校验中…");
    result.verify_checked = total;

    // ---------- 7) 回读校验：逐类型比对 CSS、核对 scm 与 notes/cards 行数 ----------
    emit_progress(app, "verify", 0, total, "回读集合校验样式与 scm…");
    let snap2 = crate::collection::snapshot()?;
    let after_types = scope::load_type_infos(&snap2.conn)?;
    let (scm_after, notes_after, cards_after) = read_col_stats(&snap2.conn);
    drop(snap2);
    let after_map: HashMap<&str, &TypeInfo> = after_types.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut mismatched: Vec<String> = Vec::new();
    for p in &changed {
        let Some(t) = after_map.get(p.name.as_str()) else {
            mismatched.push(p.name.clone());
            continue;
        };
        let mut ok = t.css == target_css;
        if let Some(desired) = &p.desired_templates {
            for (n, dq, da) in desired {
                let cur = t.templates.iter().find(|(_, tn, _, _)| tn == n);
                match cur {
                    Some((_, _, q, a)) if q == dq && a == da => {}
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
        }
        if !ok {
            mismatched.push(p.name.clone());
        }
    }
    result.verify_ok = total.saturating_sub(mismatched.len());
    result.verify_mismatch = mismatched.clone();
    result.scm_after = scm_after;
    result.scm_unchanged = scm_after == scm_before;
    result.notes_count_unchanged = notes_after == notes_before;
    result.cards_count_unchanged = cards_after == cards_before;
    // 写入报错但回读一致的不算失败；回读不一致的补进失败列表
    let failed_names: Vec<String> = failed.iter().map(|f| f.name.clone()).collect();
    for name in &mismatched {
        if !failed_names.contains(name) {
            failed.push(FailedType {
                name: name.clone(),
                error: "写入后回读的 CSS 与目标不一致".into(),
            });
        }
    }
    // 只保留“回读不一致”的真实失败（写入报错但最终一致的视为成功重试）
    failed.retain(|f| mismatched.iter().any(|m| m == &f.name));
    result.failed = failed;
    result.written = written;

    // ---------- 8) 全部成功才更新默认样式 ----------
    let all_ok = result.failed.is_empty() && result.verify_mismatch.is_empty();
    emit_progress(app, "finalize", total, total, "更新默认样式与微调参数…");
    if all_ok {
        settings.default_style_asset_id = Some(asset.id.clone());
        let doc = tweak::TweakDoc {
            params: params.clone(),
            updated_at: Some(applied_at.clone()),
        };
        settings
            .style_tweaks
            .insert(asset.id.clone(), tweak::doc_to_value(&doc));
        settings.last_style_apply = Some(serde_json::json!({
            "assetId": asset.id,
            "targetMd5": target_md5,
            "appliedAt": applied_at,
            "changedTypes": result.changed,
            "changedNotes": result.changed_notes,
            "scopeLabel": scope_label(&sc),
        }));
        anki::save_settings(&settings)?;
        result.default_set = true;
        result.default_note = format!("已将「{}」设为默认样式（并保存当前微调参数）", asset.name);
        if result.pruned > 0 {
            result.default_note.push_str(&format!(
                "；样式备份按保留份数 {} 清理了 {} 份最旧备份",
                keep, result.pruned
            ));
        }
        if let Some(err) = &result.anki_backup_error {
            result.default_note.push_str(&format!("；{err}"));
        }
    } else {
        result.default_set = false;
        result.default_note = format!(
            "有 {} 个类型未替换成功，默认样式保持原设置「{}」；可在备份区回滚或重试",
            result.failed.len(),
            default_before.clone().unwrap_or_else(|| "未设置".into())
        );
    }

    // ---------- 9) 自动同步（默认开启；失败不回滚） ----------
    if req.sync_after && all_ok {
        emit_progress(app, "sync", total, total, "替换完成，正在触发 Anki 同步…");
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
        result.sync_skipped_reason = Some("存在失败类型，未触发同步".into());
    } else if !req.sync_after {
        result.sync_skipped_reason = Some("已按设置跳过自动同步（可稍后手动点击 Anki 同步）".into());
    }

    result.duration_ms = t0.elapsed().as_millis() as u64;
    write_apply_log(&result);
    emit_progress(app, "done", total, total, "样式替换流程结束");
    Ok(result)
}

fn write_apply_log(r: &ApplyResult) {
    let ok = r.failed.is_empty() && r.verify_mismatch.is_empty();
    let mut line = if ok {
        format!(
            "{}：已执行，替换 {} 个类型 / {} 条笔记（已应用 {} 个）",
            r.asset_name, r.changed, r.changed_notes, r.already
        )
    } else {
        format!(
            "{}：部分失败，计划 {} 个 / 写入成功 {} 个 / 回读失败 {} 个",
            r.asset_name,
            r.changed,
            r.written,
            r.failed.len()
        )
    };
    if let Some(b) = &r.backup_id {
        line.push_str(&format!("，备份 {b}"));
    }
    if let Some(s) = &r.sync {
        line.push_str(if s.ok {
            "，已自动同步"
        } else {
            "，自动同步失败"
        });
    }
    anki::write_log("笔记样式替换", &r.scope_label, r.written as i64, &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(id: i64, name: &str, css: &str, sheet: bool) -> TypeInfo {
        TypeInfo {
            id,
            name: name.into(),
            css: css.into(),
            has_sheet_template: sheet,
            q_sheet: sheet,
            a_sheet: sheet,
            fields: vec![],
            templates: vec![],
        }
    }

    #[test]
    fn plan_keeps_only_types_with_scope_notes_and_marks_changed() {
        let types = vec![
            ty(1, "1_paper-sheet_问答", "old-css", true),
            ty(2, "2_paper-sheet_选择", "target", true),
            ty(3, "Zettelkasten-卡片", "old", false),
            ty(4, "空类型", "old", false),
        ];
        let mut sc = ScopeData::default();
        sc.totals_by_mid.insert(1, 10);
        sc.totals_by_mid.insert(2, 5);
        sc.totals_by_mid.insert(3, 2);
        sc.in_scope_by_mid.insert(1, 4);
        sc.in_scope_by_mid.insert(2, 5);
        sc.in_scope_by_mid.insert(3, 2);
        sc.outside_notes_by_mid.insert(1, 6);
        sc.outside_cards_by_mid.insert(1, 7);
        let plan = plan_types(&types, &sc, "target", false, false);
        assert_eq!(plan.len(), 3);
        let p1 = plan.iter().find(|p| p.name == "1_paper-sheet_问答").unwrap();
        assert!(p1.changed && p1.paper_family && p1.template_ok);
        assert_eq!(p1.scope_notes, 4);
        assert_eq!(p1.outside_notes, 6);
        assert_eq!(p1.outside_cards, 7);
        let p2 = plan.iter().find(|p| p.name == "2_paper-sheet_选择").unwrap();
        assert!(!p2.changed);
        let p3 = plan.iter().find(|p| p.name == "Zettelkasten-卡片").unwrap();
        assert!(!p3.paper_family && p3.group == "Zettelkasten" && !p3.template_ok);
    }

    #[test]
    fn plan_marks_template_changes_for_delete_button() {
        let mut t = ty(1, "paper-sheet", "target", true);
        t.templates = vec![(0, "Card 1".into(), "{{Q}}".into(), "{{A}}".into())];
        let mut sc = ScopeData::default();
        sc.totals_by_mid.insert(1, 3);
        sc.in_scope_by_mid.insert(1, 3);
        sc.is_all = true;
        // 开关关闭且模板干净 → 无需变更
        let p0 = plan_types(&[t.clone()], &sc, "target", true, false);
        assert!(!p0[0].changed && !p0[0].template_changed);
        // 开关打开 → CSS 已一致但模板需注入
        let p1 = plan_types(&[t.clone()], &sc, "target", true, true);
        assert!(p1[0].changed && p1[0].template_changed && !p1[0].css_changed);
        let desired = p1[0].desired_templates.as_ref().unwrap();
        assert!(desired[0].2.contains(crate::styles::quick_delete::MARKER_START));
        // 已注入 → 不再变化（幂等）
        let mut t2 = ty(1, "paper-sheet", "target", true);
        t2.templates = vec![(
            0,
            "Card 1".into(),
            "{{Q}}".into(),
            crate::styles::quick_delete::inject_delete_block("{{A}}"),
        )];
        let p2 = plan_types(&[t2.clone()], &sc, "target", true, true);
        assert!(!p2[0].changed);
        // 关闭开关 → 清理模板
        let p3 = plan_types(&[t2], &sc, "target", true, false);
        assert!(p3[0].changed && p3[0].template_changed);
        assert_eq!(p3[0].desired_templates.as_ref().unwrap()[0].2, "{{A}}");
    }

    #[test]
    fn scope_label_formats() {
        let mut sc = ScopeData::default();
        sc.is_all = true;
        assert_eq!(scope_label(&sc), "全库（全部牌组）");
        let mut sc = ScopeData::default();
        sc.top_names = vec!["A".into(), "B".into()];
        sc.matched_deck_count = 5;
        assert!(scope_label(&sc).contains("含子牌组，共 5 个牌组"));
    }
}