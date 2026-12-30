#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

/// 回归入口：cargo run --example regress -- "牌组A" "牌组B"
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "--mount").unwrap_or(false) {
        if args.len() < 3 {
            eprintln!("用法：cargo run --example regress -- --mount <原牌组> <父分组|空字符串>");
            return;
        }
        let old = args[1].clone();
        let parent = args[2].clone();
        let leaf = old.rsplit("::").next().unwrap_or(&old).to_string();
        let new = if parent.trim().is_empty() { leaf } else { format!("{}::{}", parent.trim().trim_end_matches("::"), leaf) };
        tauri::async_runtime::block_on(async {
            let mut cb = |d: usize, t: usize, f: usize| println!("[mount] progress {d}/{t} failed={f}");
            match anki::rename_online_core(&old, &new, &mut cb).await {
                Ok(r) => println!("[mount] RESULT {} → {} matched={} done={} failed={} err={:?}", old, new, r.matched, r.done, r.failed, r.error),
                Err(e) => println!("[mount] ERR {e}"),
            }
        });
        return;
    }
    if args.first().map(|a| a == "--merge").unwrap_or(false) {
        if args.len() < 3 {
            eprintln!("用法：cargo run --example regress -- --merge <源分组> <目标牌组>");
            return;
        }
        let source = args[1].clone();
        let target = args[2].clone();
        tauri::async_runtime::block_on(async {
            let mut cb = |d: usize, t: usize, f: usize| println!("[merge] progress {d}/{t} failed={f}");
            match anki::merge_group_core(&source, &target, &mut cb).await {
                Ok(r) => println!("[merge] RESULT {} → {} matched={} done={} failed={} err={:?}", source, target, r.matched, r.done, r.failed, r.error),
                Err(e) => println!("[merge] ERR {e}"),
            }
        });
        return;
    }
    let review = args.first().map(|a| a == "--review").unwrap_or(false);
    if review { args.remove(0); }
    if args.is_empty() {
        eprintln!("用法：cargo run --example regress -- [--review] <牌组...>");
        return;
    }
    let filter = if review { collection::Filter::DueToday } else { collection::Filter::New };
    tauri::async_runtime::block_on(async {
        for deck in args {
            let mut cb = |d: usize, t: usize, f: usize| {
                println!("[{deck}] progress {d}/{t} failed={f}");
            };
            match anki::run_action_core(vec![deck.clone()], Some(60), filter, false, false, false, &mut cb).await {
                Ok(r) => println!(
                    "[{deck}] RESULT matched={} done={} failed={} err={:?}",
                    r.matched, r.done, r.failed, r.error
                ),
                Err(e) => println!("[{deck}] ERR {e}"),
            }
        }
    });
}
