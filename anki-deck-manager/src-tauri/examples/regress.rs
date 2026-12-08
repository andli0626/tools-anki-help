#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;

/// 回归入口：cargo run --example regress -- "牌组A" "牌组B"
fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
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
            match anki::run_easy_core(vec![deck.clone()], Some(60), filter, &mut cb).await {
                Ok(r) => println!(
                    "[{deck}] RESULT matched={} done={} failed={} err={:?}",
                    r.matched, r.done, r.failed, r.error
                ),
                Err(e) => println!("[{deck}] ERR {e}"),
            }
        }
    });
}
