//! 留出集离线回放（只读快照，不碰台账/活库/AnkiConnect）：
//! 直接复用生产 parse_note_fields_rich + NoteCtx + decide_target + auto_guardrails，
//! 对比上一代官方 v3 与当前内置 v3.1 在独立留出集上的 auto / review / protected 分布与精度。
//! 用法：
//!   cargo run --release --example classify_holdout_replay -- \
//!     --pre-db <pre_snapshot.anki2> --cur-db <current_snapshot.anki2> --gold <黄金回归集.json> --out <out.json>

#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::engine::{
    auto_guardrails, compile_rules, decide_target, is_protected, load_field_names, load_note_types,
    parse_note_fields_rich, NoteCtx, TargetDecision,
};
use classify::rules::{apply_deck_rename_to_rule_set, KEEP_TARGET};
use classify::RuleSet;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

fn open_ro(path: &str) -> Connection {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .unwrap_or_else(|e| panic!("只读打开快照失败 {path}: {e}"));
    conn.create_collation("unicase", |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase())).unwrap();
    conn.pragma_update(None, "query_only", "ON").unwrap();
    conn
}

fn load_rs(path: &str) -> RuleSet {
    let raw = std::fs::read_to_string(path).expect("读取规则方案失败");
    let v: Value = serde_json::from_str(&raw).expect("解析规则 JSON 失败");
    if v.get("rule_set").map(|x| x.is_object()).unwrap_or(false) {
        serde_json::from_value(v["rule_set"].clone()).unwrap()
    } else {
        serde_json::from_value(v).unwrap()
    }
}

fn adapted_for_snapshot(mut rs: RuleSet) -> RuleSet {
    // 12-28 快照中根牌组名为「AI智能体」（无空格），映射规则引用以便目标牌组存在
    apply_deck_rename_to_rule_set(&mut rs, "AI 智能工程师", "AI智能体");
    rs
}

struct DeckInfo {
    ui_by_did: HashMap<i64, String>,
    existing: HashSet<String>,
    nt_map: HashMap<i64, String>,
    nt_fields: HashMap<i64, Vec<String>>,
}

struct NoteSim {
    protected: bool,
    matched_rule: String,
    target: String,
    decision: &'static str,
    pool: String, // 最终分池（护栏降级后）；"-" 表示非 Move
    base_pool: String,
    demoted: bool,
}

fn simulate(
    conn: &Connection,
    nid: i64,
    rs: &RuleSet,
    compiled: &[classify::engine::CompiledRule],
    info: &DeckInfo,
) -> Option<NoteSim> {
    let (mid, tags, flds): (i64, String, String) = conn
        .query_row("SELECT mid, tags, flds FROM notes WHERE id=?1", [nid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()?;
    let mut stmt = conn.prepare("SELECT id, did FROM cards WHERE nid=?1 ORDER BY id").unwrap();
    let cards: Vec<(i64, i64)> = stmt.query_map([nid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
    if cards.is_empty() {
        return None;
    }
    let deck_ui = info.ui_by_did.get(&cards[0].1).cloned().unwrap_or_default();
    let protected = is_protected(&deck_ui, &rs.defaults.protected_deck_prefixes);
    let rich = parse_note_fields_rich(&flds, info.nt_fields.get(&mid).map(|v| v.as_slice()).unwrap_or(&[]));
    let tags_lower: HashSet<String> = tags.split_whitespace().map(|t| t.to_lowercase()).collect();
    let ctx = NoteCtx {
        deck_ui: deck_ui.clone(),
        category: rich.legacy.category.clone(),
        question: rich.legacy.question.clone(),
        answer: rich.legacy.answer.clone(),
        note_type: info.nt_map.get(&mid).cloned().unwrap_or_default(),
        tags_lower,
        stem: rich.stem.clone(),
        clean_category: rich.clean_category.clone(),
        options: rich.options.clone(),
    };
    let mut hits = Vec::new();
    for (i, c) in compiled.iter().enumerate() {
        let ck = ctx.check(c);
        if ck.matched {
            hits.push((i, ck));
        }
    }
    if hits.is_empty() {
        return Some(NoteSim { protected, matched_rule: String::new(), target: String::new(), decision: "unmatched", pool: "-".into(), base_pool: "-".into(), demoted: false });
    }
    let (win_i, _) = &hits[0];
    let c = &compiled[*win_i];
    let target = c.rule.target_deck.trim().to_string();
    let d = decide_target(&deck_ui, &target, &info.existing);
    let (pool, demoted, _) = auto_guardrails(compiled, &hits, *win_i);
    let dec_str = match d {
        TargetDecision::Move => "move",
        TargetDecision::KeepByRule => "keep_rule",
        TargetDecision::KeepSameDeck => "keep_same",
        TargetDecision::KeepSubtree => "keep_subtree",
        TargetDecision::MissingTarget => "missing_target",
    };
    let final_pool = if d == TargetDecision::Move && target != KEEP_TARGET { pool.clone() } else { "-".into() };
    Some(NoteSim {
        protected,
        matched_rule: c.rule.id.clone(),
        target,
        decision: dec_str,
        pool: final_pool,
        base_pool: if c.rule.meta.pool.trim().to_lowercase() == "review" { "review".into() } else { "auto".into() },
        demoted,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pre_db = String::new();
    let mut cur_db = String::new();
    let mut gold = String::new();
    let mut prev_json = String::from("src/classify/assets/builtin_v3_prev_20261228.json");
    let mut cur_json = String::from("src/classify/assets/builtin_v3.json");
    let mut out = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pre-db" => { pre_db = args[i + 1].clone(); i += 2; }
            "--cur-db" => { cur_db = args[i + 1].clone(); i += 2; }
            "--gold" => { gold = args[i + 1].clone(); i += 2; }
            "--prev-json" => { prev_json = args[i + 1].clone(); i += 2; }
            "--cur-json" => { cur_json = args[i + 1].clone(); i += 2; }
            "--out" => { out = args[i + 1].clone(); i += 2; }
            other => panic!("未知参数：{other}"),
        }
    }
    let iso = std::env::temp_dir().join(format!("classify_holdout_replay_{}", std::process::id()));
    std::fs::create_dir_all(&iso).unwrap();
    std::env::set_var("ANKIHUB_SETTINGS_DIR", &iso);
    std::env::set_var("ANKIHUB_BACKUP_DIR", iso.join("backups"));

    let g: Value = serde_json::from_str(&std::fs::read_to_string(&gold).unwrap()).unwrap();
    let records = g["records"].as_array().unwrap();
    let pre_conn = open_ro(&pre_db);
    let cur_conn = open_ro(&cur_db);
    let mk_info = |conn: &Connection| {
        let mut ui_by_did = HashMap::new();
        let mut stmt = conn.prepare("SELECT id, name FROM decks").unwrap();
        let names: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
        for (id, n) in names {
            ui_by_did.insert(id, n.replace('\u{1f}', "::"));
        }
        let existing: HashSet<String> = ui_by_did.values().cloned().collect();
        DeckInfo { ui_by_did, existing, nt_map: load_note_types(conn), nt_fields: load_field_names(conn) }
    };
    let pre_info = mk_info(&pre_conn);
    let cur_info = mk_info(&cur_conn);

    let prev_rs = adapted_for_snapshot(load_rs(&prev_json));
    let cur_rs = adapted_for_snapshot(load_rs(&cur_json));
    let prev_c = compile_rules(&prev_rs).unwrap();
    let cur_c = compile_rules(&cur_rs).unwrap();

    let mut out_rows = Vec::new();
    let mut summary: BTreeMap<String, Value> = BTreeMap::new();

    for variant in ["v3_prev", "v3_1"] {
        let mut by_rule: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        let mut by_verdict = BTreeMap::new();
        for verdict in ["c", "s", "w"] {
            by_verdict.insert(verdict.to_string(), 0usize);
        }
        let mut auto_pool_c = 0usize;
        let mut auto_pool_s = 0usize;
        let mut auto_pool_w = 0usize;
        let mut review_pool_n = 0usize;
        let mut protected_n = 0usize;
        let mut no_move_n = 0usize;

        for r in records {
            let corpus = r["corpus"].as_str().unwrap_or("");
            if corpus != "holdout_HOLD_PRE" && corpus != "holdout_HOLD_CUR" {
                continue;
            }
            let nid = r["nid"].as_i64().unwrap();
            let verdict = r["verdict"].as_str().unwrap_or("").to_string();
            // 留出标签对应的判读规则（该样本最初被抽中时由哪条规则命中）
            let orig_rule = r["rule"].as_str().unwrap_or("").to_string();
            let (conn, info) = if corpus == "holdout_HOLD_PRE" { (&pre_conn, &pre_info) } else { (&cur_conn, &cur_info) };
            let sim = if variant == "v3_prev" {
                simulate(conn, nid, &prev_rs, &prev_c, info)
            } else {
                simulate(conn, nid, &cur_rs, &cur_c, info)
            };
            let sim = sim.expect("样本笔记在对应快照中存在");
            // 只统计样本原本所属留出规则视角下的标签：若本方案命中同一条目标轴规则，verdict 即对该目标成立；
            // 若改派到另一条规则/另一个目标牌组，记录另存供逐条审查，不直接混用原标签当新目标精度。
            let same_target_as_label = sim.matched_rule == orig_rule;
            let mut counts_for_rule = true;
            if sim.pool == "auto" && sim.decision == "move" {
                if variant == "v3_1" && !same_target_as_label {
                    // 改派新目标：标签是否适用于新目标由人工另判；此处先计入 unknown 桶而非假装已标注
                    counts_for_rule = false;
                }
            }
            let _ = counts_for_rule;

            if sim.protected {
                protected_n += 1;
            } else if sim.decision == "move" && sim.pool == "auto" {
                // 对同规则目标标签直接计入；改派目标时若 verdict==w 说明「不是原目标」但可能适合新目标，单列 unknown
                if same_target_as_label || variant == "v3_prev" {
                    match verdict.as_str() {
                        "c" => auto_pool_c += 1,
                        "s" => auto_pool_s += 1,
                        "w" => auto_pool_w += 1,
                        _ => {}
                    }
                }
            } else if sim.decision == "move" && sim.pool == "review" {
                review_pool_n += 1;
            } else {
                no_move_n += 1;
            }

            if sim.decision == "move" {
                let entry = by_rule.entry(sim.matched_rule.clone()).or_insert_with(|| {
                    let mut m = BTreeMap::new();
                    for k in ["auto_c", "auto_s", "auto_w", "auto_other_target", "review", "demoted"] { m.insert(k.to_string(), 0); }
                    m
                });
                if sim.pool == "auto" {
                    if same_target_as_label || variant == "v3_prev" {
                        match verdict.as_str() {
                            "c" => *entry.get_mut("auto_c").unwrap() += 1,
                            "s" => *entry.get_mut("auto_s").unwrap() += 1,
                            "w" => *entry.get_mut("auto_w").unwrap() += 1,
                            _ => {}
                        }
                    } else {
                        *entry.get_mut("auto_other_target").unwrap() += 1;
                    }
                } else {
                    *entry.get_mut("review").unwrap() += 1;
                    if sim.demoted { *entry.get_mut("demoted").unwrap() += 1; }
                }
            }

            out_rows.push(json!({
                "variant": variant,
                "corpus": corpus,
                "nid": nid,
                "verdict_for_orig_rule": verdict,
                "orig_rule": orig_rule,
                "protected": sim.protected,
                "winner_rule": sim.matched_rule,
                "target": sim.target,
                "decision": sim.decision,
                "final_pool": sim.pool,
                "demoted": sim.demoted,
                "same_target_as_label": same_target_as_label,
            }));
        }
        let n_auto = auto_pool_c + auto_pool_s + auto_pool_w;
        summary.insert(variant.to_string(), json!({
            "auto_c": auto_pool_c, "auto_s": auto_pool_s, "auto_w": auto_pool_w,
            "auto_labeled_n": n_auto,
            "auto_c_pct_of_labeled": if n_auto > 0 { 100.0 * auto_pool_c as f64 / n_auto as f64 } else { 0.0 },
            "review_move": review_pool_n,
            "protected": protected_n,
            "no_move": no_move_n,
            "by_rule": by_rule,
        }));
        let _ = &mut by_verdict;
    }

    let report = json!({ "summary": summary, "rows": out_rows });
    let text = serde_json::to_string_pretty(&report).unwrap();
    if out.is_empty() {
        println!("{text}");
    } else {
        std::fs::write(&out, &text).unwrap();
        println!("{}", serde_json::to_string(&summary).unwrap());
    }
}
