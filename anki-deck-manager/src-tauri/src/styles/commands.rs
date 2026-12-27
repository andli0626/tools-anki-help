//! 「笔记样式」对外 Tauri 命令：样式库、默认资产、微调、库内盘点、替换模拟、
//! 真实卡片抽样、执行替换、备份与回滚、备份保留份数。

use crate::anki;
use crate::collection;
use crate::styles::apply::{self, ApplyReq, ApplyResult, PlannedType};
use crate::styles::backup;
use crate::styles::detect::{self, TypeInfo};
use crate::styles::hash;
use crate::styles::rollback::{self, RollbackReq, RollbackResult};
use crate::styles::scope::{self, ScopeData, ScopeReq};
use crate::styles::tweak::{self, RenderedCss, TweakDoc, TweakParams};
use crate::styles::assets;
use chrono::TimeZone;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

fn effective_default(settings: &anki::AppSettings) -> (String, &'static str) {
    if let Some(id) = settings.default_style_asset_id.as_deref() {
        if assets::exists(id) {
            return (id.to_string(), "user");
        }
    }
    (assets::default_id().to_string(), "manifest")
}

fn saved_params(settings: &anki::AppSettings, asset_id: &str) -> TweakParams {
    settings
        .style_tweaks
        .get(asset_id)
        .map(tweak::doc_from_value)
        .map(|d| d.params)
        .unwrap_or_default()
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
    defaults: Value,
    updated_at: Option<String>,
    rendered: RenderedCss,
    /// 参数 schema（分组 / 控件 / 范围 / 默认 / 枚举），前端据此动态渲染控件与预设
    schema: Value,
}

fn tweak_view(asset_id: &str) -> Result<TweakView, String> {
    let base = assets::base_css(asset_id)?;
    let settings = anki::load_settings();
    let doc = settings
        .style_tweaks
        .get(asset_id)
        .map(tweak::doc_from_value)
        .unwrap_or_default();
    let rendered = tweak::render(asset_id, base, &doc.params);
    Ok(TweakView {
        asset_id: asset_id.to_string(),
        params: doc.params,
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
                json!({ "params": d.params, "updatedAt": d.updated_at, "customized": !d.params.is_empty() }),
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
    }))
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
pub fn style_read_css(asset_id: String, params: Option<Value>) -> Result<RenderedCss, String> {
    assets::get(&asset_id)?;
    let base = assets::base_css(&asset_id)?;
    match params {
        Some(v) if !v.is_null() => {
            let p = tweak::normalize(&v)?;
            Ok(tweak::render(&asset_id, base, &p))
        }
        _ => {
            let settings = anki::load_settings();
            let p = saved_params(&settings, &asset_id);
            Ok(tweak::render(&asset_id, base, &p))
        }
    }
}

#[tauri::command]
pub fn style_get_tweak(asset_id: String) -> Result<TweakView, String> {
    assets::get(&asset_id)?;
    tweak_view(&asset_id)
}

#[tauri::command]
pub fn style_set_tweak(asset_id: String, params: Value) -> Result<TweakView, String> {
    assets::get(&asset_id)?;
    let p = tweak::normalize(&params)?;
    let mut settings = anki::load_settings();
    let doc = TweakDoc {
        params: p,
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
pub fn style_inventory() -> Result<Value, String> {
    let settings = anki::load_settings();
    let (eff, src) = effective_default(&settings);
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

    let mut css_counts: HashMap<&'static str, (usize, i64)> = HashMap::new();
    let mut paper_types = 0usize;
    let mut paper_notes = 0i64;
    let mut other_groups: HashMap<&'static str, (usize, i64)> = HashMap::new();
    let mut other_types: Vec<Value> = Vec::new();
    let mut types_with_notes = 0usize;
    for t in &types {
        let notes = sc_all.totals_by_mid.get(&t.id).copied().unwrap_or(0);
        if notes <= 0 {
            continue;
        }
        types_with_notes += 1;
        let fp = detect::css_fingerprint(&t.css);
        let e = css_counts.entry(fp).or_insert((0, 0));
        e.0 += 1;
        e.1 += notes;
        if detect::is_paper_family(&t.name, t.has_sheet_template) {
            paper_types += 1;
            paper_notes += notes;
        } else {
            let g = detect::other_group(&t.name);
            let ge = other_groups.entry(g).or_insert((0, 0));
            ge.0 += 1;
            ge.1 += notes;
            other_types.push(json!({
                "name": t.name, "noteCount": notes, "group": g, "cssFingerprint": fp,
            }));
        }
    }
    other_types.sort_by(|a, b| {
        b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0))
    });
    let other_type_count = other_types.len();
    other_types.truncate(60);
    let mut groups: Vec<Value> = other_groups
        .into_iter()
        .map(|(k, (c, n))| json!({ "label": k, "typeCount": c, "noteCount": n }))
        .collect();
    groups.sort_by(|a, b| b["noteCount"].as_i64().unwrap_or(0).cmp(&a["noteCount"].as_i64().unwrap_or(0)));
    let cnt = |k: &str| css_counts.get(k).map(|(c, _)| *c).unwrap_or(0);
    let cnt_notes = |k: &str| css_counts.get(k).map(|(_, n)| *n).unwrap_or(0);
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
        "paperTypes": paper_types,
        "paperNotes": paper_notes,
        "otherTypeCount": other_type_count,
        "otherGroups": groups,
        "otherTypes": other_types,
        "css": {
            "paper-sheet-v2": { "typeCount": cnt("paper-sheet-v2"), "noteCount": cnt_notes("paper-sheet-v2") },
            "paper-sheet-compact-v1": { "typeCount": cnt("paper-sheet-compact-v1"), "noteCount": cnt_notes("paper-sheet-compact-v1") },
            "paper-sheet-standard": { "typeCount": cnt("paper-sheet-standard"), "noteCount": cnt_notes("paper-sheet-standard") },
            "other": { "typeCount": cnt("other"), "noteCount": cnt_notes("other") },
        },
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
pub fn style_simulate(asset_id: String, params: Option<Value>, scope: Option<ScopeReq>) -> Result<Value, String> {
    let asset = assets::get(&asset_id)?;
    let base = assets::base_css(&asset_id)?;
    let (tparams, _src) = resolve_params(&asset_id, params.as_ref())?;
    let rendered = tweak::render(&asset_id, base, &tparams);
    let scope_req = scope.unwrap_or_else(ScopeReq::all);
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc: ScopeData = scope::compute_scope(&snap.conn, &scope_req)?;
    let scm: i64 = snap.conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap_or_default();
    let col_mod: i64 = snap.conn.query_row("SELECT mod FROM col", [], |r| r.get(0)).unwrap_or_default();
    drop(snap);

    let plan = apply::plan_types(&types, &sc, &rendered.css);
    let changed: Vec<&PlannedType> = plan.iter().filter(|p| p.changed).collect();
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
    let risk: Vec<&PlannedType> = changed.iter().copied().filter(|p| !p.template_ok).collect();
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
    let preview_already: Vec<PreviewType> = preview_already.iter().take(5).map(|p| preview_of(p)).collect();

    let snapshot_at = chrono::Local
        .timestamp_millis_opt(col_mod)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| apply::now_string());
    let settings = anki::load_settings();
    let (eff, _) = effective_default(&settings);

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
        let fp = detect::css_fingerprint(&t.css);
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
        "alreadyTypes": already.len(),
        "alreadyNotes": already_notes,
        "nonPaperTypes": non_paper_types,
        "nonPaperNotes": non_paper_notes,
        "crossDeck": cross_deck,
        "templateRisk": template_risk,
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
    let rendered = tweak::render(&asset_id, base, &tp);

    // 1) 快照里找一个有卡片的 paper-sheet 类型作为默认抽样对象
    let snap = collection::snapshot()?;
    let types = scope::load_type_infos(&snap.conn)?;
    let sc_all = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let pick_type: Option<TypeInfo> = match &notetype {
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
    drop(snap);
    let Some(t) = pick_type else {
        return Err("没有找到可用于抽样的 paper-sheet 笔记类型（库为空或尚未统一样式）".into());
    };

    // 2) 用 AnkiConnect 找一张真实卡片并取渲染后的题面/答案
    let cards: Vec<i64> = anki::ac("findCards", json!({ "query": format!("mid:{}", t.id) }))
        .await
        .map_err(|e| format!("AnkiConnect 查询失败（请确认 Anki 正在运行）：{e}"))?
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default();
    if cards.is_empty() {
        return Err(format!("类型「{}」当前没有卡片可供抽样", t.name));
    }
    let info = anki::ac("cardsInfo", json!({ "cards": [cards[0]] })).await?;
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
    Ok(json!({
        "notetype": model,
        "notetypeId": t.id,
        "cardId": cards[0],
        "question": question,
        "answer": answer,
        "css": rendered.css,
        "beforeCss": t.css,
        "cssMd5": rendered.md5,
        "cssChars": rendered.chars,
        "tweakOverridden": rendered.overridden,
        "templateOk": t.has_sheet_template,
        "note": "来自 AnkiConnect cardsInfo 的真实卡片题面/答案（未替换当前样式）",
    }))
}

/// 把 HTML 中引用的本地媒体（Anki 媒体库文件名）通过 AnkiConnect 取回并内联为 data URI。
/// 最多处理 6 张、单张 base64 不超过约 2MB；取不到或超限的原样保留（预览中显示为裂图）。
async fn inline_media(html: &str) -> String {
    let Ok(re) = regex::Regex::new(r#"<img[^>]+src="([^"]+)""#) else {
        return html.to_string();
    };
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
        seen.push(src.clone());
        let v = match anki::ac("retrieveMediaFile", json!({ "filename": src })).await {
            Ok(v) => v,
            Err(_) => continue,
        };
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
pub fn style_rollback_preview(backup_id: String) -> Result<Value, String> {
    rollback::preview(&backup_id)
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
    let r = tweak::render(&asset_id, base, &p);
    Ok(json!({
        "md5": r.md5, "sha1_8": r.sha1_8, "chars": r.chars, "overridden": r.overridden,
        "baseMd5": hash::md5_hex(base.as_bytes()),
    }))
}
#[cfg(test)]
mod tests {
    /// 真实库烟测（默认忽略）：读取本机 Anki 集合快照，核对盘点与模拟口径。
    #[test]
    #[ignore = "读取本机真实 Anki 集合，仅手动烟测"]
    fn real_collection_smoke() {
        let inv = super::style_inventory().expect("inventory");
        println!(
            "INVENTORY types={} withNotes={} notes={} cards={} decks={} paperTypes={} paperNotes={} cssV2={} cssV1={} cssStd={} cssOther={}",
            inv["totalTypes"], inv["typesWithNotes"], inv["totalNotes"], inv["totalCards"], inv["deckCount"],
            inv["paperTypes"], inv["paperNotes"],
            inv["css"]["paper-sheet-v2"]["typeCount"], inv["css"]["paper-sheet-compact-v1"]["typeCount"],
            inv["css"]["paper-sheet-standard"]["typeCount"], inv["css"]["other"]["typeCount"]
        );
        let sim = super::style_simulate("paper-sheet-v2".into(), None, None).expect("simulate");
        println!(
            "SIMULATE(v2, all) selectedTypes={} selectedNotes={} changeTypes={} changeNotes={} alreadyTypes={} alreadyNotes={} nonPaperTypes={} nonPaperNotes={} riskTypes={} crossDeckTypes={} scopeLabel={}",
            sim["selectedTypes"], sim["selectedNotes"], sim["changeTypes"], sim["changeNotes"],
            sim["alreadyTypes"], sim["alreadyNotes"], sim["nonPaperTypes"], sim["nonPaperNotes"],
            sim["templateRisk"]["typeCount"], sim["crossDeck"]["typeCount"], sim["scopeLabel"]
        );
        println!("GROUPS={}", sim["groups"]);
        let sim_v1 = super::style_simulate("paper-sheet-compact-v1".into(), None, None).expect("simulate v1");
        println!(
            "SIMULATE(compact-v1, all) changeTypes={} changeNotes={} alreadyTypes={}",
            sim_v1["changeTypes"], sim_v1["changeNotes"], sim_v1["alreadyTypes"]
        );
        let sim_std = super::style_simulate("paper-sheet-standard".into(), None, None).expect("simulate std");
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
            Some(ScopeReq { mode: Some("decks".into()), deck_ids: vec![], deck_names: decks })
        };
        let asset = "paper-sheet-v2".to_string();
        let sim = super::style_simulate(asset.clone(), None, scope.clone()).expect("simulate");
        println!(
            "E2E_SIMULATE selectedTypes={} selectedNotes={} changeTypes={} changeNotes={} alreadyTypes={} riskTypes={} riskNotes={} crossDeckTypes={} scope={}",
            sim["selectedTypes"], sim["selectedNotes"], sim["changeTypes"], sim["changeNotes"],
            sim["alreadyTypes"], sim["templateRisk"]["typeCount"], sim["templateRisk"]["noteCount"],
            sim["crossDeck"]["typeCount"], sim["scopeLabel"]
        );
        assert_eq!(sim["changeTypes"].as_u64().unwrap_or(0) > 0, true, "模拟无可替换类型，回归无意义");

        let req = ApplyReq {
            asset_id: asset.clone(),
            tweak: serde_json::json!({}),
            scope: scope.clone(),
            sync_after: true,
            allow_template_risk: true,
        };
        let r1 = tauri::async_runtime::block_on(apply::execute(None, &req)).expect("apply #1");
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

        let sim_after = super::style_simulate(asset.clone(), None, scope.clone()).expect("simulate after apply");
        println!(
            "E2E_SIMULATE_AFTER_APPLY changeTypes={} alreadyTypes={} alreadyNotes={}",
            sim_after["changeTypes"], sim_after["alreadyTypes"], sim_after["alreadyNotes"]
        );
        assert_eq!(sim_after["changeTypes"].as_u64().unwrap_or(99), 0, "应用后应无待替换类型");

        let backup_id = r1.backup_id.clone().expect("backup id");
        let pv = super::style_rollback_preview(backup_id.clone()).expect("rollback preview");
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

        let sim_rb = super::style_simulate(asset.clone(), None, scope.clone()).expect("simulate after rollback");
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
        let sim_final = super::style_simulate(asset, None, scope).expect("simulate final");
        println!("E2E_SIMULATE_FINAL changeTypes={} alreadyTypes={}", sim_final["changeTypes"], sim_final["alreadyTypes"]);
        assert_eq!(sim_final["changeTypes"].as_u64().unwrap_or(99), 0, "最终应无待替换类型");
    }
}
