//! 极致瘦身：清理空笔记 / 异常笔记 / 重复笔记 / 孤立对象，清理未引用附件与重复副本，
//! 以及可选的 PNG → WebP 转码。
//!
//! 所有判定只基于本地集合结构，保守优先：
//! - 类别优先级：空笔记 > 异常 > 重复 > 孤立，同一条笔记只计入第一个命中的类别；
//! - 含复习记录的空笔记默认跳过；
//! - 附件清理默认移动到本轮备份目录 `media_removed/`，不直接永久删除。

use super::media;
use super::media_compress;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct CleanupOptions {
    pub empty_notes: bool,
    pub empty_include_studied: bool,
    pub orphan: bool,
    pub duplicate_notes: bool,
    pub malformed_notes: bool,
    pub unused_media: bool,
    pub delete_media_permanent: bool,
    pub png_to_webp: bool,
}

impl Default for CleanupOptions {
    fn default() -> Self {
        Self {
            empty_notes: true,
            empty_include_studied: false,
            orphan: true,
            duplicate_notes: true,
            malformed_notes: true,
            unused_media: true,
            delete_media_permanent: false,
            png_to_webp: false,
        }
    }
}

impl CleanupOptions {
    pub fn any_db(&self) -> bool {
        self.empty_notes || self.orphan || self.duplicate_notes || self.malformed_notes
    }
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct EmptyNotesPreview {
    pub count: u64,
    pub bytes: u64,
    pub skipped_studied: u64,
    pub samples: Vec<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct OrphanPreview {
    pub notes: u64,
    pub cards: u64,
    pub revlog: u64,
    pub bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DupNoteSample {
    pub keep_id: i64,
    pub drop_ids: Vec<i64>,
    pub fields_preview: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DupNotesPreview {
    pub groups: u64,
    pub notes: u64,
    pub cards: u64,
    pub revlog: u64,
    pub bytes: u64,
    pub samples: Vec<DupNoteSample>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MalformedSample {
    pub id: i64,
    pub reason: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MalformedPreview {
    pub count: u64,
    pub samples: Vec<MalformedSample>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct UnusedMediaPreview {
    pub count: u64,
    pub bytes: u64,
    pub samples: Vec<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DupMediaPreview {
    pub count: u64,
    pub bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PngWebpPreview {
    pub candidates: u64,
    pub bytes: u64,
    pub estimated_saved_bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPreview {
    pub empty_notes: EmptyNotesPreview,
    pub orphan: OrphanPreview,
    pub duplicate_notes: DupNotesPreview,
    pub malformed_notes: MalformedPreview,
    pub unused_media: UnusedMediaPreview,
    pub dup_media_after_dedupe: DupMediaPreview,
    pub png_to_webp_estimate: Option<PngWebpPreview>,
    pub estimated_reclaim_bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanupResult {
    pub db_cleaned: bool,
    pub empty_notes: u64,
    pub empty_skipped_studied: u64,
    pub malformed_notes: u64,
    pub duplicate_groups: u64,
    pub duplicate_notes: u64,
    pub duplicate_cards: u64,
    pub duplicate_revlog: u64,
    pub orphan_notes: u64,
    pub orphan_cards: u64,
    pub orphan_revlog: u64,
    pub db_bytes_estimate: u64,
    pub media_cleaned: bool,
    pub media_dedupe_files: u64,
    pub media_dedupe_notes: u64,
    pub media_removed_files: u64,
    pub media_removed_bytes: u64,
    pub media_permanent_deleted: u64,
    pub media_backup_dir: String,
    pub png_webp_converted: u64,
    pub png_webp_bytes_saved: u64,
    pub png_webp_notes_updated: u64,
    pub media_canceled: bool,
    pub media_examples: Vec<String>,
}

// ---------------------------------------------------------------- 数据库扫描

#[derive(Clone, Debug)]
struct NoteRow {
    id: i64,
    mid: i64,
    flds: String,
    tags: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CardRow {
    id: i64,
    nid: i64,
    ord: i64,
    did: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct DupGroupAudit {
    keep: i64,
    drop: Vec<i64>,
    merged_tags: String,
    preview: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DbAudit {
    notes: Vec<NoteRow>,
    cards: Vec<CardRow>,
    note_map: HashMap<i64, usize>,
    cards_by_note: HashMap<i64, Vec<i64>>,
    rev_by_card: HashMap<i64, u64>,
    empty_ids: HashSet<i64>,
    empty_bytes: u64,
    empty_samples: Vec<String>,
    skipped_studied: u64,
    malformed: Vec<(i64, String)>,
    malformed_bytes: u64,
    dup_groups: Vec<DupGroupAudit>,
    dup_drop_ids: HashSet<i64>,
    dup_bytes: u64,
    orphan_note_ids: HashSet<i64>,
    orphan_note_bytes: u64,
    orphan_card_ids: Vec<i64>,
    orphan_card_bytes: u64,
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1 LIMIT 1",
        params![name],
        |_| Ok(()),
    )
    .is_ok()
}


fn contains_ci_bytes(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut pos = 0usize;
    while pos <= last_start {
        let Some(rel) = hay[pos..=last_start].iter().position(|b| b.eq_ignore_ascii_case(&first)) else {
            return false;
        };
        let i = pos + rel;
        if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return true;
        }
        pos = i + 1;
    }
    false
}

fn looks_empty(flds: &str) -> bool {
    let b = flds.as_bytes();
    let n = b.len();
    // 先做纯文本非空白单遍早停：等价于去掉标签与 \x1f、把三种 nbsp 实体视为空格后 trim().is_empty()。
    // 99% 的非空笔记在前几个字节就能确定非空，完全不用再做媒体关键字扫描。
    let mut i = 0usize;
    let mut in_tag = false;
    let mut has_non_ws_text = false;
    while i < n {
        let c = b[i];
        if c == b'<' {
            in_tag = true;
            i += 1;
            continue;
        }
        if c == b'>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if in_tag || c == 0x1f {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"&nbsp;") || b[i..].starts_with(b"&NBSP;") {
            i += 6;
            continue;
        }
        if b[i..].starts_with(b"&#160;") {
            i += 6;
            continue;
        }
        let ch = flds[i..].chars().next().unwrap_or('\0');
        if !ch.is_whitespace() {
            has_non_ws_text = true;
            break;
        }
        i += ch.len_utf8();
    }
    if has_non_ws_text {
        return false;
    }
    // 纯空白正文：仅当不含媒体引用 / cloze / 声音标签时才算空笔记（与原判定布尔等价）。
    if contains_ci_bytes(b, b"[sound:") || flds.contains("{{c") || contains_ci_bytes(b, b"src=") || contains_ci_bytes(b, b"data:") {
        return false;
    }
    if contains_ci_bytes(b, b"<img") || contains_ci_bytes(b, b"<audio") || contains_ci_bytes(b, b"<video") {
        return false;
    }
    true
}

fn strip_preview(flds: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in flds.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let s = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = s.chars().take(48).collect();
    if trimmed.is_empty() {
        "(空)".to_string()
    } else {
        trimmed
    }
}

fn note_est_bytes(n: &NoteRow) -> u64 {
    (n.flds.len() + n.tags.len() + 96) as u64
}

pub(crate) fn analyze_db(conn: &Connection, include_studied: bool) -> Result<DbAudit, String> {
    let mut audit = DbAudit::default();

    {
        let mut stmt = conn
            .prepare("SELECT id, mid, flds, tags FROM notes")
            .map_err(|e| format!("读取笔记失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| format!("查询笔记失败：{e}"))?;
        while let Some(row) = rows.next().map_err(|e| format!("读取笔记行失败：{e}"))? {
            let id: i64 = row.get(0).map_err(|e| e.to_string())?;
            let mid: i64 = row.get(1).map_err(|e| e.to_string())?;
            let flds: String = row.get::<_, Option<String>>(2).map_err(|e| e.to_string())?.unwrap_or_default();
            let tags: String = row.get::<_, Option<String>>(3).map_err(|e| e.to_string())?.unwrap_or_default();
            let idx = audit.notes.len();
            audit.note_map.insert(id, idx);
            audit.notes.push(NoteRow { id, mid, flds, tags });
        }
    }
    {
        let mut stmt = conn
            .prepare("SELECT id, nid, ord, did FROM cards")
            .map_err(|e| format!("读取卡片失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| format!("查询卡片失败：{e}"))?;
        while let Some(row) = rows.next().map_err(|e| format!("读取卡片行失败：{e}"))? {
            let id: i64 = row.get(0).map_err(|e| e.to_string())?;
            let nid: i64 = row.get(1).map_err(|e| e.to_string())?;
            let ord: i64 = row.get(2).map_err(|e| e.to_string())?;
            let did: i64 = row.get(3).map_err(|e| e.to_string())?;
            audit.cards.push(CardRow { id, nid, ord, did });
            audit.cards_by_note.entry(nid).or_default().push(id);
        }
    }
    {
        audit.rev_by_card.reserve(65_536);
        let mut stmt = conn
            .prepare("SELECT cid FROM revlog")
            .map_err(|e| format!("读取复习记录失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| format!("查询复习记录失败：{e}"))?;
        while let Some(row) = rows.next().map_err(|e| format!("读取复习记录行失败：{e}"))? {
            let cid: i64 = row.get(0).map_err(|e| e.to_string())?;
            *audit.rev_by_card.entry(cid).or_insert(0) += 1;
        }
    }

    let has_nt = super::merge::has_notetype_tables(conn);
    let (nt_ids, field_counts): (HashSet<i64>, HashMap<i64, i64>) = if has_nt {
        let mut nt_ids = HashSet::new();
        if let Ok(mut stmt) = conn.prepare("SELECT id FROM notetypes") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    nt_ids.insert(id);
                }
            }
        }
        let mut fc = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT ntid, count(*) FROM fields GROUP BY ntid") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) {
                for pair in rows.flatten() {
                    fc.insert(pair.0, pair.1);
                }
            }
        }
        (nt_ids, fc)
    } else {
        (HashSet::new(), HashMap::new())
    };

    let mut assigned: HashSet<i64> = HashSet::new();
    let mut dup_map: HashMap<String, Vec<i64>> = HashMap::new();
    let mut key_buf = String::with_capacity(256);
    use std::fmt::Write as _;
    for n in audit.notes.iter() {
        if looks_empty(&n.flds) {
            let studied = audit
                .cards_by_note
                .get(&n.id)
                .map(|ids| ids.iter().any(|c| audit.rev_by_card.get(c).copied().unwrap_or(0) > 0))
                .unwrap_or(false);
            if studied && !include_studied {
                audit.skipped_studied += 1;
                assigned.insert(n.id);
                continue;
            }
            audit.empty_ids.insert(n.id);
            audit.empty_bytes += note_est_bytes(n);
            if audit.empty_samples.len() < 5 {
                audit.empty_samples.push(format!("#{} {}", n.id, strip_preview(&n.flds)));
            }
            assigned.insert(n.id);
            continue;
        }
        if has_nt {
            let malformed_reason = if !nt_ids.is_empty() && !nt_ids.contains(&n.mid) {
                Some("笔记类型不存在".to_string())
            } else if n.flds.trim().is_empty() {
                Some("字段为空".to_string())
            } else {
                match field_counts.get(&n.mid) {
                    Some(expected) if *expected > 0 => {
                        let actual = n.flds.split('\x1f').count() as i64;
                        if actual != *expected {
                            Some(format!("字段数不符（{} / 应为 {}）", actual, expected))
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };
            if let Some(reason) = malformed_reason {
                audit.malformed.push((n.id, reason));
                audit.malformed_bytes += note_est_bytes(n);
                assigned.insert(n.id);
                continue;
            }
        }
        key_buf.clear();
        let _ = write!(key_buf, "{}\0", n.mid);
        for (fi, f) in n.flds.split('\x1f').enumerate() {
            if fi > 0 {
                key_buf.push('\x1f');
            }
            match super::content::minify_field(f) {
                Some(nf) => key_buf.push_str(&nf),
                None => key_buf.push_str(f),
            }
        }
        key_buf.push('\0');
        if let Some(ids) = dup_map.get_mut(key_buf.as_str()) {
            ids.push(n.id);
        } else {
            dup_map.insert(key_buf.clone(), vec![n.id]);
        }
    }

    for (_key, ids) in dup_map.iter() {
        if ids.len() < 2 {
            continue;
        }
        let mut sorted = ids.clone();
        sorted.sort_by_key(|id| {
            let rev: u64 = audit
                .cards_by_note
                .get(id)
                .map(|cs| cs.iter().map(|c| audit.rev_by_card.get(c).copied().unwrap_or(0)).sum())
                .unwrap_or(0);
            (std::cmp::Reverse(rev), *id)
        });
        let keep = sorted[0];
        let drop: Vec<i64> = sorted[1..].to_vec();
        let mut tags_set: BTreeSet<String> = BTreeSet::new();
        for id in ids.iter() {
            if let Some(idx) = audit.note_map.get(id) {
                for t in audit.notes[*idx].tags.split_whitespace() {
                    tags_set.insert(t.to_string());
                }
            }
        }
        let merged_tags = tags_set.into_iter().collect::<Vec<_>>().join(" ");
        let preview = audit
            .note_map
            .get(&keep)
            .map(|i| strip_preview(&audit.notes[*i].flds))
            .unwrap_or_default();
        for id in ids.iter() {
            if let Some(idx) = audit.note_map.get(id) {
                if *id != keep {
                    audit.dup_bytes += note_est_bytes(&audit.notes[*idx]);
                }
            }
        }
        for id in &drop {
            audit.dup_drop_ids.insert(*id);
            assigned.insert(*id);
        }
        audit.dup_groups.push(DupGroupAudit { keep, drop, merged_tags, preview });
    }

    for n in audit.notes.iter() {
        if assigned.contains(&n.id) {
            continue;
        }
        let has_cards = audit.cards_by_note.get(&n.id).map(|v| !v.is_empty()).unwrap_or(false);
        if !has_cards {
            audit.orphan_note_ids.insert(n.id);
            audit.orphan_note_bytes += note_est_bytes(n);
        }
    }

    // 孤立卡片：笔记不存在的卡片、重复 (nid, ord) 中较晚的卡片、牌组不存在的卡片
    let deck_ids: Option<HashSet<i64>> = if table_exists(conn, "decks") {
        let mut set = HashSet::new();
        if let Ok(mut stmt) = conn.prepare("SELECT id FROM decks") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    set.insert(id);
                }
            }
        }
        if set.is_empty() { None } else { Some(set) }
    } else {
        None
    };
    let mut deleted_note_all: HashSet<i64> = HashSet::new();
    deleted_note_all.extend(audit.empty_ids.iter());
    deleted_note_all.extend(audit.malformed.iter().map(|(id, _)| *id));
    deleted_note_all.extend(audit.dup_drop_ids.iter());
    deleted_note_all.extend(audit.orphan_note_ids.iter());

    let mut keep_card_ord: HashMap<(i64, i64), i64> = HashMap::new();
    let mut orphan_card_ids: Vec<i64> = Vec::new();
    for c in audit.cards.iter() {
        let missing_note = !audit.note_map.contains_key(&c.nid);
        let bad_deck = deck_ids.as_ref().map(|d| !d.contains(&c.did)).unwrap_or(false);
        if missing_note || bad_deck || deleted_note_all.contains(&c.nid) {
            if missing_note || bad_deck {
                orphan_card_ids.push(c.id);
            }
            continue;
        }
        match keep_card_ord.get(&(c.nid, c.ord)) {
            Some(prev) if *prev < c.id => orphan_card_ids.push(c.id),
            Some(_) => {
                // 当前 id 更小：之前保留的变成孤立卡片
                if let Some(old) = keep_card_ord.insert((c.nid, c.ord), c.id) {
                    orphan_card_ids.push(old);
                }
            }
            None => {
                keep_card_ord.insert((c.nid, c.ord), c.id);
            }
        }
    }
    orphan_card_ids.sort();
    orphan_card_ids.dedup();
    audit.orphan_card_bytes = orphan_card_ids.len() as u64 * 64;
    audit.orphan_card_ids = orphan_card_ids;
    Ok(audit)
}

/// 按选项过滤后实际要删除的集合。
#[derive(Debug, Default)]
pub(crate) struct ActivePlan {
    pub note_ids: Vec<i64>,
    pub card_ids: Vec<i64>,
    pub revlog_ids: Vec<i64>,
    pub tags_updates: Vec<(i64, String)>,
    pub empty_count: u64,
    pub malformed_count: u64,
    pub dup_groups: u64,
    pub dup_notes: u64,
    pub dup_cards: u64,
    pub dup_revlog: u64,
    pub orphan_notes: u64,
    pub orphan_cards: u64,
    pub orphan_revlog: u64,
    pub db_bytes_estimate: u64,
}

fn build_active(audit: &DbAudit, opts: &CleanupOptions, conn: &Connection) -> ActivePlan {
    let mut plan = ActivePlan::default();
    let mut deleted_notes: HashSet<i64> = HashSet::new();
    let mut dup_drop: HashSet<i64> = HashSet::new();

    if opts.empty_notes {
        plan.empty_count = audit.empty_ids.len() as u64;
        deleted_notes.extend(audit.empty_ids.iter());
    }
    if opts.malformed_notes {
        plan.malformed_count = audit.malformed.len() as u64;
        deleted_notes.extend(audit.malformed.iter().map(|(id, _)| *id));
    }
    if opts.duplicate_notes {
        plan.dup_groups = audit.dup_groups.len() as u64;
        for g in &audit.dup_groups {
            plan.dup_notes += g.drop.len() as u64;
            for id in &g.drop {
                dup_drop.insert(*id);
                deleted_notes.insert(*id);
            }
            if let Some(idx) = audit.note_map.get(&g.keep) {
                let old = &audit.notes[*idx].tags;
                if g.merged_tags != *old {
                    plan.tags_updates.push((g.keep, g.merged_tags.clone()));
                }
            }
        }
    }
    if opts.orphan {
        plan.orphan_notes = audit.orphan_note_ids.len() as u64;
        deleted_notes.extend(audit.orphan_note_ids.iter());
    }

    let mut card_ids: HashSet<i64> = HashSet::new();
    let mut dup_card_ids: HashSet<i64> = HashSet::new();
    for c in &audit.cards {
        if deleted_notes.contains(&c.nid) {
            card_ids.insert(c.id);
            if dup_drop.contains(&c.nid) {
                dup_card_ids.insert(c.id);
            }
        }
    }
    let mut orphan_cards: HashSet<i64> = HashSet::new();
    if opts.orphan {
        for id in &audit.orphan_card_ids {
            orphan_cards.insert(*id);
            card_ids.insert(*id);
        }
    }
    let mut all_card_sorted: Vec<i64> = audit.cards.iter().map(|c| c.id).collect();
    all_card_sorted.sort_unstable();
    let has_card = |cid: i64| -> bool { all_card_sorted.binary_search(&cid).is_ok() };

    let mut revlog_ids: Vec<i64> = Vec::new();
    let mut dup_revlog = 0u64;
    let mut orphan_revlog = 0u64;
    if let Ok(mut stmt) = conn.prepare("SELECT id, cid FROM revlog") {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                let (Ok(rid), Ok(cid)) = (row.get::<_, i64>(0), row.get::<_, i64>(1)) else { continue };
                let missing = !has_card(cid);
                if card_ids.contains(&cid) || (opts.orphan && missing) {
                    revlog_ids.push(rid);
                    if dup_card_ids.contains(&cid) {
                        dup_revlog += 1;
                    } else if orphan_cards.contains(&cid) || missing {
                        orphan_revlog += 1;
                    }
                }
            }
        }
    }
    revlog_ids.sort_unstable();
    plan.dup_cards = dup_card_ids.len() as u64;
    plan.dup_revlog = dup_revlog;
    plan.orphan_cards = orphan_cards.len() as u64;
    plan.orphan_revlog = orphan_revlog;

    plan.note_ids = deleted_notes.iter().copied().collect();
    plan.note_ids.sort();
    plan.card_ids = card_ids.into_iter().collect();
    plan.card_ids.sort();
    plan.revlog_ids = revlog_ids;
    plan.db_bytes_estimate = (if opts.empty_notes { audit.empty_bytes } else { 0 })
        + (if opts.malformed_notes { audit.malformed_bytes } else { 0 })
        + (if opts.duplicate_notes { audit.dup_bytes } else { 0 })
        + (if opts.orphan { audit.orphan_note_bytes + audit.orphan_card_bytes } else { 0 })
        + plan.card_ids.len() as u64 * 64
        + plan.revlog_ids.len() as u64 * 56;
    plan
}

pub(crate) fn apply_plan_in(conn: &Connection, plan: &ActivePlan, now_secs: i64) -> Result<(), String> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启清理事务失败：{e}"))?;
    {
        let mut upd_tags = tx
            .prepare("UPDATE notes SET tags = ?1, mod = ?2, usn = -1 WHERE id = ?3")
            .map_err(|e| format!("准备标签更新失败：{e}"))?;
        for (id, tags) in &plan.tags_updates {
            upd_tags
                .execute(params![tags, now_secs, id])
                .map_err(|e| format!("合并重复笔记标签失败：{e}"))?;
        }
        let mut del_rev = tx
            .prepare("DELETE FROM revlog WHERE id = ?1")
            .map_err(|e| format!("准备删除复习记录失败：{e}"))?;
        for id in &plan.revlog_ids {
            del_rev.execute(params![id]).map_err(|e| format!("删除孤立复习记录失败：{e}"))?;
        }
        let mut del_card = tx
            .prepare("DELETE FROM cards WHERE id = ?1")
            .map_err(|e| format!("准备删除卡片失败：{e}"))?;
        for id in &plan.card_ids {
            del_card.execute(params![id]).map_err(|e| format!("删除无效卡片失败：{e}"))?;
        }
        let mut del_note = tx
            .prepare("DELETE FROM notes WHERE id = ?1")
            .map_err(|e| format!("准备删除笔记失败：{e}"))?;
        for id in &plan.note_ids {
            del_note.execute(params![id]).map_err(|e| format!("删除无效笔记失败：{e}"))?;
        }
    }
    tx.commit().map_err(|e| format!("提交清理事务失败：{e}"))
}

/// 只读预估：数据库清理 + 未引用附件 + 重复附件副本 + PNG→WebP 估算。
pub fn scan_cleanup_preview(conn: &Connection, media_dir: &Path) -> Result<CleanupPreview, String> {
    let audit = analyze_db(conn, false)?;
    let opts = CleanupOptions::default();
    let plan = build_active(&audit, &opts, conn);
    let mut preview = CleanupPreview {
        empty_notes: EmptyNotesPreview {
            count: audit.empty_ids.len() as u64,
            bytes: audit.empty_bytes,
            skipped_studied: audit.skipped_studied,
            samples: audit.empty_samples.clone(),
        },
        orphan: OrphanPreview {
            notes: audit.orphan_note_ids.len() as u64,
            cards: if opts.orphan { audit.orphan_card_ids.len() as u64 } else { 0 },
            revlog: plan.orphan_revlog,
            bytes: audit.orphan_note_bytes + audit.orphan_card_bytes,
        },
        duplicate_notes: DupNotesPreview {
            groups: audit.dup_groups.len() as u64,
            notes: audit.dup_groups.iter().map(|g| g.drop.len() as u64).sum(),
            cards: plan.dup_cards,
            revlog: plan.dup_revlog,
            bytes: audit.dup_bytes,
            samples: audit
                .dup_groups
                .iter()
                .take(5)
                .map(|g| DupNoteSample { keep_id: g.keep, drop_ids: g.drop.clone(), fields_preview: g.preview.clone() })
                .collect(),
        },
        malformed_notes: MalformedPreview {
            count: audit.malformed.len() as u64,
            samples: audit
                .malformed
                .iter()
                .take(5)
                .map(|(id, reason)| MalformedSample { id: *id, reason: reason.clone() })
                .collect(),
        },
        ..Default::default()
    };
    preview.empty_notes.skipped_studied = audit.skipped_studied;

    let info = media::analyze_media(conn, media_dir)?;
    let unused: Vec<String> = info
        .unused
        .iter()
        .filter(|n| is_safe_media_name(n, media_dir))
        .cloned()
        .collect();
    preview.unused_media = UnusedMediaPreview {
        count: unused.len() as u64,
        bytes: unused.iter().map(|n| info.files.get(n).copied().unwrap_or(0)).sum(),
        samples: unused.iter().take(8).cloned().collect(),
    };
    // 去重后会被释放的重复副本（规范文件取名字最短者，模板里出现的不动）
    let mut dup_count = 0u64;
    let mut dup_bytes = 0u64;
    for (size, names) in info.dup_groups.iter() {
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| (n.len(), n.clone()));
        for n in sorted.iter().skip(1) {
            if !info.template_refs.contains(n.as_str()) && is_safe_media_name(n, media_dir) {
                dup_count += 1;
                dup_bytes += *size;
            }
        }
    }
    preview.dup_media_after_dedupe = DupMediaPreview { count: dup_count, bytes: dup_bytes };

    // PNG → WebP 抽样估算（最多 4 张）
    let mut png_files: Vec<(String, u64)> = info
        .files
        .iter()
        .filter(|(n, s)| n.to_ascii_lowercase().ends_with(".png") && **s >= 64 * 1024 && !info.template_refs.contains(n.as_str()))
        .map(|(n, s)| (n.clone(), *s))
        .collect();
    if !png_files.is_empty() {
        let total_bytes: u64 = png_files.iter().map(|(_, s)| *s).sum();
        let sample_n = 4usize.min(png_files.len());
        let step = (png_files.len() / sample_n).max(1);
        let mut saved = 0u64;
        let mut sampled = 0u64;
        for k in 0..sample_n {
            let (name, size) = &png_files[k * step];
            if let Ok(Some(bytes)) = media_compress::png_to_webp_file(&media_dir.join(name), 82) {
                saved += size.saturating_sub(bytes.len() as u64);
            }
            sampled += *size;
        }
        let est = if sampled > 0 { total_bytes * saved / sampled } else { 0 };
        preview.png_to_webp_estimate = Some(PngWebpPreview {
            candidates: png_files.len() as u64,
            bytes: total_bytes,
            estimated_saved_bytes: est,
        });
    }
    png_files.clear();

    preview.estimated_reclaim_bytes = plan.db_bytes_estimate
        + preview.unused_media.bytes
        + preview.dup_media_after_dedupe.bytes
        + preview.png_to_webp_estimate.as_ref().map(|p| p.estimated_saved_bytes).unwrap_or(0);
    Ok(preview)
}

/// 执行数据库清理（不包含附件与 PNG 转 WebP）。返回统计结果。
pub fn run_db_cleanup(conn: &Connection, opts: &CleanupOptions, now_secs: i64) -> Result<CleanupResult, String> {
    let audit = analyze_db(conn, opts.empty_include_studied)?;
    let plan = build_active(&audit, opts, conn);
    let res = CleanupResult {
        db_cleaned: true,
        empty_notes: plan.empty_count,
        empty_skipped_studied: audit.skipped_studied,
        malformed_notes: plan.malformed_count,
        duplicate_groups: plan.dup_groups,
        duplicate_notes: plan.dup_notes,
        duplicate_cards: plan.dup_cards,
        duplicate_revlog: plan.dup_revlog,
        orphan_notes: plan.orphan_notes,
        orphan_cards: plan.orphan_cards,
        orphan_revlog: plan.orphan_revlog,
        db_bytes_estimate: plan.db_bytes_estimate,
        ..Default::default()
    };
    if !plan.note_ids.is_empty() || !plan.card_ids.is_empty() || !plan.revlog_ids.is_empty() || !plan.tags_updates.is_empty() {
        apply_plan_in(conn, &plan, now_secs)?;
    }
    Ok(res)
}

// ---------------------------------------------------------------- 附件清理

fn is_safe_media_name(name: &str, media_dir: &Path) -> bool {
    if name.is_empty() || name.starts_with('_') || name.starts_with('.') || name.eq_ignore_ascii_case("media.db2") {
        return false;
    }
    let p = media_dir.join(name);
    match fs::symlink_metadata(&p) {
        Ok(m) => m.file_type().is_file() && !m.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn move_to_backup(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建备份目录失败：{e}"))?;
    }
    match fs::rename(src, dst) {
        Ok(_) => Ok(()),
        Err(_) => {
            // 跨磁盘：复制后删除源文件
            fs::copy(src, dst).map_err(|e| format!("备份附件失败：{e}"))?;
            fs::remove_file(src).map_err(|e| format!("移除原附件失败：{e}"))
        }
    }
}

fn is_canceled(cancel: &AtomicBool) -> bool {
    // 压缩任务期间若 Anki 被重新打开，stop_if_anki_reopened 会把 cancel 置位并返回 true
    cancel.load(Ordering::SeqCst) || super::stop_if_anki_reopened(cancel, true)
}

/// 附件清理：先做重复引用合并（只改引用），再把未引用附件 + 重复副本移动/删除，最后可选 PNG→WebP。
/// `backup_root` 为本次整库备份目录，附件备份到 `<backup_root>/media_removed/`。
pub fn run_media_cleanup(
    conn: &Connection,
    media_dir: &Path,
    backup_root: Option<&Path>,
    opts: &CleanupOptions,
    quality: u8,
    cancel: &AtomicBool,
    mut result: CleanupResult,
) -> Result<CleanupResult, String> {
    result.media_cleaned = true;
    let removed_dir = backup_root.map(|b| b.join("media_removed"));
    if opts.unused_media {
        let info = media::analyze_media(conn, media_dir)?;
        let dd = media::dedupe_media(conn, &info)?;
        result.media_dedupe_files = dd.files as u64;
        result.media_dedupe_notes = dd.notes as u64;
        // 去重后重新分析，此时未引用集合包含刚释放的重复副本
        let info2 = media::analyze_media(conn, media_dir)?;
        let mut to_remove: Vec<String> = info2
            .unused
            .iter()
            .filter(|n| is_safe_media_name(n, media_dir))
            .cloned()
            .collect();
        to_remove.sort();
        for name in to_remove {
            if is_canceled(cancel) {
                result.media_canceled = true;
                break;
            }
            let src = media_dir.join(&name);
            let size = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            if opts.delete_media_permanent {
                match fs::remove_file(&src) {
                    Ok(_) => {
                        result.media_removed_files += 1;
                        result.media_removed_bytes += size;
                        result.media_permanent_deleted += 1;
                    }
                    Err(e) => {
                        if result.media_examples.len() < 8 {
                            result.media_examples.push(format!("{name}：{e}"));
                        }
                    }
                }
            } else if let Some(dir) = removed_dir.as_ref() {
                if let Err(e) = move_to_backup(&src, &dir.join(&name)) {
                    if result.media_examples.len() < 8 {
                        result.media_examples.push(format!("{name}：{e}"));
                    }
                } else {
                    result.media_removed_files += 1;
                    result.media_removed_bytes += size;
                }
            }
        }
        if let Some(dir) = removed_dir.as_ref() {
            result.media_backup_dir = dir.display().to_string();
        }
    }

    if opts.png_to_webp && !result.media_canceled {
        convert_pngs(
            conn,
            media_dir,
            removed_dir.as_deref(),
            quality,
            opts.delete_media_permanent,
            cancel,
            &mut result,
        )?;
    }
    Ok(result)
}

fn write_new_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| "无效附件路径".to_string())?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.opt.tmp"));
    fs::write(&tmp, bytes).map_err(|e| format!("写临时文件失败：{e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换附件失败：{e}")
    })
}

fn convert_pngs(
    conn: &Connection,
    media_dir: &Path,
    removed_dir: Option<&Path>,
    quality: u8,
    permanent: bool,
    cancel: &AtomicBool,
    result: &mut CleanupResult,
) -> Result<(), String> {
    let info = media::analyze_media(conn, media_dir)?;
    let mut pngs: Vec<(String, u64)> = info
        .files
        .iter()
        .filter(|(n, s)| {
            n.to_ascii_lowercase().ends_with(".png")
                && **s >= 64 * 1024
                && !info.template_refs.contains(n.as_str())
                && is_safe_media_name(n, media_dir)
        })
        .map(|(n, s)| (n.clone(), *s))
        .collect();
    pngs.sort_by_key(|(n, _)| n.clone());
    let now = chrono::Local::now().timestamp();
    for (old_name, old_size) in pngs {
        if is_canceled(cancel) {
            result.media_canceled = true;
            break;
        }
        let old_path = media_dir.join(&old_name);
        let new_bytes = match media_compress::png_to_webp_file(&old_path, quality) {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(e) => {
                if result.media_examples.len() < 8 {
                    result.media_examples.push(format!("{old_name}：{e}"));
                }
                continue;
            }
        };
        let stem = old_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&old_name);
        let new_name = format!("{stem}.webp");
        let new_path = media_dir.join(&new_name);
        // 同名 webp 已存在且内容不同：跳过避免冲突
        if new_path.exists() {
            match fs::read(&new_path) {
                Ok(existing) if existing == new_bytes => {}
                _ => continue,
            }
        } else if let Err(e) = write_new_atomic(&new_path, &new_bytes) {
            if result.media_examples.len() < 8 {
                result.media_examples.push(format!("{old_name}：{e}"));
            }
            continue;
        }
        // 找出所有引用 old_name 的笔记并改写
        let mut updates: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT id, flds FROM notes")
                .map_err(|e| format!("读取笔记失败：{e}"))?;
            let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let id: i64 = row.get(0).map_err(|e| e.to_string())?;
                let flds: String = row.get::<_, Option<String>>(1).map_err(|e| e.to_string())?.unwrap_or_default();
                if !flds.contains(&old_name) {
                    continue;
                }
                let (new_flds, changed) = media::replace_bounded(&flds, &old_name, &new_name);
                if changed {
                    updates.push((id, new_flds));
                }
            }
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| format!("开启转码引用事务失败：{e}"))?;
        let mut changed_notes = 0u64;
        {
            let mut upd = tx
                .prepare("UPDATE notes SET flds = ?1, mod = ?2, usn = -1 WHERE id = ?3")
                .map_err(|e| format!("准备转码引用更新失败：{e}"))?;
            for (id, flds) in &updates {
                upd.execute(params![flds, now, id])
                    .map_err(|e| format!("改写转码引用失败：{e}"))?;
                changed_notes += 1;
            }
        }
        tx.commit().map_err(|e| format!("提交转码引用事务失败：{e}"))?;
        // 旧文件进备份或彻底删除
        if permanent {
            let _ = fs::remove_file(&old_path);
            result.media_permanent_deleted += 1;
        } else if let Some(dir) = removed_dir {
            if let Err(e) = move_to_backup(&old_path, &dir.join(&old_name)) {
                if result.media_examples.len() < 8 {
                    result.media_examples.push(format!("{old_name}：{e}"));
                }
            }
        } else {
            // 没有备份目录时保守：保留旧文件不删
            continue;
        }
        result.png_webp_converted += 1;
        result.png_webp_bytes_saved += old_size.saturating_sub(new_bytes.len() as u64);
        result.png_webp_notes_updated += changed_notes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tag: &str) -> (PathBuf, Connection, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ankihub-cleanup-{tag}-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let backups = dir.join("backup");
        fs::create_dir_all(&backups).unwrap();
        let conn = Connection::open(dir.join("collection.anki2")).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER, mod INTEGER, scm INTEGER, ver INTEGER, usn INTEGER, ls INTEGER);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER, queue INTEGER, due INTEGER);
             CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER, usn INTEGER, ease INTEGER, ivl INTEGER, lastIvl INTEGER, factor INTEGER, time INTEGER, type INTEGER);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT NOT NULL, mtime_secs INTEGER NOT NULL, usn INTEGER NOT NULL, config BLOB NOT NULL);
             CREATE TABLE fields (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (ntid, ord));
             CREATE TABLE templates (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (ntid, ord));",
        )
        .unwrap();
        conn.execute("INSERT INTO col (id, crt, mod, scm, ver, usn, ls) VALUES (1, 0, 0, 1000, 18, 0, 0)", []).unwrap();
        conn.execute("INSERT INTO decks (id, name) VALUES (1, '默认')", []).unwrap();
        conn.execute("INSERT INTO notetypes (id, name, mtime_secs, usn, config) VALUES (1, '基础', 0, 0, X'')", []).unwrap();
        conn.execute("INSERT INTO fields (ntid, ord, name) VALUES (1, 0, '正面'), (1, 1, '背面')", []).unwrap();
        (dir, conn, media, backups)
    }

    fn add_note(conn: &Connection, id: i64, flds: &str, tags: &str) {
        conn.execute(
            "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?1, 'g', 1, 0, 0, ?2, ?3, '', 0, 0, '')",
            params![id, tags, flds],
        )
        .unwrap();
    }

    fn add_card(conn: &Connection, id: i64, nid: i64, ord: i64) {
        conn.execute(
            "INSERT INTO cards (id, nid, did, ord, queue, due) VALUES (?1, ?2, 1, ?3, 0, 0)",
            params![id, nid, ord],
        )
        .unwrap();
    }

    #[test]
    fn preview_and_apply_cleans_all_db_categories() {
        let (_dir, conn, _media, _backups) = fixture("db");
        // 空笔记（无复习）
        add_note(&conn, 1, "<div>  &nbsp; </div>\x1f<span></span>", "");
        add_card(&conn, 1, 1, 0);
        // 空笔记但有复习记录：默认跳过
        add_note(&conn, 2, "  \x1f ", "");
        add_card(&conn, 2, 2, 0);
        conn.execute("INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (1, 2, 0, 3, 1, 0, 2500, 1000, 0)", []).unwrap();
        // 字段数不符（3 个字段，应为 2）
        add_note(&conn, 3, "a\x1fb\x1fc", "");
        add_card(&conn, 3, 3, 0);
        // 重复笔记（3 和 4 字段相同，4 复习更多 → 保留 4）
        add_note(&conn, 4, "<div> 相同   内容 </div>\x1f背面", "a");
        add_card(&conn, 4, 4, 0);
        conn.execute("INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (2, 4, 0, 3, 1, 0, 2500, 1000, 0)", []).unwrap();
        add_note(&conn, 5, "<div> 相同 内容 </div>\x1f背面", "b");
        add_card(&conn, 5, 5, 0);
        // 孤立笔记（无卡片）
        add_note(&conn, 6, "正常\x1f内容", "");
        // 孤立卡片（笔记不存在）与孤立复习记录
        add_card(&conn, 60, 999, 0);
        conn.execute("INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (3, 60, 0, 3, 1, 0, 2500, 1000, 0)", []).unwrap();
        // 正常笔记（不删）
        add_note(&conn, 7, "正常2\x1f内容2", "");
        add_card(&conn, 7, 7, 0);

        let pv = scan_cleanup_preview(&conn, &_media).unwrap();
        assert_eq!(pv.empty_notes.count, 1);
        assert_eq!(pv.empty_notes.skipped_studied, 1);
        assert_eq!(pv.malformed_notes.count, 1);
        assert_eq!(pv.duplicate_notes.groups, 1);
        assert_eq!(pv.duplicate_notes.notes, 1);
        assert_eq!(pv.orphan.notes, 1);
        assert!(pv.orphan.cards >= 1);

        let mut opts = CleanupOptions::default();
        let res = run_db_cleanup(&conn, &opts, 1700000000).unwrap();
        assert_eq!(res.empty_notes, 1);
        assert_eq!(res.empty_skipped_studied, 1);
        assert_eq!(res.malformed_notes, 1);
        assert_eq!(res.duplicate_notes, 1);
        assert_eq!(res.orphan_notes, 1);
        // 保留 2（有复习的空笔记）、4、7；4 合并了 b 标签
        let left: Vec<i64> = conn
            .prepare("SELECT id FROM notes ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(left, vec![2, 4, 7]);
        let tags: String = conn.query_row("SELECT tags FROM notes WHERE id = 4", [], |r| r.get(0)).unwrap();
        assert!(tags.contains('a') && tags.contains('b'), "tags={tags}");
        // 孤立卡片和孤立 revlog 删除
        let c60: i64 = conn.query_row("SELECT count(*) FROM cards WHERE id = 60", [], |r| r.get(0)).unwrap();
        assert_eq!(c60, 0);
        let r3: i64 = conn.query_row("SELECT count(*) FROM revlog WHERE id = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(r3, 0);
        // 二次执行：含复习的空笔记仍跳过，其他为 0
        opts.empty_include_studied = false;
        let res2 = run_db_cleanup(&conn, &opts, 1700000000).unwrap();
        assert_eq!(res2.empty_notes, 0);
        assert_eq!(res2.malformed_notes, 0);
        assert_eq!(res2.duplicate_notes, 0);
        assert_eq!(res2.orphan_notes, 0);
    }

    #[test]
    fn include_studied_deletes_studied_empty_notes() {
        let (_dir, conn, media, _backups) = fixture("studied");
        add_note(&conn, 1, " \x1f ", "");
        add_card(&conn, 1, 1, 0);
        conn.execute("INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (1, 1, 0, 3, 1, 0, 2500, 1000, 0)", []).unwrap();
        let mut opts = CleanupOptions::default();
        opts.empty_include_studied = true;
        let res = run_db_cleanup(&conn, &opts, 1700000000).unwrap();
        assert_eq!(res.empty_notes, 1);
        let notes: i64 = conn.query_row("SELECT count(*) FROM notes", [], |r| r.get(0)).unwrap();
        assert_eq!(notes, 0);
        let rev: i64 = conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get(0)).unwrap();
        assert_eq!(rev, 0);
        let _ = scan_cleanup_preview(&conn, &media).unwrap();
    }

    #[test]
    fn media_cleanup_dedupes_refs_and_moves_unused_to_backup() {
        let (_dir, conn, media, backups) = fixture("media");
        add_note(&conn, 1, "<img src=\"aa.png\">\x1f说明", "");
        add_card(&conn, 1, 1, 0);
        fs::write(media.join("aa.png"), vec![b'X'; 4096]).unwrap();
        fs::write(media.join("bb.png"), vec![b'X'; 4096]).unwrap();
        fs::write(media.join("unused.bin"), vec![b'U'; 2000]).unwrap();
        fs::write(media.join("_keep.bin"), vec![b'K'; 100]).unwrap();
        let opts = CleanupOptions::default();
        let res = CleanupResult::default();
        let out = run_media_cleanup(&conn, &media, Some(&backups), &opts, 82, &AtomicBool::new(false), res).unwrap();
        assert_eq!(out.media_dedupe_files, 1);
        assert!(out.media_removed_files >= 2); // bb.png + unused.bin
        assert!(media.join("aa.png").exists());
        assert!(!media.join("bb.png").exists());
        assert!(!media.join("unused.bin").exists());
        assert!(media.join("_keep.bin").exists()); // _ 开头不动
        assert!(backups.join("media_removed").join("bb.png").exists());
        assert!(backups.join("media_removed").join("unused.bin").exists());
        let flds: String = conn.query_row("SELECT flds FROM notes WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert!(flds.contains("aa.png"));
        assert!(!flds.contains("bb.png"));
    }
}