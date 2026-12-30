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
const BATCH_SIZE: usize = 500;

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

fn snapshot_health(dir: &Path) -> (bool, Option<usize>) {
    let p = dir.join("snapshot.jsonl");
    let meta = fs::metadata(&p).ok();
    match meta {
        Some(m) if m.len() > 0 => {
            // 流式按行读取计数，避免一次把数十 MB 的 jsonl 全文读进 String（历史列表每条记录都会检查一次）。
            use std::io::BufRead;
            let count = fs::File::open(&p)
                .ok()
                .map(std::io::BufReader::new)
                .map(|r| r.lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()).count());
            match count {
                Some(n) if n > 0 => (true, Some(n)),
                _ => (false, None),
            }
        }
        _ => (false, None),
    }
}

/// 查找运行快照目录：先记录里的 backup_dir，再回退到当前备份根/默认备份根的同名 run_id 目录。
fn resolve_backup_dir(rec: &RunRecord) -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if !rec.backup_dir.trim().is_empty() {
        cands.push(PathBuf::from(rec.backup_dir.trim()));
    }
    cands.push(crate::anki::backup_root().join("classify").join(&rec.run_id));
    if let Ok(home) = std::env::var("HOME") {
        cands.push(PathBuf::from(home).join("Soft").join("备份anki").join("classify").join(&rec.run_id));
    }
    for d in cands {
        let (ok, _) = snapshot_health(&d);
        if ok {
            return Some(d);
        }
    }
    None
}

fn fill_health(rec: &mut RunRecord) {
    let resolved = resolve_backup_dir(rec);
    match resolved {
        Some(dir) => {
            let (ok, n) = snapshot_health(&dir);
            rec.snapshot_available = ok;
            rec.snapshot_cards = n;
            rec.resolved_backup_dir = Some(dir.display().to_string());
        }
        None => {
            rec.snapshot_available = false;
            rec.snapshot_cards = None;
            rec.resolved_backup_dir = None;
        }
    }
}

pub(crate) fn history() -> Result<Vec<RunRecord>, String> {
    let mut list = read_history_raw()?;
    list.reverse();
    for rec in list.iter_mut() {
        fill_health(rec);
    }
    Ok(list)
}

/// 手动为历史运行重新关联快照目录（例如备份目录被移动过）。
pub(crate) fn relink_history(run_id: &str, dir: String) -> Result<RunRecord, String> {
    let p = PathBuf::from(dir.trim());
    let (ok, n) = snapshot_health(&p);
    if !ok {
        return Err(format!(
            "所选目录不是有效的运行快照目录（缺少非空的 snapshot.jsonl）：{}",
            p.display()
        ));
    }
    let mut list = read_history_raw()?;
    let pos = list
        .iter()
        .position(|x| x.run_id == run_id)
        .ok_or_else(|| "未找到该次运行记录".to_string())?;
    let abs = fs::canonicalize(&p).unwrap_or(p);
    list[pos].backup_dir = abs.display().to_string();
    fill_health(&mut list[pos]);
    let rec = list[pos].clone();
    save_history(&list)?;
    let mut out = rec;
    out.snapshot_cards = n;
    Ok(out)
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if let Ok(md) = e.metadata() {
                if md.is_dir() {
                    total += dir_size(&path);
                } else {
                    total += md.len();
                }
            }
        }
    }
    total
}

fn cleanup_candidates(keep_rolled_back: usize) -> Result<super::BackupCleanupPreview, String> {
    let root = crate::anki::backup_root().join("classify");
    let root_str = root.display().to_string();
    let total_dirs = fs::read_dir(&root)
        .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).count())
        .unwrap_or(0);
    let list = read_history_raw()?;
    // 只清理「已回滚、目录存在且位于 classify/ 下」的运行；保留最新的 keep 个已回滚目录
    let mut rolled: Vec<(RunRecord, PathBuf, u64)> = Vec::new();
    for rec in list {
        if !rec.rolled_back {
            continue;
        }
        let dir = resolve_backup_dir(&rec).unwrap_or_else(|| PathBuf::from(&rec.backup_dir));
        let is_under_root = dir.starts_with(&root);
        if dir.is_dir() && is_under_root {
            let size = dir_size(&dir);
            rolled.push((rec, dir, size));
        }
    }
    rolled.sort_by(|a, b| {
        let ka = a.0.rolled_back_at.clone().unwrap_or_else(|| a.0.created_at.clone());
        let kb = b.0.rolled_back_at.clone().unwrap_or_else(|| b.0.created_at.clone());
        kb.cmp(&ka)
    });
    let mut candidates = Vec::new();
    let mut reclaimable = 0u64;
    for (i, (rec, dir, size)) in rolled.into_iter().enumerate() {
        let keep = i < keep_rolled_back;
        if keep {
            continue;
        }
        reclaimable += size;
        candidates.push(super::BackupCleanupCandidate {
            run_id: rec.run_id.clone(),
            backup_dir: dir.display().to_string(),
            created_at: rec.created_at.clone(),
            rolled_back: rec.rolled_back,
            exists: true,
            size_bytes: size,
        });
    }
    Ok(super::BackupCleanupPreview {
        classify_root: root_str,
        keep_rolled_back,
        total_dirs,
        candidates,
        reclaimable_bytes: reclaimable,
    })
}

pub(crate) fn cleanup_preview(keep_rolled_back: usize) -> Result<super::BackupCleanupPreview, String> {
    cleanup_candidates(keep_rolled_back.max(0))
}

pub(crate) fn cleanup_run(keep_rolled_back: usize) -> Result<super::CleanupResult, String> {
    let preview = cleanup_candidates(keep_rolled_back.max(0))?;
    let mut removed = 0usize;
    let mut freed = 0u64;
    let mut errors = Vec::new();
    for c in preview.candidates {
        match fs::remove_dir_all(&c.backup_dir) {
            Ok(_) => {
                removed += 1;
                freed += c.size_bytes;
            }
            Err(e) => errors.push(format!("{}：{}", c.backup_dir, e)),
        }
    }
    Ok(super::CleanupResult { removed_dirs: removed, freed_bytes: freed, errors })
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

/// 只按给定卡片 ID 从主键索引读取卡片（分批 IN 查询），不再把 26.8 万张卡全量读进 HashMap。
fn load_cards_by_cids(conn: &rusqlite::Connection, cids: &[i64]) -> Result<HashMap<i64, LiveCard>, String> {
    let mut map = HashMap::with_capacity(cids.len());
    if cids.is_empty() {
        return Ok(map);
    }
    let mut sorted: Vec<i64> = cids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    for chunk in sorted.chunks(800) {
        let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT id, nid, did, due, queue, type, ivl, factor, reps, lapses, left, odue, odid FROM cards WHERE id IN ({ph})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let params: Vec<&dyn rusqlite::types::ToSql> = chunk
            .iter()
            .map(|c| c as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(params.as_slice(), |r| {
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
        for row in rows {
            let (id, card) = row.map_err(|e| e.to_string())?;
            map.insert(id, card);
        }
    }
    Ok(map)
}

/// 预览计划里的卡片集合与当前库里该笔记的卡片集合是否完全一致（忽略顺序）。
/// 多卡笔记可能跨牌组，不能用 HashMap 遍历到的第一张卡判断当前牌组；
/// 同时卡片数变化（新增/删卡）也应视为预览后漂移。
fn cids_match_plan(planned: &[i64], current: &[i64]) -> bool {
    match planned.len() {
        0 => return current.is_empty(),
        1 => return current.len() == 1 && planned[0] == current[0],
        2 => {
            if current.len() != 2 {
                return false;
            }
            return (planned[0] == current[0] && planned[1] == current[1])
                || (planned[0] == current[1] && planned[1] == current[0]);
        }
        _ => {}
    }
    if planned.len() != current.len() {
        return false;
    }
    if planned.windows(2).all(|w| w[0] <= w[1]) && current.windows(2).all(|w| w[0] <= w[1]) {
        return planned == current;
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
    // 只读取本次计划涉及的笔记的卡片（cards.nid 有索引），不再加载全库 26.8 万张卡进内存。
    let mut plan_nids: Vec<i64> = job.entries.iter().map(|e| e.row.nid).collect();
    plan_nids.sort_unstable();
    plan_nids.dedup();
    let mut cards: HashMap<i64, LiveCard> = HashMap::new();
    let mut by_nid: HashMap<i64, Vec<i64>> = HashMap::with_capacity(plan_nids.len());
    for chunk in plan_nids.chunks(800) {
        let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT id, nid, did, due, queue, type, ivl, factor, reps, lapses, left, odue, odid FROM cards WHERE nid IN ({ph})"
        );
        let mut stmt = snap.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let params: Vec<&dyn rusqlite::types::ToSql> = chunk
            .iter()
            .map(|n| n as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(params.as_slice(), |r| {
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
        for row in rows {
            let (cid, card) = row.map_err(|e| e.to_string())?;
            by_nid.entry(card.nid).or_default().push(cid);
            cards.insert(cid, card);
        }
    }
    let (notes_before, cards_before): (usize, usize) = snap
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM notes), (SELECT count(*) FROM cards)",
            [],
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
        )
        .map_err(|e| e.to_string())?;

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
    let mut dids_vec: Vec<i64> = scope_dids.iter().copied().collect();
    dids_vec.sort_unstable();
    let (scope_notes, scope_cards): (usize, i64) = if dids_vec.is_empty() {
        (0, 0)
    } else if dids_vec.len() <= 800 {
        let ph = (1..=dids_vec.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT count(DISTINCT c.nid), count(*) FROM cards c JOIN notes n ON n.id = c.nid WHERE c.did IN ({ph})"
        );
        let params: Vec<&dyn rusqlite::types::ToSql> = dids_vec
            .iter()
            .map(|d| d as &dyn rusqlite::types::ToSql)
            .collect();
        snap.conn
            .query_row(&sql, params.as_slice(), |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)?)))
            .map_err(|e| e.to_string())?
    } else {
        // 牌组数超过 800 的极端情况：按块查询 distinct nid 并合并去重
        let mut scope_nids: HashSet<i64> = HashSet::new();
        let mut cards_sum = 0i64;
        for chunk in dids_vec.chunks(800) {
            let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT c.nid FROM cards c JOIN notes n ON n.id = c.nid WHERE c.did IN ({ph})"
            );
            let params: Vec<&dyn rusqlite::types::ToSql> = chunk
                .iter()
                .map(|d| d as &dyn rusqlite::types::ToSql)
                .collect();
            let mut stmt = snap.conn.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())?;
            for n in rows {
                scope_nids.insert(n.map_err(|e| e.to_string())?);
            }
            let count_sql = format!("SELECT count(*) FROM cards c JOIN notes n ON n.id = c.nid WHERE c.did IN ({ph})");
            cards_sum += snap.conn.query_row(&count_sql, params.as_slice(), |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())?;
        }
        (scope_nids.len(), cards_sum)
    };
    if scope_notes != job.summary.scanned_notes || scope_cards != job.summary.scanned_cards as i64 {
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
    // 优先用「已合并 WAL 的一致性快照」生成单文件备份；失败时回退原有主库+WAL 复制路径。
    if collection::write_consistent_backup_db(dir).is_err() {
        crate::anki::copy_collection_files(collection_file, dir)?;
    }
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
    // 校验必须看到刚写入后的集合：强制新快照，且只按快照卡片 ID 主键查询，不再全量加载 26.8 万行。
    collection::invalidate_snapshot_cache();
    let snap = collection::snapshot_fresh()?;
    let cids: Vec<i64> = snap_cards.iter().map(|c| c.cid).collect();
    let live = load_cards_by_cids(&snap.conn, &cids)?;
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
    let (notes_after, cards_after): (usize, usize) = snap
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM notes), (SELECT count(*) FROM cards)",
            [],
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
        )
        .map_err(|e| e.to_string())?;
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
    let dir = resolve_backup_dir(&rec).ok_or_else(|| {
        format!(
            "快照缺失，不可校验：找不到非空的 {}/snapshot.jsonl（记录目录：{}）。请重新指定快照目录关联后再试。",
            rec.run_id, rec.backup_dir
        )
    })?;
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
    // 走带 600s 长超时与集合忙碌重试的同步封装（旧 ac("sync") 只有 30s 超时，26 万卡库易超时）。
    match crate::anki::sync_via_ankiconnect().await {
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

/// 只保留用户明确批准的条目，并应用「逐条改目标」：
/// - included_nids 非空时以其为白名单（必须全部存在于当前预览，防止旧界面提交过期 nid）
/// - excluded_nids 额外排除
/// - target_overrides 可改到任一既有牌组；`__keep__` 表示保留原位（从迁移集移除）
fn build_effective_job(job: &Job, req: &ExecuteRequest) -> Result<Job, String> {
    let all_nids: HashSet<i64> = job.entries.iter().map(|e| e.row.nid).collect();
    let included: HashSet<i64> = req.included_nids.iter().copied().collect();
    if !included.is_empty() {
        let unknown: Vec<i64> = included.iter().filter(|n| !all_nids.contains(n)).copied().collect();
        if !unknown.is_empty() {
            return Err(format!(
                "批准执行的清单中有 {} 条笔记不在当前预览里（可能已过期），请重新预览后再确认：{}",
                unknown.len(),
                unknown.iter().take(5).map(|n| n.to_string()).collect::<Vec<_>>().join("、")
            ));
        }
    }
    let excluded: HashSet<i64> = req.excluded_nids.iter().copied().collect();
    let mut entries = Vec::new();
    for e in &job.entries {
        let nid = e.row.nid;
        if !included.is_empty() && !included.contains(&nid) {
            continue;
        }
        if excluded.contains(&nid) {
            continue;
        }
        let mut e2 = e.clone();
        if let Some(t) = req.target_overrides.get(&nid) {
            let t = t.trim();
            if t == KEEP_TARGET {
                // 逐条改为「保留原位」→ 不迁移
                continue;
            }
            if !t.is_empty() {
                e2.row.target_deck = t.to_string();
            }
        }
        entries.push(e2);
    }
    let mut eff = job.clone();
    eff.entries = entries;
    Ok(eff)
}

/// 汇总执行成功后将写入台账的标记：
/// - 只为「用户批准且通过预检的迁移项」（`effective.entries`）写 `rule_moved`，摘要按实际执行后 new_did 计算；
///   未批准/被取消/改目标为 __keep__ 的条目不会写入迁移台账。
/// - 显式 `__keep__` 规则产生的 `rule_kept` 标记随方案版本写入（隐式保留引擎已不再产生该标记）；
///   若某 nid 同时出现在本轮迁移标记里，以迁移结果为准。
fn build_effective_ledger_marks(
    job: &Job,
    effective: &Job,
    executed_card_pairs: &[(i64, i64, i64)], // (cid, nid, new_did)
) -> Vec<LedgerMark> {
    let mut eff_marks: Vec<LedgerMark> = Vec::new();
    let orig_version: HashMap<i64, String> = job
        .ledger_marks
        .iter()
        .filter(|m| m.kind == super::ledger::KIND_RULE_MOVED)
        .map(|m| (m.nid, m.rule_set_version.clone()))
        .collect();
    let mut moved_cards_by_nid: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
    for (cid, nid, new_did) in executed_card_pairs {
        moved_cards_by_nid.entry(*nid).or_default().push((*cid, *new_did));
    }
    for e in &effective.entries {
        let nid = e.row.nid;
        let cards = moved_cards_by_nid.get(&nid).cloned().unwrap_or_default();
        eff_marks.push(LedgerMark {
            nid,
            deck: e.row.target_deck.clone(),
            kind: super::ledger::KIND_RULE_MOVED,
            card_sig: super::ledger::card_sig(&cards),
            rule_id: e.row.rule_id.clone(),
            rule_set_version: orig_version.get(&nid).cloned().unwrap_or_default(),
            locked: false,
        });
    }
    for m in &job.ledger_marks {
        if m.kind == super::ledger::KIND_RULE_KEPT
            && !eff_marks.iter().any(|em| em.nid == m.nid)
        {
            eff_marks.push(m.clone());
        }
    }
    eff_marks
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
    let effective = build_effective_job(&job, &req)?;
    if effective.entries.is_empty() {
        return Err("已批准的迁移列表为空：请至少勾选一条要迁移的笔记（或取消「保留原位」）后再执行。".into());
    }
    ac_ready().await?;

    emit_progress(app, "preflight", 0, effective.entries.len(), 0, "执行前校验中（仅校验已批准的笔记）…");
    let job_pre = effective.clone();
    let pre = tauri::async_runtime::spawn_blocking(move || preflight(&job_pre))
        .await
        .map_err(|e| e.to_string())??;

    let run_id = new_run_id();
    let run_dir = crate::anki::backup_root().join("classify").join(&run_id);
    let created_at = now_iso();
    let planned_notes = effective.entries.len();
    let planned_cards: usize = pre.snap_cards.len();
    let meta = RunMeta {
        run_id: run_id.clone(),
        created_at: created_at.clone(),
        notes_before: pre.notes_before,
        cards_before: pre.cards_before,
        planned_notes,
        planned_cards,
    };

    emit_progress(app, "backup", 0, planned_cards, 0, "正在备份整库并写入卡片快照…");
    let job_b = effective.clone();
    let meta_b = meta.clone();
    let dir_b = run_dir.clone();
    let snap_b = pre.snap_cards.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let col = collection::collection_path()?;
        write_backup_files(&dir_b, &col, &meta_b, &job_b, &snap_b)
    })
    .await
    .map_err(|e| e.to_string())??;

    // 以预检后的实际卡片映射生成本轮台账标记（迁移行按实际 new_did 计算摘要）
    let executed_card_pairs: Vec<(i64, i64, i64)> =
        pre.snap_cards.iter().map(|sc| (sc.cid, sc.nid, sc.new_did)).collect();
    let eff_marks = build_effective_ledger_marks(&job, &effective, &executed_card_pairs);
    let before_nids: Vec<i64> = eff_marks.iter().map(|m| m.nid).collect();
    let dir_l = run_dir.clone();
    emit_progress(app, "backup", 0, planned_cards, 0, "正在保存执行前台账行（用于回滚恢复）…");
    tauri::async_runtime::spawn_blocking(move || super::ledger::snapshot_before(&dir_l, &before_nids))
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
            tokio::task::yield_now().await;
        }
    }
    collection::invalidate_snapshot_cache();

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
        match super::ledger::apply_marks(&run_id, &eff_marks) {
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

    let record = RunRecord {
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
        snapshot_available: true,
        snapshot_cards: Some(planned_cards),
        resolved_backup_dir: Some(run_dir.display().to_string()),
        approved_notes: Some(planned_notes),
        approved_cards: Some(planned_cards),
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
    let run_dir = resolve_backup_dir(&list[pos]).ok_or_else(|| {
        format!(
            "快照缺失，不可回滚：找不到非空的 {}/snapshot.jsonl（记录目录：{}）。可在运行历史里重新指定快照目录关联后再试。",
            run_id, list[pos].backup_dir
        )
    })?;
    let snap_cards = read_snapshot_file(&run_dir)?;
    ac_ready().await?;

    // 回滚前逐卡预检：只回滚「当前仍在这次运行的目标牌组」的卡片；
    // 后来被手动/外部移到其他牌组的、或已不存在的卡片跳过并列清单，绝不把用户后来自行移动的卡搬回去。
    let cids_rb: Vec<i64> = snap_cards.iter().map(|c| c.cid).collect();
    let (ui_by_did, live) = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let live_snap = collection::snapshot_fresh()?;
        let deck_db = collection::deck_map(&live_snap)?;
        let ui_by_did: HashMap<i64, String> = deck_db
            .into_iter()
            .map(|(id, n)| (id, n.replace('\u{1f}', "::")))
            .collect();
        let live = load_cards_by_cids(&live_snap.conn, &cids_rb)?;
        Ok((ui_by_did, live))
    })
    .await
    .map_err(|e| e.to_string())??;
    let total = snap_cards.len();
    let mut eligible: Vec<SnapCard> = Vec::new();
    let mut skipped_manual = 0usize;
    let mut skipped_missing = 0usize;
    let mut skipped_items: Vec<super::RollbackSkipItem> = Vec::new();
    for c in &snap_cards {
        match live.get(&c.cid) {
            None => {
                skipped_missing += 1;
                if skipped_items.len() < 200 {
                    skipped_items.push(super::RollbackSkipItem {
                        cid: c.cid,
                        nid: c.nid,
                        expected_deck: c.new_name.clone(),
                        current_deck: "(卡片不存在)".into(),
                        reason: "卡片已不存在（可能已删除）".into(),
                    });
                }
            }
            Some(lc) => {
                if lc.did != c.new_did {
                    skipped_manual += 1;
                    if skipped_items.len() < 200 {
                        skipped_items.push(super::RollbackSkipItem {
                            cid: c.cid,
                            nid: c.nid,
                            expected_deck: c.new_name.clone(),
                            current_deck: ui_by_did
                                .get(&lc.did)
                                .cloned()
                                .unwrap_or_else(|| "(未知牌组)".into()),
                            reason: "当前已不在该次运行的目标牌组（之后被手动/外部移动），跳过".into(),
                        });
                    }
                } else {
                    eligible.push(c.clone());
                }
            }
        }
    }
    let eligible_total = eligible.len();

    let mut by_old: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for c in &eligible {
        by_old.entry(c.old_name.clone()).or_default().push(c.cid);
    }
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
                eligible_total,
                eligible_total.saturating_sub(done),
                &format!("回滚到「{}」（跳过 {} 张）", old_deck, skipped_manual + skipped_missing),
            );
            if !ok {
                break 'outer;
            }
            tokio::task::yield_now().await;
        }
    }
    collection::invalidate_snapshot_cache();
    let failed = eligible_total.saturating_sub(done);
    let sync_msg = if sync_after && failed == 0 && done > 0 {
        match crate::anki::sync_via_ankiconnect().await {
            Ok(_) => "，已同步到当前同步服务",
            Err(_) => "，但同步到当前服务失败（不影响本地回滚）",
        }
    } else {
        ""
    };
    let skip_note = if skipped_manual + skipped_missing > 0 {
        format!(
            "；跳过 {} 张（已手动/外部移动 {} 张、已不存在 {} 张）",
            skipped_manual + skipped_missing,
            skipped_manual,
            skipped_missing
        )
    } else {
        String::new()
    };
    if failed == 0 {
        let now = now_iso();
        let rec = &mut list[pos];
        rec.rolled_back = true;
        rec.rolled_back_at = Some(now.clone());
        save_history(&list)?;
        // 回滚成功：删除本轮写入的台账行，并恢复执行前保存的旧行（ledger_before.jsonl）
        let restored = match super::ledger::restore_run(&run_dir, run_id) {
            Ok(n) => n,
            Err(e) => {
                // 台账恢复失败不应推翻已经完成的卡片回滚，但要在日志与结果里明示
                first_err = Some(format!("卡片已回滚，但恢复台账旧行失败：{e}"));
                0
            }
        };
        let rb = serde_json::json!({
            "run_id": run_id,
            "at": now_iso(),
            "total_cards": total,
            "eligible_cards": eligible_total,
            "done_cards": done,
            "failed_cards": failed,
            "skipped_manual_cards": skipped_manual,
            "skipped_missing_cards": skipped_missing,
            "skipped_items": skipped_items,
            "restored_ledger_rows": restored,
        });
        let _ = fs::write(
            run_dir.join("rollback_result.json"),
            serde_json::to_string_pretty(&rb).map_err(|e| e.to_string())?,
        );
        crate::anki::write_log(
            LOG_ROLLBACK_ACTION,
            &format!("{} · 运行 {}", list[pos].rule_set_name, run_id),
            done as i64,
            &format!("成功回滚 {} 张{}", done, skip_note),
        );
        emit_refresh(app);
        emit_progress(app, "done", done, eligible_total, 0, "回滚完成");
        let summary = if let Some(e) = &first_err {
            format!("已按快照回滚 {} 张卡片到原牌组{}{}（{}）", done, if done > 0 { sync_msg } else { "" }, skip_note, e)
        } else {
            format!("已按快照回滚 {} 张卡片到原牌组{}{}", done, if done > 0 { sync_msg } else { "" }, skip_note)
        };
        Ok(RollbackResult {
            run_id: run_id.to_string(),
            total_cards: total,
            done_cards: done,
            failed_cards: 0,
            skipped_manual_cards: skipped_manual,
            skipped_missing_cards: skipped_missing,
            skipped_items,
            restored_ledger_rows: restored,
            error: first_err,
            summary,
        })
    } else {
        let msg = if cancelled {
            "回滚已取消（尚未完成，可重新执行回滚）".to_string()
        } else {
            format!(
                "回滚未完成：成功 {} 张 / 失败 {} 张{}{}",
                done,
                failed,
                skip_note,
                first_err
                    .as_ref()
                    .map(|e| format!("（{}）", e))
                    .unwrap_or_default()
            )
        };
        emit_refresh(app);
        emit_progress(app, "done", done, eligible_total, failed, &msg);
        Ok(RollbackResult {
            run_id: run_id.to_string(),
            total_cards: total,
            done_cards: done,
            failed_cards: failed,
            skipped_manual_cards: skipped_manual,
            skipped_missing_cards: skipped_missing,
            skipped_items,
            restored_ledger_rows: 0,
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

    fn plan_entry(nid: i64, target: &str) -> engine::PlanEntry {
        engine::PlanEntry {
            row: PlanRow {
                nid,
                current_deck: "未分类".into(),
                target_deck: target.into(),
                rule_id: format!("r{nid}"),
                rule_name: "规则".into(),
                category: "分类".into(),
                question: "题".into(),
                stem: "题".into(),
                answer_preview: String::new(),
                tags: String::new(),
                source_text: String::new(),
                book: String::new(),
                chapter: String::new(),
                cards: 1,
                pool: "auto".into(),
                demoted: false,
                score: 0,
                reason: String::new(),
                other_rules: Vec::new(),
            },
            card_ids: vec![nid * 10],
        }
    }

    fn mk_job(nids: &[i64]) -> Job {
        let entries: Vec<_> = nids
            .iter()
            .map(|n| plan_entry(*n, if *n == 2 { "目标B" } else { "目标A" }))
            .collect();
        Job { summary: Default::default(), entries, ledger_marks: Vec::new() }
    }

    #[test]
    fn build_effective_job_honors_approved_subset_overrides_and_keep() {
        let job = mk_job(&[1, 2, 3]);
        // 空 included/excluded 兼容旧客户端：保持全部
        let all = build_effective_job(&job, &ExecuteRequest { job_id: "j".into(), sync_after: false, included_nids: vec![], excluded_nids: vec![], target_overrides: Default::default() }).unwrap();
        assert_eq!(all.entries.len(), 3);
        // 只批准 1、2，并排除 2
        let sub = build_effective_job(&job, &ExecuteRequest { job_id: "j".into(), sync_after: false, included_nids: vec![1, 2], excluded_nids: vec![2], target_overrides: Default::default() }).unwrap();
        assert_eq!(sub.entries.iter().map(|e| e.row.nid).collect::<Vec<_>>(), vec![1]);
        // 逐条改目标：1 改到新目标；2 改为 __keep__ 保留原位（移出迁移集）；3 未批准不执行
        let mut ov = BTreeMap::new();
        ov.insert(1, "新目标".to_string());
        ov.insert(2, "__keep__".to_string());
        let eff = build_effective_job(&job, &ExecuteRequest { job_id: "j".into(), sync_after: false, included_nids: vec![1, 2, 3], excluded_nids: vec![], target_overrides: ov }).unwrap();
        assert_eq!(eff.entries.len(), 2);
        assert_eq!(eff.entries.iter().find(|e| e.row.nid == 1).unwrap().row.target_deck, "新目标");
        assert!(eff.entries.iter().all(|e| e.row.nid != 2), "__keep__ 必须移出迁移集");
        assert_eq!(eff.entries.iter().find(|e| e.row.nid == 3).unwrap().row.target_deck, "目标A");
        // 批准清单包含不在当前预览的 nid（预览已过期）必须报错
        let err = match build_effective_job(&job, &ExecuteRequest { job_id: "j".into(), sync_after: false, included_nids: vec![1, 99], excluded_nids: vec![], target_overrides: Default::default() }) {
            Ok(_) => panic!("批准清单包含未知 nid 必须报错"),
            Err(e) => e,
        };
        assert!(err.contains("99") && err.contains("重新预览"), "错误应指出过期 nid 并要求重新预览: {err}");
        // 原始 job 不能被就地修改
        assert_eq!(job.entries[0].row.target_deck, "目标A");
    }

    #[test]
    fn effective_ledger_marks_only_include_approved_moves_and_keep_version() {
        let mut job = mk_job(&[1, 2, 3]);
        job.ledger_marks = vec![
            LedgerMark { nid: 1, deck: "目标A".into(), kind: super::ledger::KIND_RULE_MOVED.into(), card_sig: String::new(), rule_id: "r1".into(), rule_set_version: "v31:abc".into(), locked: false },
            LedgerMark { nid: 2, deck: "目标B".into(), kind: super::ledger::KIND_RULE_MOVED.into(), card_sig: String::new(), rule_id: "r1".into(), rule_set_version: "v31:abc".into(), locked: false },
            LedgerMark { nid: 3, deck: "目标A".into(), kind: super::ledger::KIND_RULE_MOVED.into(), card_sig: String::new(), rule_id: "r1".into(), rule_set_version: "v31:abc".into(), locked: false },
            LedgerMark { nid: 4, deck: "原牌组".into(), kind: super::ledger::KIND_RULE_KEPT.into(), card_sig: "sig4".into(), rule_id: "keep-r".into(), rule_set_version: "v31:abc".into(), locked: false },
        ];
        // 只批准 1（改目标到 新目标），2 未批准，3 被排除
        let req = ExecuteRequest {
            job_id: "j".into(),
            sync_after: false,
            included_nids: vec![1],
            excluded_nids: vec![],
            target_overrides: [ (1i64, "新目标".to_string()) ].into_iter().collect(),
        };
        let effective = build_effective_job(&job, &req).unwrap();
        let pairs = vec![(10i64, 1i64, 99i64), (20, 2, 98)];
        let marks = build_effective_ledger_marks(&job, &effective, &pairs);
        let moved: Vec<_> = marks.iter().filter(|m| m.kind == super::ledger::KIND_RULE_MOVED).collect();
        assert_eq!(moved.len(), 1, "未批准的 nid=2 不得写入迁移台账");
        assert_eq!(moved[0].nid, 1);
        assert_eq!(moved[0].deck, "新目标");
        assert_eq!(moved[0].rule_set_version, "v31:abc");
        assert_eq!(moved[0].card_sig, super::ledger::card_sig(&[(10, 99)]));
        let kept: Vec<_> = marks.iter().filter(|m| m.kind == super::ledger::KIND_RULE_KEPT).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].nid, 4);
    }

    fn run_rec(run_id: &str, backup_dir: &str, rolled: bool, rolled_at: Option<&str>) -> RunRecord {
        RunRecord {
            run_id: run_id.into(),
            created_at: "2026-12-01T00:00:00+08:00".into(),
            finished_at: "2026-12-01T00:00:01+08:00".into(),
            rule_set_name: "v3".into(),
            source_decks: vec!["未分类".into()],
            include_children: true,
            scanned_notes: 10,
            planned_notes: 3,
            planned_cards: 3,
            done_cards: if rolled { 0 } else { 3 },
            failed_cards: 0,
            status: "done".into(),
            error: None,
            backup_dir: backup_dir.into(),
            verified: Some(true),
            verify_summary: None,
            rolled_back: rolled,
            rolled_back_at: rolled_at.map(|s| s.to_string()),
            sync_after: false,
            sync_ok: None,
            sync_error: None,
            snapshot_available: false,
            snapshot_cards: None,
            resolved_backup_dir: None,
            approved_notes: Some(3),
            approved_cards: Some(3),
        }
    }

    fn with_temp_apply_env<T>(tag: &str, f: impl FnOnce(&std::path::Path) -> T) -> T {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let _g = crate::classify::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_s = std::env::var("ANKIHUB_SETTINGS_DIR").ok();
        let prev_b = std::env::var("ANKIHUB_BACKUP_DIR").ok();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ankihub-apply-test-{tag}-{}-{}-{}", std::process::id(), stamp, SEQ.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("settings")).unwrap();
        fs::create_dir_all(dir.join("backups")).unwrap();
        std::env::set_var("ANKIHUB_SETTINGS_DIR", dir.join("settings"));
        std::env::set_var("ANKIHUB_BACKUP_DIR", dir.join("backups"));
        let out = f(&dir);
        match prev_s { Some(v) => std::env::set_var("ANKIHUB_SETTINGS_DIR", v), None => std::env::remove_var("ANKIHUB_SETTINGS_DIR") }
        match prev_b { Some(v) => std::env::set_var("ANKIHUB_BACKUP_DIR", v), None => std::env::remove_var("ANKIHUB_BACKUP_DIR") }
        let _ = fs::remove_dir_all(&dir);
        out
    }

    fn write_snap(dir: &std::path::Path, lines: usize) {
        fs::create_dir_all(dir).unwrap();
        let mut out = String::new();
        for i in 0..lines {
            out.push_str(&format!("{{\"cid\":{}}}\n", i + 1));
        }
        fs::write(dir.join("snapshot.jsonl"), out).unwrap();
    }

    #[test]
    fn history_health_relink_and_cleanup_only_rolled_back_under_root_beyond_keep() {
        with_temp_apply_env("cleanup", |dir| {
            let root = dir.join("backups").join("classify");
            let old_dir = root.join("run-old");
            let keep_dir = root.join("run-keep");
            let unrolled_dir = root.join("run-unrolled");
            let missing_record_dir = root.join("run-moved-away");
            let moved_to = dir.join("moved").join("run-moved-away");
            write_snap(&old_dir, 2);
            write_snap(&keep_dir, 2);
            write_snap(&unrolled_dir, 2);
            write_snap(&moved_to, 3);

            save_history(&[
                run_rec("run-old", &old_dir.display().to_string(), true, Some("2026-12-01T10:00:00+08:00")),
                run_rec("run-keep", &keep_dir.display().to_string(), true, Some("2026-12-02T10:00:00+08:00")),
                run_rec("run-unrolled", &unrolled_dir.display().to_string(), false, None),
                run_rec("run-moved-away", &missing_record_dir.display().to_string(), true, Some("2026-12-03T10:00:00+08:00")),
            ])
            .unwrap();

            let hist = history().unwrap();
            let by = |id: &str| hist.iter().find(|r| r.run_id == id).unwrap();
            assert!(by("run-old").snapshot_available && by("run-old").snapshot_cards == Some(2));
            assert!(!by("run-moved-away").snapshot_available, "记录目录不存在且回退目录也没有快照时必须报缺失");
            assert!(by("run-moved-away").resolved_backup_dir.is_none());

            // 重关联：无效目录报错；有效目录写回并健康
            let bad = relink_history("run-moved-away", dir.join("no-such-dir").display().to_string()).unwrap_err();
            assert!(bad.contains("snapshot.jsonl"), "错误应说明缺少 snapshot.jsonl: {bad}");
            let relinked = relink_history("run-moved-away", moved_to.display().to_string()).unwrap();
            assert!(relinked.snapshot_available);
            assert_eq!(relinked.snapshot_cards, Some(3));
            let hist2 = history().unwrap();
            let rel = hist2.iter().find(|r| r.run_id == "run-moved-away").unwrap();
            assert!(rel.snapshot_available && rel.snapshot_cards == Some(3));
            // moved_to 不在 classify/ 根下 → 不参与清理；剩下 root 下已回滚的 old/keep，保留最新 1 个 → 只清 old
            let prev = cleanup_preview(1).unwrap();
            assert_eq!(prev.candidates.len(), 1, "应只候选 run-old: {:?}", prev.candidates);
            assert_eq!(prev.candidates[0].run_id, "run-old");
            let res = cleanup_run(1).unwrap();
            assert_eq!(res.removed_dirs, 1);
            assert!(!old_dir.exists(), "超过保留数的已回滚目录应被删除");
            assert!(keep_dir.exists(), "保留数内最新已回滚目录不能删除");
            assert!(unrolled_dir.exists(), "未回滚目录绝不能删除");
            assert!(moved_to.exists(), "不在 classify 根下的目录绝不能删除");
            assert!(res.errors.is_empty());
        });
    }
}
