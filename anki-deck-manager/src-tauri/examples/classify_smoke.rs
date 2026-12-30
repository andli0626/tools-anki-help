#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::*;

/// 分类调整回归入口（配合临时集合与 mock AnkiConnect 使用）：
///   ANKIHUB_COLLECTION_PATH=... ANKIHUB_SETTINGS_DIR=... ANKIHUB_BACKUP_DIR=... ANKIHUB_ANKICONNECT_URL=... \
///   cargo run --example classify_smoke -- <rule_set.json> <preview|full|ledger>
///
/// - preview：只读预览一次；
/// - full   ：预览 → 执行 → 校验 → 回滚；
/// - ledger ：预览 → 执行 → 查台账 → 默认再次预览（应命中台账跳过）→ 开启重新分类历史再预览（应不跳过 →
///            回滚（应清掉本轮台账）。
fn preview_line(tag: &str, p: &PreviewSummary) {
    println!(
        "{} job={} scanned_notes={} scanned_cards={} move_notes={} move_cards={} kept={} kept_rule={} kept_same={} kept_subtree={} ledger_skipped={} cache_skipped={} reclassify={} protected={} unmatched={} invalid={} orphan={} targets={:?} missing={:?}",
        tag,
        p.job_id, p.scanned_notes, p.scanned_cards, p.to_move_notes, p.to_move_cards,
        p.kept_notes, p.kept_by_rule_notes, p.kept_same_deck_notes, p.kept_subtree_notes,
        p.ledger_skipped_notes, p.cache_skipped_notes, p.reclassify_history, p.protected_notes,
        p.unmatched_notes, p.invalid_target_notes, p.orphan_notes,
        p.by_target.iter().map(|t| format!("{}:{}n/{}c", t.target_deck, t.notes, t.cards)).collect::<Vec<_>>(),
        p.missing_targets
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("用法：classify_smoke <rule_set.json> <preview|full|ledger>");
        std::process::exit(2);
    }
    if args[0] == "config" {
        // 配置自检：读取（并在缺失时自动补入 builtin-v2）当前 settings 目录下的规则方案
        let list = classify::rules::load_rule_sets().expect("加载规则方案配置失败");
        println!(
            "CONFIG count={} ids={:?}",
            list.len(),
            list.iter().map(|x| format!("{}|{}|{}r", x.id, x.name, x.rules.len())).collect::<Vec<_>>()
        );
        return;
    }
    let raw = std::fs::read_to_string(&args[0]).expect("读取规则方案失败");
    let rs: RuleSet = serde_json::from_str(&raw).expect("解析规则方案失败");
    let mode = args[1].as_str();
    let decks: Vec<String> = std::env::var("CLASSIFY_SMOKE_DECKS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.split("||").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_else(|| vec!["源".to_string(), "禁迁".to_string()]);
    let reclassify_history = std::env::var("CLASSIFY_SMOKE_RECLASSIFY")
        .ok()
        .map(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let decks2 = decks.clone();
    let rs2 = rs.clone();
    let req = PreviewRequest {
        decks,
        include_children: true,
        rule_set: rs,
        reclassify_history,
    };
    tauri::async_runtime::block_on(async move {
        let t0 = std::time::Instant::now();
        let p = classify_preview(req).await.expect("预览失败");
        println!("MS tag=PREVIEW ms={}", t0.elapsed().as_millis());
        preview_line("PREVIEW", &p);
        let rows = classify_job_rows(
            p.job_id.clone(),
            RowFilter { page: Some(1), page_size: Some(50), ..Default::default() },
        )
        .await
        .expect("读取明细分页失败");
        println!(
            "ROWS total={} rows={:?}",
            rows.total,
            rows.rows
                .iter()
                .map(|r| format!("{}|{}|{}|{}", r.rule_id, r.current_deck, r.target_deck, r.question))
                .collect::<Vec<_>>()
        );
        if std::env::var("CLASSIFY_SMOKE_EXPORT").ok().as_deref() == Some("1") {
            let path = classify_export_plan(p.job_id.clone()).await.expect("导出计划 CSV 失败");
            println!("PLAN path={}", path);
        }
        if mode == "full" {
            let rec = classify::apply::execute_headless(ExecuteRequest {
                job_id: p.job_id.clone(),
                sync_after: false,
                included_nids: Vec::new(),
                excluded_nids: Vec::new(),
                target_overrides: Default::default(),
            })
            .await
            .expect("执行失败");
            println!(
                "RUN status={} done={} failed={} verified={:?} backup={} summary={:?}",
                rec.status, rec.done_cards, rec.failed_cards, rec.verified, rec.backup_dir, rec.verify_summary
            );
            let v = classify_verify(rec.run_id.clone()).await.expect("校验失败");
            println!("VERIFY ok={} not_in_target={} sched_changed={} missing={} notes={}->{} cards={}->{}", v.ok, v.not_in_target, v.sched_changed, v.missing_cards, v.notes_before, v.notes_after, v.cards_before, v.cards_after);
            let rb = classify::apply::rollback_headless(rec.run_id.clone(), false)
                .await
                .expect("回滚失败");
            println!("ROLLBACK done={} failed={} err={:?} summary={}", rb.done_cards, rb.failed_cards, rb.error, rb.summary);
            let hist = classify_history().await.expect("读取历史失败");
            println!("HISTORY n={} rolled_back={:?}", hist.len(), hist.first().map(|h| h.rolled_back));
        }
        if mode == "ledger" {
            let rec = classify::apply::execute_headless(ExecuteRequest {
                job_id: p.job_id.clone(),
                sync_after: false,
                included_nids: Vec::new(),
                excluded_nids: Vec::new(),
                target_overrides: Default::default(),
            })
            .await
            .expect("执行失败");
            println!(
                "RUN status={} done={} failed={} verified={:?}",
                rec.status, rec.done_cards, rec.failed_cards, rec.verified
            );
            let v = classify_verify(rec.run_id.clone()).await.expect("校验失败");
            println!(
                "VERIFY ok={} not_in_target={} sched_changed={} missing={}",
                v.ok, v.not_in_target, v.sched_changed, v.missing_cards
            );
            let st = classify_ledger_stats().await.expect("读取台账统计失败");
            println!(
                "LEDGER1 total={} baseline={} moved={} kept={}",
                st.total, st.baseline, st.rule_moved, st.rule_kept
            );
            let t1 = std::time::Instant::now();
            let p2 = classify_preview(PreviewRequest {
                decks: decks2.clone(),
                include_children: true,
                rule_set: rs2.clone(),
                reclassify_history: false,
            })
            .await
            .expect("台账预览失败");
            println!("MS tag=PREVIEW_LEDGER ms={}", t1.elapsed().as_millis());
            preview_line("PREVIEW_LEDGER", &p2);
            let p3 = classify_preview(PreviewRequest {
                decks: decks2.clone(),
                include_children: true,
                rule_set: rs2.clone(),
                reclassify_history: true,
            })
            .await
            .expect("重新分类预览失败");
            preview_line("PREVIEW_RECLASSIFY", &p3);
            let rb = classify::apply::rollback_headless(rec.run_id.clone(), false)
                .await
                .expect("回滚失败");
            println!("ROLLBACK done={} failed={} err={:?}", rb.done_cards, rb.failed_cards, rb.error);
            let st2 = classify_ledger_stats().await.expect("读取台账统计失败");
            println!("LEDGER2 total={} baseline={} moved={} kept={}", st2.total, st2.baseline, st2.rule_moved, st2.rule_kept);
            let hist = classify_history().await.expect("读取历史失败");
            println!("HISTORY n={} rolled_back={:?}", hist.len(), hist.first().map(|h| h.rolled_back));
        }
        if mode == "baseline" {
            // 记录当前分类为手动基线 → 默认预览应命中台账跳过；开启重新分类后恢复全量匹配
            let st = classify_ledger_snapshot_baseline().await.expect("记录基线失败");
            println!("BASELINE total={} baseline={} moved={} kept={}", st.total, st.baseline, st.rule_moved, st.rule_kept);
            let t1 = std::time::Instant::now();
            let p1 = classify_preview(PreviewRequest {
                decks: decks2.clone(),
                include_children: true,
                rule_set: rs2.clone(),
                reclassify_history: false,
            })
            .await
            .expect("基线预览失败");
            println!("MS tag=PREVIEW_BASELINE ms={}", t1.elapsed().as_millis());
            preview_line("PREVIEW_BASELINE", &p1);
            let t2 = std::time::Instant::now();
            let p2 = classify_preview(PreviewRequest {
                decks: decks2.clone(),
                include_children: true,
                rule_set: rs2.clone(),
                reclassify_history: true,
            })
            .await
            .expect("基线重新分类预览失败");
            println!("MS tag=PREVIEW_BASE_RECLASSIFY ms={}", t2.elapsed().as_millis());
            preview_line("PREVIEW_BASE_RECLASSIFY", &p2);
            classify_ledger_clear().expect("清空台账失败");
            let st2 = classify_ledger_stats().await.expect("读取台账统计失败");
            println!("BASE_CLEARED total={} baseline={}", st2.total, st2.baseline);
        }
    });
}