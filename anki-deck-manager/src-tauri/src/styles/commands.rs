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
    apply::execute(&app, &req).await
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
    rollback::execute(&app, &req).await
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
}
