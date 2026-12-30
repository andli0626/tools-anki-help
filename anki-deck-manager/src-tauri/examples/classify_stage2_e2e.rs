//! 阶段 2 合成端到端验收：临时 Anki 集合 + 本地 mock AnkiConnect，全程不碰真实活库/台账/配置。
//! 覆盖：v2 规则预览分池/保护/跨牌组/同组多卡 → 批准子集执行 + 逐条改目标 → 校验 → 台账 v2 / 增量缓存
//! → 历史快照健康 → 回滚前手动移动预检跳过 → 回滚恢复 → 台账清空。

#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::*;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const SEP: char = '\u{1f}';

fn check(name: &str, cond: bool, detail: String) {
    if cond {
        println!("PASS {name}");
    } else {
        println!("FAIL {name}: {detail}");
        std::process::exit(1);
    }
}

fn build_collection(path: &std::path::Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER, mod INTEGER, models TEXT, decks TEXT, conf TEXT, tags TEXT);
         CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
         CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER, mod INTEGER, usn INTEGER, type INTEGER, queue INTEGER, due INTEGER, ivl INTEGER, factor INTEGER, reps INTEGER, lapses INTEGER, left INTEGER, odue INTEGER, odid INTEGER, flags INTEGER, data TEXT);",
    )
    .unwrap();
    let models = json!({"100": {"name": "问答·全字段", "flds": [{"name":"分类"},{"name":"问题"},{"name":"答案"},{"name":"生成"},{"name":"来源"}]}});
    conn.execute("INSERT INTO col VALUES (1, 1767000000, 0, ?, '{}', '{}', '{}')", rusqlite::params![models.to_string()]).unwrap();
    let decks: [(i64, String); 5] = [
        (1, "默认".into()),
        (2, "源".into()),
        (3, "保护".into()),
        (10, "源::目标A".into()),
        (11, "源::目标B".into()),
    ];
    for (id, name) in decks {
        conn.execute("INSERT INTO decks VALUES (?1, ?2)", rusqlite::params![id, name.replace("::", &SEP.to_string())]).unwrap();
    }
    let f = |cat: &str, q: &str| format!("{cat}{SEP}{q}{SEP}答案{SEP}2026-12-28{SEP}a.md");
    let notes: [(i64, &str, &str); 8] = [
        (1, "AI智能体", "Agent 工具调用怎么实现？"),
        (2, "AI智能体", "Agent 记忆机制？"),
        (3, "写作", "公文写作怎么润色？"),
        (4, "AI智能体", "保护牌组里的 Agent 题"),
        (5, "AI智能体", "Agent 跨牌组多卡笔记"),
        (6, "AI智能体", "Agent 同组多卡笔记"),
        (7, "生活", "今天吃什么？"),
        (8, "AI智能体", "源之外的 Agent 题"),
    ];
    for (nid, cat, q) in notes {
        conn.execute("INSERT INTO notes VALUES (?1, ?2, 100, 0, 0, '', ?3, '', 0, 0, '')", rusqlite::params![nid, format!("g{nid}"), f(cat, q)]).unwrap();
    }
    let cards: [(i64, i64, i64); 9] = [
        (101, 1, 2), (102, 2, 2), (103, 3, 2), (104, 4, 3), (105, 5, 2), (106, 5, 3),
        (107, 6, 2), (108, 6, 2), (109, 7, 2),
    ];
    for (cid, nid, did) in cards {
        conn.execute("INSERT INTO cards VALUES (?1, ?2, ?3, 0, 0, 0, 0, 0, ?1, 0, 0, 0, 0, 0, 0, 0, 0, '')", rusqlite::params![cid, nid, did]).unwrap();
    }
    // n8 在源之外的「默认」牌组，不参与扫描/迁移
    conn.execute("INSERT INTO cards VALUES (110, 8, 1, 0, 0, 0, 0, 0, 110, 0, 0, 0, 0, 0, 0, 0, 0, '')", []).unwrap();
    conn.close();
}

fn start_mock(collection_path: std::path::PathBuf) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let changes = Arc::new(AtomicUsize::new(0));
    let changes2 = changes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = match stream { Ok(s) => s, Err(_) => continue };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end: Option<usize> = None;
            loop {
                let n = match stream.read(&mut tmp) { Ok(0) | Err(_) => break, Ok(n) => n };
                buf.extend_from_slice(&tmp[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") { header_end = Some(p); break; }
            }
            let Some(he) = header_end else { continue };
            let head = String::from_utf8_lossy(&buf[..he]).to_string();
            let len: usize = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
            }).unwrap_or(0);
            while buf.len() < he + 4 + len {
                let n = match stream.read(&mut tmp) { Ok(0) | Err(_) => break, Ok(n) => n };
                buf.extend_from_slice(&tmp[..n]);
            }
            let body: Value = serde_json::from_slice(&buf[he + 4..he + 4 + len]).unwrap_or(Value::Null);
            let action = body["action"].as_str().unwrap_or("");
            let mut result = Value::Null;
            let mut error: Option<String> = None;
            if action == "version" {
                result = json!(6);
            } else if action == "sync" {
                result = Value::Null;
            } else if action == "changeDeck" {
                let deck = body["params"]["deck"].as_str().unwrap_or("").replace("::", &SEP.to_string());
                let cids: Vec<i64> = body["params"]["cards"].as_array().map(|a| a.iter().filter_map(|v| v.as_i64()).collect()).unwrap_or_default();
                let c = Connection::open(&collection_path).unwrap();
                c.create_collation("unicase", |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase())).unwrap();
                match c.query_row("SELECT id FROM decks WHERE name=?1", rusqlite::params![deck], |r| r.get::<_, i64>(0)) {
                    Ok(did) => {
                        for cid in cids {
                            c.execute("UPDATE cards SET did=?1 WHERE id=?2", rusqlite::params![did, cid]).unwrap();
                            changes2.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    Err(_) => error = Some(format!("deck was not found: {deck}")),
                }
            } else {
                error = Some(format!("unsupported action {action}"));
            }
            let resp = json!({"result": result, "error": error}).to_string();
            let out = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", resp.len(), resp);
            let _ = stream.write_all(out.as_bytes());
        }
    });
    (port, changes)
}

fn did_of(path: &std::path::Path, cid: i64) -> i64 {
    Connection::open(path).unwrap().query_row("SELECT did FROM cards WHERE id=?1", rusqlite::params![cid], |r| r.get(0)).unwrap()
}

fn main() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("classify-stage2-e2e-{}-{stamp}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("settings")).unwrap();
    std::fs::create_dir_all(root.join("backups")).unwrap();
    let col = root.join("collection.anki2");
    build_collection(&col);
    let (port, changes) = start_mock(col.clone());
    std::env::set_var("ANKIHUB_SETTINGS_DIR", root.join("settings"));
    std::env::set_var("ANKIHUB_BACKUP_DIR", root.join("backups"));
    std::env::set_var("ANKIHUB_COLLECTION_PATH", &col);
    std::env::set_var("ANKIHUB_ANKICONNECT_URL", format!("http://127.0.0.1:{port}"));

    let rs: RuleSet = serde_json::from_value(json!({
        "schema_version": 2,
        "id": "e2e-v2",
        "name": "阶段2合成回归",
        "defaults": {"protected_deck_prefixes": ["保护"], "keep_unmatched": true},
        "rules": [
            {"id": "r-agent", "name": "Agent 迁移", "enabled": true, "target_deck": "源::目标A",
             "match": {"stem_terms_any": ["Agent"]}, "meta": {"pool": "auto", "axis": "智能体"}},
            {"id": "r-review", "name": "公文复核", "enabled": true, "target_deck": "源::目标B",
             "match": {"stem_terms_any": ["公文"]}, "meta": {"pool": "review", "axis": "写作"}}
        ]
    })).unwrap();
    let rule_test = classify_rule_test(RuleTestRequest {
        rule_set: rs.clone(),
        samples: vec![
            RuleTestSample { question: "Agent 怎么工作？".into(), answer: "循环".into(), category: "AI智能体".into(), deck: "源".into(), ..Default::default() },
            RuleTestSample { question: "今天吃什么？".into(), answer: "面".into(), category: "生活".into(), deck: "源".into(), ..Default::default() },
        ],
        deck_names: vec!["源".into(), "源::目标A".into(), "源::目标B".into()],
    }).unwrap();
    let decisions: Vec<(String, Option<String>)> = rule_test.results.iter().map(|r| (r.decision.clone(), r.winner_rule_id.clone())).collect();
    check("rule_test 命中/未命中", decisions[0].0.starts_with("move") && decisions[0].1.as_deref() == Some("r-agent") && decisions[1].0.starts_with("unmatched") && decisions[1].1.is_none(), format!("{decisions:?}"));

    tauri::async_runtime::block_on(async move {
        let req = PreviewRequest { decks: vec!["源".into(), "保护".into()], include_children: true, rule_set: rs.clone(), reclassify_history: false };
        let p = classify_preview(req.clone()).await.expect("预览失败");
        println!("PREVIEW scanned_notes={} scanned_cards={} move_notes={} move_cards={} auto={} review={} protected={} cross={} unmatched={} auto_nids={:?} review_nids={:?}",
            p.scanned_notes, p.scanned_cards, p.to_move_notes, p.to_move_cards, p.auto_pool_notes, p.review_pool_notes, p.protected_notes, p.cross_deck_notes, p.unmatched_notes, p.auto_nids, p.review_nids);
        check("预览范围/分池/保护/跨牌组", p.scanned_notes == 7 && p.scanned_cards == 9 && p.to_move_notes == 4 && p.to_move_cards == 5
            && p.auto_pool_notes == 3 && p.review_pool_notes == 1 && p.protected_notes == 1 && p.cross_deck_notes == 1 && p.unmatched_notes == 1,
            format!("{p:?}"));
        check("auto/review nid 列表", p.auto_nids == vec![1, 2, 6] && p.review_nids == vec![3], format!("auto={:?} review={:?}", p.auto_nids, p.review_nids));
        let entries = classify_job_entries(p.job_id.clone()).await.expect("job entries 失败");
        check("job_entries 全量 4 条含 review", entries.len() == 4 && entries.iter().any(|r| r.nid == 3 && r.pool == "review") && entries.iter().any(|r| r.nid == 6 && r.cards == 2), format!("{:?}", entries.iter().map(|r| (r.nid, r.pool.as_str(), r.cards)).collect::<Vec<_>>()));

        // 批准子集：只迁 1（改到目标B）和 6（目标A，两张卡一起）；2、3 不批准
        let mut ov = BTreeMap::new();
        ov.insert(1i64, "源::目标B".to_string());
        let rec = classify::apply::execute_headless(ExecuteRequest {
            job_id: p.job_id.clone(), sync_after: false, included_nids: vec![1, 6], excluded_nids: vec![], target_overrides: ov,
        }).await.expect("批准子集执行失败");
        println!("RUN status={} planned={}/{} done={} approved={:?}/{:?} snap_cards={:?} snap_ok={} backup={}", rec.status, rec.planned_notes, rec.planned_cards, rec.done_cards, rec.approved_notes, rec.approved_cards, rec.snapshot_cards, rec.snapshot_available, rec.backup_dir);
        check("批准子集只迁移勾选", rec.status == "success" && rec.planned_notes == 2 && rec.planned_cards == 3 && rec.done_cards == 3 && rec.verified == Some(true), format!("{rec:?}"));
        check("逐条改目标 + 同组多卡整迁", did_of(&col, 101) == 11 && did_of(&col, 107) == 10 && did_of(&col, 108) == 10, format!("n1={} n6a={} n6b={}", did_of(&col, 101), did_of(&col, 107), did_of(&col, 108)));
        check("未批准笔记保持原位", did_of(&col, 102) == 2 && did_of(&col, 103) == 2, format!("n2={} n3={}", did_of(&col, 102), did_of(&col, 103)));
        check("保护/跨牌组未动", did_of(&col, 104) == 3 && did_of(&col, 105) == 2 && did_of(&col, 106) == 3, "protected/cross deck changed".into());
        let hist = classify_history().await.expect("history 失败");
        check("历史快照健康字段", hist.len() == 1 && hist[0].snapshot_available && hist[0].snapshot_cards == Some(3) && hist[0].approved_notes == Some(2), format!("{:?}", hist.iter().map(|h| (h.snapshot_available, h.snapshot_cards, h.approved_notes)).collect::<Vec<_>>()));
        let v = classify_verify(rec.run_id.clone()).await.expect("校验失败");
        check("执行后校验通过", v.ok && v.not_in_target == 0 && v.missing_cards == 0, format!("{v:?}"));

        // 默认再次预览：已迁移/台账规则行跳过，未命中走缓存跳过
        let p2 = classify_preview(req.clone()).await.expect("二次预览失败");
        println!("PREVIEW2 move={} auto={:?} review={:?} ledger_skipped={} cache_skipped={} unmatched={}", p2.to_move_notes, p2.auto_nids, p2.review_nids, p2.ledger_skipped_notes, p2.cache_skipped_notes, p2.unmatched_notes);
        check("二次预览：台账跳过 + 缓存跳过", p2.ledger_skipped_notes == 2 && p2.cache_skipped_notes == 1 && p2.unmatched_notes == 0 && p2.auto_nids == vec![2] && p2.review_nids == vec![3],
            format!("ledger_skip={} cache_skip={} unmatched={} auto={:?} review={:?}", p2.ledger_skipped_notes, p2.cache_skipped_notes, p2.unmatched_notes, p2.auto_nids, p2.review_nids));
        let st = classify_ledger_stats().await.expect("stats 失败");
        check("台账 v2 写入 2 条 rule_moved", st.total == 2 && st.rule_moved == 2 && st.baseline == 0, format!("{st:?}"));
        let list = classify_ledger_list(LedgerFilter { kind: Some("rule_moved".into()), ..Default::default() }).await.expect("ledger list 失败");
        check("台账分页/过滤", list.total == 2 && list.rows.iter().all(|r| !r.locked && r.rule_id == "r-agent"), format!("{list:?}"));

        // 模拟用户在执行后手动把 n6 的一张卡移到目标B → 回滚预检必须跳过这张卡，其余仍恢复
        Connection::open(&col).unwrap().execute("UPDATE cards SET did=11 WHERE id=107", []).unwrap();
        let rb = classify::apply::rollback_headless(rec.run_id.clone(), false).await.expect("回滚失败");
        println!("ROLLBACK done={} failed={} skipped_manual={} skipped_missing={} items={:?} restored_ledger={}", rb.done_cards, rb.failed_cards, rb.skipped_manual_cards, rb.skipped_missing_cards, rb.skipped_items.iter().map(|i| (i.cid, i.reason.clone())).collect::<Vec<_>>(), rb.restored_ledger_rows);
        check("回滚预检跳过手动移动卡", rb.done_cards == 2 && rb.failed_cards == 0 && rb.skipped_manual_cards == 1 && rb.skipped_missing_cards == 0 && rb.skipped_items.iter().any(|i| i.cid == 107), format!("{rb:?}"));
        check("回滚恢复其余卡、保留手动移动", did_of(&col, 101) == 2 && did_of(&col, 108) == 2 && did_of(&col, 107) == 11, format!("101={} 107={} 108={}", did_of(&col, 101), did_of(&col, 107), did_of(&col, 108)));
        let st2 = classify_ledger_stats().await.expect("stats2 失败");
        check("回滚后台账恢复为空", st2.total == 0, format!("{st2:?}"));
        let hist2 = classify_history().await.expect("history2 失败");
        check("历史标记已回滚且快照仍可用", hist2[0].rolled_back && hist2[0].snapshot_available, format!("{:?}", hist2[0]));
        let calls = changes.load(Ordering::SeqCst);
        check("mock AnkiConnect changeDeck 被调用（执行3 + 回滚2 张卡）", calls == 5, format!("calls={calls}"));
    });
    let _ = std::fs::remove_dir_all(&root);
}
