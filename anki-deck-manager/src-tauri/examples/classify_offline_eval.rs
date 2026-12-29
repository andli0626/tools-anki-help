//! 分类规则单源离线评测器（只读归档快照，绝不连接活库、不读写台账、不触发备份或 AnkiConnect）。
//!
//! 用法：
//!   cargo run --release --example classify_offline_eval -- \
//!     --db /path/to/current_snapshot.anki2 \
//!     --pre-db /path/to/pre_v1_snapshot.anki2 \
//!     --out-dir /tmp/classify_v3_eval \
//!     --ledger-db /tmp/classify_eval_v3/ledger_copy.db \
//!     --source-decks "AI全栈交付||AI全栈开发||..." \
//!     --rules-v1 builtin-v2=docs/04-开发/分类方案-精准归类v2-2026-12-27.json \
//!     --rules-v1 user=<rule_sets.json 副本> \
//!     --rules-v1 v3-v1=<v3 v1 JSON> \
//!     --rules-v2 v3-v2=<v3 schema v2 草案 JSON（裸 RuleSetV2 或信封内含 rule_set）>

#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

use classify::engine::{
    build_preview_on_conn, compile_rules, decide_target, is_protected, load_field_names,
    load_note_types, parse_note_fields_rich, CompiledRule, NoteCtx, TargetDecision,
};
use classify::schema_v2::{compile_rules_v2, CompiledRuleV2, RuleSetV2};
use classify::{PreviewRequest, RuleSet};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

const NINE_ROOTS: [&str; 9] = [
    "AI全栈交付", "AI全栈开发", "AI智能体", "业务专家", "关注项目",
    "开发基础", "管个人", "管团队", "解决方案",
];

fn open_ro(path: &str) -> Connection {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap_or_else(|e| panic!("只读打开快照失败 {}: {}", path, e));
    conn.create_collation("unicase", |a: &str, b: &str| {
        a.to_lowercase().cmp(&b.to_lowercase())
    })
    .expect("注册 unicase 失败");
    conn.pragma_update(None, "query_only", "ON").expect("设置 query_only 失败");
    conn
}

fn trunc_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect::<String>() + "…"
    }
}

enum JobEngine {
    V1 { compiled: Vec<CompiledRule>, stem_only: bool },
    V2 { compiled: Vec<CompiledRuleV2> },
}

struct JobSlot {
    label: String,
    engine: JobEngine,
    target_dids: HashMap<String, i64>,
    to_move_notes: usize,
    to_move_cards: usize,
    kept_by_rule: usize,
    kept_same_deck: usize,
    kept_subtree: usize,
    invalid_target: usize,
    unmatched_nonprotected_in_scope: usize,
    by_rule_won: HashMap<String, usize>,
    by_rule_matched: HashMap<String, usize>,
    by_rule_moved: HashMap<String, usize>,
    by_rule_shadowed: HashMap<String, usize>,
    by_target_move: BTreeMap<String, (usize, usize)>,
    pair_overlap: HashMap<(String, String), usize>,
    pair_winner: HashMap<(String, String), usize>,
    move_nids: HashMap<i64, (String, String)>,
}

impl JobSlot {
    fn new(label: String, engine: JobEngine, ui_to_did: &HashMap<String, i64>) -> Self {
        let mut target_dids = HashMap::new();
        let targets: Vec<String> = match &engine {
            JobEngine::V1 { compiled, .. } => compiled.iter().map(|c| c.rule.target_deck.clone()).collect(),
            JobEngine::V2 { compiled } => compiled.iter().map(|c| c.rule.target_deck.clone()).collect(),
        };
        for t in targets {
            if let Some(d) = ui_to_did.get(&t) {
                target_dids.insert(t, *d);
            }
        }
        Self {
            label,
            engine,
            target_dids,
            to_move_notes: 0,
            to_move_cards: 0,
            kept_by_rule: 0,
            kept_same_deck: 0,
            kept_subtree: 0,
            invalid_target: 0,
            unmatched_nonprotected_in_scope: 0,
            by_rule_won: HashMap::new(),
            by_rule_matched: HashMap::new(),
            by_rule_moved: HashMap::new(),
            by_rule_shadowed: HashMap::new(),
            by_target_move: BTreeMap::new(),
            pair_overlap: HashMap::new(),
            pair_winner: HashMap::new(),
            move_nids: HashMap::new(),
        }
    }
}

fn decision_str(d: TargetDecision) -> &'static str {
    match d {
        TargetDecision::Move => "move",
        TargetDecision::KeepByRule => "keep_by_rule",
        TargetDecision::KeepSameDeck => "keep_same_deck",
        TargetDecision::KeepSubtree => "keep_subtree",
        TargetDecision::MissingTarget => "missing_target",
    }
}

fn bump(m: &mut HashMap<String, usize>, k: &str) {
    *m.entry(k.to_string()).or_insert(0) += 1;
}

fn load_v1_jobs_from_file(label: &str, path: &str) -> Vec<(String, RuleSet)> {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读取 {} 失败: {}", path, e));
    let val: Value = serde_json::from_str(&raw).expect("规则 JSON 解析失败");
    if val.is_array() {
        let list: Vec<RuleSet> = serde_json::from_value(val).expect("RuleSet 数组解析失败");
        list.into_iter()
            .filter(|rs| rs.rules.iter().any(|r| r.enabled))
            .map(|rs| {
                let id = if rs.id.trim().is_empty() { rs.name.clone() } else { rs.id.clone() };
                (format!("{}/{}", label, id), rs)
            })
            .collect()
    } else {
        let rs: RuleSet = serde_json::from_value(val).expect("RuleSet 解析失败");
        vec![(label.to_string(), rs)]
    }
}

fn load_v2_from_file(path: &str) -> RuleSetV2 {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读取 {} 失败: {}", path, e));
    let val: Value = serde_json::from_str(&raw).expect("v2 规则 JSON 解析失败");
    let inner = val.get("rule_set").cloned().unwrap_or(val);
    serde_json::from_value(inner).expect("RuleSetV2 反序列化失败")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut db = String::new();
    let mut pre_db = String::new();
    let mut out_dir = String::from("/private/tmp/classify_eval_v3");
    let mut ledger_db = String::new();
    let mut source_decks: Vec<String> = NINE_ROOTS.iter().map(|s| s.to_string()).collect();
    let mut v1_specs: Vec<(String, String, bool)> = Vec::new();
    let mut v2_specs: Vec<(String, String)> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let k = args[i].as_str();
        let next = args.get(i + 1).cloned().unwrap_or_default();
        match k {
            "--db" => { db = next; i += 2; }
            "--pre-db" => { pre_db = next; i += 2; }
            "--out-dir" => { out_dir = next; i += 2; }
            "--ledger-db" => { ledger_db = next; i += 2; }
            "--source-decks" => {
                source_decks = next.split("||").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                i += 2;
            }
            "--rules-v1" => {
                if let Some((l, p)) = next.split_once('=') {
                    let stem_only = l.ends_with("@stem");
                    let clean_label = l.trim_end_matches("@stem").to_string();
                    v1_specs.push((clean_label, p.to_string(), stem_only));
                } else {
                    panic!("--rules-v1 需要 label=path 格式：{}", next);
                }
                i += 2;
            }
            "--rules-v2" => {
                if let Some((l, p)) = next.split_once('=') {
                    v2_specs.push((l.to_string(), p.to_string()));
                } else {
                    panic!("--rules-v2 需要 label=path 格式：{}", next);
                }
                i += 2;
            }
            other => panic!("未知参数：{}", other),
        }
    }
    assert!(!db.is_empty(), "必须提供 --db（只读快照路径）");
    std::fs::create_dir_all(&out_dir).expect("创建输出目录失败");

    let iso_dir = PathBuf::from(&out_dir).join("_isolated_settings");
    std::fs::create_dir_all(iso_dir.join("classify")).unwrap();
    std::env::set_var("ANKIHUB_SETTINGS_DIR", &iso_dir);
    std::env::set_var("ANKIHUB_BACKUP_DIR", PathBuf::from(&out_dir).join("_isolated_backups"));

    let conn = open_ro(&db);
    let ui_by_did: HashMap<i64, String> = {
        let mut s = conn.prepare("SELECT id, name FROM decks").unwrap();
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).unwrap();
        rows.map(|r| { let (id, n) = r.unwrap(); (id, n.replace('\u{1f}', "::")) }).collect()
    };
    let did_by_ui: HashMap<String, i64> = ui_by_did.iter().map(|(k, v)| (v.clone(), *k)).collect();
    let existing_names: HashSet<String> = ui_by_did.values().cloned().collect();

    let mut source_dids: HashSet<i64> = HashSet::new();
    for (did, ui) in &ui_by_did {
        for sel in &source_decks {
            let sel = sel.trim().trim_end_matches("::");
            if ui == sel || ui.starts_with(&format!("{}::", sel)) {
                source_dids.insert(*did);
            }
        }
    }
    assert!(!source_dids.is_empty(), "source-decks 在快照中不存在");

    let mut ledger_map: HashMap<i64, (String, String)> = HashMap::new();
    if !ledger_db.is_empty() {
        let lc = open_ro(&ledger_db);
        let mut s = lc.prepare("SELECT nid, deck, kind FROM ledger").unwrap();
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).unwrap();
        for row in rows {
            let (nid, deck, kind) = row.unwrap();
            ledger_map.insert(nid, (deck, kind));
        }
    }

    let builtin_v2 = classify::rules::builtin_v2_rule_set();
    let v1_prot_prefixes: Vec<String> = builtin_v2.defaults.protected_deck_prefixes.clone();

    // 先收集各 job 的元数据，避免闭包生命周期问题
    struct RawJob {
        label: String,
        v1: Option<RuleSet>,
        v2: Option<RuleSetV2>,
        stem_only: bool,
    }
    let mut raw_jobs: Vec<RawJob> = Vec::new();
    for (label, path, stem_only) in &v1_specs {
        for (mut sub_label, rs) in load_v1_jobs_from_file(label, path) {
            if *stem_only { sub_label = format!("{}-stem-only", sub_label); }
            raw_jobs.push(RawJob { label: sub_label, v1: Some(rs), v2: None, stem_only: *stem_only });
        }
    }
    for (label, path) in &v2_specs {
        raw_jobs.push(RawJob { label: label.clone(), v1: None, v2: Some(load_v2_from_file(path)), stem_only: false });
    }

    let mut jobs: Vec<JobSlot> = Vec::new();
    let mut v1_cores: Vec<Option<classify::engine::PreviewCoreResult>> = Vec::new();
    let mut job_prefixes: Vec<Vec<String>> = Vec::new();
    let empty_ledger = HashMap::new();
    for rj in &raw_jobs {
        if let Some(rs) = &rj.v1 {
            let t0 = Instant::now();
            let req = PreviewRequest {
                decks: source_decks.clone(),
                include_children: true,
                rule_set: rs.clone(),
                reclassify_history: true,
            };
            let core = build_preview_on_conn(&conn, &req, &empty_ledger, Vec::new())
                .unwrap_or_else(|e| panic!("方案 {} 生产核心预览失败: {}", rj.label, e));
            let compiled = compile_rules(rs).expect("编译 v1 规则失败");
            eprintln!("[v1] {} 生产核心完成：move={} 耗时={}ms", rj.label, core.entries.len(), t0.elapsed().as_millis());
            job_prefixes.push(rs.defaults.protected_deck_prefixes.clone());
            jobs.push(JobSlot::new(rj.label.clone(), JobEngine::V1 { compiled, stem_only: rj.stem_only }, &did_by_ui));
            v1_cores.push(Some(core));
        } else if let Some(rs) = &rj.v2 {
            let compiled = compile_rules_v2(rs).expect("编译 v2 规则失败");
            eprintln!("[v2] {} 编译通过，规则 {} 条", rj.label, compiled.len());
            job_prefixes.push(rs.defaults.protected_deck_prefixes.clone());
            jobs.push(JobSlot::new(rj.label.clone(), JobEngine::V2 { compiled }, &did_by_ui));
            v1_cores.push(None);
        }
    }

    let nt_map = load_note_types(&conn);
    let nt_fields = load_field_names(&conn);

    let mut pre_by_cid: HashMap<i64, (i64, Option<String>)> = HashMap::new();
    if !pre_db.is_empty() {
        let pc = open_ro(&pre_db);
        let mut s = pc.prepare("SELECT c.id, c.did, d.name FROM cards c LEFT JOIN decks d ON d.id = c.did").unwrap();
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?))).unwrap();
        for row in rows {
            let (cid, did, name) = row.unwrap();
            pre_by_cid.insert(cid, (did, name.map(|x| x.replace('\u{1f}', "::"))));
        }
        eprintln!("pre 快照卡片数：{}", pre_by_cid.len());
    }

    let mut cards_by_nid: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
    {
        let mut s = conn.prepare("SELECT id, nid, did FROM cards ORDER BY nid, id").unwrap();
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))).unwrap();
        for row in rows {
            let (cid, nid, did) = row.unwrap();
            cards_by_nid.entry(nid).or_default().push((cid, did));
        }
    }

    let cand_re = [
        (1i64, regex::Regex::new(r"(?i)agent|llm|mcp|rag\b|提示词|prompt|大模型|语言模型|智能体|上下文工程|harness|skill\.md|skills|subagent|子代理|function\s*calling|tool\s*calling|coze|dify|扣子|n8n|langchain|langgraph|工作流").unwrap()),
        (2i64, regex::Regex::new(r"(?i)生图|绘图|画图|海报|配图|文生图|图生图|文生视频|图生视频|视频生成|短剧|漫剧|分镜|剪映|midjourney|stable\s*diffusion|sdxl|comfyui|seedream|seedance|可灵|即梦|sora|veo|runway|数字人").unwrap()),
        (4i64, regex::Regex::new(r"(?i)写作|公文|文案|述职|讲话稿|润色|改写|扩写|小说|网文|公众号|去\s*ai\s*味").unwrap()),
        (8i64, regex::Regex::new(r"(?i)claude|codex|cursor|copilot|gemini|opencode|trae|workbuddy|coze|扣子|dify|n8n|fastgpt|ragflow|maxkb|ollama|vllm|lmstudio|fastapi").unwrap()),
    ];

    let out_sqlite = PathBuf::from(&out_dir).join("eval_cache.sqlite");
    if out_sqlite.exists() {
        std::fs::remove_file(&out_sqlite).unwrap();
    }
    let mut out_conn = Connection::open(&out_sqlite).expect("创建 eval_cache.sqlite 失败");
    out_conn.execute_batch(
        "PRAGMA journal_mode=OFF;
         PRAGMA synchronous=OFF;
         CREATE TABLE notes(
             nid INTEGER PRIMARY KEY,
             deck_ui TEXT NOT NULL,
             first_did INTEGER NOT NULL,
             n_cards INTEGER NOT NULL,
             in_scope INTEGER NOT NULL,
             protected_builtin_v2 INTEGER NOT NULL,
             category TEXT NOT NULL,
             clean_category TEXT NOT NULL,
             stem TEXT NOT NULL,
             options_preview TEXT NOT NULL,
             source_text TEXT NOT NULL,
             tags TEXT NOT NULL,
             note_type TEXT NOT NULL,
             has_options INTEGER NOT NULL,
             category_polluted INTEGER NOT NULL,
             cand_flags INTEGER NOT NULL,
             in_ledger INTEGER NOT NULL,
             ledger_kind TEXT NOT NULL,
             ledger_deck TEXT NOT NULL
         );
         CREATE TABLE card_origins(
             cid INTEGER PRIMARY KEY,
             nid INTEGER NOT NULL,
             cur_did INTEGER NOT NULL,
             cur_deck TEXT NOT NULL,
             pre_did INTEGER,
             pre_deck TEXT,
             pre_did_still_exists INTEGER NOT NULL
         );
         CREATE TABLE hits(
             job_name TEXT NOT NULL,
             nid INTEGER NOT NULL,
             winner_rule TEXT NOT NULL,
             winner_target TEXT NOT NULL,
             decision TEXT NOT NULL,
             matched_rule_ids TEXT NOT NULL,
             in_scope INTEGER NOT NULL,
             protected INTEGER NOT NULL,
             PRIMARY KEY(job_name, nid)
         );
         CREATE INDEX idx_hits_job_dec ON hits(job_name, decision);",
    ).unwrap();

    let mut total_notes_with_cards = 0usize;
    let orphan_no_card_notes: i64 = conn.query_row("SELECT count(*) FROM notes WHERE id NOT IN (SELECT nid FROM cards)", [], |r| r.get(0)).unwrap_or(0);
    let mut cross_deck_notes = 0usize;
    let mut multi_card_notes = 0usize;
    let mut cat_nonempty_clean = 0usize;
    let mut cat_polluted = 0usize;
    let mut stem_nonempty = 0usize;
    let mut opts_notes = 0usize;

    {
        let tx = out_conn.transaction().unwrap();
        for (nid, cards) in &cards_by_nid {
            for (cid, did) in cards {
                let cur_deck = ui_by_did.get(did).cloned().unwrap_or_else(|| "<deleted-did>".into());
                let (pre_did, pre_deck, pre_exists): (Option<i64>, Option<String>, bool) = match pre_by_cid.get(cid) {
                    Some((pd, pname)) => (Some(*pd), pname.clone(), pname.is_some()),
                    None => (None, None, false),
                };
                tx.execute("INSERT INTO card_origins VALUES (?1,?2,?3,?4,?5,?6,?7)", params![cid, nid, did, cur_deck, pre_did, pre_deck, pre_exists as i64]).unwrap();
            }
        }

        let mut stmt = conn.prepare("SELECT id, mid, tags, flds FROM notes ORDER BY id").unwrap();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let nid: i64 = row.get(0).unwrap();
            let mid: i64 = row.get(1).unwrap();
            let tags_raw: String = row.get(2).unwrap_or_default();
            let flds: String = row.get(3).unwrap_or_default();
            let cards = match cards_by_nid.get(&nid) {
                Some(c) if !c.is_empty() => c,
                _ => continue,
            };
            total_notes_with_cards += 1;
            if cards.len() > 1 {
                multi_card_notes += 1;
                let distinct_dids: HashSet<i64> = cards.iter().map(|x| x.1).collect();
                if distinct_dids.len() > 1 {
                    cross_deck_notes += 1;
                }
            }
            let first_did = cards[0].1;
            let deck_ui = ui_by_did.get(&first_did).cloned().unwrap_or_else(|| "(未知牌组)".into());
            let in_scope = cards.iter().any(|(_, d)| source_dids.contains(d));
            let n_cards_in_scope = cards.iter().filter(|(_, d)| source_dids.contains(d)).count();

            let field_names: &[String] = nt_fields.get(&mid).map(|v| v.as_slice()).unwrap_or(&[]);
            let rich = parse_note_fields_rich(&flds, field_names);
            let note_type = nt_map.get(&mid).cloned().unwrap_or_default();
            let tags_lower: HashSet<String> = tags_raw.split_whitespace().map(|t| t.to_lowercase()).collect();
            let protected_builtin_v2 = is_protected(&deck_ui, &v1_prot_prefixes);

            let clean_cat = rich.clean_category.clone();
            if !clean_cat.is_empty() { cat_nonempty_clean += 1; }
            if clean_cat != rich.legacy.category { cat_polluted += 1; }
            if !rich.stem.is_empty() { stem_nonempty += 1; }
            if rich.has_options { opts_notes += 1; }

            let mut cand_flags = 0i64;
            for (bit, re) in &cand_re {
                if re.is_match(&rich.stem) || re.is_match(&clean_cat) {
                    cand_flags |= *bit;
                }
            }
            if !clean_cat.is_empty() { cand_flags |= 16; }
            if !tags_raw.trim().is_empty() { cand_flags |= 32; }
            if protected_builtin_v2 { cand_flags |= 64; }
            if deck_ui == "(未知牌组)" { cand_flags |= 128; }
            if deck_ui == "AI智能体" || deck_ui.starts_with("AI智能体::") { cand_flags |= 256; }

            let (in_led, lk, ld) = match ledger_map.get(&nid) {
                Some((deck, kind)) => (1i64, kind.clone(), deck.clone()),
                None => (0i64, String::new(), String::new()),
            };
            let opt_preview = trunc_chars(&rich.options, 160);
            tx.execute(
                "INSERT INTO notes VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    nid, &deck_ui, first_did, cards.len() as i64, in_scope as i64, protected_builtin_v2 as i64,
                    &rich.legacy.category, &clean_cat, &rich.stem, &opt_preview, &rich.source_text,
                    &tags_raw, &note_type, rich.has_options as i64, (clean_cat != rich.legacy.category) as i64,
                    cand_flags, in_led, lk, ld
                ],
            ).unwrap();

            for (slot_idx, slot) in jobs.iter_mut().enumerate() {
                let protected = is_protected(&deck_ui, &job_prefixes[slot_idx]);
                let mut matched_ids: Vec<String> = Vec::new();
                match &slot.engine {
                    JobEngine::V1 { compiled, stem_only } => {
                        let ctx = NoteCtx {
                            deck_ui: deck_ui.clone(),
                            category: if *stem_only { rich.clean_category.clone() } else { rich.legacy.category.clone() },
                            question: if *stem_only { rich.stem.replace('\n', " ") } else { rich.legacy.question.clone() },
                            answer: rich.legacy.answer.clone(),
                            note_type: note_type.clone(),
                            tags_lower: tags_lower.clone(),
                            stem: rich.stem.clone(),
                            clean_category: rich.clean_category.clone(),
                            options: rich.options.clone(),
                        };
                        for c in compiled.iter() {
                            if ctx.matches(c) { matched_ids.push(c.rule.id.clone()); }
                        }
                    }
                    JobEngine::V2 { compiled } => {
                        for c in compiled.iter() {
                            if c.matches(&rich, &deck_ui, &note_type, &tags_lower) { matched_ids.push(c.rule.id.clone()); }
                        }
                    }
                }
                if matched_ids.is_empty() {
                    if in_scope && !protected { slot.unmatched_nonprotected_in_scope += 1; }
                    continue;
                }
                let w_rule_id = matched_ids[0].clone();
                let w_target = match &slot.engine {
                    JobEngine::V1 { compiled, .. } => compiled.iter().find(|c| c.rule.id == w_rule_id).unwrap().rule.target_deck.clone(),
                    JobEngine::V2 { compiled } => compiled.iter().find(|c| c.rule.id == w_rule_id).unwrap().rule.target_deck.clone(),
                };
                let dec = decide_target(&deck_ui, &w_target, &existing_names);
                let dec_s = decision_str(dec);
                if in_scope && !protected {
                    bump(&mut slot.by_rule_won, &w_rule_id);
                    for rid in &matched_ids { bump(&mut slot.by_rule_matched, rid); }
                    for (pos, rid) in matched_ids.iter().enumerate() {
                        if pos > 0 { bump(&mut slot.by_rule_shadowed, rid); }
                    }
                    for i in 0..matched_ids.len() {
                        for j in (i + 1)..matched_ids.len() {
                            let key = if matched_ids[i] < matched_ids[j] { (matched_ids[i].clone(), matched_ids[j].clone()) } else { (matched_ids[j].clone(), matched_ids[i].clone()) };
                            *slot.pair_overlap.entry(key).or_insert(0) += 1;
                        }
                        for other in matched_ids.iter().skip(1) {
                            *slot.pair_winner.entry((w_rule_id.clone(), other.clone())).or_insert(0) += 1;
                        }
                    }
                    match dec {
                        TargetDecision::Move => {
                            slot.to_move_notes += 1;
                            slot.to_move_cards += n_cards_in_scope;
                            bump(&mut slot.by_rule_moved, &w_rule_id);
                            let e = slot.by_target_move.entry(w_target.clone()).or_insert((0, 0));
                            e.0 += 1; e.1 += n_cards_in_scope;
                            slot.move_nids.insert(nid, (w_rule_id.clone(), w_target.clone()));
                        }
                        TargetDecision::KeepByRule => slot.kept_by_rule += 1,
                        TargetDecision::KeepSameDeck => slot.kept_same_deck += 1,
                        TargetDecision::KeepSubtree => slot.kept_subtree += 1,
                        TargetDecision::MissingTarget => slot.invalid_target += 1,
                    }
                }
                let matched_json = serde_json::to_string(&matched_ids).unwrap();
                tx.execute(
                    "INSERT INTO hits VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![&slot.label, nid, &w_rule_id, &w_target, dec_s, &matched_json, in_scope as i64, protected as i64],
                ).unwrap();
            }
        }
        tx.commit().unwrap();
    }

    // 单源对账断言仅对非消融（标准生产输入）的 v1 方案执行
    let mut recon_summary = Vec::new();
    for (idx, slot) in jobs.iter().enumerate() {
        let is_ablation = match &slot.engine { JobEngine::V1 { stem_only, .. } => *stem_only, _ => false };
        if let Some(Some(core)) = v1_cores.get(idx) {
            if is_ablation { continue; }
            let mut prod_moves: HashMap<i64, (String, String)> = HashMap::new();
            for e in &core.entries {
                prod_moves.insert(e.row.nid, (e.row.rule_id.clone(), e.row.target_deck.clone()));
            }
            assert_eq!(slot.move_nids.len(), prod_moves.len(), "方案 {} 单源对账失败：loop move={} vs core move={}", slot.label, slot.move_nids.len(), prod_moves.len());
            for (nid, v) in &prod_moves {
                assert_eq!(slot.move_nids.get(nid), Some(v), "方案 {} nid {} 目标不一致", slot.label, nid);
            }
            assert_eq!(slot.to_move_cards, core.summary.to_move_cards, "迁移卡片数不一致");
            assert_eq!(slot.kept_by_rule, core.summary.kept_by_rule_notes, "keep 规则数不一致");
            assert_eq!(slot.kept_same_deck, core.summary.kept_same_deck_notes, "same_deck 数不一致");
            assert_eq!(slot.kept_subtree, core.summary.kept_subtree_notes, "subtree 数不一致");
            assert_eq!(slot.invalid_target, core.summary.invalid_target_notes, "invalid target 数不一致");
            assert_eq!(slot.unmatched_nonprotected_in_scope, core.summary.unmatched_notes, "unmatched 数不一致");
            recon_summary.push(json!({
                "label": slot.label,
                "to_move_notes": prod_moves.len(),
                "to_move_cards": core.summary.to_move_cards,
                "protected_notes": core.summary.protected_notes,
                "kept_by_rule_notes": core.summary.kept_by_rule_notes,
                "kept_same_deck_notes": core.summary.kept_same_deck_notes,
                "kept_subtree_notes": core.summary.kept_subtree_notes,
                "invalid_target_notes": core.summary.invalid_target_notes,
                "unmatched_notes": core.summary.unmatched_notes,
                "single_source_match": true,
            }));
        }
    }

    // 范围内按牌组分组的笔记数（供按不同保护前缀精确计算保护数与台账跳过数）
    let mut scope_deck_counts: Vec<(String, i64)> = {
        let mut s = out_conn.prepare("SELECT deck_ui, count(*) FROM notes WHERE in_scope=1 GROUP BY deck_ui").unwrap();
        s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).unwrap().map(|r| r.unwrap()).collect()
    };
    scope_deck_counts.sort();

    let mut summary_out = Vec::new();
    for (idx, slot) in jobs.iter().enumerate() {
        let prefixes = &job_prefixes[idx];
        let scope_all: i64 = scope_deck_counts.iter().map(|(_, c)| *c).sum();
        let prot_n: i64 = scope_deck_counts.iter().filter(|(d, _)| is_protected(d, prefixes)).map(|(_, c)| *c).sum();
        let nonprot_n = scope_all - prot_n;

        // 台账开启（reclassify=false）时的跳过数：protected 先跳过，之后 ledger[nid].deck == deck_ui 才跳过
        let mut ledger_skip_n = 0i64;
        if !ledger_map.is_empty() {
            let mut s = out_conn.prepare("SELECT deck_ui, ledger_deck FROM notes WHERE in_scope=1 AND in_ledger=1").unwrap();
            let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap();
            for r in rows.flatten() {
                if !is_protected(&r.0, prefixes) && r.0 == r.1 { ledger_skip_n += 1; }
            }
        }

        let mut rule_details = Vec::new();
        match &slot.engine {
            JobEngine::V1 { compiled, .. } => {
                for c in compiled {
                    let id = &c.rule.id;
                    let target = &c.rule.target_deck;
                    let texists = target == "__keep__" || existing_names.contains(target);
                    rule_details.push(rule_detail(id, &c.rule.name, target, texists, "", "", slot));
                }
            }
            JobEngine::V2 { compiled } => {
                for c in compiled {
                    let r = &c.rule;
                    let target = &r.target_deck;
                    let texists = target == "__keep__" || existing_names.contains(target);
                    rule_details.push(rule_detail(&r.id, &r.name, target, texists, &r.meta.axis, &r.meta.pool, slot));
                }
            }
        }

        let mut missing_targets: Vec<String> = rule_details.iter().filter(|v| !v["target_exists"].as_bool().unwrap_or(true)).map(|v| v["target_deck"].as_str().unwrap_or("").to_string()).collect();
        missing_targets.sort(); missing_targets.dedup();
        let zero_matched: Vec<String> = rule_details.iter().filter(|v| v["matched_all_notes"].as_u64().unwrap_or(0) == 0).map(|v| v["rule_id"].as_str().unwrap_or("").to_string()).collect();
        let mut top_pairs: Vec<((String, String), usize)> = slot.pair_overlap.iter().map(|(k, v)| (k.clone(), *v)).collect();
        top_pairs.sort_by(|a, b| b.1.cmp(&a.1));
        top_pairs.truncate(40);
        let top_overlap: Vec<Value> = top_pairs.into_iter().map(|((a, b), n)| {
            let a_won = slot.pair_winner.get(&(a.clone(), b.clone())).copied().unwrap_or(0);
            let b_won = slot.pair_winner.get(&(b.clone(), a.clone())).copied().unwrap_or(0);
            json!({"rule_a": a, "rule_b": b, "both_matched": n, "a_won": a_won, "b_won": b_won})
        }).collect();

        let mut by_target: Vec<Value> = slot.by_target_move.iter().map(|(k, (n, c))| {
            json!({"target_deck": k, "notes": n, "cards": c, "target_did": slot.target_dids.get(k).copied()})
        }).collect();
        by_target.sort_by(|a, b| b["notes"].as_u64().cmp(&a["notes"].as_u64()));

        summary_out.push(json!({
            "label": slot.label,
            "kind": if slot_v1(&slot.engine) { "v1" } else { "v2" },
            "rules_count": rule_details.len(),
            "protected_prefixes": prefixes,
            "scope_scanned_notes": scope_all,
            "scope_scanned_notes_nonprotected": nonprot_n,
            "protected_notes": prot_n,
            "unmatched_notes_nonprotected": slot.unmatched_nonprotected_in_scope,
            "to_move_notes": slot.to_move_notes,
            "to_move_cards": slot.to_move_cards,
            "kept_by_rule_notes": slot.kept_by_rule,
            "kept_same_deck_notes": slot.kept_same_deck,
            "kept_subtree_notes": slot.kept_subtree,
            "invalid_target_notes": slot.invalid_target,
            "ledger_skipped_if_reclassify_off": ledger_skip_n,
            "by_target": by_target,
            "by_rule": rule_details,
            "missing_targets": missing_targets,
            "zero_matched_rule_ids": zero_matched,
            "top_overlap_pairs": top_overlap,
        }));
    }

    let total_notes_db: i64 = conn.query_row("SELECT count(*) FROM notes", [], |r| r.get(0)).unwrap();
    let ledger_moved_total = ledger_map.values().filter(|(_, k)| k == "rule_moved").count();
    let summary_json = json!({
        "safety": "只读打开 --db/--pre-db/--ledger-db；未调用 collection::snapshot、ledger::load、备份或 AnkiConnect；未修改活库或配置",
        "db_path": db,
        "pre_db_path": pre_db,
        "source_decks": source_decks,
        "source_deck_count": source_dids.len(),
        "notes_total_in_db": total_notes_db,
        "notes_with_cards_scanned": total_notes_with_cards,
        "orphan_notes_no_card": orphan_no_card_notes,
        "multi_card_notes": multi_card_notes,
        "cross_deck_multi_card_notes": cross_deck_notes,
        "clean_category_nonempty_notes": cat_nonempty_clean,
        "category_tail_polluted_notes": cat_polluted,
        "stem_nonempty_notes": stem_nonempty,
        "has_options_notes": opts_notes,
        "ledger_entries_loaded_from_copy": ledger_map.len(),
        "ledger_rule_moved_entries": ledger_moved_total,
        "single_source_reconciliation": recon_summary,
        "jobs": summary_out,
    });
    let out_json_path = PathBuf::from(&out_dir).join("eval_summary.json");
    std::fs::write(&out_json_path, serde_json::to_string_pretty(&summary_json).unwrap()).unwrap();
    println!("DONE eval_cache={} summary={}", out_sqlite.display(), out_json_path.display());
}

fn slot_v1(e: &JobEngine) -> bool { matches!(e, JobEngine::V1 { .. }) }

fn rule_detail(
    id: &str,
    name: &str,
    target: &str,
    target_exists: bool,
    axis: &str,
    pool: &str,
    slot: &JobSlot,
) -> Value {
    json!({
        "rule_id": id,
        "name": name,
        "target_deck": target,
        "target_exists": target_exists,
        "target_did": slot.target_dids.get(target).copied(),
        "axis": axis,
        "pool": pool,
        "won_notes": slot.by_rule_won.get(id).copied().unwrap_or(0),
        "moved_notes": slot.by_rule_moved.get(id).copied().unwrap_or(0),
        "matched_all_notes": slot.by_rule_matched.get(id).copied().unwrap_or(0),
        "shadowed_by_earlier_notes": slot.by_rule_shadowed.get(id).copied().unwrap_or(0),
    })
}
