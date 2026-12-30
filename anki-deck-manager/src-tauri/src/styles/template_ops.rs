//! 历史类型模板统一的执行层：干跑方案（含样卡预览）、模板备份、写入（AnkiConnect）、回读校验、回滚。

use crate::anki;
use crate::collection;
use crate::styles::apply::now_string;
use crate::styles::assets;
use crate::styles::detect::{self, TypeInfo};
use crate::styles::hash;
use crate::styles::scope::{self, ScopeReq};
use crate::styles::template_fix::{self, AdaptedTemplate, TemplatePlan};
use crate::styles::tweak;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

pub fn backups_root() -> PathBuf {
    anki::backup_root().join("style-template-backups")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TplBackupItem {
    pub name: String,
    pub templates: Vec<AdaptedTemplate>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TplBackupPayload {
    pub schema: u32,
    pub created_at: String,
    pub items: Vec<TplBackupItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TplBackupMeta {
    pub id: String,
    pub created_at: String,
    pub notetypes: usize,
    pub notes: i64,
    pub dir: String,
    #[serde(default)]
    pub restored_at: Option<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 单个类型的模板统一干跑方案。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeTemplatePlan {
    pub mid: i64,
    pub name: String,
    pub note_count: i64,
    pub group: &'static str,
    pub fields: Vec<String>,
    pub is_cloze: bool,
    pub needs_confirm: bool,
    pub note: String,
    pub action: &'static str,
    pub css_is_target: bool,
    pub css_md5: String,
    pub q_sheet: bool,
    pub a_sheet: bool,
    pub mapping: template_fix::FieldMapping,
    pub templates: Vec<AdaptedTemplate>,
    /// 样本笔记（第一条）：字段值，用于预览
    pub sample: Vec<String>,
    /// 简化预览（替换前 / 替换后），取第一个模板
    pub preview_before_q: String,
    pub preview_before_a: String,
    pub preview_after_q: String,
    pub preview_after_a: String,
}

/// 依据快照里的类型、笔记数与目标 CSS，生成所有「需要统一模板 / 字段引用了不存在字段」的类型方案。
pub fn build_plan(
    conn: &rusqlite::Connection,
    types: &[TypeInfo],
    totals: &HashMap<i64, i64>,
    target_css: &str,
) -> Result<Vec<TypeTemplatePlan>, String> {
    build_plan_ext(conn, types, totals, target_css, false)
}

/// 同 [`build_plan`]，但 `include_empty=true` 时也纳入「无笔记的历史类型」（一键替换可选联动统一空历史类型模板）。
pub fn build_plan_ext(
    conn: &rusqlite::Connection,
    types: &[TypeInfo],
    totals: &HashMap<i64, i64>,
    target_css: &str,
    include_empty: bool,
) -> Result<Vec<TypeTemplatePlan>, String> {
    let mut out = Vec::new();
    for t in types {
        let notes = totals.get(&t.id).copied().unwrap_or(0);
        if notes <= 0 && !include_empty {
            continue;
        }
        let missing = t.missing_template_fields();
        let needs_template = t.template_needs_fix();
        if !needs_template && missing.is_empty() {
            continue;
        }
        let plan: TemplatePlan =
            template_fix::adapt_templates(&t.name, &t.fields, &t.templates);
        // 取一条样本笔记字段值（空历史类型没有样本）
        let sample: Vec<String> = if notes > 0 {
            conn.query_row(
                "SELECT flds FROM notes WHERE mid = ?1 LIMIT 1",
                rusqlite::params![t.id],
                |r| r.get::<_, String>(0),
            )
            .map(|s| s.split('\u{1f}').map(|x| x.to_string()).collect())
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        let (bq, ba, aq, aa) = if let Some(first) = t.templates.first() {
            let (bq, ba) = template_fix::preview_render(&first.2, &first.3, &t.fields, &sample);
            let (aq, aa) = template_fix::preview_render(
                &plan.templates[0].after_qfmt,
                &plan.templates[0].after_afmt,
                &t.fields,
                &sample,
            );
            (bq, ba, aq, aa)
        } else {
            (String::new(), String::new(), String::new(), String::new())
        };
        let mut note = plan.note.clone();
        if !missing.is_empty() {
            note.push_str(&format!(
                "；模板引用了不存在的字段：{}（生成后将隐藏这些块）",
                missing.join("、")
            ));
        }
        let css_is_target = t.css == target_css;
        out.push(TypeTemplatePlan {
            mid: t.id,
            name: t.name.clone(),
            note_count: notes,
            group: detect::other_group(&t.name),
            fields: t.fields.clone(),
            is_cloze: plan.is_cloze,
            needs_confirm: plan.needs_confirm || !needs_template,
            note,
            action: plan.action,
            css_is_target,
            css_md5: hash::md5_hex(t.css.as_bytes()),
            q_sheet: t.q_sheet,
            a_sheet: t.a_sheet,
            mapping: plan.mapping.clone(),
            templates: plan.templates.clone(),
            sample,
            preview_before_q: bq,
            preview_before_a: ba,
            preview_after_q: aq,
            preview_after_a: aa,
        });
    }
    out.sort_by(|a, b| b.note_count.cmp(&a.note_count));
    Ok(out)
}

/// 一键替换「同时统一历史模板」的只读预览摘要。
#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HistTplSummary {
    /// 无笔记且模板不含 sheet 的历史类型总数
    pub empty_types: usize,
    /// 其中可自动适配（无需人工确认）的空历史类型数
    pub eligible_empty: usize,
    pub eligible_empty_names: Vec<String>,
    /// 需人工确认、不随一键替换改动的空历史类型数
    pub needs_confirm_empty: usize,
    /// 有笔记且模板不含 sheet、可自动适配的类型数（B 桶）
    pub with_notes_eligible: usize,
    pub with_notes_names: Vec<String>,
    pub with_notes_notes: i64,
}

impl HistTplSummary {
    pub fn total_eligible(&self) -> usize {
        self.eligible_empty + self.with_notes_eligible
    }
}

/// 判断一个模板方案是否可随一键替换自动执行：adapt-template 且无需人工确认且有模板变化。
pub fn plan_is_auto_eligible(p: &TypeTemplatePlan) -> bool {
    p.action == "adapt-template" && !p.needs_confirm && p.templates.iter().any(|t| t.changed)
}

/// 汇总「一键替换可联动统一的历史模板」（含空历史类型，只读）。
pub fn hist_template_summary(
    conn: &rusqlite::Connection,
    types: &[TypeInfo],
    totals: &HashMap<i64, i64>,
    target_css: &str,
) -> Result<HistTplSummary, String> {
    let plans = build_plan_ext(conn, types, totals, target_css, true)?;
    let mut out = HistTplSummary::default();
    for p in &plans {
        if p.note_count <= 0 {
            out.empty_types += 1;
            if plan_is_auto_eligible(p) {
                out.eligible_empty += 1;
                if out.eligible_empty_names.len() < 12 {
                    out.eligible_empty_names.push(p.name.clone());
                }
            } else {
                out.needs_confirm_empty += 1;
            }
        } else if plan_is_auto_eligible(p) {
            out.with_notes_eligible += 1;
            out.with_notes_notes += p.note_count;
            if out.with_notes_names.len() < 12 {
                out.with_notes_names.push(p.name.clone());
            }
        }
    }
    Ok(out)
}

/// 当前「配置后的默认样式」目标（默认资产 + 已保存微调）。
pub fn current_target() -> Result<(String, String, String), String> {
    let settings = anki::load_settings();
    let asset_id = settings
        .default_style_asset_id
        .as_deref()
        .filter(|id| assets::exists(id))
        .map(|s| s.to_string())
        .unwrap_or_else(|| assets::default_id().to_string());
    let base = assets::base_css(&asset_id)?;
    let doc = settings
        .style_tweaks
        .get(&asset_id)
        .map(tweak::doc_from_value)
        .unwrap_or_default();
    let compat_on = crate::styles::compat::applies_to(&settings, &asset_id);
    let rendered = tweak::render_effective_with_kinds(&asset_id, base, &doc.params, &doc.kind_params, compat_on);
    Ok((asset_id, rendered.css, rendered.md5))
}

/// 干跑命令：返回目标信息 + 逐类型方案（不写入任何东西）。
pub fn dry_run() -> Result<Value, String> {
    let (asset_id, target_css, target_md5) = current_target()?;
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let plans = build_plan(&snap.conn, &types, &sc.totals_by_mid, &target_css)?;
    let scm: i64 = snap.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default();
    drop(snap);
    Ok(dry_run_json(&asset_id, &target_css, &target_md5, scm, plans, types.len()))
}

pub(crate) fn dry_run_json(
    asset_id: &str,
    target_css: &str,
    target_md5: &str,
    scm: i64,
    plans: Vec<TypeTemplatePlan>,
    total_types: usize,
) -> Value {
    let change_types = plans.iter().filter(|p| p.action == "adapt-template" && !p.needs_confirm).count();
    let confirm_types = plans.iter().filter(|p| p.needs_confirm).count();
    let change_notes: i64 = plans
        .iter()
        .filter(|p| p.action == "adapt-template" && !p.needs_confirm)
        .map(|p| p.note_count)
        .sum();
    json!({
        "targetAssetId": asset_id,
        "targetMd5": target_md5,
        "targetCss": target_css,
        "scm": scm,
        "snapshotAt": now_string(),
        "plans": plans,
        "changeTypes": change_types,
        "changeNotes": change_notes,
        "confirmTypes": confirm_types,
        "totalTypes": total_types,
    })
}

fn model_templates_value(templates: &[(String, String, String)]) -> Value {
    let mut map = serde_json::Map::new();
    for (tname, q, a) in templates {
        map.insert(tname.clone(), json!({ "Front": q, "Back": a }));
    }
    Value::Object(map)
}

pub(crate) fn model_templates_action(
    name: &str,
    templates: &[(String, String, String)],
) -> (String, Value) {
    (
        "updateModelTemplates".to_string(),
        json!({ "model": { "name": name, "templates": model_templates_value(templates) } }),
    )
}

pub(crate) fn model_css_action(name: &str, css: &str) -> (String, Value) {
    (
        "updateModelStyling".to_string(),
        json!({ "model": { "name": name, "css": css } }),
    )
}

/// 批量写模板：先用 AnkiConnect multi 按 20 个一包发送，失败项单独重试（最多 2 次尝试、间隔 250ms）。
/// 返回 `name -> 最终错误`，map 为空表示全部成功。
pub(crate) async fn write_templates_batch(
    items: &[(String, Vec<(String, String, String)>)],
) -> HashMap<String, String> {
    let mut errs: HashMap<String, String> = HashMap::new();
    if items.is_empty() {
        return errs;
    }
    let calls: Vec<(String, Value)> = items
        .iter()
        .map(|(n, t)| model_templates_action(n, t))
        .collect();
    let results = anki::ac_multi_idempotent(&calls).await;
    for ((name, _), res) in items.iter().zip(results.into_iter()) {
        if let Err(e) = res {
            errs.insert(name.clone(), e);
        }
    }
    // 仅对 multi 返回失败的少数类型做逐项重试，不重发已成功的类型。
    let retry_items: Vec<&(String, Vec<(String, String, String)>)> =
        items.iter().filter(|(n, _)| errs.contains_key(n)).collect();
    for (name, tpls) in retry_items {
        let mut last_err = errs.remove(name.as_str()).unwrap_or_default();
        let mut ok = false;
        for attempt in 0..2 {
            match update_model_templates(name, tpls).await {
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
            errs.insert(name.clone(), last_err);
        }
    }
    errs
}

/// 批量写 CSS：multi 优先 + 逐项重试；`repair_empty_names` 中的空类型若因模板不合法被拒，
/// 保留原有的「自动适配双卡模板后再写 CSS」修复逻辑。
pub(crate) async fn write_css_batch(
    items: &[(String, String)],
    repair_empty_names: &std::collections::HashSet<String>,
) -> HashMap<String, String> {
    let mut errs: HashMap<String, String> = HashMap::new();
    if items.is_empty() {
        return errs;
    }
    let actions: Vec<(String, Value)> = items
        .iter()
        .map(|(n, css)| model_css_action(n, css))
        .collect();
    let results = anki::ac_multi_idempotent(&actions).await;
    for ((name, _), res) in items.iter().zip(results.into_iter()) {
        if let Err(e) = res {
            errs.insert(name.clone(), e);
        }
    }
    let retry_items: Vec<(String, String)> =
        items.iter().filter(|(n, _)| errs.contains_key(n)).cloned().collect();
    for (name, css) in retry_items {
        let mut last_err = errs.remove(&name).unwrap_or_default();
        let mut ok = false;
        for attempt in 0..2 {
            match update_model_css(&name, &css).await {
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
        if !ok && repair_empty_names.contains(&name) && (last_err.contains("内容模板") || last_err.contains("模板")) {
            match repair_invalid_empty_template(&name, &css).await {
                Ok(_) => {
                    ok = true;
                    last_err.clear();
                }
                Err(e) => last_err = format!("{last_err}；自动修复模板失败：{e}"),
            }
        }
        if !ok {
            errs.insert(name, last_err);
        }
    }
    errs
}

pub async fn update_model_templates(name: &str, templates: &[(String, String, String)]) -> Result<(), String> {
    // templates: [(模板名, qfmt, afmt)]
    // 本机 AnkiConnect（新版）legacy 适配层使用 Front/Back 键接收模板内容
    let mut map = serde_json::Map::new();
    for (tname, q, a) in templates {
        map.insert(tname.clone(), json!({ "Front": q, "Back": a }));
    }
    anki::ac(
        "updateModelTemplates",
        json!({ "model": { "name": name, "templates": Value::Object(map) } }),
    )
    .await
    .map(|_| ())
}

async fn update_model_css(name: &str, css: &str) -> Result<(), String> {
    anki::ac(
        "updateModelStyling",
        json!({ "model": { "name": name, "css": css } }),
    )
    .await
    .map(|_| ())
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TemplateApplyReq {
    /// 是否同时同步（默认 true）
    #[serde(default = "default_true")]
    pub sync_after: bool,
    /// 仅处理指定类型名（为空 = 全部可自动适配类型）
    #[serde(default)]
    pub only_names: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateApplyResult {
    pub planned_types: usize,
    pub planned_notes: i64,
    pub updated_types: usize,
    pub css_fixed_types: usize,
    pub backup_id: Option<String>,
    pub backup_dir: Option<String>,
    pub anki_backup: Option<String>,
    pub anki_backup_error: Option<String>,
    pub verify_ok: usize,
    pub verify_mismatch: Vec<String>,
    pub failed: Vec<Value>,
    pub sync_requested: bool,
    pub sync: Option<Value>,
    pub sync_skipped_reason: Option<String>,
    pub scm_before: i64,
    pub scm_after: i64,
    pub scm_unchanged: bool,
    pub duration_ms: u64,
    pub applied_at: String,
}

/// 执行模板统一：备份 → 写入模板（+必要时校正 CSS）→ 回读校验 → 同步。
pub async fn apply(req: &TemplateApplyReq) -> Result<TemplateApplyResult, String> {
    let t0 = std::time::Instant::now();
    let applied_at = now_string();
    let (asset_id, target_css, _target_md5) = current_target()?;
    let settings = anki::load_settings();
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let scm_before: i64 = snap.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default();
    let plans_all = build_plan(&snap.conn, &types, &sc.totals_by_mid, &target_css)?;
    drop(snap);
    let planned: Vec<&TypeTemplatePlan> = plans_all
        .iter()
        .filter(|p| p.action == "adapt-template" && p.templates.iter().any(|t| t.changed))
        .filter(|p| req.only_names.is_empty() || req.only_names.iter().any(|n| n == &p.name))
        // needs_confirm（字段未识别）默认不自动改；仅当显式点选该类型名时才允许
        .filter(|p| !p.needs_confirm || req.only_names.iter().any(|n| n == &p.name))
        .collect();
    if planned.is_empty() {
        return Err("没有需要统一模板的历史类型（可能已全部是双卡结构）".into());
    }
    let planned_notes: i64 = planned.iter().map(|p| p.note_count).sum();

    // 1) 确认运行中的 Anki 有这些类型
    let registry = crate::styles::apply::live_registry()
        .await
        .map_err(|e| format!("无法连接运行中的 Anki（AnkiConnect）：{e}。请确认 Anki 已启动并安装 AnkiConnect"))?;
    let missing: Vec<String> = planned
        .iter()
        .filter(|p| !registry.contains_key(&p.name))
        .map(|p| p.name.clone())
        .collect();
    if !missing.is_empty() {
        return Err(format!("以下类型在当前 Anki 中不存在（快照可能过期，请稍后重试）：{}", missing.join("、")));
    }

    // 2) 备份（App 自有模板备份 + Anki 自带备份）
    let items: Vec<TplBackupItem> = planned
        .iter()
        .map(|p| TplBackupItem { name: p.name.clone(), templates: p.templates.clone() })
        .collect();
    let meta = create_template_backup(items, planned_notes)?;
    let mut anki_backup = None;
    let mut anki_backup_error = None;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup_label = format!("AnkiHub-模板统一前-{}-{}", asset_id, stamp);
    let snapshot_dir = std::path::Path::new(&meta.dir).join("anki-collection");
    match anki::create_anki_backup(&backup_label, &snapshot_dir).await {
        Ok(s) => anki_backup = Some(s),
        Err(e) => anki_backup_error = Some(format!("Anki 自带备份创建失败（不影响模板备份）：{e}")),
    }
    let keep = settings.style_backup_keep_count.max(1) as usize;
    prune_template_backups(keep);

    // 3) 写入模板（multi 批量 + 失败逐项重试），再对模板成功的类型批量校正 CSS
    let tpl_items: Vec<(String, Vec<(String, String, String)>)> = planned
        .iter()
        .map(|p| {
            (
                p.name.clone(),
                p.templates.iter().map(|t| (t.name.clone(), t.after_qfmt.clone(), t.after_afmt.clone())).collect(),
            )
        })
        .collect();
    let tpl_errs = write_templates_batch(&tpl_items).await;
    let mut failed: Vec<Value> = Vec::new();
    for p in &planned {
        if let Some(e) = tpl_errs.get(&p.name) {
            failed.push(json!({ "name": p.name, "error": e }));
        }
    }
    let updated_types = planned.len() - tpl_errs.len();
    let css_fix_items: Vec<(String, String)> = planned
        .iter()
        .filter(|p| !p.css_is_target && !tpl_errs.contains_key(&p.name))
        .map(|p| (p.name.clone(), target_css.clone()))
        .collect();
    let css_errs = write_css_batch(&css_fix_items, &std::collections::HashSet::new()).await;
    for p in &planned {
        if !p.css_is_target && !tpl_errs.contains_key(&p.name) {
            if let Some(e) = css_errs.get(&p.name) {
                failed.push(json!({ "name": p.name, "error": format!("模板已更新，但 CSS 校正失败：{e}") }));
            }
        }
    }
    let css_fixed_types = css_fix_items.len() - css_errs.len();
    let total = planned.len();

    // 4) 回读校验（强制新快照 + 主动失效缓存，绝不读写入前的缓存快照）
    collection::invalidate_snapshot_cache();
    let snap2 = tauri::async_runtime::spawn_blocking(collection::snapshot_fresh)
        .await
        .map_err(|e| e.to_string())??;
    let after_types = scope::load_type_infos(&snap2.conn)?;
    let (scm_after, _n, _c): (i64, i64, i64) = (
        snap2.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default(),
        snap2.conn.query_row("SELECT COUNT(*) FROM notes", [], |r| r.get::<_, i64>(0)).unwrap_or_default(),
        snap2.conn.query_row("SELECT COUNT(*) FROM cards", [], |r| r.get::<_, i64>(0)).unwrap_or_default(),
    );
    drop(snap2);
    let after_map: HashMap<&str, &TypeInfo> = after_types.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut mismatched: Vec<String> = Vec::new();
    for p in &planned {
        match after_map.get(p.name.as_str()) {
            Some(t) if t.q_sheet && t.a_sheet && t.css == target_css => {}
            Some(t) if t.q_sheet && t.a_sheet => mismatched.push(format!("{}（模板已统一，但 CSS 与目标不一致）", p.name)),
            _ => mismatched.push(p.name.clone()),
        }
    }
    let verify_ok = total.saturating_sub(mismatched.len());
    let all_ok = failed.is_empty() && mismatched.is_empty();

    // 5) 同步
    let mut sync = None;
    let mut sync_skipped_reason = None;
    if req.sync_after && all_ok {
        match anki::sync_via_ankiconnect().await {
            Ok(v) => sync = Some(json!({ "ok": true, "message": v.get("message").and_then(|m| m.as_str()).unwrap_or("Anki 同步完成") })),
            Err(e) => sync = Some(json!({ "ok": false, "message": e })),
        }
    } else if !all_ok {
        sync_skipped_reason = Some("存在失败类型，未触发同步".into());
    } else if !req.sync_after {
        sync_skipped_reason = Some("已按设置跳过自动同步".into());
    }

    let result = TemplateApplyResult {
        planned_types: total,
        planned_notes,
        updated_types,
        css_fixed_types,
        backup_id: Some(meta.id.clone()),
        backup_dir: Some(meta.dir.clone()),
        anki_backup,
        anki_backup_error,
        verify_ok,
        verify_mismatch: mismatched,
        failed,
        sync_requested: req.sync_after,
        sync,
        sync_skipped_reason,
        scm_before,
        scm_after,
        scm_unchanged: scm_after == scm_before,
        duration_ms: t0.elapsed().as_millis() as u64,
        applied_at,
    };
    let line = if all_ok {
        format!("已统一 {} 个类型的模板（{} 条笔记，模板备份 {}）", updated_types, planned_notes, meta.id)
    } else {
        format!("模板统一部分失败：计划 {} 个 / 成功 {} 个 / 回读不一致 {}", total, updated_types, verify_ok)
    };
    anki::write_log("历史模板统一", "全库", updated_types as i64, &line);
    Ok(result)
}

/// 修复「空类型模板不合法（多个模板完全相同，Anki 拒绝写入 CSS）」：按字段适配为双卡结构（重复模板自动改为反向），再写入目标 CSS。
pub async fn repair_invalid_empty_template(name: &str, target_css: &str) -> Result<Vec<String>, String> {
    let fields_val = anki::ac("modelFieldNames", json!({ "modelName": name }))
        .await
        .map_err(|e| format!("读取字段失败：{e}"))?;
    let fields: Vec<String> = fields_val
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let tpl_val = anki::ac("modelTemplates", json!({ "modelName": name }))
        .await
        .map_err(|e| format!("读取模板失败：{e}"))?;
    let mut templates: Vec<(i64, String, String, String)> = Vec::new();
    if let Some(obj) = tpl_val.as_object() {
        for (i, (tname, v)) in obj.iter().enumerate() {
            let q = v.get("Front").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let a = v.get("Back").and_then(|x| x.as_str()).unwrap_or("").to_string();
            templates.push((i as i64, tname.clone(), q, a));
        }
    }
    if templates.is_empty() {
        return Err("该类型没有模板".into());
    }
    let plan = template_fix::adapt_templates(name, &fields, &templates);
    if plan.needs_confirm {
        return Err(format!("模板自动适配需人工确认：{}", plan.note));
    }
    let tpls: Vec<(String, String, String)> = plan
        .templates
        .iter()
        .map(|t| (t.name.clone(), t.after_qfmt.clone(), t.after_afmt.clone()))
        .collect();
    update_model_templates(name, &tpls).await?;
    update_model_css(name, target_css).await?;
    Ok(plan.templates.iter().map(|t| t.name.clone()).collect())
}

// ---------------------------------------------------------------- 备份 / 回滚

pub fn create_template_backup(items: Vec<TplBackupItem>, notes: i64) -> Result<TplBackupMeta, String> {
    let root = backups_root();
    fs::create_dir_all(&root).map_err(|e| format!("创建模板备份目录失败：{e}"))?;
    let now = chrono::Local::now();
    let id = format!("{}-{:04x}", now.format("%Y%m%d-%H%M%S"), (now.timestamp_subsec_nanos() / 1000) & 0xffff);
    let dir = root.join(&id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建模板备份目录失败：{e}"))?;
    let created_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let notetypes = items.len();
    let payload = TplBackupPayload { schema: 1, created_at: created_at.clone(), items };
    let meta = TplBackupMeta {
        id: id.clone(),
        created_at,
        notetypes,
        notes,
        dir: dir.to_string_lossy().to_string(),
        restored_at: None,
    };
    fs::write(dir.join("templates-backup.json"), serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?)
        .map_err(|e| format!("写入模板备份失败：{e}"))?;
    fs::write(dir.join("meta.json"), serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?)
        .map_err(|e| format!("写入模板备份元信息失败：{e}"))?;
    Ok(meta)
}

pub fn list_template_backups() -> Vec<TplBackupMeta> {
    let root = backups_root();
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&root) else { return out };
    for e in rd.flatten() {
        let p = e.path().join("meta.json");
        if let Ok(s) = fs::read_to_string(p) {
            if let Ok(m) = serde_json::from_str::<TplBackupMeta>(&s) {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

pub fn prune_template_backups(keep: usize) -> usize {
    let list = list_template_backups();
    let mut pruned = 0;
    for m in list.into_iter().skip(keep.max(1)) {
        if fs::remove_dir_all(&m.dir).is_ok() {
            pruned += 1;
        }
    }
    pruned
}

fn read_backup_payload(id: &str) -> Result<TplBackupPayload, String> {
    if !valid_id(id) {
        return Err("备份 id 非法".into());
    }
    let p = backups_root().join(id).join("templates-backup.json");
    let s = fs::read_to_string(&p).map_err(|e| format!("读取模板备份失败（{}）：{e}", p.display()))?;
    serde_json::from_str(&s).map_err(|e| format!("解析模板备份失败：{e}"))
}

pub fn rollback_preview(id: &str) -> Result<Value, String> {
    let payload = read_backup_payload(id)?;
    let items: Vec<Value> = payload
        .items
        .iter()
        .map(|it| {
            json!({
                "name": it.name,
                "templateCount": it.templates.len(),
                "templateNames": it.templates.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                "changed": it.templates.iter().any(|t| t.changed),
            })
        })
        .collect();
    Ok(json!({
        "backupId": id,
        "createdAt": payload.created_at,
        "notetypes": payload.items.len(),
        "items": items,
    }))
}

/// 回滚模板统一：把备份里的「改前模板」写回 Anki，并回读校验。
pub async fn rollback(id: &str, sync_after: bool) -> Result<Value, String> {
    let payload = read_backup_payload(id)?;
    let registry = crate::styles::apply::live_registry()
        .await
        .map_err(|e| format!("无法连接运行中的 Anki（AnkiConnect）：{e}"))?;
    let mut failed: Vec<Value> = Vec::new();
    let mut write_items: Vec<(String, Vec<(String, String, String)>)> = Vec::new();
    for it in &payload.items {
        if !registry.contains_key(&it.name) {
            failed.push(json!({ "name": it.name, "error": "当前 Anki 中不存在该类型" }));
            continue;
        }
        let tpls: Vec<(String, String, String)> = it
            .templates
            .iter()
            .map(|t| (t.name.clone(), t.before_qfmt.clone(), t.before_afmt.clone()))
            .collect();
        write_items.push((it.name.clone(), tpls));
    }
    let errs = write_templates_batch(&write_items).await;
    for (name, e) in &errs {
        failed.push(json!({ "name": name, "error": e }));
    }
    let restored = write_items.len().saturating_sub(errs.len());
    // 回读校验（全新快照）
    collection::invalidate_snapshot_cache();
    let snap = tauri::async_runtime::spawn_blocking(collection::snapshot_fresh)
        .await
        .map_err(|e| e.to_string())??;
    let after_types = scope::load_type_infos(&snap.conn)?;
    drop(snap);
    let after_map: HashMap<&str, &TypeInfo> = after_types.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut mismatched: Vec<String> = Vec::new();
    for it in &payload.items {
        let Some(t) = after_map.get(it.name.as_str()) else {
            continue;
        };
        for bt in &it.templates {
            let cur = t.templates.iter().find(|(_, n, _, _)| n == &bt.name);
            match cur {
                Some((_, _, q, a)) if q == &bt.before_qfmt && a == &bt.before_afmt => {}
                _ => {
                    mismatched.push(format!("{} / {}", it.name, bt.name));
                    break;
                }
            }
        }
    }
    let mut sync = None;
    if sync_after && failed.is_empty() && mismatched.is_empty() {
        match anki::sync_via_ankiconnect().await {
            Ok(v) => sync = Some(json!({ "ok": true, "message": v.get("message").and_then(|m| m.as_str()).unwrap_or("Anki 同步完成") })),
            Err(e) => sync = Some(json!({ "ok": false, "message": e })),
        }
    }
    // 标记 restoredAt
    if let Ok(mp) = fs::read_to_string(backups_root().join(id).join("meta.json")) {
        if let Ok(mut m) = serde_json::from_str::<TplBackupMeta>(&mp) {
            m.restored_at = Some(now_string());
            let _ = fs::write(backups_root().join(id).join("meta.json"), serde_json::to_string_pretty(&m).unwrap_or_default());
        }
    }
    anki::write_log("历史模板回滚", "全库", restored as i64, &format!("已回滚 {} 个类型模板（备份 {id}）", restored));
    Ok(json!({
        "backupId": id,
        "planned": payload.items.len(),
        "restored": restored,
        "failed": failed,
        "verifyMismatch": mismatched,
        "sync": sync,
    }))
}

/// 给测试/前端用：列出模板备份。
pub fn backups_view() -> Value {
    let settings = anki::load_settings();
    json!({
        "keepCount": settings.style_backup_keep_count,
        "backups": list_template_backups(),
    })
}
#[cfg(test)]
mod tests {
    /// 对真实本机集合执行：① 全库 CSS 统一（含 55 个无笔记历史类型）② 历史模板统一（2 个 MarginNote 类型）→ 复检。
    #[test]
    #[ignore]
    fn real_apply_all() {
        use super::*;
        use serde_json::json;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        // ① CSS 全库统一（带已保存微调参数）
        let settings = anki::load_settings();
        let tweak_val = settings
            .style_tweaks
            .get("paper-sheet-v2")
            .and_then(|v| v.get("params"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let req = crate::styles::apply::ApplyReq {
            asset_id: "paper-sheet-v2".into(),
            tweak: tweak_val,
            kind_tweaks: None,
            scope: None,
            sync_after: true,
            allow_template_risk: false,
            compat_layer: None,
            unify_historical_templates: None,
        };
        let r1 = rt.block_on(crate::styles::apply::execute(None, &req)).expect("style apply");
        let _ = std::fs::write("/tmp/style-apply-real.json", serde_json::to_string_pretty(&r1).unwrap());
        println!(
            "STYLE_APPLY changed={} written={} notes={} failed={} verify={}/{} sync={:?} backup={:?}",
            r1.changed, r1.written, r1.changed_notes, r1.failed.len(), r1.verify_ok, r1.verify_checked,
            r1.sync.as_ref().map(|s| (s.ok, s.message.clone())), r1.backup_id
        );
        // ② 模板统一
        let r2 = rt
            .block_on(super::apply(&TemplateApplyReq { sync_after: true, only_names: vec![] }))
            .expect("template apply");
        let _ = std::fs::write("/tmp/template-apply-real.json", serde_json::to_string_pretty(&r2).unwrap());
        println!(
            "TPL_APPLY planned={}/{} updated={} verify={} mismatch={:?} failed={:?} backup={:?} ankiBackup={:?} sync={:?}",
            r2.updated_types, r2.planned_types, r2.updated_types, r2.verify_ok, r2.verify_mismatch, r2.failed,
            r2.backup_id, r2.anki_backup, r2.sync
        );
        // ③ 复检
        let inv = crate::styles::commands::inventory_inner().expect("inventory");
        println!(
            "AFTER INV unified={}/{} pending={}/{} nonSheet={}/{} cssTarget={} noNoteNonTarget={}",
            inv["unifiedTypes"], inv["unifiedNotes"], inv["pendingTypes"], inv["pendingNotes"],
            inv["nonSheetTypeCount"], inv["nonSheetNoteCount"], inv["css"]["target"], inv["noNoteTypesNonTarget"]
        );
    }

    /// 真实库回滚演练：回滚模板统一备份 → 复检模板恢复为改前原文 → 再执行一次模板统一 → 复检归零。
    #[test]
    #[ignore]
    fn real_rollback_roundtrip() {
        use super::*;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let res: Value = serde_json::from_str(&std::fs::read_to_string("/tmp/template-apply-real.json").unwrap()).unwrap();
        let backup_id = res["backupId"].as_str().expect("backupId").to_string();
        let preview = rollback_preview(&backup_id).expect("preview");
        println!("RB_PREVIEW backup={} notetypes={} items={:?}", backup_id, preview["notetypes"], preview["items"]);
        let rb = rt.block_on(rollback(&backup_id, false)).expect("rollback");
        println!("RB restored={} planned={} failed={} mismatch={}", rb["restored"], rb["planned"], rb["failed"], rb["verifyMismatch"]);
        // 回滚后应重新出现 2 个待统一类型
        let plan_after_rb = dry_run().expect("dry_run");
        println!("RB_DONE changeTypes={} changeNotes={}", plan_after_rb["changeTypes"], plan_after_rb["changeNotes"]);
        // 再次执行模板统一，恢复最终统一状态
        let r2 = rt.block_on(apply(&TemplateApplyReq { sync_after: true, only_names: vec![] })).expect("re-apply");
        println!("REAPPLY updated={}/{} verifyOk={} mismatch={:?} failed={:?} backup={:?}", r2.updated_types, r2.planned_types, r2.verify_ok, r2.verify_mismatch, r2.failed, r2.backup_id);
        let inv = crate::styles::commands::inventory_inner().expect("inventory");
        println!("FINAL unified={}/{} pending={} nonSheet={} noNoteNonTarget={}", inv["unifiedTypes"], inv["unifiedNotes"], inv["pendingTypes"], inv["nonSheetTypeCount"], inv["noNoteTypesNonTarget"]);
    }

    /// 对真实本机集合验证盘点 / 模拟 / 审计命令（只读）。
    #[test]
    #[ignore]
    fn real_commands_dump() {
        use crate::styles::commands;
        let inv = commands::inventory_inner().expect("inventory");
        let _ = std::fs::write("/tmp/style-inventory.json", serde_json::to_string_pretty(&inv).unwrap());
        println!(
            "INV totalTypes={} typesWithNotes={} noNoteTypes={} nonTargetNoNote={} unified={}/{} pending={}/{} nonSheet={}/{} css={}",
            inv["totalTypes"], inv["typesWithNotes"], inv["noNoteTypes"], inv["noNoteTypesNonTarget"],
            inv["unifiedTypes"], inv["unifiedNotes"], inv["pendingTypes"], inv["pendingNotes"],
            inv["nonSheetTypeCount"], inv["nonSheetNoteCount"], inv["css"]
        );
        let sim = commands::simulate_inner("paper-sheet-v2".into(), None, None).expect("simulate");
        let _ = std::fs::write("/tmp/style-simulate.json", serde_json::to_string_pretty(&sim).unwrap());
        println!(
            "SIM changeTypes={} changeNotes={} alreadyTypes={} alreadyNotes={} selectedTypes={} selectedNotes={} alreadyNonSheet={} templateRisk={} drift={} lastApply={} familyFp={}",
            sim["changeTypes"], sim["changeNotes"], sim["alreadyTypes"], sim["alreadyNotes"], sim["selectedTypes"], sim["selectedNotes"],
            sim["alreadyNonSheet"], sim["templateRisk"], sim["driftDetected"], sim["lastApply"], sim["currentFamilyFp"]
        );
        let aud = commands::audit_inner().expect("audit");
        let _ = std::fs::write("/tmp/style-audit.json", serde_json::to_string_pretty(&aud).unwrap());
        println!("AUDIT buckets={} cTypes={}", aud["buckets"], aud["cTypes"].as_array().map(|a| a.len()).unwrap_or(0));
    }

    /// 对真实本机集合做模板统一干跑（只读），输出完整 JSON 到 /tmp/template-plan.json 供验收。
    #[test]
    #[ignore]
    fn real_dry_run_dump() {
        let v = super::dry_run().expect("dry_run");
        let _ = std::fs::write("/tmp/template-plan.json", serde_json::to_string_pretty(&v).unwrap());
        let plans = v["plans"].as_array().cloned().unwrap_or_default();
        println!(
            "target={:?} md5={:?} plans={} changeTypes={} changeNotes={} confirmTypes={}",
            v["targetAssetId"], v["targetMd5"], plans.len(), v["changeTypes"], v["changeNotes"], v["confirmTypes"]
        );
        for p in &plans {
            println!(
                "-- {} | notes={} action={} confirm={} q={} a={} cssTarget={} | {}",
                p["name"], p["noteCount"], p["action"], p["needsConfirm"], p["qSheet"], p["aSheet"], p["cssIsTarget"], p["note"]
            );
            for t in p["templates"].as_array().cloned().unwrap_or_default() {
                println!("   [{}] changed={}\n     Q: {}\n     A: {}", t["name"], t["changed"], t["afterQfmt"], t["afterAfmt"]);
            }
        }
    }
}
