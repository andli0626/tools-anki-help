#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;
#[path = "../src/optimize/mod.rs"]
mod optimize;

/// 只读回归入口：cargo run --example optimize_report -- [--json] [--preview [quality max_edge]]
/// 输出与 anki_optimize.py --json 同口径的体检摘要；--preview 输出 1.3.0 压缩预估（笔记内容 + 附件图片抽样）。不改动任何数据。
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let json_mode = args.iter().any(|a| a == "--json");
    if let Some(pos) = args.iter().position(|a| a == "--preview") {
        let quality = args.get(pos + 1).and_then(|s| s.parse::<u8>().ok());
        let max_edge = args.get(pos + 2).and_then(|s| s.parse::<u32>().ok());
        match optimize::preview_compress_impl(quality, max_edge) {
            Ok(p) => println!("{}", serde_json::to_string_pretty(&p).unwrap()),
            Err(e) => {
                eprintln!("预估失败：{e}");
                std::process::exit(2);
            }
        }
        return;
    }
    match optimize::report::build_report() {
        Ok(st) => {
            if json_mode {
                let payload = serde_json::json!({
                    "db_bytes": st.db_bytes,
                    "wal_bytes": st.wal_bytes,
                    "limit_bytes": st.limit_bytes,
                    "percent": st.percent,
                    "notes": st.notes,
                    "cards": st.cards,
                    "notetypes": st.notetypes,
                    "decks": st.decks,
                    "revlog": st.revlog,
                    "media_files": st.media_files,
                    "media_bytes": st.media_bytes,
                    "duplicate_types": st.dup_types,
                    "last_sync": st.last_sync,
                });
                println!("{}", serde_json::to_string(&payload).unwrap());
            } else {
                println!("{}", serde_json::to_string_pretty(&st).unwrap());
            }
        }
        Err(e) => {
            eprintln!("体检失败：{e}");
            std::process::exit(2);
        }
    }
}