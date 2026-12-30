//! 「笔记样式」对外 Tauri 命令：样式库、默认资产、微调、库内盘点、替换模拟、
//! 真实卡片抽样、执行替换、备份与回滚、备份保留份数。

use crate::anki;
use crate::collection;
use crate::styles::apply::{self, ApplyReq, ApplyResult, PlannedType};
use crate::styles::backup;
use crate::styles::compat;
use crate::styles::detect::{self, TypeInfo};
use crate::styles::legacy;
use crate::styles::hash;
use crate::styles::rollback::{self, RollbackReq, RollbackResult};
use crate::styles::scope::{self, ScopeData, ScopeReq};
use crate::styles::template_ops::{self, TemplateApplyReq};
use crate::styles::tweak::{self, RenderedCss, TweakDoc, TweakParams};
use crate::styles::assets;
use chrono::TimeZone;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub(crate) fn effective_default(settings: &anki::AppSettings) -> (String, &'static str) {
    if let Some(id) = settings.default_style_asset_id.as_deref() {
        if assets::exists(id) {
            return (id.to_string(), "user");
        }
    }
    (assets::default_id().to_string(), "manifest")
}

fn saved_doc(settings: &anki::AppSettings, asset_id: &str) -> TweakDoc {
    settings
        .style_tweaks
        .get(asset_id)
        .map(tweak::doc_from_value)
        .unwrap_or_default()
}

fn saved_params(settings: &anki::AppSettings, asset_id: &str) -> TweakParams {
    saved_doc(settings, asset_id).params
}

fn saved_kind_params(settings: &anki::AppSettings, asset_id: &str) -> BTreeMap<String, TweakParams> {
    saved_doc(settings, asset_id).kind_params
}

/// 解析单题型参数：显式传入 JSON 对象（含 `{}`）时按传入值；未传或为 null 时读取已保存值。
fn resolve_kind_params(asset_id: &str, kind_params: Option<&Value>) -> Result<BTreeMap<String, TweakParams>, String> {
    match kind_params {
        Some(v) if v.is_object() => tweak::normalize_kind_map(v),
        _ => {
            let settings = anki::load_settings();
            Ok(saved_kind_params(&settings, asset_id))
        }
    }
}

fn resolve_params(asset_id: &str, params: Option<&Value>) -> Result<(TweakParams, TweakDocOption), String> {
    let settings = anki::load_settings();
    match params {
        Some(v) if !v.is_null() => {
            let p = tweak::normalize(v)?;
            Ok((p, TweakDocOption::Explicit))
        }
        _ => Ok((saved_params(&settings, asset_id), TweakDocOption::Saved)),
    }
}

enum TweakDocOption {
    Explicit,
    Saved,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TweakView {
    asset_id: String,
    params: TweakParams,
    kind_params: BTreeMap<String, TweakParams>,
    defaults: Value,
    updated_at: Option<String>,
    rendered: RenderedCss,
    /// 参数 schema（分组 / 控件 / 范围 / 默认 / 枚举），前端据此动态渲染控件与预设
    schema: Value,
}

fn tweak_view(asset_id: &str) -> Result<TweakView, String> {
    let base = assets::base_css(asset_id)?;
    let settings = anki::load_settings();
    let doc = saved_doc(&settings, asset_id);
    let compat_on = compat::applies_to(&settings, asset_id);
    let rendered = tweak::render_effective_with_kinds(asset_id, base, &doc.params, &doc.kind_params, compat_on);
    Ok(TweakView {
        asset_id: asset_id.to_string(),
        params: doc.params,
        kind_params: doc.kind_params,
        defaults: tweak::defaults_json(),
        updated_at: doc.updated_at,
        rendered,
        schema: tweak::schema(),
    })
}

// ---------------------------------------------------------------- 样式库

#[tauri::command]
pub fn style_catalog() -> Result<Value, String> {
    assets::verify_manifest()?;
    let settings = anki::load_settings();
    let (eff, _src) = effective_default(&settings);
    let tweaks: Value = settings
        .style_tweaks
        .iter()
        .map(|(k, v)| {
            let d = tweak::doc_from_value(v);
            (
                k.clone(),
                json!({
                    "params": d.params,
                    "kindParams": d.kind_params,
                    "updatedAt": d.updated_at,
                    "customized": !d.params.is_empty() || !d.kind_params.is_empty(),
                }),
            )
        })
        .collect::<serde_json::Map<String, Value>>()
        .into();
    Ok(json!({
        "schema": assets::manifest().schema,
        "defaultAssetId": eff,
        "manifestDefaultAssetId": assets::default_id(),
        "assets": assets::manifest().assets,
        "tweaks": tweaks,
        "keepCount": settings.style_backup_keep_count,
        "tweakDefaults": tweak::defaults_json(),
        "tweakSchema": tweak::schema(),
        "compat": compat_view(&settings),
    }))
}

pub(crate) fn compat_view(settings: &anki::AppSettings) -> Value {
    let s = compat::setting(settings);
    let (eff, _) = effective_default(settings);
    json!({
        "enabled": s.enabled,
        "version": compat::COMPAT_VERSION,
        "configuredVersion": s.version,
        "chars": compat::compat_css().chars().count(),
        "md5": compat::css_md5(),
        "appliesTo": eff,
        "applies": compat::applies_to(settings, &eff),
    })
}

/// 读取历史兼容层设置与当前是否生效。
#[tauri::command]
pub fn style_compat_get() -> Result<Value, String> {
    let settings = anki::load_settings();
    Ok(compat_view(&settings))
}

/// 开启/关闭历史兼容层（只改设置，不写库；下次一键替换生效；关闭后盘点会把全库标记为待替换）。
#[tauri::command]
pub fn style_compat_set(enabled: bool) -> Result<Value, String> {
    let mut settings = anki::load_settings();
    compat::set_enabled(&mut settings, enabled);
    anki::save_settings(&settings)?;
    Ok(compat_view(&settings))
}

/// 只读扫描历史笔记（候选历史类型中的历史形态命中数），供「一键替换」展示修复范围。
#[tauri::command]
pub async fn style_legacy_scan() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let settings = anki::load_settings();
        let enabled = compat::is_enabled(&settings);
        match legacy::scan_cached(enabled) {
            Ok(s) => serde_json::to_value(s).map_err(|e| e.to_string()),
            Err(e) => Err(e),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn style_set_default_asset(asset_id: String) -> Result<Value, String> {
    assets::get(&asset_id)?;
    let mut settings = anki::load_settings();
    settings.default_style_asset_id = Some(asset_id.clone());
    anki::save_settings(&settings)?;
    Ok(json!({ "ok": true, "defaultAssetId": asset_id }))
}

// ---------------------------------------------------------------- 渲染与微调

#[tauri::command]
pub fn style_read_css(
    asset_id: String,
    params: Option<Value>,
    kind_params: Option<Value>,
) -> Result<RenderedCss, String> {
    assets::get(&asset_id)?;
    let base = assets::base_css(&asset_id)?;
    let settings = anki::load_settings();
    let compat_on = compat::applies_to(&settings, &asset_id);
    let p = match params.as_ref().filter(|v| !v.is_null()) {
        Some(v) => tweak::normalize(v)?,
        None => saved_params(&settings, &asset_id),
    };
    let kp = resolve_kind_params(&asset_id, kind_params.as_ref())?;
    Ok(tweak::render_effective_with_kinds(&asset_id, base, &p, &kp, compat_on))
}

#[tauri::command]
pub fn style_get_tweak(asset_id: String) -> Result<TweakView, String> {
    assets::get(&asset_id)?;
    tweak_view(&asset_id)
}

#[tauri::command]
pub fn style_set_tweak(asset_id: String, params: Value, kind_params: Option<Value>) -> Result<TweakView, String> {
    assets::get(&asset_id)?;
    let p = tweak::normalize(&params)?;
    let mut settings = anki::load_settings();
    // 未显式传 kindParams 时保留已有单题型配置（旧调用方只改全局微调不会误清）。
    let kp = match kind_params.as_ref().filter(|v| !v.is_null()) {
        Some(v) => tweak::normalize_kind_map(v)?,
        None => saved_kind_params(&settings, &asset_id),
    };
    let doc = TweakDoc {
        params: p,
        kind_params: kp,
        updated_at: Some(apply::now_string()),
    };
    settings
        .style_tweaks
        .insert(asset_id.clone(), tweak::doc_to_value(&doc));
    anki::save_settings(&settings)?;
    tweak_view(&asset_id)
}

#[tauri::command]
pub fn style_reset_tweak(asset_id: String) -> Result<TweakView, String> {
    assets::get(&asset_id)?;
    let mut settings = anki::load_settings();
    settings.style_tweaks.remove(&asset_id);
    anki::save_settings(&settings)?;
    tweak_view(&asset_id)
}

// ---------------------------------------------------------------- 库内盘点

#[tauri::command]
pub async fn style_inventory() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(inventory_inner)
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn inventory_inner() -> Result<Value, String> {
    let settings = anki::load_settings();
    let (eff, src) = effective_default(&settings);
    let base = assets::base_css(&eff)?;
    let tparams = saved_params(&settings, &eff);
    let kparams = saved_kind_params(&settings, &eff);
    let rendered = tweak::render_effective_with_kinds(&eff, base, &tparams, &kparams, compat::applies_to(&settings, &eff));
    let target_css = rendered.css.as_str();
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc_all = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let scm: i64 = snap
        .conn
        .query_row("SELECT scm FROM col", [], |r| r.get(0))
        .unwrap_or_default();
    let notes_count = notes_count_value(&snap.conn);
    let cards_count = cards_count_value(&snap.conn);
    let deck_count = scope::load_decks(&snap.conn).map(|d| d.len()).unwrap_or(0);
    drop(snap);

    const CSS_KEYS: [&str; 6] = [
        "target",
        "paper-sheet-v2",
        "paper-sheet-compact-v1",
        "paper-sheet-standard",
        "legacyTweak",
        "other",
    ];
    let mut css_counts: HashMap<&'static str, (usize, i64)> = HashMap::new();
    let mut paper_types = 0usize;
    let mut paper_notes = 0i64;
    let mut other_groups: HashMap<&'static str, (usize, i64)> = HashMap::new();
    let mut other_types: Vec<Value> = Vec::new();
    let mut non_sheet_types: Vec<Value> = Vec::new();
    let mut non_sheet_notes = 0i64;
    let mut missing_field_types: Vec<Value> = Vec::new();
    let mut types_with_notes = 0usize;
    let mut no_note_types = 0usize;
    let mut no_note_target = 0usize;
    let mut unified_types = 0usize;
    let mut unified_notes = 0i64;
    let mut pending_types = 0usize;
    let mut pending_notes = 0i64;
    let mut pending_list: Vec<Value> = Vec::new();
    for t in &types {
        let notes = sc_all.totals_by_mid.get(&t.id).copied().unwrap_or(0);
        let is_target = t.css == target_css;
        if notes <= 0 {
            no_note_types += 1;
            if is_target {
                no_note_target += 1;
            }
            continue;
        }
        types_with_notes += 1;
        let prof = detect::css_profile(&t.css);
        let bucket: &'static str = if is_target {
            "target"
        } else {
            match prof.variant {
                detect::CssVariant::Base | detect::CssVariant::Tweak => match prof.asset.as_deref() {
                    Some("paper-sheet-v2") => "paper-sheet-v2",
                    Some("paper-sheet-compact-v1") => "paper-sheet-compact-v1",
                    Some("paper-sheet-standard") => "paper-sheet-standard",
                    _ => "other",
                },
                detect::CssVariant::LegacyTweak => "legacyTweak",
                detect::CssVariant::Other => "other",
            }
        };
        let e = css_counts.entry(bucket).or_insert((0, 0));
        e.0 += 1;
        e.1 += notes;
        let family = detect::is_paper_family(&t.name, t.has_sheet_template);
        if family {
            paper_types += 1;
            paper_notes += notes;
        } else {
            let g = detect::other_group(&t.name);
            let ge = other_groups.entry(g).or_insert((0, 0));
            ge.0 += 1;
            ge.1 += notes;
            other_types.push(json!({
                "name": t.name, "noteCount": notes, "group": g,
                "cssFingerprint": prof.asset.clone().unwrap_or_else(|| "other".into()),
                "cssVariant": prof.variant.as_str(),
                "cssIsTarget": is_target,
                "templateOk": t.has_sheet_template,
                "qSheet": t.q_sheet, "aSheet": t.a_sheet,
            }));
        }
        let template_ok = t.q_sheet && t.a_sheet;
        if !template_ok {
            non_sheet_notes += notes;
            non_sheet_types.push(json!({
                "name": t.name, "noteCount": notes, "group": detect::other_group(&t.name),
                "family": family, "cssIsTarget": is_target,
                "qSheet": t.q_sheet, "aSheet": t.a_sheet,
                "fields": t.fields,
                "templateCount": t.templates.len(),
            }));
        }
        let missing = t.missing_template_fields();
        if !missing.is_empty() {
            missing_field_types.push(json!({
                "name": t.name, "noteCount": notes, "missing": missing,
            }));
        }
        let mut reasons: Vec<&str> = Vec::new();
        if !is_target {
            reasons.push("css");
        }
        if !template_ok {
            reasons.push("template");
        }
        if !reasons.is_empty() {
            pending_types += 1;
            pending_notes += notes;
            pending_list.push(json!({
                "name": t.name, "noteCount": notes, "reasons": reasons,
                "group": detect::other_group(&t.name), "family": family,
            }));
        } else {
            unified_types += 1;
            unified_notes += notes;
        }
    }
    other_types.sort_by(|a, b| {
        b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0))
    });
    let other_type_count = other_types.len();
    other_types.truncate(60);
    non_sheet_types.sort_by(|a, b| {
        b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0))
    });
    pending_list.sort_by(|a, b| {
        b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0))
    });
    let mut groups: Vec<Value> = other_groups
        .into_iter()
        .map(|(k, (c, n))| json!({ "label": k, "typeCount": c, "noteCount": n }))
        .collect();
    groups.sort_by(|a, b| b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0)));
    let mut css_obj = serde_json::Map::new();
    for k in CSS_KEYS {
        let (c, n) = css_counts.get(k).copied().unwrap_or((0, 0));
        // 兼容旧前端：paper-sheet-v2 同时暴露 v2Base 计数
        css_obj.insert(k.to_string(), json!({ "typeCount": c, "noteCount": n }));
    }
    Ok(json!({
        "defaultAssetId": eff,
        "defaultSource": src,
        "keepCount": settings.style_backup_keep_count,
        "totalTypes": types.len(),
        "typesWithNotes": types_with_notes,
        "totalNotes": notes_count.max(sc_all.totals_by_mid.values().sum::<i64>()),
        "totalCards": cards_count,
        "deckCount": deck_count,
        "scm": scm,
        "snapshotAt": apply::now_string(),
        "targetAssetId": eff,
        "targetMd5": rendered.md5,
        "targetChars": rendered.chars,
        "tweakOverridden": rendered.overridden,
        "paperTypes": paper_types,
        "paperNotes": paper_notes,
        "otherTypeCount": other_type_count,
        "otherGroups": groups,
        "otherTypes": other_types,
        "unifiedTypes": unified_types,
        "unifiedNotes": unified_notes,
        "pendingTypes": pending_types,
        "pendingNotes": pending_notes,
        "pendingTypesList": pending_list,
        "nonSheetTypeCount": non_sheet_types.len(),
        "nonSheetNoteCount": non_sheet_notes,
        "nonSheetTypes": non_sheet_types,
        "missingFieldTypes": missing_field_types,
        "noNoteTypes": no_note_types,
        "noNoteTypesTarget": no_note_target,
        "noNoteTypesNonTarget": no_note_types - no_note_target,
        "css": Value::Object(css_obj),
        "compat": compat_view(&settings),
        "lastApply": settings.last_style_apply,
    }))
}

fn notes_count_value(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM notes", [], |r| r.get::<_, i64>(0))
        .unwrap_or_default()
}

fn cards_count_value(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM cards", [], |r| r.get::<_, i64>(0))
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 替换模拟

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewType {
    name: String,
    note_count: i64,
    total_notes: i64,
    outside_notes: i64,
    template_ok: bool,
    paper_family: bool,
    group: &'static str,
}

fn preview_of(p: &PlannedType) -> PreviewType {
    PreviewType {
        name: p.name.clone(),
        note_count: p.scope_notes,
        total_notes: p.total_notes,
        outside_notes: p.outside_notes,
        template_ok: p.template_ok,
        paper_family: p.paper_family,
        group: p.group,
    }
}

#[tauri::command]
pub async fn style_simulate(asset_id: String, params: Option<Value>, scope: Option<ScopeReq>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || simulate_inner(asset_id, params, scope))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn simulate_inner(asset_id: String, params: Option<Value>, scope: Option<ScopeReq>) -> Result<Value, String> {
    let asset = assets::get(&asset_id)?;
    let base = assets::base_css(&asset_id)?;
    let (tparams, _src) = resolve_params(&asset_id, params.as_ref())?;
    let kparams = resolve_kind_params(&asset_id, None)?;
    let settings0 = anki::load_settings();
    let compat_on = compat::applies_to(&settings0, &asset_id);
    let rendered = tweak::render_effective_with_kinds(&asset_id, base, &tparams, &kparams, compat_on);
    let scope_req = scope.unwrap_or_else(ScopeReq::all);
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc: ScopeData = scope::compute_scope(&snap.conn, &scope_req)?;
    let scm: i64 = snap.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default();
    let col_mod: i64 = snap.conn.query_row("SELECT mod FROM col", [], |r| r.get(0)).unwrap_or_default();
    // 历史模板联动预览（只读）：可随一键替换统一的历史模板（空历史类型 + 有笔记 B 桶）
    let hist_templates = template_ops::hist_template_summary(&snap.conn, &types, &sc.totals_by_mid, &rendered.css)
        .unwrap_or_default();
    drop(snap);

    let delete_button_on = tparams.show_delete_button == Some(true);
    let plan = apply::plan_types(&types, &sc, &rendered.css, scope_req.include_empty_types, delete_button_on);
    let changed: Vec<&PlannedType> = plan.iter().filter(|p| p.changed).collect();
    let css_change_types = plan.iter().filter(|p| p.css_changed).count();
    let template_change_types = plan.iter().filter(|p| p.template_changed).count();
    let already: Vec<&PlannedType> = plan.iter().filter(|p| !p.changed).collect();
    let selected_notes: i64 = plan.iter().map(|p| p.scope_notes).sum();
    let change_notes: i64 = changed.iter().map(|p| p.scope_notes).sum();
    let already_notes: i64 = already.iter().map(|p| p.scope_notes).sum();
    let non_paper: Vec<&PlannedType> = plan.iter().filter(|p| !p.paper_family).collect();
    let non_paper_types = non_paper.len();
    let non_paper_notes: i64 = non_paper.iter().map(|p| p.scope_notes).sum();

    let cross: Vec<&PlannedType> = changed.iter().copied().filter(|p| p.outside_notes > 0).collect();
    let cross_deck = json!({
        "typeCount": cross.len(),
        "typeNames": cross.iter().take(12).map(|p| p.name.clone()).collect::<Vec<_>>(),
        "noteCount": cross.iter().map(|p| p.scope_notes).sum::<i64>(),
        "outsideNotes": cross.iter().map(|p| p.outside_notes).sum::<i64>(),
        "outsideCards": cross.iter().map(|p| p.outside_cards).sum::<i64>(),
    });
    // 模板风险只针对「有笔记」的类型：无笔记历史类型只统一 CSS，不呈现卡片，无需风险确认
    let risk: Vec<&PlannedType> = changed.iter().copied().filter(|p| !p.template_ok && p.scope_notes > 0).collect();
    let template_risk = json!({
        "typeCount": risk.len(),
        "noteCount": risk.iter().map(|p| p.scope_notes).sum::<i64>(),
        "typeNames": risk.iter().take(12).map(|p| p.name.clone()).collect::<Vec<_>>(),
    });

    // 变更分组：paper-sheet 家族 + 各非家族分组
    let mut groups_map: HashMap<&'static str, (usize, i64)> = HashMap::new();
    for p in &changed {
        let label = if p.paper_family { "paper-sheet 家族" } else { p.group };
        let e = groups_map.entry(label).or_insert((0, 0));
        e.0 += 1;
        e.1 += p.scope_notes;
    }
    let mut groups: Vec<Value> = groups_map
        .into_iter()
        .map(|(label, (c, n))| json!({ "label": label, "typeCount": c, "noteCount": n }))
        .collect();
    groups.sort_by(|a, b| b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0)));

    let mut preview_changes: Vec<&PlannedType> = changed.clone();
    preview_changes.sort_by(|a, b| b.scope_notes.cmp(&a.scope_notes));
    let preview_changes: Vec<PreviewType> = preview_changes.iter().take(8).map(|p| preview_of(p)).collect();
    let mut preview_already: Vec<&PlannedType> = already.clone();
    preview_already.sort_by(|a, b| b.scope_notes.cmp(&a.scope_notes));
    // 已是一致但模板不含 sheet 的排在前面，方便用户直接看到“没替换掉”的那批
    preview_already.sort_by_key(|p| if p.template_ok { 1 } else { 0 });
    let preview_already: Vec<PreviewType> = preview_already.iter().take(8).map(|p| preview_of(p)).collect();

    // 已等于目标样式、但模板仍不含 sheet 容器的类型（B 桶）：不阻止替换，但必须如实提示
    let mut already_non_sheet: Vec<&PlannedType> = already
        .iter()
        .copied()
        .filter(|p| !p.template_ok && p.scope_notes > 0)
        .collect();
    already_non_sheet.sort_by(|a, b| b.scope_notes.cmp(&a.scope_notes));
    let already_non_sheet_json = json!({
        "typeCount": already_non_sheet.len(),
        "noteCount": already_non_sheet.iter().map(|p| p.scope_notes).sum::<i64>(),
        "typeNames": already_non_sheet.iter().take(12).map(|p| p.name.clone()).collect::<Vec<_>>(),
        "types": already_non_sheet.iter().take(30).map(|p| json!({
            "name": p.name, "noteCount": p.scope_notes, "group": p.group,
        })).collect::<Vec<_>>(),
    });

    let snapshot_at = chrono::Local
        .timestamp_millis_opt(col_mod)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| apply::now_string());
    let settings = settings0;
    let (eff, _) = effective_default(&settings);
    let last_apply = settings.last_style_apply.clone();
    let drift_detected = changed.iter().any(|p| p.scope_notes > 0) && last_apply.is_some();

    // 漂移原因分桶（仅统计有笔记的待替换类型）
    let type_by_name: HashMap<&str, &TypeInfo> = types.iter().map(|t| (t.name.as_str(), t)).collect();
    let (mut d_old_t, mut d_old_n, mut d_tweak_t, mut d_tweak_n, mut d_other_t, mut d_other_n) = (0usize, 0i64, 0usize, 0i64, 0usize, 0i64);
    for p in changed.iter().filter(|p| p.scope_notes > 0) {
        let Some(t) = type_by_name.get(p.name.as_str()) else { continue };
        let prof = detect::css_profile(&t.css);
        match prof.variant {
            detect::CssVariant::LegacyTweak => {
                d_old_t += 1;
                d_old_n += p.scope_notes;
            }
            detect::CssVariant::Tweak if prof.asset.as_deref() == Some(asset_id.as_str()) => {
                d_tweak_t += 1;
                d_tweak_n += p.scope_notes;
            }
            _ => {
                d_other_t += 1;
                d_other_n += p.scope_notes;
            }
        }
    }
    let drift_reasons = json!({
        "oldDerived": { "typeCount": d_old_t, "noteCount": d_old_n },
        "tweakDiff": { "typeCount": d_tweak_t, "noteCount": d_tweak_n },
        "other": { "typeCount": d_other_t, "noteCount": d_other_n },
    });

    // 历史笔记只读扫描（仅全库范围计算，结果带缓存）
    let legacy_scan = if scope_req.is_all() {
        legacy::scan_cached(compat::is_enabled(&settings)).ok()
    } else {
        None
    };

    // 「库内当前样式」基准：盘点中 paper-sheet 家族（有笔记）里按笔记数占比最大的 CSS 原文。
    // 仅用于「模拟对比」的「替换前」参照，不参与替换决策。
    let mut cur_map: HashMap<&'static str, (usize, i64, String)> = HashMap::new();
    for t in &types {
        if !detect::is_paper_family(&t.name, t.has_sheet_template) {
            continue;
        }
        let notes = sc.totals_by_mid.get(&t.id).copied().unwrap_or(0);
        if notes <= 0 {
            continue;
        }
        let prof = detect::css_profile(&t.css);
        let fp: &'static str = match prof.variant {
            detect::CssVariant::Base | detect::CssVariant::Tweak => match prof.asset.as_deref() {
                Some("paper-sheet-v2") => "paper-sheet-v2",
                Some("paper-sheet-compact-v1") => "paper-sheet-compact-v1",
                Some("paper-sheet-standard") => "paper-sheet-standard",
                _ => "other",
            },
            detect::CssVariant::LegacyTweak => "legacyTweak",
            detect::CssVariant::Other => "other",
        };
        let e = cur_map.entry(fp).or_insert((0, 0, t.css.clone()));
        e.0 += 1;
        e.1 += notes;
    }
    let cur_best = cur_map
        .into_iter()
        .max_by(|a, b| a.1 .1.cmp(&b.1 .1).then(a.1 .0.cmp(&b.1 .0)));
    let (cur_fp, cur_types, cur_notes, cur_css) = match cur_best {
        Some((fp, (tc, nc, css))) => (fp, tc, nc, css),
        None => ("other", 0usize, 0i64, String::new()),
    };

    Ok(json!({
        "assetId": asset.id,
        "assetName": asset.name,
        "assetShortName": asset.short_name,
        "assetVersion": asset.version,
        "tweakParams": tparams,
        "tweakOverridden": rendered.overridden,
        "baseChars": asset.chars,
        "baseMd5": asset.md5,
        "baseSha1_8": asset.sha1_8,
        "targetChars": rendered.chars,
        "targetMd5": rendered.md5,
        "targetSha1_8": rendered.sha1_8,
        "targetCss": rendered.css,
        "scopeLabel": apply::scope_label(&sc),
        "scopeIsAll": sc.is_all,
        "scopeDeckNames": sc.top_names,
        "scopeDeckCount": sc.matched_deck_count,
        "scopeNotesTotal": sc.scope_notes_total,
        "totalTypes": types.len(),
        "selectedTypes": plan.len(),
        "selectedNotes": selected_notes,
        "changeTypes": changed.len(),
        "changeNotes": change_notes,
        "cssChangeTypes": css_change_types,
        "templateChangeTypes": template_change_types,
        "deleteButtonOn": delete_button_on,
        "alreadyTypes": already.len(),
        "alreadyNotes": already_notes,
        "nonPaperTypes": non_paper_types,
        "nonPaperNotes": non_paper_notes,
        "crossDeck": cross_deck,
        "templateRisk": template_risk,
        "alreadyNonSheet": already_non_sheet_json,
        "includeEmptyTypes": scope_req.include_empty_types,
        "lastApply": last_apply,
        "driftDetected": drift_detected,
        "groups": groups,
        "previewChanges": preview_changes,
        "previewAlready": preview_already,
        "emptyScope": plan.is_empty(),
        "scm": scm,
        "snapshotAt": snapshot_at,
        "defaultAssetId": eff,
        "keepCount": settings.style_backup_keep_count,
        // 「库内当前样式」基准（模拟对比区的「替换前」参照之一）
        "currentFamilyFp": cur_fp,
        "currentFamilyTypes": cur_types,
        "currentFamilyNotes": cur_notes,
        "currentFamilyCss": cur_css,
        // 历史兼容层（有效样式追加段）与历史笔记修复范围
        "compat": {
            "enabled": rendered.compat,
            "version": rendered.compat_version,
            "chars": rendered.compat_chars,
            "md5": compat::css_md5(),
            "setting": compat_view(&settings),
        },
        "compatCss": rendered.compat_css,
        "driftReasons": drift_reasons,
        "legacy": legacy_scan,
        "legacyTemplates": hist_templates,
    }))
}

// ---------------------------------------------------------------- 真实卡片抽样

#[tauri::command]
pub async fn style_real_card_sample(
    asset_id: String,
    params: Option<Value>,
    notetype: Option<String>,
) -> Result<Value, String> {
    assets::get(&asset_id)?;
    let base = assets::base_css(&asset_id)?;
    let (tp, _s) = resolve_params(&asset_id, params.as_ref())?;
    let kp = resolve_kind_params(&asset_id, None)?;
    let settings_s = anki::load_settings();
    let rendered = tweak::render_effective_with_kinds(&asset_id, base, &tp, &kp, compat::applies_to(&settings_s, &asset_id));

    // 1) 快照里找一个有卡片的 paper-sheet 类型作为默认抽样对象，并用 SQL 直接 LIMIT 1 抽一张样卡 ID
    //    （旧实现用 findCards 把该类型全部卡片 ID 拉回来再取第一张，大类型会传输数万 ID）。
    let notetype_clone = notetype.clone();
    let (t, sample_cid) = tauri::async_runtime::spawn_blocking(move || -> Result<(TypeInfo, i64), String> {
        let snap = collection::snapshot()?;
        let types = scope::load_type_infos(&snap.conn)?;
        let sc_all = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
        let pick_type: Option<TypeInfo> = match &notetype_clone {
            Some(n) if !n.trim().is_empty() => types.iter().find(|t| t.name == n.trim()).cloned(),
            _ => {
                let mut cands: Vec<&TypeInfo> = types
                    .iter()
                    .filter(|t| {
                        t.has_sheet_template
                            && sc_all.totals_by_mid.get(&t.id).copied().unwrap_or(0) > 0
                    })
                    .collect();
                cands.sort_by_key(|t| if t.name.contains("问答") { 0 } else { 1 });
                cands.first().cloned().cloned()
            }
        };
        let Some(t) = pick_type else {
            return Err("没有找到可用于抽样的 paper-sheet 笔记类型（库为空或尚未统一样式）".into());
        };
        let cid: Option<i64> = snap
            .conn
            .query_row(
                "SELECT c.id FROM cards c JOIN notes n ON n.id = c.nid WHERE n.mid = ?1 ORDER BY c.id LIMIT 1",
                rusqlite::params![t.id],
                |r| r.get(0),
            )
            .ok();
        let cid = cid.ok_or_else(|| format!("类型「{}」当前没有卡片可供抽样", t.name))?;
        Ok((t, cid))
    })
    .await
    .map_err(|e| e.to_string())??;

    // 2) 用 AnkiConnect 取这张真实卡片渲染后的题面/答案
    let cards: Vec<i64> = vec![sample_cid];
    let info = anki::ac("cardsInfo", json!({ "cards": [sample_cid] })).await?;
    let card = info
        .as_array()
        .and_then(|a| a.first())
        .cloned()
        .ok_or_else(|| "AnkiConnect cardsInfo 返回为空".to_string())?;
    let question = card.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let answer = card.get("answer").and_then(|v| v.as_str()).unwrap_or("").to_string();
    // 预览用：把卡片里引用的本地媒体文件内联为 data URI，保证 iframe 预览能显示配图
    let question = inline_media(&question).await;
    let answer = inline_media(&answer).await;
    let model = card
        .get("modelName")
        .and_then(|v| v.as_str())
        .unwrap_or(&t.name)
        .to_string();
    let delete_button_on = tp.show_delete_button == Some(true);
    let answer_after = if delete_button_on {
        format!("{}{}", answer, crate::styles::quick_delete::DELETE_BUTTON_HTML)
    } else {
        answer.clone()
    };
    Ok(json!({
        "notetype": model,
        "notetypeId": t.id,
        "cardId": cards[0],
        "question": question,
        "answer": answer,
        "answerAfter": answer_after,
        "deleteButtonOn": delete_button_on,
        "css": rendered.css,
        "beforeCss": t.css,
        "cssMd5": rendered.md5,
        "cssChars": rendered.chars,
        "tweakOverridden": rendered.overridden,
        "templateOk": t.has_sheet_template,
        "note": "来自 AnkiConnect cardsInfo 的真实卡片题面/答案（未替换当前样式）",
    }))
}

// ---------------------------------------------------------------- 按题型抽样真实卡片（只读）

/// 去掉 AnkiConnect 返回片段里内嵌的 `<style>` 与 `<script>`，避免预览样式重复或与外层注入冲突。
fn clean_card_fragment(html: &str) -> String {
    static STYLE_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SCRIPT_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let style_re = STYLE_RE.get_or_init(|| regex::Regex::new(r"(?is)<style\b[^>]*>.*?</style>").unwrap());
    let script_re = SCRIPT_RE.get_or_init(|| regex::Regex::new(r"(?is)<script\b[^>]*>.*?</script>").unwrap());
    let s = style_re.replace_all(html, "");
    script_re.replace_all(&s, "").to_string()
}

fn kind_search_queries(kind: &str) -> Vec<(&'static str, bool)> {
    // (Anki 搜索式, 是否天然带该题型标记)
    match kind {
        "qa" => vec![("\"typetag type-qa\"", true)],
        "mcq" => vec![("\"typetag type-mcq\"", true)],
        "judge" => vec![("\"typetag type-judge\"", true)],
        "cloze" => vec![("\"typetag type-cloze\"", true), ("\"{{c1::\"", false)],
        "code" => vec![("\"typetag type-code\"", true)],
        // 库内暂无 type-rich 时，回退到真实富内容笔记（表格 / 小标题），由前端预览作用域标记为 rich。
        "rich" => vec![("\"typetag type-rich\"", true), ("\"<table\"", false), ("\"<h3\"", false)],
        _ => vec![],
    }
}

/// 从候选卡片 ID 里挑 1 个未排除的样本：按全列表均匀取位，避免总抽到同一个笔记类型。
fn pick_diverse_id(ids: &[i64], exclude: &[i64]) -> Option<i64> {
    if ids.is_empty() {
        return None;
    }
    let n = ids.len();
    for step in 0..12usize {
        let idx = ((n.saturating_sub(1)) * step) / 11;
        let id = ids[idx];
        if !exclude.contains(&id) {
            return Some(id);
        }
    }
    ids.iter().copied().find(|id| !exclude.contains(id))
}

/// 按题型从 Anki 抽取真实笔记（默认 6 类各 1 张，单次 cardsInfo 最多 6 个 ID）。
/// 只读接口：不修改卡片、笔记类型或样式。
#[tauri::command]
pub async fn style_kind_card_samples(
    kind: Option<String>,
    exclude_ids: Option<Vec<i64>>,
) -> Result<Value, String> {
    let requested: Vec<&str> = match kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) if tweak::is_kind_id(k) => vec![k],
        Some(k) => return Err(format!("不支持的题型标识：{k}")),
        None => tweak::KIND_IDS.to_vec(),
    };
    let exclude = exclude_ids.unwrap_or_default();
    let mut chosen: Vec<(String, i64, bool)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for k in requested {
        let mut picked: Option<(i64, bool)> = None;
        for (query, tagged) in kind_search_queries(k) {
            let v = anki::ac("findCards", json!({ "query": query })).await?;
            let ids: Vec<i64> = v
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            if let Some(id) = pick_diverse_id(&ids, &exclude) {
                picked = Some((id, tagged));
                break;
            }
        }
        match picked {
            Some((id, tagged)) => chosen.push((k.to_string(), id, tagged)),
            None => missing.push(k.to_string()),
        }
    }
    if chosen.is_empty() {
        return Ok(json!({
            "ankiOnline": true,
            "samples": {},
            "missingKinds": missing,
            "sampledAt": apply::now_string(),
        }));
    }
    let card_ids: Vec<i64> = chosen.iter().map(|(_, id, _)| *id).collect();
    let info = anki::ac("cardsInfo", json!({ "cards": card_ids })).await?;
    let arr = info.as_array().cloned().unwrap_or_default();
    let mut samples = serde_json::Map::new();
    for (k, cid, tagged) in &chosen {
        let Some(card) = arr
            .iter()
            .find(|c| c.get("cardId").and_then(Value::as_i64) == Some(*cid))
        else { continue };
        let question = inline_media(&clean_card_fragment(card.get("question").and_then(Value::as_str).unwrap_or(""))).await;
        let answer = inline_media(&clean_card_fragment(card.get("answer").and_then(Value::as_str).unwrap_or(""))).await;
        let before_css = card.get("css").and_then(Value::as_str).unwrap_or("").to_string();
        let model = card.get("modelName").and_then(Value::as_str).unwrap_or("").to_string();
        let deck = card.get("deckName").and_then(Value::as_str).unwrap_or("").to_string();
        let note = if *tagged {
            format!("真实笔记 · 来自卡片 #{cid}")
        } else if k.as_str() == "rich" {
            format!("真实富内容笔记 · 预览已标记为「综合排版」作用域（库内暂无 type-rich 徽标）")
        } else {
            format!("真实笔记（按 Anki 原生挖空识别）· 来自卡片 #{cid}")
        };
        samples.insert(k.clone(), json!({
            "kind": k,
            "cardId": cid,
            "notetype": model,
            "deckName": deck,
            "tagged": tagged,
            "question": question,
            "answer": answer,
            "beforeCss": before_css,
            "note": note,
        }));
    }
    Ok(json!({
        "ankiOnline": true,
        "samples": Value::Object(samples),
        "missingKinds": missing,
        "sampledAt": apply::now_string(),
    }))
}

/// 把 HTML 中引用的本地媒体（Anki 媒体库文件名）通过 AnkiConnect 取回并内联为 data URI。
/// 最多处理 6 张、单张 base64 不超过约 2MB；取不到或超限的原样保留（预览中显示为裂图）。
async fn inline_media(html: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"<img[^>]+src="([^"]+)""#).unwrap());
    let mut out = html.to_string();
    let mut seen: Vec<String> = Vec::new();
    for cap in re.captures_iter(html) {
        let src = cap[1].to_string();
        if seen.contains(&src) || src.starts_with("http") || src.starts_with("data:") {
            continue;
        }
        if seen.len() >= 6 {
            break;
        }
        seen.push(src);
    }
    if seen.is_empty() {
        return out;
    }
    // retrieveMediaFile 为只读幂等接口：一次 multi 批量取回全部图片，避免最多 12 次串行 HTTP 往返。
    let calls: Vec<(String, Value)> = seen
        .iter()
        .map(|src| ("retrieveMediaFile".to_string(), json!({ "filename": src })))
        .collect();
    let results = anki::ac_multi_idempotent(&calls).await;
    for (src, res) in seen.iter().zip(results.into_iter()) {
        let Ok(v) = res else { continue };
        let Some(b64) = v.as_str() else { continue };
        if b64.len() > 2_000_000 {
            continue;
        }
        let mime = match src.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "webp" => "image/webp",
            _ => "application/octet-stream",
        };
        let data = format!("data:{mime};base64,{b64}");
        out = out.replace(&format!("src=\"{src}\""), &format!("src=\"{data}\""));
    }
    out
}

// ---------------------------------------------------------------- 执行替换

#[tauri::command]
pub async fn style_apply(app: tauri::AppHandle, req: ApplyReq) -> Result<ApplyResult, String> {
    apply::execute(Some(&app), &req).await
}

// ---------------------------------------------------------------- 备份 / 回滚 / 保留份数

#[tauri::command]
pub fn style_backups() -> Result<Value, String> {
    let settings = anki::load_settings();
    Ok(json!({
        "keepCount": settings.style_backup_keep_count,
        "minKeep": anki::MIN_STYLE_BACKUP_KEEP,
        "maxKeep": anki::MAX_STYLE_BACKUP_KEEP,
        "backups": backup::list_backups(),
    }))
}

#[tauri::command]
pub async fn style_rollback_preview(backup_id: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || rollback::preview(&backup_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn style_rollback(app: tauri::AppHandle, req: RollbackReq) -> Result<RollbackResult, String> {
    rollback::execute(Some(&app), &req).await
}

#[tauri::command]
pub fn style_set_keep_count(keep: u32) -> Result<Value, String> {
    let clamped = keep.clamp(anki::MIN_STYLE_BACKUP_KEEP, anki::MAX_STYLE_BACKUP_KEEP);
    let mut settings = anki::load_settings();
    settings.style_backup_keep_count = clamped;
    anki::save_settings(&settings)?;
    let pruned = backup::prune_backups(clamped as usize);
    Ok(json!({ "keepCount": clamped, "pruned": pruned }))
}

/// 供前端/测试读取：微调参数指纹（sha1 前 8 位），用于展示“微调版本”。
#[tauri::command]
pub fn style_tweak_fingerprint(asset_id: String, params: Option<Value>) -> Result<Value, String> {
    let base = assets::base_css(&asset_id)?;
    let (p, _s) = resolve_params(&asset_id, params.as_ref())?;
    let settings = anki::load_settings();
    let kp = saved_kind_params(&settings, &asset_id);
    let r = tweak::render_effective_with_kinds(&asset_id, base, &p, &kp, compat::applies_to(&settings, &asset_id));
    Ok(json!({
        "md5": r.md5, "sha1_8": r.sha1_8, "chars": r.chars, "overridden": r.overridden,
        "compat": r.compat, "compatVersion": r.compat_version, "compatChars": r.compat_chars,
        "baseMd5": hash::md5_hex(base.as_bytes()),
    }))
}
// ---------------------------------------------------------------- 历史模板统一（B 桶）

/// 只读审计：A/B/C/D/E 五桶 + 模板未统一的类型逐条清单（干跑方案，含样卡预览，不写入）。
#[tauri::command]
pub async fn style_audit() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(audit_inner)
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn audit_inner() -> Result<Value, String> {
    let settings = anki::load_settings();
    let (eff, _src) = effective_default(&settings);
    let base = assets::base_css(&eff)?;
    let tparams = saved_params(&settings, &eff);
    let kparams = saved_kind_params(&settings, &eff);
    let rendered = tweak::render_effective_with_kinds(&eff, base, &tparams, &kparams, compat::applies_to(&settings, &eff));
    let target_css = rendered.css.as_str();
    // 只开一次快照：干跑 plans 与五桶统计共用同一份 types / scope / scm（旧实现各开一次快照重复加载）。
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let plans = template_ops::build_plan(&snap.conn, &types, &sc.totals_by_mid, target_css)?;
    let scm: i64 = snap.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default();
    drop(snap);
    let mut out = template_ops::dry_run_json(
        &eff,
        target_css,
        &rendered.md5,
        scm,
        plans,
        types.len(),
    );

    let (mut a_t, mut a_n) = (0usize, 0i64);
    let (mut b_t, mut b_n) = (0usize, 0i64);
    let (mut c_t, mut c_nt) = (0usize, 0usize);
    let (mut d_t, mut d_n) = (0usize, 0i64);
    let (mut e_t, mut e_n) = (0usize, 0i64);
    let mut c_types: Vec<Value> = Vec::new();
    let mut e_types: Vec<Value> = Vec::new();
    for t in &types {
        let notes = sc.totals_by_mid.get(&t.id).copied().unwrap_or(0);
        let is_target = t.css == target_css;
        let sheet = t.q_sheet && t.a_sheet;
        let missing = t.missing_template_fields();
        if notes <= 0 {
            c_t += 1;
            if !is_target {
                c_nt += 1;
            }
            let prof = detect::css_profile(&t.css);
            c_types.push(json!({
                "name": t.name, "fields": t.fields, "cssLen": t.css.chars().count(),
                "cssStatus": if is_target { "target".to_string() } else { prof.variant.as_str().to_string() },
                "sheet": sheet, "templateCount": t.templates.len(),
            }));
            continue;
        }
        if !is_target {
            d_t += 1;
            d_n += notes;
        }
        if !sheet {
            b_t += 1;
            b_n += notes;
        } else if !missing.is_empty() {
            e_t += 1;
            e_n += notes;
            e_types.push(json!({ "name": t.name, "noteCount": notes, "missing": missing }));
        } else if is_target {
            a_t += 1;
            a_n += notes;
        }
    }
    c_types.sort_by(|x, y| y["cssLen"].as_u64().unwrap_or(0).cmp(&x["cssLen"].as_u64().unwrap_or(0)));
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "buckets".into(),
            json!({
                "a": { "label": "已完全统一（CSS=目标 且 模板含 sheet 双卡）", "typeCount": a_t, "noteCount": a_n },
                "b": { "label": "CSS=目标 但模板不含 sheet（历史类型，需模板统一）", "typeCount": b_t, "noteCount": b_n },
                "c": { "label": "无笔记的历史类型（CSS 未统一）", "typeCount": c_t, "nonTargetTypeCount": c_nt, "noteCount": 0 },
                "d": { "label": "CSS 偏离当前默认样式", "typeCount": d_t, "noteCount": d_n },
                "e": { "label": "模板含 sheet 但引用缺失字段", "typeCount": e_t, "noteCount": e_n },
            }),
        );
        obj.insert("cTypes".into(), json!(c_types));
        obj.insert("eTypes".into(), json!(e_types));
        obj.insert("targetAssetId".into(), json!(eff));
    }
    Ok(out)
}

/// 历史模板统一：干跑方案（逐类型适配后模板 + 样卡简化预览），不写入。
#[tauri::command]
pub async fn style_template_plan() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(template_ops::dry_run)
        .await
        .map_err(|e| e.to_string())?
}

/// 历史模板统一：执行（备份 → updateModelTemplates → 回读校验 → 同步）。
#[tauri::command]
pub async fn style_template_apply(req: TemplateApplyReq) -> Result<Value, String> {
    let r = template_ops::apply(&req).await?;
    serde_json::to_value(r).map_err(|e| e.to_string())
}

/// 历史模板备份列表。
#[tauri::command]
pub fn style_template_backups() -> Result<Value, String> {
    Ok(template_ops::backups_view())
}

/// 历史模板回滚预检。
#[tauri::command]
pub fn style_template_rollback_preview(backup_id: String) -> Result<Value, String> {
    template_ops::rollback_preview(&backup_id)
}

/// 历史模板回滚。
#[tauri::command]
pub async fn style_template_rollback(backup_id: String, sync_after: Option<bool>) -> Result<Value, String> {
    template_ops::rollback(&backup_id, sync_after.unwrap_or(true)).await
}

// ---------------------------------------------------------------- 删除按钮配套插件

/// 查看「删除此卡」配套 Anki 插件（ankihub_quick_delete）安装状态。
#[tauri::command]
pub fn style_quick_delete_status() -> Value {
    crate::styles::quick_delete::addon_status()
}

/// 安装/更新「删除此卡」配套 Anki 插件到 addons21。
#[tauri::command]
pub fn style_quick_delete_install() -> Result<Value, String> {
    crate::styles::quick_delete::install_addon()
}

#[cfg(test)]
mod tests {
    /// 真实库烟测（默认忽略）：读取本机 Anki 集合快照，核对盘点与模拟口径。
    #[test]
    #[ignore = "读取本机真实 Anki 集合，仅手动烟测"]
    fn real_collection_smoke() {
        let inv = super::inventory_inner().expect("inventory");
        println!(
            "INVENTORY types={} withNotes={} notes={} cards={} decks={} paperTypes={} paperNotes={} cssV2={} cssV1={} cssStd={} cssOther={}",
            inv["totalTypes"], inv["typesWithNotes"], inv["totalNotes"], inv["totalCards"], inv["deckCount"],
            inv["paperTypes"], inv["paperNotes"],
            inv["css"]["paper-sheet-v2"]["typeCount"], inv["css"]["paper-sheet-compact-v1"]["typeCount"],
            inv["css"]["paper-sheet-standard"]["typeCount"], inv["css"]["other"]["typeCount"]
        );
        let sim = super::simulate_inner("paper-sheet-v2".into(), None, None).expect("simulate");
        println!(
            "SIMULATE(v2, all) selectedTypes={} selectedNotes={} changeTypes={} changeNotes={} alreadyTypes={} alreadyNotes={} nonPaperTypes={} nonPaperNotes={} riskTypes={} crossDeckTypes={} scopeLabel={}",
            sim["selectedTypes"], sim["selectedNotes"], sim["changeTypes"], sim["changeNotes"],
            sim["alreadyTypes"], sim["alreadyNotes"], sim["nonPaperTypes"], sim["nonPaperNotes"],
            sim["templateRisk"]["typeCount"], sim["crossDeck"]["typeCount"], sim["scopeLabel"]
        );
        println!("GROUPS={}", sim["groups"]);
        let sim_v1 = super::simulate_inner("paper-sheet-compact-v1".into(), None, None).expect("simulate v1");
        println!(
            "SIMULATE(compact-v1, all) changeTypes={} changeNotes={} alreadyTypes={}",
            sim_v1["changeTypes"], sim_v1["changeNotes"], sim_v1["alreadyTypes"]
        );
        let sim_std = super::simulate_inner("paper-sheet-standard".into(), None, None).expect("simulate std");
        println!(
            "SIMULATE(standard, all) changeTypes={} changeNotes={} alreadyTypes={}",
            sim_std["changeTypes"], sim_std["changeNotes"], sim_std["alreadyTypes"]
        );
        // 真实卡片抽样（只读，走 AnkiConnect）
        match tauri::async_runtime::block_on(super::style_real_card_sample(
            "paper-sheet-v2".into(),
            None,
            None,
        )) {
            Ok(v) => println!(
                "REAL_CARD_SAMPLE notetype={} cardId={} qChars={} aChars={} cssChars={} qHasSheet={}",
                v["notetype"],
                v["cardId"],
                v["question"].as_str().map(|s| s.len()).unwrap_or(0),
                v["answer"].as_str().map(|s| s.len()).unwrap_or(0),
                v["cssChars"],
                v["question"].as_str().map(|s| s.contains("sheet")).unwrap_or(false)
            ),
            Err(e) => println!("REAL_CARD_SAMPLE_ERR {e}"),
        }
    }

    /// 历史兼容层 / 历史笔记扫描 只读烟测（不写集合、不改设置）。
    #[test]
    #[ignore = "读取本机真实 Anki 集合，仅手动烟测（只读）"]
    fn real_collection_compat_smoke() {
        let s = super::style_compat_get().expect("compat get");
        println!("COMPAT={}", s);
        let sim = super::simulate_inner("paper-sheet-v2".into(), None, None).expect("simulate");
        println!(
            "SIM changeTypes={} changeNotes={} alreadyTypes={} alreadyNotes={} targetMd5={} compat={}",
            sim["changeTypes"], sim["changeNotes"], sim["alreadyTypes"], sim["alreadyNotes"],
            sim["targetMd5"], sim["compat"]
        );
        println!("DRIFT={}", sim["driftReasons"]);
        println!("HIST_TPL={}", sim["legacyTemplates"]);
        println!("LEGACY={}", sim["legacy"]);
        let tcss = sim["targetCss"].as_str().unwrap_or("");
        println!(
            "TARGET cssChars={} hasCompatBanner={} compatCssChars={}",
            tcss.chars().count(),
            tcss.contains("AnkiHub 历史兼容层"),
            sim["compatCss"].as_str().map(|s| s.chars().count()).unwrap_or(0)
        );
        std::fs::write("/tmp/regress/sim_target.css", tcss).ok();
        let scan = tauri::async_runtime::block_on(super::style_legacy_scan()).expect("legacy scan");
        println!("LEGACY_SCAN_MS={} affected={}", scan["elapsedMs"], scan["affectedNotes"]);
        let inv = super::inventory_inner().expect("inventory");
        println!("INV compat={} css={}", inv["compat"], inv["css"]);
    }

    /// 真实库端到端回归（默认忽略，会真实写入本机 Anki 集合并要求 Anki 运行中 + AnkiConnect）：
    /// 模拟 → 应用（样式备份 / Anki 备份 / updateModelStyling / 回读校验 / 自动同步）→ 再模拟应为 0 变更
    /// → 回滚（预检 + 恢复 + 校验）→ 再模拟应恢复为待替换 → 再次应用（留下最终生效状态）。
    /// 范围默认全库；可用环境变量 `STYLE_E2E_DECKS`（`||` 分隔牌组全名，如 `云端导办||关注项目::京通小程序`）限定牌组。
    #[test]
    #[ignore = "会真实写入本机 Anki 集合，仅手动端到端回归"]
    fn real_collection_apply_rollback() {
        use crate::styles::apply::{self, ApplyReq};
        use crate::styles::rollback::{self, RollbackReq};
        use crate::styles::scope::ScopeReq;
        let raw = std::env::var("STYLE_E2E_DECKS").unwrap_or_default();
        let decks: Vec<String> = raw.split("||").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let scope = if decks.is_empty() {
            None
        } else {
            Some(ScopeReq { mode: Some("decks".into()), deck_ids: vec![], deck_names: decks, include_empty_types: true })
        };
        let asset = "paper-sheet-v2".to_string();
        let sim = super::simulate_inner(asset.clone(), None, scope.clone()).expect("simulate");
        println!(
            "E2E_SIMULATE selectedTypes={} selectedNotes={} changeTypes={} changeNotes={} alreadyTypes={} riskTypes={} riskNotes={} crossDeckTypes={} scope={}",
            sim["selectedTypes"], sim["selectedNotes"], sim["changeTypes"], sim["changeNotes"],
            sim["alreadyTypes"], sim["templateRisk"]["typeCount"], sim["templateRisk"]["noteCount"],
            sim["crossDeck"]["typeCount"], sim["scopeLabel"]
        );
        assert_eq!(sim["changeTypes"].as_u64().unwrap_or(0) > 0, true, "模拟无可替换类型，回归无意义");

        let unify_tpl = matches!(
            std::env::var("STYLE_E2E_TEMPLATES").ok().as_deref(),
            Some("1") | Some("true") | Some("TRUE")
        );
        let req = ApplyReq {
            asset_id: asset.clone(),
            tweak: serde_json::json!({}),
            kind_tweaks: None,
            scope: scope.clone(),
            sync_after: true,
            allow_template_risk: true,
            compat_layer: None,
            unify_historical_templates: if unify_tpl { Some(true) } else { None },
        };
        let r1 = tauri::async_runtime::block_on(apply::execute(None, &req)).expect("apply #1");
        println!(
            "E2E_APPLY1 compat={}v{:?} tplWritten={} unifiedTypes={} unifiedEmpty={} legacyAffected={} legacyTemplates={}",
            r1.compat_enabled, r1.compat_version, r1.template_written, r1.unified_template_types,
            r1.unified_empty_types,
            r1.legacy.as_ref().map(|l| l.affected_notes).unwrap_or(-1),
            r1.legacy.as_ref().map(|l| l.empty_history_types as i64).unwrap_or(-1)
        );
        println!(
            "E2E_APPLY1 scope={} selectedTypes={} changed={} written={} changedNotes={} alreadyTypes={} riskTypes={} verifyOk={}/{} failed={} mismatch={} scm {}→{}(unchanged={}) notesUnchanged={} cardsUnchanged={} defaultSet={} backupId={:?} ankiBackup={:?} err={:?} syncRequested={} sync={:?} skip={:?} note={} durationMs={}",
            r1.scope_label, r1.selected_types, r1.changed, r1.written, r1.changed_notes, r1.already,
            r1.template_risk_types, r1.verify_ok, r1.verify_checked, r1.failed.len(), r1.verify_mismatch.len(),
            r1.scm_before, r1.scm_after, r1.scm_unchanged, r1.notes_count_unchanged, r1.cards_count_unchanged,
            r1.default_set, r1.backup_id, r1.anki_backup, r1.anki_backup_error, r1.sync_requested, r1.sync, r1.sync_skipped_reason, r1.default_note, r1.duration_ms
        );
        assert!(r1.failed.is_empty(), "apply #1 failed: {:?}", r1.failed);
        assert!(r1.verify_mismatch.is_empty());
        assert_eq!(r1.written, r1.changed);
        assert_eq!(r1.verify_ok, r1.changed);
        assert!(r1.scm_unchanged && r1.notes_count_unchanged && r1.cards_count_unchanged);
        assert!(r1.default_set);

        let sim_after = super::simulate_inner(asset.clone(), None, scope.clone()).expect("simulate after apply");
        println!(
            "E2E_SIMULATE_AFTER_APPLY changeTypes={} alreadyTypes={} alreadyNotes={}",
            sim_after["changeTypes"], sim_after["alreadyTypes"], sim_after["alreadyNotes"]
        );
        assert_eq!(sim_after["changeTypes"].as_u64().unwrap_or(99), 0, "应用后应无待替换类型");

        let backup_id = r1.backup_id.clone().expect("backup id");
        let pv = rollback::preview(&backup_id).expect("rollback preview");
        println!("E2E_ROLLBACK_PREVIEW {}", pv);

        let rb = tauri::async_runtime::block_on(rollback::execute(
            None,
            &RollbackReq { backup_id: backup_id.clone(), sync_after: false },
        ))
        .expect("rollback");
        println!(
            "E2E_ROLLBACK planned={} restored={} unchanged={} failed={} mismatch={} verifyOk={}/{} defaultRestored={:?} tweakRestored={} scmUnchanged={} notesUnchanged={} cardsUnchanged={} skip={:?} durationMs={}",
            rb.planned, rb.restored, rb.unchanged, rb.failed.len(), rb.verify_mismatch.len(), rb.verify_ok, rb.verify_checked,
            rb.default_restored, rb.tweak_restored, rb.scm_unchanged, rb.notes_count_unchanged, rb.cards_count_unchanged, rb.sync_skipped_reason, rb.duration_ms
        );
        assert!(rb.failed.is_empty(), "rollback failed: {:?}", rb.failed);
        assert!(rb.verify_mismatch.is_empty());
        assert!(rb.scm_unchanged && rb.notes_count_unchanged && rb.cards_count_unchanged);

        let sim_rb = super::simulate_inner(asset.clone(), None, scope.clone()).expect("simulate after rollback");
        println!(
            "E2E_SIMULATE_AFTER_ROLLBACK changeTypes={} changeNotes={} alreadyTypes={}",
            sim_rb["changeTypes"], sim_rb["changeNotes"], sim_rb["alreadyTypes"]
        );
        assert!(sim_rb["changeTypes"].as_u64().unwrap_or(0) > 0, "回滚后应恢复为待替换");

        // 再次应用，留下最终生效的 v2 紧凑样式
        let r2 = tauri::async_runtime::block_on(apply::execute(None, &req)).expect("apply #2");
        println!(
            "E2E_APPLY2 changed={} written={} verifyOk={}/{} failed={} mismatch={} scmUnchanged={} notesUnchanged={} cardsUnchanged={} defaultSet={} backupId={:?} syncRequested={} sync={:?} skip={:?} durationMs={}",
            r2.changed, r2.written, r2.verify_ok, r2.verify_checked, r2.failed.len(), r2.verify_mismatch.len(),
            r2.scm_unchanged, r2.notes_count_unchanged, r2.cards_count_unchanged, r2.default_set, r2.backup_id, r2.sync_requested, r2.sync, r2.sync_skipped_reason, r2.duration_ms
        );
        assert!(r2.failed.is_empty() && r2.verify_mismatch.is_empty());
        assert!(r2.scm_unchanged && r2.notes_count_unchanged && r2.cards_count_unchanged);
        let sim_final = super::simulate_inner(asset, None, scope).expect("simulate final");
        println!("E2E_SIMULATE_FINAL changeTypes={} alreadyTypes={}", sim_final["changeTypes"], sim_final["alreadyTypes"]);
        assert_eq!(sim_final["changeTypes"].as_u64().unwrap_or(99), 0, "最终应无待替换类型");
    }
}
