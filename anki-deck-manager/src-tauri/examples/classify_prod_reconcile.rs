//! 生产 v2 引擎离线对账（只读快照，不碰台账/活库/AnkiConnect）：
//! 直接调用阶段 2 生产核心 `build_preview_on_conn_v2`，核对 v3 内置规则在当前/历史快照上的拟迁结果。
//! 用法：cargo run --release --example classify_prod_reconcile -- --db <anki2> [--all-review] [--out <json>]

#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::engine::{build_preview_on_conn_v2, load_field_names, load_note_types};
use classify::rules::{builtin_v3_rule_set, validate_rule_set};
use classify::PreviewRequest;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

fn open_ro(path: &str) -> Connection {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .unwrap_or_else(|e| panic!("只读打开快照失败 {path}: {e}"));
    conn.create_collation("unicase", |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase())).unwrap();
    conn.pragma_update(None, "query_only", "ON").unwrap();
    conn
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut db = String::new();
    let mut all_review = false;
    let mut all_decks = false;
    let mut rule_set_file = String::new();
    let mut dump_entries = String::new();
    let mut out = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => { db = args.get(i + 1).cloned().unwrap_or_default(); i += 2; }
            "--all-review" => { all_review = true; i += 1; }
            "--all-decks" => { all_decks = true; i += 1; }
            "--rule-set-file" => { rule_set_file = args.get(i + 1).cloned().unwrap_or_default(); i += 2; }
            "--dump-entries" => { dump_entries = args.get(i + 1).cloned().unwrap_or_default(); i += 2; }
            "--out" => { out = args.get(i + 1).cloned().unwrap_or_default(); i += 2; }
            other => panic!("未知参数：{other}"),
        }
    }
    assert!(!db.is_empty());
    // 隔离设置目录，杜绝任何误写真实配置
    let iso = std::env::temp_dir().join(format!("classify_prod_reconcile_{}", std::process::id()));
    std::fs::create_dir_all(iso.join("classify")).unwrap();
    std::env::set_var("ANKIHUB_SETTINGS_DIR", &iso);
    std::env::set_var("ANKIHUB_BACKUP_DIR", iso.join("backups"));

    let mut rs = if rule_set_file.is_empty() {
        builtin_v3_rule_set()
    } else {
        let raw = std::fs::read_to_string(&rule_set_file).expect("读取规则方案失败");
        let v: serde_json::Value = serde_json::from_str(&raw).expect("解析规则方案 JSON 失败");
        if v.get("rule_set").map(|x| x.is_object()).unwrap_or(false) {
            serde_json::from_value(v["rule_set"].clone()).expect("解析信封内 rule_set 失败")
        } else {
            serde_json::from_value(v).expect("反序列化 RuleSet 失败")
        }
    };
    if all_review {
        for r in rs.rules.iter_mut() { r.enabled = true; }
    }
    validate_rule_set(&rs).expect("规则方案校验失败");
    let conn = open_ro(&db);
    let decks: Vec<String> = if all_decks {
        let mut stmt = conn.prepare("SELECT name FROM decks").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .map(|s| s.replace('\u{1f}', "::"))
            .collect()
    } else {
        vec![
            "AI全栈交付".into(), "AI全栈开发".into(), "AI智能体".into(), "业务专家".into(), "关注项目".into(),
            "开发基础".into(), "管个人".into(), "管团队".into(), "解决方案".into(),
        ]
    };
    let req = PreviewRequest {
        decks,
        include_children: true,
        rule_set: rs,
        reclassify_history: true,
    };
    let _ = load_field_names(&conn);
    let _ = load_note_types(&conn);
    let t0 = std::time::Instant::now();
    let core = build_preview_on_conn_v2(&conn, &req, &HashMap::new(), &HashMap::new(), Vec::new(), "offline-pack", "offline-ver").expect("生产预览失败");
    let elapsed_ms = t0.elapsed().as_millis();
    let mut by_rule: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_target: BTreeMap<String, usize> = BTreeMap::new();
    let mut entries = Vec::new();
    for e in &core.entries {
        *by_rule.entry(e.row.rule_id.clone()).or_default() += 1;
        *by_target.entry(e.row.target_deck.clone()).or_default() += 1;
        entries.push(json!({"nid": e.row.nid, "rule_id": e.row.rule_id, "target": e.row.target_deck, "current": e.row.current_deck, "pool": e.row.pool, "cards": e.row.cards}));
    }
    let s = &core.summary;
    // 增量（热）预览：把首轮结果模拟成台账 v2 + scan_cache，关闭重新分类历史后二次扫描
    let mut warm_ledger: HashMap<i64, classify::LedgerPlacementRow> = HashMap::new();
    for m in &core.ledger_marks {
        warm_ledger.insert(m.nid, classify::LedgerPlacementRow {
            nid: m.nid,
            card_sig: m.card_sig.clone(),
            deck: m.deck.clone(),
            kind: m.kind.to_string(),
            locked: m.locked,
            rule_id: m.rule_id.clone(),
            rule_set_version: m.rule_set_version.clone(),
            run_id: "warm".into(),
            updated_at: "2026-12-28T00:00:00+08:00".into(),
        });
    }
    let warm_cache: HashMap<i64, String> = core.cache_marks.iter().cloned().collect();
    let mut req_warm = req.clone();
    req_warm.reclassify_history = false;
    let tw = std::time::Instant::now();
    let warm = build_preview_on_conn_v2(&conn, &req_warm, &warm_ledger, &warm_cache, Vec::new(), "offline-pack", "offline-ver").expect("热预览失败");
    let warm_ms = tw.elapsed().as_millis();
    if !dump_entries.is_empty() {
        let rows: Vec<_> = core.entries.iter().map(|e| &e.row).collect();
        std::fs::write(&dump_entries, serde_json::to_string(&rows).unwrap()).unwrap();
    }
    let report = json!({
        "warm_elapsed_ms": warm_ms,
        "warm_ledger_skipped_notes": warm.summary.ledger_skipped_notes,
        "warm_cache_skipped_notes": warm.summary.cache_skipped_notes,
        "warm_unmatched_notes": warm.summary.unmatched_notes,
        "warm_to_move_notes": warm.summary.to_move_notes,
        "db": db,
        "all_review": all_review,
        "elapsed_ms": elapsed_ms,
        "scanned_notes": s.scanned_notes,
        "scanned_cards": s.scanned_cards,
        "to_move_notes": s.to_move_notes,
        "to_move_cards": s.to_move_cards,
        "auto_pool_notes": s.auto_pool_notes,
        "review_pool_notes": s.review_pool_notes,
        "auto_demoted_notes": s.auto_demoted_notes,
        "ledger_skipped_notes": s.ledger_skipped_notes,
        "ledger_stale_rechecked_notes": s.ledger_stale_rechecked_notes,
        "protected_notes": s.protected_notes,
        "kept_notes": s.kept_notes,
        "kept_by_rule_notes": s.kept_by_rule_notes,
        "kept_same_deck_notes": s.kept_same_deck_notes,
        "kept_subtree_notes": s.kept_subtree_notes,
        "invalid_target_notes": s.invalid_target_notes,
        "unmatched_notes": s.unmatched_notes,
        "cross_deck_notes": s.cross_deck_notes,
        "orphan_notes": s.orphan_notes,
        "unknown_did_notes": s.unknown_did_notes,
        "unknown_did_cards": s.unknown_did_cards,
        "missing_targets": s.missing_targets,
        "by_rule": by_rule,
        "by_target": by_target,
        "entries": entries,
    });
    let text = serde_json::to_string_pretty(&report).unwrap();
    if out.is_empty() {
        println!("{text}");
    } else {
        std::fs::write(&out, &text).unwrap();
        println!("{}", serde_json::to_string(&json!({"out": out, "to_move_notes": s.to_move_notes, "to_move_cards": s.to_move_cards, "protected_notes": s.protected_notes, "unmatched_notes": s.unmatched_notes, "elapsed_ms": elapsed_ms})).unwrap());
    }
}
