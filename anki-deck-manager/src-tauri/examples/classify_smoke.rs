#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::*;

/// 分类调整回归入口（配合临时集合与 mock AnkiConnect 使用）：
///   ANKIHUB_COLLECTION_PATH=... ANKIHUB_SETTINGS_DIR=... ANKIHUB_BACKUP_DIR=... ANKIHUB_ANKICONNECT_URL=... \
///   cargo run --example classify_smoke -- <rule_set.json> <preview|full>
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("用法：classify_smoke <rule_set.json> <preview|full>");
        std::process::exit(2);
    }
    let raw = std::fs::read_to_string(&args[0]).expect("读取规则方案失败");
    let rs: RuleSet = serde_json::from_str(&raw).expect("解析规则方案失败");
    let mode = args[1].as_str();
    let src = rs
        .clone();
    let decks: Vec<String> = std::env::var("CLASSIFY_SMOKE_DECKS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.split("||").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_else(|| vec!["源".to_string(), "禁迁".to_string()]);
    let req = PreviewRequest {
        decks,
        include_children: true,
        rule_set: src,
    };
    tauri::async_runtime::block_on(async move {
        let p = classify_preview(req).await.expect("预览失败");
        println!(
            "PREVIEW job={} scanned_notes={} scanned_cards={} move_notes={} move_cards={} kept={} kept_rule={} kept_same={} protected={} unmatched={} invalid={} orphan={} targets={:?} missing={:?}",
            p.job_id, p.scanned_notes, p.scanned_cards, p.to_move_notes, p.to_move_cards,
            p.kept_notes, p.kept_by_rule_notes, p.kept_same_deck_notes, p.protected_notes,
            p.unmatched_notes, p.invalid_target_notes, p.orphan_notes,
            p.by_target.iter().map(|t| format!("{}:{}n/{}c", t.target_deck, t.notes, t.cards)).collect::<Vec<_>>(),
            p.missing_targets
        );
        let rows = classify_job_rows(
            p.job_id.clone(),
            RowFilter { page: Some(1), page_size: Some(50), ..Default::default() },
        )
        .expect("读取明细分页失败");
        println!("ROWS total={} first={:?}", rows.total, rows.rows.first().map(|r| (&r.question, &r.category, &r.target_deck, r.cards)));
        if mode == "full" {
            let rec = classify::apply::execute_headless(ExecuteRequest {
                job_id: p.job_id.clone(),
                sync_after: false,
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
            let hist = classify_history().expect("读取历史失败");
            println!("HISTORY n={} rolled_back={:?}", hist.len(), hist.first().map(|h| h.rolled_back));
        }
    });
}
