//! 分类调整：执行前校验、整库备份 + 卡片快照、分批迁移、校验、回滚与历史。

use super::engine::{self, Job};
use super::*;
use crate::collection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

const LOG_ACTION: &str = "分类调整";
const LOG_ROLLBACK_ACTION: &str = "分类调整回滚";
const BATCH_SIZE: usize = 200;

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

pub(crate) fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn history_path() -> PathBuf {
    super::rules::classify_dir().join("history.json")
}

fn read_history_raw() -> Result<Vec<RunRecord>, String> {
    let p = history_path();
    if !p.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&p).map_err(|e| format!("读取运行历史失败：{e}"))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&raw).map_err(|e| format!("解析运行历史失败：{e}"))
}

fn save_history(list: &[RunRecord]) -> Result<(), String> {
    let dir = super::rules::classify_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
    let tmp = dir.join("history.json.tmp");
    let data = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    fs::write(&tmp, data).map_err(|e| format!("写入运行历史失败：{e}"))?;
    fs::rename(&tmp, history_path()).map_err(|e| format!("保存运行历史失败：{e}"))?;
    Ok(())
}

fn upsert_history(rec: &RunRecord) -> Result<(), String> {
    let mut list = read_history_raw()?;
    if let Some(pos) = list.iter().position(|x| x.run_id == rec.run_id) {
        list[pos] = rec.clone();
    } else {
        list.push(rec.clone());
    }
    save_history(&list)
}

pub(crate) fn history() -> Result<Vec<RunRecord>, String> {
    let mut list = read_history_raw()?;
    list.reverse();
    Ok(list)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct SnapCard {
    cid: i64,
    nid: i64,
    old_did: i64,
    new_did: i64,
    old_name: String,
    new_name: String,
    due: i64,
    queue: i64,
    card_type: i64,
    ivl: i64,
    factor: i64,
    reps: i64,
    lapses: i64,
    left: i64,
    odue: i64,
    odid: i64,
}

struct LiveCard {
    nid: i64,
    did: i64,
    due: i64,
    queue: i64,
    card_type: i64,
    ivl: i64,
    factor: i64,
    reps: i64,
    lapses: i64,
    left: i64,
    odue: i64,
    odid: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct RunMeta {
    run_id: String,
    created_at: String,
    notes_before: usize,
    cards_before: usize,
    planned_notes: usize,
    planned_cards: usize,
}

struct Preflight {
    moves_by_target: BTreeMap<String, Vec<i64>>,
    snap_cards: Vec<SnapCard>,
    notes_before: usize,
    cards_before: usize,
}

fn load_all_cards(conn: &rusqlite::Connection) -> Result<HashMap<i64, LiveCard>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, nid, did, due, queue, type, ivl, factor, reps, lapses, left, odue, odid FROM cards",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                LiveCard {
                    nid: r.get::<_, i64>(1)?,
                    did: r.get::<_, i64>(2)?,
                    due: r.get::<_, i64>(3)?,
                    queue: r.get::<_, i64>(4)?,
                    card_type: r.get::<_, i64>(5)?,
                    ivl: r.get::<_, i64>(6)?,
                    factor: r.get::<_, i64>(7)?,
                    reps: r.get::<_, i64>(8)?,
                    lapses: r.get::<_, i64>(9)?,
                    left: r.get::<_, i64>(10)?,
                    odue: r.get::<_, i64>(11)?,
                    odid: r.get::<_, i64>(12)?,
                },
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for row in rows {
        let (cid, card) = row.map_err(|e| e.to_string())?;
        map.insert(cid, card);
    }
    Ok(map)
}

/// 预览计划里的卡片集合与当前库里该笔记的卡片集合是否完全一致（忽略顺序）。
/// 多卡笔记可能跨牌组，不能用 HashMap 遍历到的第一张卡判断当前牌组；
/// 同时卡片数变化（新增/删卡）也应视为预览后漂移。
fn cids_match_plan(planned: &[i64], current: &[i64]) -> bool {
    if planned.len() != current.len() {
        return false;
    }
    let mut a = planned.to_vec();
    let mut b = current.to_vec();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

fn preflight(job: &Job) -> Result<Preflight, String> {
    let snap = collection::snapshot()?;
    let deck_db = collection::deck_map(&snap)?;
    let ui_by_did: HashMap<i64, String> = deck_db
        .iter()
        .map(|(id, n)| (*id, n.replace('\u{1f}', "::")))
        .collect();
    let did_by_ui: HashMap<String, i64> = ui_by_did
        .iter()
        .map(|(id, ui)| (ui.clone(), *id))
        .collect();
    let cards = load_all_cards(&snap.conn)?;
    let mut by_nid: HashMap<i64, Vec<i64>> = HashMap::new();
    for (cid, c) in &cards {
        by_nid.entry(c.nid).or_insert_with(Vec::new).push(*cid);
    }
    let notes_before: usize = snap
        .conn
        .query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())? as usize;
    let cards_before = cards.len();

    let mut drift = 0usize;
    let mut moves_by_target: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut snap_cards: Vec<SnapCard> = Vec::new();
    let mut missing_targets: Vec<String> = Vec::new();
    for e in &job.entries {
        let target = &e.row.target_deck;
        let new_did = match did_by_ui.get(target) {
            Some(d) => *d,
            None => {
                if !missing_targets.contains(target) {
                    missing_targets.push(target.clone());
                }
                continue;
            }
        };
        // 以预览保存的卡片集合为准：既避免多卡笔记跨牌组时 HashMap 顺序不稳定造成首卡误判，
        // 也能发现预览后笔记新增/删卡造成的卡片数漂移。
        let cids = match by_nid.get(&e.row.nid) {
            Some(v) if !v.is_empty() => v.clone(),
            _ => {
                drift += 1;
                continue;
            }
        };
        let mut cids = cids;
        cids.sort_unstable();
        if !cids_match_plan(&e.card_ids, &cids) {
            drift += 1;
            continue;
        }
        let first_did = cards[&cids[0]].did;
        let cur_ui = ui_by_did
            .get(&first_did)
            .cloned()
            .unwrap_or_else(|| "(未知牌组)".into());
        if cur_ui != e.row.current_deck {
            drift += 1;
            continue;
        }
        let bucket = moves_by_target.entry(target.clone()).or_default();
        for cid in &cids {
            let c = &cards[cid];
            snap_cards.push(SnapCard {
                cid: *cid,
                nid: e.row.nid,
                old_did: c.did,
                new_did,
                old_name: ui_by_did
                    .get(&c.did)
                    .cloned()
                    .unwrap_or_else(|| "(未知牌组)".into()),
                new_name: target.clone(),
                due: c.due,
                queue: c.queue,
                card_type: c.card_type,
                ivl: c.ivl,
                factor: c.factor,
                reps: c.reps,
                lapses: c.lapses,
                left: c.left,
                odue: c.odue,
                odid: c.odid,
            });
            bucket.push(*cid);
        }
    }
    if !missing_targets.is_empty() {
        return Err(format!(
            "目标牌组在当前集合中不存在：{}。不会自动新建牌组，请先创建或修正规则后重新预览。",
            missing_targets.join("、")
        ));
    }
    if drift > 0 {
        return Err(format!(
            "预览后牌组数据已变化（{} 条笔记漂移或消失），请重新预览后再执行。",
            drift
        ));
    }
    // 预览后源牌组里新增/减少了笔记或卡片（例如期间同步或手工加卡）也视为漂移：
    // 否则本次执行会悄悄漏掉新增笔记，或仍按旧计划执行。
    let mut scope_dids: HashSet<i64> = HashSet::new();
    for (did, ui) in &ui_by_did {
        for sel in &job.summary.source_decks {
            let sel = sel.trim().trim_end_matches("::");
            if sel.is_empty() {
                continue;
            }
            if ui == sel || (job.summary.include_children && ui.starts_with(&format!("{}::", sel))) {
                scope_dids.insert(*did);
            }
        }
    }
    let mut scope_cards = 0usize;
    let mut scope_nids: HashSet<i64> = HashSet::new();
    for c in cards.values() {
        if scope_dids.contains(&c.did) {
            scope_cards += 1;
            scope_nids.insert(c.nid);
        }
    }
    let scope_notes = scope_nids.len();
    if scope_notes != job.summary.scanned_notes || scope_cards != job.summary.scanned_cards {
        return Err(format!(
            "预览后源牌组数据已变化（笔记 {}→{}，卡片 {}→{}），请重新预览后再执行。",
            job.summary.scanned_notes, scope_notes, job.summary.scanned_cards, scope_cards
        ));
    }
    Ok(Preflight {
        moves_by_target,
        snap_cards,
        notes_before,
        cards_before,
    })
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn write_backup_files(
    dir: &Path,
    collection_file: &Path,
    meta: &RunMeta,
    job: &Job,
    snap_cards: &[SnapCard],
) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    crate::anki::copy_collection_files(collection_file, dir)?;
    let mut snap_out = String::new();
    for c in snap_cards {
        snap_out.push_str(&serde_json::to_string(c).map_err(|e| e.to_string())?);
        snap_out.push('\n');
    }
    fs::write(dir.join("snapshot.jsonl"), snap_out).map_err(|e| format!("写入快照失败：{e}"))?;
    fs::write(
        dir.join("meta.json"),
        serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入 meta 失败：{e}"))?;

    let mut plan = String::from("\u{feff}nid,current_deck,target_deck,rule_id,rule_name,category,question,cards\n");
    let mut review = String::from(
        "\u{feff}nid,current_deck,target_deck,rule_id,rule_name,category,question,answer_preview,cards\n",
    );
    for e in &job.entries {
        let r = &e.row;
        plan.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            r.nid,
            csv_escape(&r.current_deck),
            csv_escape(&r.target_deck),
            csv_escape(&r.rule_id),
            csv_escape(&r.rule_name),
            csv_escape(&r.category),
            csv_escape(&r.question),
            r.cards
        ));
        review.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\n",
            r.nid,
            csv_escape(&r.current_deck),
            csv_escape(&r.target_deck),
            csv_escape(&r.rule_id),
            csv_escape(&r.rule_name),
            csv_escape(&r.category),
            csv_escape(&r.question),
            csv_escape(&r.answer_preview),
            r.cards
        ));
    }
    fs::write(dir.join("plan.csv"), plan).map_err(|e| format!("写入 plan.csv 失败：{e}"))?;
    fs::write(dir.join("review.csv"), review).map_err(|e| format!("写入 review.csv 失败：{e}"))?;
    Ok(())
}

fn read_snapshot_file(dir: &Path) -> Result<Vec<SnapCard>, String> {
    let raw = fs::read_to_string(dir.join("snapshot.jsonl"))
        .map_err(|e| format!("读取快照失败：{e}"))?;
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let c: SnapCard = serde_json::from_str(line).map_err(|e| format!("解析快照失败：{e}"))?;
        out.push(c);
    }
    if out.is_empty() {
        return Err("快照为空，无法校验或回滚".into());
    }
    Ok(out)
}

fn read_meta(dir: &Path) -> Result<RunMeta, String> {
    let raw = fs::read_to_string(dir.join("meta.json")).map_err(|e| format!("读取 meta 失败：{e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("解析 meta 失败：{e}"))
}

fn verify_core(dir: &Path, notes_before: usize, cards_before: usize) -> Result<VerifyResult, String> {
    let snap_cards = read_snapshot_file(dir)?;
    let snap = collection::snapshot()?;
    let live = load_all_cards(&snap.conn)?;
    let mut not_in_target = 0usize;
    let mut sched_changed = 0usize;
    let mut missing_cards = 0usize;
    for sc in &snap_cards {
        match live.get(&sc.cid) {
            None => missing_cards += 1,
            Some(c) => {
                if c.did != sc.new_did {
                    not_in_target += 1;
                }
                if c.due != sc.due
                    || c.queue != sc.queue
                    || c.card_type != sc.card_type
                    || c.ivl != sc.ivl
                    || c.factor != sc.factor
                    || c.reps != sc.reps
                    || c.lapses != sc.lapses
                    || c.left != sc.left
                    || c.odue != sc.odue
                    || c.odid != sc.odid
                {
                    sched_changed += 1;
                }
            }
        }
    }
    let notes_after: usize = snap
        .conn
        .query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())? as usize;
    let cards_after = live.len();
    let ok = not_in_target == 0
        && sched_changed == 0
        && missing_cards == 0
        && notes_before == notes_after
        && cards_before == cards_after;
    let summary = if ok {
        format!(
            "校验通过：{} 张卡片全部位于目标牌组，调度字段零变化，笔记 {}/卡片 {} 总数不变",
            snap_cards.len(),
            notes_after,
            cards_after
        )
    } else {
        format!(
            "校验未通过：未到目标牌组 {} 张，调度字段变化 {} 张，卡片缺失 {} 张，笔记 {}→{}，卡片 {}→{}",
            not_in_target, sched_changed, missing_cards, notes_before, notes_after, cards_before, cards_after
        )
    };
    Ok(VerifyResult {
        ok,
        checked_at: now_iso(),
        not_in_target,
        sched_changed,
        missing_cards,
        notes_before,
        notes_after,
        cards_before,
        cards_after,
        summary,
    })
}

pub(crate) fn verify_run(run_id: &str) -> Result<VerifyResult, String> {
    let list = read_history_raw()?;
    let mut rec = list
        .into_iter()
        .find(|x| x.run_id == run_id)
        .ok_or_else(|| "未找到该次运行记录".to_string())?;
    if rec.rolled_back {
        return Err("该次运行已经回滚，不能再按迁移目标校验；如需重新检查请重新预览。".into());
    }
    let dir = PathBuf::from(&rec.backup_dir);
    let meta = read_meta(&dir)?;
    let res = verify_core(&dir, meta.notes_before, meta.cards_before)?;
    let _ = fs::write(
        dir.join("verify.json"),
        serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?,
    );
    rec.verified = Some(res.ok);
    rec.verify_summary = Some(res.summary.clone());
    upsert_history(&rec)?;
    Ok(res)
}

fn emit_progress(
    app: Option<&AppHandle>,
    phase: &str,
    done: usize,
    total: usize,
    failed: usize,
    message: &str,
) {
    if let Some(app) = app {
        let _ = app.emit(
            "classify-progress",
            serde_json::json!({
                "phase": phase,
                "done": done,
                "total": total,
                "failed": failed,
                "message": message,
            }),
        );
    }
}

fn emit_refresh(app: Option<&AppHandle>) {
    if let Some(app) = app {
        let _ = app.emit("deck-refresh", serde_json::json!({}));
    }
}

fn new_run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{}-{:05x}", now_stamp(), (nanos / 1000) % 0xfffff)
}

async fn ac_ready() -> Result<(), String> {
    crate::anki::ac("version", serde_json::json!({}))
        .await
        .map(|_| ())
        .map_err(|e| format!("AnkiConnect 不可用，请先启动 Anki 并确认 AnkiConnect 在线：{e}"))
}

async fn try_sync(sync_after: bool) -> (Option<bool>, Option<String>) {
    if !sync_after {
        return (None, None);
    }
    match crate::anki::ac("sync", serde_json::json!({})).await {
        Ok(_) => (Some(true), None),
        Err(e) => (Some(false), Some(e)),
    }
}

pub(crate) async fn execute(app: AppHandle, req: ExecuteRequest) -> Result<RunRecord, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("已有分类调整任务正在执行，请等待完成".into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let result = execute_inner(Some(&app), req).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

async fn execute_inner(app: Option<&AppHandle>, req: ExecuteRequest) -> Result<RunRecord, String> {
    let job: Job = {
        let g = engine::jobs().lock().map_err(|e| e.to_string())?;
        g.get(&req.job_id)
            .cloned()
            .ok_or_else(|| "预览任务不存在或已过期，请重新预览后再执行".to_string())?
    };
    if job.entries.is_empty() {
        return Err("没有需要迁移的笔记，无需执行".into());
    }
    if !job.summary.missing_targets.is_empty() {
        return Err(format!(
            "预览中存在缺失目标牌组：{}。请先创建目标牌组或修正规则并重新预览后再执行。",
            job.summary.missing_targets.join("、")
        ));
    }
    ac_ready().await?;

    emit_progress(app, "preflight", 0, job.entries.len(), 0, "执行前校验中…");
    let job_pre = job.clone();
    let pre = tauri::async_runtime::spawn_blocking(move || preflight(&job_pre))
        .await
        .map_err(|e| e.to_string())??;

    let run_id = new_run_id();
    let run_dir = crate::anki::backup_root().join("classify").join(&run_id);
    let created_at = now_iso();
    let planned_notes = job.entries.len();
    let planned_cards: usize = job.entries.iter().map(|e| e.row.cards).sum();
    let meta = RunMeta {
        run_id: run_id.clone(),
        created_at: created_at.clone(),
        notes_before: pre.notes_before,
        cards_before: pre.cards_before,
        planned_notes,
        planned_cards,
    };

    emit_progress(app, "backup", 0, planned_cards, 0, "正在备份整库并写入卡片快照…");
    let job_b = job.clone();
    let meta_b = meta.clone();
    let dir_b = run_dir.clone();
    let snap_b = pre.snap_cards.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let col = collection::collection_path()?;
        write_backup_files(&dir_b, &col, &meta_b, &job_b, &snap_b)
    })
    .await
    .map_err(|e| e.to_string())??;

    let total_cards = planned_cards;
    let mut done = 0usize;
    let mut first_err: Option<String> = None;
    let mut cancelled = false;
    let target_count = pre.moves_by_target.len();
    let mut target_idx = 0usize;
    'outer: for (target, cards) in &pre.moves_by_target {
        target_idx += 1;
        let batches: Vec<&[i64]> = cards.chunks(BATCH_SIZE).collect();
        for chunk in batches {
            if CANCEL.load(Ordering::SeqCst) {
                cancelled = true;
                break 'outer;
            }
            let cards_vec: Vec<i64> = chunk.to_vec();
            let mut ok = false;
            let mut last_err = String::new();
            for attempt in 0..2 {
                match crate::anki::ac(
                    "changeDeck",
                    serde_json::json!({ "cards": cards_vec, "deck": target }),
                )
                .await
                {
                    Ok(_) => {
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
            if ok {
                done += chunk.len();
            } else if first_err.is_none() {
                first_err = Some(format!("目标「{}」批次迁移失败：{}", target, last_err));
            }
            let msg = format!(
                "迁移到「{}」（{}/{} 个目标牌组）",
                target, target_idx, target_count
            );
            emit_progress(
                app,
                "move",
                done,
                total_cards,
                total_cards.saturating_sub(done),
                &msg,
            );
            if !ok {
                break 'outer;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    let failed_cards = total_cards.saturating_sub(done);
    let status = if cancelled {
        "cancelled"
    } else if failed_cards == 0 {
        "success"
    } else if done > 0 {
        "partial"
    } else {
        "failed"
    };
    if cancelled {
        first_err.get_or_insert_with(|| "用户取消执行".into());
    }

    emit_progress(app, "verify", done, total_cards, failed_cards, "正在校验迁移结果…");
    let dir_v = run_dir.clone();
    let notes_before = meta.notes_before;
    let cards_before = meta.cards_before;
    let verify = tauri::async_runtime::spawn_blocking(move || {
        verify_core(&dir_v, notes_before, cards_before)
    })
    .await
    .ok()
    .and_then(|r| r.ok());
    if let Some(v) = &verify {
        let _ = fs::write(
            run_dir.join("verify.json"),
            serde_json::to_string_pretty(v).map_err(|e| e.to_string())?,
        );
    }

    // 执行完全成功且校验通过后，把本轮结果写入分类台账：
    // 迁移的笔记记为目标牌组（下次默认跳过），规则明确保留的笔记记为当前牌组。
    let mut ledger_note: Option<String> = None;
    if status == "success" && verify.as_ref().map(|v| v.ok).unwrap_or(false) {
        match super::ledger::apply_marks(&run_id, &job.ledger_marks) {
            Ok(n) => {
                ledger_note = Some(format!("台账已记录 {n} 条（下次扫描默认跳过已明确分类的笔记）"));
            }
            Err(e) => {
                // 台账写入失败不影响迁移结果与校验，只记录提示
                ledger_note = Some(format!("台账写入失败（不影响迁移结果）：{e}"));
            }
        }
    }

    let (sync_ok, sync_error) = try_sync(req.sync_after && status == "success").await;

    let mut record = RunRecord {
        run_id: run_id.clone(),
        created_at,
        finished_at: now_iso(),
        rule_set_name: job.summary.rule_set_name.clone(),
        source_decks: job.summary.source_decks.clone(),
        include_children: job.summary.include_children,
        scanned_notes: job.summary.scanned_notes,
        planned_notes,
        planned_cards,
        done_cards: done,
        failed_cards,
        status: status.to_string(),
        error: first_err,
        backup_dir: run_dir.display().to_string(),
        verified: verify.as_ref().map(|v| v.ok),
        verify_summary: verify.as_ref().map(|v| v.summary.clone()),
        rolled_back: false,
        rolled_back_at: None,
        sync_after: req.sync_after,
        sync_ok,
        sync_error,
    };
    upsert_history(&record)?;
    let _ = fs::write(
        run_dir.join("result.json"),
        serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?,
    );

    let scope = if job.summary.source_decks.len() <= 3 {
        format!(
            "{} · {} → {}",
            record.rule_set_name,
            job.summary.source_decks.join("、"),
            job.summary
                .by_target
                .iter()
                .map(|t| t.target_deck.as_str())
                .collect::<Vec<_>>()
                .join("、")
        )
    } else {
        format!(
            "{} · {} 个源牌组 → {} 个目标牌组",
            record.rule_set_name,
            job.summary.source_decks.len(),
            job.summary.by_target.len()
        )
    };
    let mut log_result = format!(
        "{}：成功 {} 张 / 未完成 {} 张",
        match status {
            "success" => "成功",
            "cancelled" => "已取消",
            "partial" => "部分完成",
            _ => "失败",
        },
        done,
        failed_cards
    );
    if let Some(e) = &record.error {
        log_result.push_str(" · ");
        log_result.push_str(e);
    }
    if let Some(v) = &record.verify_summary {
        log_result.push_str(" · ");
        log_result.push_str(v);
    }
    if let Some(n) = &ledger_note {
        log_result.push_str(" · ");
        log_result.push_str(n);
    }
    crate::anki::write_log(LOG_ACTION, &scope, done as i64, &log_result);
    emit_refresh(app);
    emit_progress(
        app,
        "done",
        done,
        total_cards,
        failed_cards,
        record.verify_summary.as_deref().unwrap_or("执行完成"),
    );
    Ok(record)
}

pub(crate) async fn execute_headless(req: ExecuteRequest) -> Result<RunRecord, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("已有分类调整任务正在执行，请等待完成".into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let result = execute_inner(None, req).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

pub(crate) async fn rollback_headless(
    run_id: String,
    sync_after: bool,
) -> Result<RollbackResult, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("已有分类调整任务正在执行，请等待完成".into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let result = rollback_inner(None, &run_id, sync_after).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

pub(crate) async fn rollback(
    app: AppHandle,
    run_id: String,
    sync_after: bool,
) -> Result<RollbackResult, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("已有分类调整任务正在执行，请等待完成".into());
    }
    CANCEL.store(false, Ordering::SeqCst);
    let result = rollback_inner(Some(&app), &run_id, sync_after).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

async fn rollback_inner(
    app: Option<&AppHandle>,
    run_id: &str,
    sync_after: bool,
) -> Result<RollbackResult, String> {
    let mut list = read_history_raw()?;
    let pos = list
        .iter()
        .position(|x| x.run_id == run_id)
        .ok_or_else(|| "未找到该次运行记录".to_string())?;
    if list[pos].rolled_back {
        return Err("该次运行已经回滚过".into());
    }
    let run_dir = PathBuf::from(&list[pos].backup_dir);
    let snap_cards = read_snapshot_file(&run_dir)?;
    ac_ready().await?;

    let mut by_old: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for c in &snap_cards {
        by_old.entry(c.old_name.clone()).or_default().push(c.cid);
    }
    let total = snap_cards.len();
    let mut done = 0usize;
    let mut first_err: Option<String> = None;
    let mut cancelled = false;
    'outer: for (old_deck, cards) in &by_old {
        let batches: Vec<&[i64]> = cards.chunks(BATCH_SIZE).collect();
        for chunk in batches {
            if CANCEL.load(Ordering::SeqCst) {
                cancelled = true;
                break 'outer;
            }
            let cards_vec: Vec<i64> = chunk.to_vec();
            let mut ok = false;
            let mut last_err = String::new();
            for attempt in 0..2 {
                match crate::anki::ac(
                    "changeDeck",
                    serde_json::json!({ "cards": cards_vec, "deck": old_deck }),
                )
                .await
                {
                    Ok(_) => {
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
            if ok {
                done += chunk.len();
            } else if first_err.is_none() {
                first_err = Some(format!("回滚到「{}」失败：{}", old_deck, last_err));
            }
            emit_progress(
                app,
                "rollback",
                done,
                total,
                total.saturating_sub(done),
                &format!("回滚到「{}」", old_deck),
            );
            if !ok {
                break 'outer;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    let failed = total.saturating_sub(done);
    let sync_msg = if sync_after && failed == 0 {
        match crate::anki::ac("sync", serde_json::json!({})).await {
            Ok(_) => "，已同步到当前同步服务",
            Err(_) => "，但同步到当前服务失败（不影响本地回滚）",
        }
    } else {
        ""
    };
    if failed == 0 {
        let now = now_iso();
        let rec = &mut list[pos];
        rec.rolled_back = true;
        rec.rolled_back_at = Some(now);
        save_history(&list)?;
        // 清掉本次运行写入的台账记录，回滚后的笔记下次会重新参与匹配（手动基线不受影响）
        let _ = super::ledger::delete_run(run_id);
        let rb = serde_json::json!({
            "run_id": run_id,
            "at": now_iso(),
            "total_cards": total,
            "done_cards": done,
            "failed_cards": failed,
        });
        let _ = fs::write(
            run_dir.join("rollback_result.json"),
            serde_json::to_string_pretty(&rb).map_err(|e| e.to_string())?,
        );
        crate::anki::write_log(
            LOG_ROLLBACK_ACTION,
            &format!("{} · 运行 {}", list[pos].rule_set_name, run_id),
            done as i64,
            "成功回滚",
        );
        emit_refresh(app);
        emit_progress(app, "done", done, total, 0, "回滚完成");
        Ok(RollbackResult {
            run_id: run_id.to_string(),
            total_cards: total,
            done_cards: done,
            failed_cards: 0,
            error: None,
            summary: format!(
                "已按快照回滚 {} 张卡片到原牌组{}",
                done, sync_msg
            ),
        })
    } else {
        let msg = if cancelled {
            "回滚已取消（尚未完成，可重新执行回滚）".to_string()
        } else {
            format!(
                "回滚未完成：成功 {} 张 / 失败 {} 张{}",
                done,
                failed,
                first_err
                    .as_ref()
                    .map(|e| format!("（{}）", e))
                    .unwrap_or_default()
            )
        };
        emit_refresh(app);
        emit_progress(app, "done", done, total, failed, &msg);
        Ok(RollbackResult {
            run_id: run_id.to_string(),
            total_cards: total,
            done_cards: done,
            failed_cards: failed,
            error: Some(msg.clone()),
            summary: msg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cids_match_plan_ignores_order_but_detects_changes() {
        assert!(cids_match_plan(&[101, 102], &[102, 101]));
        assert!(!cids_match_plan(&[101, 102], &[101]));
        assert!(!cids_match_plan(&[101, 102], &[101, 102, 103]));
        assert!(!cids_match_plan(&[101, 102], &[101, 103]));
        assert!(!cids_match_plan(&[], &[1]));
    }
}
