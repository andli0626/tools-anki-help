//! 正式执行分类准确率优化方案（一次性生产落地工具）：
//! 0) 多重防误触保险（--confirm-live + 环境变量 ANKIHUB_LIVE_CONFIRM=EXECUTE_V31，校验真实集合与配置目录）
//! 1) 备份真实 rule_sets.json / history.json / state.db（VACUUM INTO 一致性备份）
//! 2) 官方管线回滚旧 v3 于 17:20 的误迁移运行（restore_run 同步还原旧台账）
//! 3) 官方 load_rule_sets() 无损自动升级未改动的内置 v3 → v3.1（其它方案不动）
//! 4) 生产引擎全库预览 v3.1，断言 auto 池安全边界并导出留档
//! 5) 官方 execute_headless 仅执行 auto_nids（review 复核池不执行），含整库备份/预检/changeDeck/校验/台账/同步
//! 6) 独立 verify_run 二次核验
//!
//! 运行（不带 ANKIHUB_SETTINGS_DIR / ANKIHUB_COLLECTION_PATH 隔离变量，指向真实环境）：
//! ANKIHUB_LIVE_CONFIRM=EXECUTE_V31 cargo run --example classify_live_execute -- --confirm-live

#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::{ExecuteRequest, PreviewRequest};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashSet};
use std::fs;

const ROLLBACK_RUN_ID: &str = "20261230-172024-58572";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--confirm-live")
        || std::env::var("ANKIHUB_LIVE_CONFIRM").as_deref() != Ok("EXECUTE_V31")
    {
        eprintln!("拒绝执行：缺少 --confirm-live 或 ANKIHUB_LIVE_CONFIRM=EXECUTE_V31");
        std::process::exit(2);
    }

    let settings_dir = anki::settings_dir();
    let classify_dir = settings_dir.join("classify");
    let col_path = collection::collection_path().expect("定位 collection.anki2 失败");
    println!("[预检] settings_dir = {}", settings_dir.display());
    println!("[预检] classify_dir = {}", classify_dir.display());
    println!("[预检] collection   = {}", col_path.display());
    assert!(
        settings_dir.ends_with("Application Support/AnkiHub"),
        "拒绝在非默认 AnkiHub 配置目录上执行：{}",
        settings_dir.display()
    );
    assert!(
        col_path.to_string_lossy().contains("Application Support/Anki2/"),
        "拒绝在非真实 Anki2 集合路径上执行：{}",
        col_path.display()
    );

    tauri::async_runtime::block_on(async move {
        // ---------- 1. 备份配置与台账 ----------
        let stamp = classify::now_stamp();
        let backup_cfg_dir = classify_dir.join(format!("manual-backup-before-v31-{stamp}"));
        fs::create_dir_all(&backup_cfg_dir).expect("创建配置备份目录失败");
        for name in ["rule_sets.json", "history.json"] {
            let src = classify_dir.join(name);
            if src.exists() {
                fs::copy(&src, backup_cfg_dir.join(name)).expect("备份配置文件失败");
            }
        }
        let state_db = classify_dir.join("state.db");
        if state_db.exists() {
            let conn = Connection::open(&state_db).expect("打开真实台账失败");
            let dst = backup_cfg_dir.join("state.db");
            let dst_str = dst.to_string_lossy().replace('\'', "''");
            conn.execute_batch(&format!("VACUUM INTO '{dst_str}'"))
                .expect("VACUUM INTO 一致性备份 state.db 失败");
            drop(conn);
        }
        println!("[1/6] 配置与台账已备份到：{}", backup_cfg_dir.display());

        // ---------- 2. 回滚 17:20 旧 v3 迁移 ----------
        let rb = classify::apply::rollback_headless(ROLLBACK_RUN_ID.to_string(), false)
            .await
            .expect("回滚 17:20 运行失败");
        println!(
            "[2/6] 回滚完成：done={} failed={} skipped_manual={} skipped_missing={} summary={}",
            rb.done_cards, rb.failed_cards, rb.skipped_manual_cards, rb.skipped_missing_cards, rb.summary
        );
        assert_eq!(rb.failed_cards, 0, "回滚存在失败卡片，中止后续迁移");
        assert_eq!(rb.skipped_manual_cards, 0, "回滚存在已被外部移动的卡片，中止后续迁移");
        assert_eq!(rb.done_cards, 228, "回滚卡片数不等于 228，中止后续迁移");

        // ---------- 3. 自动升级官方内置方案到 v3.1 ----------
        let rule_sets = classify::rules::load_rule_sets().expect("load_rule_sets 失败");
        let v31 = rule_sets
            .iter()
            .find(|r| r.id == "builtin-v3")
            .cloned()
            .expect("找不到 builtin-v3");
        assert_eq!(v31.name, "精准归类 v3.1（精度优先校准）", "builtin-v3 未升级到 v3.1（可能被自定义修改过）");
        assert_eq!(v31.rules.len(), 18, "v3.1 规则数应为 18");
        println!(
            "[3/6] builtin-v3 已为 v3.1（{} 条规则，保护前缀 {} 个）；其它 {} 个方案保持不变",
            v31.rules.len(),
            v31.defaults.protected_deck_prefixes.len(),
            rule_sets.len().saturating_sub(1)
        );

        // ---------- 4. 生产引擎全库预览 ----------
        // 取所有顶级牌组作为扫描范围（include_children=true）
        let snap = collection::snapshot_fresh().expect("读取集合快照失败");
        let mut root_names: Vec<String> = Vec::new();
        {
            let mut stmt = snap.conn.prepare("SELECT name FROM decks").unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            for r in rows {
                let n = r.unwrap().replace('\u{1f}', "::");
                if !n.contains("::") && !root_names.contains(&n) {
                    root_names.push(n);
                }
            }
        }
        root_names.sort();
        drop(snap);

        let summary = classify::engine::build_preview(PreviewRequest {
            decks: root_names,
            include_children: true,
            rule_set: v31.clone(),
            reclassify_history: false,
        })
        .expect("v3.1 生产预览失败");

        println!(
            "[4/6] 预览完成：扫描 {} 笔记 / {} 卡，拟迁 {}（auto {} 默认勾选，review {} 默认不勾选），护栏降级 {}，跨牌组复核 {}，台账同版跳过 {}，版本更新重评 {}，缺失目标 {:?}",
            summary.scanned_notes,
            summary.scanned_cards,
            summary.to_move_notes,
            summary.auto_pool_notes,
            summary.review_pool_notes,
            summary.auto_demoted_notes,
            summary.cross_deck_notes,
            summary.ledger_skipped_notes,
            summary.ledger_stale_rechecked_notes,
            summary.missing_targets
        );
        for w in &summary.warnings {
            println!("  [warning] {w}");
        }

        let all_rows = classify::engine::job_entries(&summary.job_id).expect("读取预览明细失败");
        let auto_set: HashSet<i64> = summary.auto_nids.iter().copied().collect();
        let auto_rows: Vec<_> = all_rows
            .iter()
            .filter(|r| auto_set.contains(&r.nid))
            .cloned()
            .collect();

        // 留档预览全量与 auto 明细
        fs::write(
            backup_cfg_dir.join("v31_preview_summary.json"),
            serde_json::to_string_pretty(&summary).unwrap(),
        )
        .unwrap();
        fs::write(
            backup_cfg_dir.join("v31_auto_plan_rows.json"),
            serde_json::to_string_pretty(&auto_rows).unwrap(),
        )
        .unwrap();
        fs::write(
            backup_cfg_dir.join("v31_all_plan_rows.json"),
            serde_json::to_string_pretty(&all_rows).unwrap(),
        )
        .unwrap();

        // 安全边界断言：auto 只能来自 pool=auto、非降级、非 __keep__ 且目标存在的迁移项
        assert!(summary.missing_targets.is_empty(), "存在缺失目标牌组，中止执行");
        assert!(summary.invalid_target_notes == 0, "存在无效目标笔记，中止执行");
        assert_eq!(
            auto_rows.len(),
            summary.auto_pool_notes,
            "auto_nids 数量与 auto_pool_notes 不一致"
        );
        assert!(
            auto_rows.len() >= 20 && auto_rows.len() <= 200,
            "auto 数量 {} 超出预期安全区间 [20, 200]，中止执行请人工复核",
            auto_rows.len()
        );
        for r in &auto_rows {
            assert_eq!(r.pool, "auto", "非 auto 池混入白名单: {}", r.nid);
            assert!(!r.demoted, "被护栏降级的笔记混入白名单: {}", r.nid);
            assert_ne!(r.target_deck, "__keep__");
            assert_ne!(r.current_deck, r.target_deck);
            assert!(!classify::engine::is_protected(
                &r.current_deck,
                &v31.defaults.protected_deck_prefixes
            ));
        }

        if auto_rows.is_empty() {
            println!("[5/6] auto 池为空，无需迁移；触发一次 AnkiConnect 同步保证回滚结果上云");
            let sync_res = anki::sync_via_ankiconnect().await;
            println!("  sync result: {:?}", sync_res.map(|s| s));
            return;
        }

        // ---------- 5. 执行 auto 自动池 ----------
        println!("[5/6] 开始执行 auto 自动池 {} 条笔记…", auto_rows.len());
        let rec = classify::apply::execute_headless(ExecuteRequest {
            job_id: summary.job_id.clone(),
            sync_after: true,
            included_nids: summary.auto_nids.clone(),
            excluded_nids: vec![],
            target_overrides: BTreeMap::new(),
        })
        .await
        .expect("execute_headless 执行失败");

        println!(
            "[执行结果] run_id={} status={} planned={} done_cards={} failed_cards={} verified={:?} sync_after={} sync_ok={:?} sync_err={:?}\n  backup_dir={}\n  verify_summary={}",
            rec.run_id,
            rec.status,
            rec.planned_notes,
            rec.done_cards,
            rec.failed_cards,
            rec.verified,
            rec.sync_after,
            rec.sync_ok,
            rec.sync_error,
            rec.backup_dir,
            rec.verify_summary.clone().unwrap_or_default()
        );

        // ---------- 6. 独立二次核验 ----------
        let v = classify::apply::verify_run(&rec.run_id).expect("二次 verify_run 失败");
        println!("[6/6] 独立校验：ok={} summary={}", v.ok, v.summary);
        assert_eq!(rec.failed_cards, 0, "执行存在失败卡片");
        assert!(v.ok, "二次独立校验未通过");
    });
}
