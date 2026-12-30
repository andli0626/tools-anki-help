//! 分类调整（笔记重分类）：按规则方案把笔记整笔记迁移到既有目标牌组。
//!
//! 安全约束：
//! 1) 只读预览：扫描走临时快照，不碰真实集合；
//! 2) 执行前 preflight：目标牌组必须已存在、集合未漂移、AnkiConnect 在线；
//! 3) 执行前整库备份 + 卡片级快照（含调度字段），按目标牌组每批 ≤200 卡调 `changeDeck`；
//! 4) 执行后校验：not_in_target=0、调度字段零变化、笔记/卡片总数不变；
//! 5) 支持按快照一键回滚；不动笔记正文、不删牌组、不改牌组名、不自动新建牌组。
//! 6) 未命中任何规则的笔记默认原位保留；多卡笔记整笔记一起迁移；孤立无卡笔记跳过并报告。

pub(crate) mod apply;
pub(crate) mod engine;
pub(crate) mod ledger;
pub(crate) mod rules;
pub(crate) mod schema_v2;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

pub(crate) const KEEP_TARGET: &str = rules::KEEP_TARGET;

pub(crate) fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(crate) fn now_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RuleDefaults {
    /// 保护牌组前缀：命中这些前缀的笔记不参与迁移（如 ["管个人::一人公司"]）
    #[serde(default)]
    pub protected_deck_prefixes: Vec<String>,
    /// 未命中规则时原位保留（固定为 true，仅作为方案元信息）
    #[serde(default = "default_true")]
    pub keep_unmatched: bool,
}

impl Default for RuleDefaults {
    fn default() -> Self {
        Self {
            protected_deck_prefixes: Vec::new(),
            keep_unmatched: true,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct MatchRule {
    /// 当前所在牌组（完整名，:: 分隔）
    #[serde(default)]
    pub deck_regex: String,
    /// 分类前缀（笔记正文里的 `分类：xxx`）
    #[serde(default)]
    pub category_regex: String,
    /// 题干 + 分类
    #[serde(default)]
    pub question_regex: String,
    /// 题干 + 分类 + 正文
    #[serde(default)]
    pub text_regex: String,
    /// 排除正则（命中则不应用该规则，作用域为全文）
    #[serde(default)]
    pub exclude_regex: String,
    /// 笔记类型名
    #[serde(default)]
    pub note_type_regex: String,
    /// 至少命中其中一个标签（精确匹配、忽略大小写）
    #[serde(default)]
    pub tags_any: Vec<String>,
    /// 必须同时包含全部标签
    #[serde(default)]
    pub tags_all: Vec<String>,

    // ===== schema v2 新增（v1 方案不填即保持旧语义） =====
    /// 题干主干正则（去掉题型前缀/选项区/尾部元信息；v2 主匹配）
    #[serde(default)]
    pub stem_regex: String,
    /// 排除正则：只匹配题干主干
    #[serde(default)]
    pub exclude_stem_regex: String,
    /// 排除正则：只匹配干净分类
    #[serde(default)]
    pub exclude_category_regex: String,
    /// `exclude_regex` 的作用域：full（默认，兼容 v1）/ stem / category / answer / options
    #[serde(default)]
    pub exclude_regex_scope: String,
    /// 当前牌组位于这些前缀下时跳过本规则（不保护整个笔记，只让本规则不命中）
    #[serde(default)]
    pub exclude_deck_prefixes: Vec<String>,
    /// 仅当当前牌组位于这些前缀下时本规则才参与匹配（来源轴）
    #[serde(default)]
    pub source_deck_prefixes: Vec<String>,
    /// 题干主干包含任一关键词（字面量、忽略大小写）
    #[serde(default)]
    pub stem_terms_any: Vec<String>,
    /// 题干主干语境词组：每项全部命中（同一项内用 | 表示「或」的备选）
    #[serde(default)]
    pub stem_context_all: Vec<String>,
    /// 题干主干包含任一排除关键词（字面量、忽略大小写）
    #[serde(default)]
    pub exclude_stem_terms: Vec<String>,
}

/// schema v2 规则元信息（不影响匹配逻辑，用于方案展示、分池与审计）。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RuleMeta {
    #[serde(default)]
    pub axis: String,
    /// auto（高置信自动池）/ review（中置信人工确认池）
    #[serde(default = "default_pool")]
    pub pool: String,
    #[serde(default)]
    pub priority_rank: i32,
    #[serde(default)]
    pub rationale: String,
}

fn default_pool() -> String {
    "auto".into()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Rule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 目标牌组（必须已存在；`__keep__` 表示保留原位并终止后续规则）
    #[serde(default)]
    pub target_deck: String,
    #[serde(default, rename = "match")]
    pub match_rule: MatchRule,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub meta: RuleMeta,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RuleSet {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub defaults: RuleDefaults,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_schema() -> u32 {
    1
}

#[derive(Deserialize, Clone, Debug)]
pub struct PreviewRequest {
    #[serde(default)]
    pub decks: Vec<String>,
    #[serde(default)]
    pub include_children: bool,
    pub rule_set: RuleSet,
    /// 重新分类历史笔记：开启后忽略分类台账，范围内全部笔记重新参与匹配（默认 false）
    #[serde(default)]
    pub reclassify_history: bool,
}

/// 分类台账的跳过/写入配置（持久化到 classify/config.json）。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClassifyConfig {
    /// 是否重新分类历史笔记：true = 忽略分类台账全量重跑；false = 已明确分类的笔记默认跳过
    #[serde(default)]
    pub reclassify_history: bool,
}

impl Default for ClassifyConfig {
    fn default() -> Self {
        Self { reclassify_history: false }
    }
}

/// 执行成功后写入分类台账的一条记录（台账 v2：带卡片映射摘要与规则溯源）。
#[derive(Clone, Debug)]
pub(crate) struct LedgerMark {
    pub nid: i64,
    pub deck: String,
    /// manual_confirmed / manual_external / rule_moved / rule_kept
    pub kind: &'static str,
    /// 写入后卡片映射（cid:did 列表）的摘要；用于识别之后被手动/外部移动
    pub card_sig: String,
    pub rule_id: String,
    pub rule_set_version: String,
    pub locked: bool,
}

/// 跨牌组多卡复核项：默认不自动迁移，需界面显式选择。
#[derive(Serialize, Clone, Debug)]
pub struct CrossDeckCard {
    pub cid: i64,
    pub did: i64,
    pub deck: String,
    pub in_scope: bool,
    pub protected: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CrossDeckReview {
    pub nid: i64,
    pub question: String,
    pub category: String,
    pub cards: Vec<CrossDeckCard>,
    pub target_deck: String,
    pub rule_id: String,
    pub rule_name: String,
    pub reason: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct OtherRuleCandidate {
    pub rule_id: String,
    pub rule_name: String,
    pub target_deck: String,
    pub pool: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct TargetStat {
    pub target_deck: String,
    pub notes: usize,
    pub cards: usize,
}

/// 规则方案里引用的旧牌组名与当前集合中已改名牌组的自动适配记录。
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct DeckRenameHint {
    /// 规则方案里写的旧前缀（如 `AI智能体`）
    pub from: String,
    /// 当前集合中匹配到的新前缀（如 `AI 智能工程师`）
    pub to: String,
    /// 被自动适配的规则目标牌组（旧名）
    pub target_decks: Vec<String>,
    /// 被自动适配的保护/来源/排除前缀（旧名）
    pub prefixes: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleStat {
    pub rule_id: String,
    pub rule_name: String,
    pub target_deck: String,
    pub notes: usize,
    /// 命中过本规则（含被更靠前规则抢走）的笔记数
    pub matched_notes: usize,
    pub pool: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct PreviewSummary {
    pub job_id: String,
    pub created_at: String,
    pub rule_set_name: String,
    pub source_decks: Vec<String>,
    pub include_children: bool,
    pub scanned_notes: usize,
    pub scanned_cards: usize,
    pub to_move_notes: usize,
    pub to_move_cards: usize,
    pub kept_notes: usize,
    pub kept_by_rule_notes: usize,
    pub kept_same_deck_notes: usize,
    /// 目标牌组是当前牌组的上级（当前牌组位于目标子树内）→ 不降级，原位保留
    pub kept_subtree_notes: usize,
    /// 命中分类台账（已明确分类且牌组未变）而默认跳过的笔记
    pub ledger_skipped_notes: usize,
    /// 台账未锁定规则记录因规则方案版本已更新而自动重新评估的笔记数
    pub ledger_stale_rechecked_notes: usize,
    /// 命中规则原本标为 auto，但因冲突/弱匹配条件被引擎降级到复核池（默认不勾选）的笔记数
    pub auto_demoted_notes: usize,
    /// 本次预览是否开启了「重新分类历史笔记」
    pub reclassify_history: bool,
    pub protected_notes: usize,
    /// 台账中手动确认/外部移动且已锁定而跳过的笔记
    pub manual_locked_notes: usize,
    /// 台账记录之后检测到牌组被外部/手动移动并自动锁定的笔记
    pub external_moved_notes: usize,
    /// 未变缓存（内容+规则包+解析器版本均未变）而跳过的未命中笔记
    pub cache_skipped_notes: usize,
    /// 跨牌组多卡笔记：默认不自动迁移，进入人工复核
    pub cross_deck_notes: usize,
    pub cross_deck_review: Vec<CrossDeckReview>,
    /// 库内卡片指向不存在 did 的笔记/卡片数
    pub unknown_did_notes: usize,
    pub unknown_did_cards: usize,
    /// 按规则池统计的拟迁笔记数
    pub auto_pool_notes: usize,
    pub review_pool_notes: usize,
    /// 默认勾选池（auto）的拟迁笔记 nid 列表
    pub auto_nids: Vec<i64>,
    /// 默认不勾选池（review）的拟迁笔记 nid 列表
    pub review_nids: Vec<i64>,
    pub unmatched_notes: usize,
    pub invalid_target_notes: usize,
    pub orphan_notes: usize,
    pub missing_targets: Vec<String>,
    /// 扫描时自动适配的改名牌组映射（规则方案未改动也能正常扫描；可一键写回方案）
    pub deck_renames: Vec<DeckRenameHint>,
    pub by_target: Vec<TargetStat>,
    pub by_rule: Vec<RuleStat>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct PlanRow {
    pub nid: i64,
    pub current_deck: String,
    pub target_deck: String,
    pub rule_id: String,
    pub rule_name: String,
    pub category: String,
    pub question: String,
    /// 题干主干（去题型前缀/选项区/尾部元信息）
    pub stem: String,
    pub answer_preview: String,
    pub tags: String,
    pub source_text: String,
    pub book: String,
    pub chapter: String,
    pub cards: usize,
    /// auto / review（引擎降级后的最终池，auto_nids 只取最终为 auto 的行）
    pub pool: String,
    /// 规则原本配置为 auto 但被引擎安全护栏降级到 review
    pub demoted: bool,
    pub score: i32,
    pub reason: String,
    pub other_rules: Vec<OtherRuleCandidate>,
}

#[derive(Serialize, Clone, Debug)]
pub struct RowPage {
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub rows: Vec<PlanRow>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct RowFilter {
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub page_size: Option<usize>,
    #[serde(default)]
    pub target_deck: Option<String>,
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub keyword: Option<String>,
    #[serde(default)]
    pub pool: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct ExecuteRequest {
    pub job_id: String,
    #[serde(default)]
    pub sync_after: bool,
    /// 显式批准执行的 nid 白名单；为空且 excluded_nids 也为空时兼容旧客户端（执行全部拟迁）
    #[serde(default)]
    pub included_nids: Vec<i64>,
    #[serde(default)]
    pub excluded_nids: Vec<i64>,
    /// 逐条改目标：nid → 既有牌组名（或 __keep__ 保留原位）
    #[serde(default)]
    pub target_overrides: std::collections::BTreeMap<i64, String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RunRecord {
    pub run_id: String,
    pub created_at: String,
    pub finished_at: String,
    pub rule_set_name: String,
    pub source_decks: Vec<String>,
    pub include_children: bool,
    pub scanned_notes: usize,
    pub planned_notes: usize,
    pub planned_cards: usize,
    pub done_cards: usize,
    pub failed_cards: usize,
    pub status: String,
    pub error: Option<String>,
    pub backup_dir: String,
    pub verified: Option<bool>,
    pub verify_summary: Option<String>,
    pub rolled_back: bool,
    pub rolled_back_at: Option<String>,
    pub sync_after: bool,
    pub sync_ok: Option<bool>,
    pub sync_error: Option<String>,
    /// 运行时计算：快照是否仍可找到且非空（不落盘为历史真值）
    #[serde(default)]
    pub snapshot_available: bool,
    #[serde(default)]
    pub snapshot_cards: Option<usize>,
    #[serde(default)]
    pub resolved_backup_dir: Option<String>,
    #[serde(default)]
    pub approved_notes: Option<usize>,
    #[serde(default)]
    pub approved_cards: Option<usize>,
}

#[derive(Serialize, Clone, Debug)]
pub struct VerifyResult {
    pub ok: bool,
    pub checked_at: String,
    pub not_in_target: usize,
    pub sched_changed: usize,
    pub missing_cards: usize,
    pub notes_before: usize,
    pub notes_after: usize,
    pub cards_before: usize,
    pub cards_after: usize,
    pub summary: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct RollbackSkipItem {
    pub cid: i64,
    pub nid: i64,
    pub expected_deck: String,
    pub current_deck: String,
    pub reason: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct RollbackResult {
    pub run_id: String,
    pub total_cards: usize,
    pub done_cards: usize,
    pub failed_cards: usize,
    /// 回滚前预检跳过：已被手动/外部移到其他牌组的卡
    pub skipped_manual_cards: usize,
    /// 回滚前预检跳过：已不存在的卡
    pub skipped_missing_cards: usize,
    pub skipped_items: Vec<RollbackSkipItem>,
    pub restored_ledger_rows: usize,
    pub error: Option<String>,
    pub summary: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct LedgerPlacementRow {
    pub nid: i64,
    pub card_sig: String,
    pub deck: String,
    pub kind: String,
    pub locked: bool,
    pub rule_id: String,
    pub rule_set_version: String,
    pub run_id: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ScanCacheRow {
    pub nid: i64,
    pub content_hash: String,
    pub rule_pack_hash: String,
    pub parser_version: String,
    pub last_decision: String,
    pub updated_at: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct LedgerStats {
    pub total: usize,
    /// 兼容旧字段：手动确认（manual_confirmed）数量
    pub baseline: usize,
    pub manual_confirmed: usize,
    pub manual_external: usize,
    pub locked: usize,
    pub rule_moved: usize,
    pub rule_kept: usize,
    pub cache_unmatched: usize,
    pub updated_at: String,
    pub path: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct LedgerPage {
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub rows: Vec<LedgerPlacementRow>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct LedgerFilter {
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub page_size: Option<usize>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub keyword: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct LedgerUnlockRequest {
    #[serde(default)]
    pub nids: Vec<i64>,
    #[serde(default)]
    pub unlock_all: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct LedgerMutationResult {
    pub affected: usize,
    pub stats: LedgerStats,
}

#[derive(Serialize, Clone, Debug)]
pub struct BackupCleanupCandidate {
    pub run_id: String,
    pub backup_dir: String,
    pub created_at: String,
    pub rolled_back: bool,
    pub exists: bool,
    pub size_bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct BackupCleanupPreview {
    pub classify_root: String,
    pub keep_rolled_back: usize,
    pub total_dirs: usize,
    pub candidates: Vec<BackupCleanupCandidate>,
    pub reclaimable_bytes: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct CleanupResult {
    pub removed_dirs: usize,
    pub freed_bytes: u64,
    pub errors: Vec<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct RuleTestSample {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tags: String,
    #[serde(default)]
    pub deck: String,
    #[serde(default)]
    pub note_type: String,
    #[serde(default)]
    pub options: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleTrace {
    pub rule_id: String,
    pub rule_name: String,
    pub target_deck: String,
    pub pool: String,
    pub matched: bool,
    pub excluded: bool,
    pub reason: String,
    pub exclude_hit: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleTestSampleResult {
    pub index: usize,
    pub winner_rule_id: Option<String>,
    pub decision: String,
    pub traces: Vec<RuleTrace>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct RuleTestRequest {
    pub rule_set: RuleSet,
    #[serde(default)]
    pub samples: Vec<RuleTestSample>,
    #[serde(default)]
    pub deck_names: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleTestResponse {
    pub results: Vec<RuleTestSampleResult>,
    pub warnings: Vec<String>,
}

#[tauri::command]
pub fn classify_rule_sets() -> Result<Vec<RuleSet>, String> {
    rules::load_rule_sets()
}

#[tauri::command]
pub fn classify_rule_set_save(rule_set: RuleSet) -> Result<RuleSet, String> {
    rules::save_rule_set(rule_set)
}

#[tauri::command]
pub fn classify_rule_set_delete(id: String) -> Result<(), String> {
    rules::delete_rule_set(&id)
}

#[tauri::command]
pub fn classify_rule_set_import(json: String) -> Result<RuleSet, String> {
    rules::import_rule_set(&json)
}

#[tauri::command]
pub fn classify_rule_set_export(id: String) -> Result<String, String> {
    rules::export_rule_set(&id)
}

#[tauri::command]
pub fn classify_rule_set_import_file(path: String) -> Result<RuleSet, String> {
    rules::import_rule_set_file(&path)
}

#[tauri::command]
pub fn classify_rule_set_export_file(id: String, path: String) -> Result<String, String> {
    rules::export_rule_set_file(&id, &path)
}

#[tauri::command]
pub async fn classify_preview(req: PreviewRequest) -> Result<PreviewSummary, String> {
    tauri::async_runtime::spawn_blocking(move || engine::build_preview(req))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_job_rows(job_id: String, filter: RowFilter) -> Result<RowPage, String> {
    tauri::async_runtime::spawn_blocking(move || engine::job_rows(&job_id, filter))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_job_entries(job_id: String) -> Result<Vec<PlanRow>, String> {
    tauri::async_runtime::spawn_blocking(move || engine::job_entries(&job_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn classify_rule_set_restore_builtin(id: String) -> Result<RuleSet, String> {
    rules::restore_builtin(&id)
}

#[tauri::command]
pub async fn classify_export_plan(job_id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || engine::export_plan_csv(&job_id, None))
        .await
        .map_err(|e| e.to_string())?
}

/// 只导出界面已批准勾选的子集（空列表 = 不导出任何行）。
#[tauri::command]
pub async fn classify_export_plan_approved(job_id: String, included_nids: Vec<i64>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let set: std::collections::HashSet<i64> = included_nids.into_iter().collect();
        engine::export_plan_csv(&job_id, Some(&set))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_execute(app: AppHandle, req: ExecuteRequest) -> Result<RunRecord, String> {
    apply::execute(app, req).await
}

#[tauri::command]
pub fn classify_cancel() {
    apply::cancel();
}

#[tauri::command]
pub async fn classify_verify(run_id: String) -> Result<VerifyResult, String> {
    tauri::async_runtime::spawn_blocking(move || apply::verify_run(&run_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_rollback(
    app: AppHandle,
    run_id: String,
    sync_after: Option<bool>,
) -> Result<RollbackResult, String> {
    apply::rollback(app, run_id, sync_after.unwrap_or(false)).await
}

#[tauri::command]
pub async fn classify_history() -> Result<Vec<RunRecord>, String> {
    tauri::async_runtime::spawn_blocking(apply::history)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_ledger_stats() -> Result<LedgerStats, String> {
    tauri::async_runtime::spawn_blocking(ledger::stats)
        .await
        .map_err(|e| e.to_string())?
}

/// 把所有有卡笔记的当前牌组记录为手动基线（覆盖旧台账）。
#[tauri::command]
pub async fn classify_ledger_snapshot_baseline() -> Result<LedgerStats, String> {
    tauri::async_runtime::spawn_blocking(ledger::snapshot_baseline)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn classify_ledger_clear() -> Result<(), String> {
    ledger::clear()
}

#[tauri::command]
pub fn classify_config_get() -> Result<ClassifyConfig, String> {
    rules::load_config()
}

#[tauri::command]
pub fn classify_config_set(config: ClassifyConfig) -> Result<ClassifyConfig, String> {
    rules::save_config(config)
}

#[tauri::command]
pub async fn classify_ledger_list(filter: LedgerFilter) -> Result<LedgerPage, String> {
    tauri::async_runtime::spawn_blocking(move || ledger::list(filter))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn classify_ledger_unlock(req: LedgerUnlockRequest) -> Result<LedgerMutationResult, String> {
    ledger::unlock(req)
}

#[tauri::command]
pub async fn classify_ledger_lock_external() -> Result<LedgerMutationResult, String> {
    tauri::async_runtime::spawn_blocking(ledger::lock_external_moves)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn classify_ledger_export_locked() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(ledger::export_locked_csv)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn classify_history_relink(run_id: String, dir: String) -> Result<RunRecord, String> {
    apply::relink_history(&run_id, dir)
}

#[tauri::command]
pub fn classify_cleanup_preview(keep_rolled_back: Option<usize>) -> Result<BackupCleanupPreview, String> {
    apply::cleanup_preview(keep_rolled_back.unwrap_or(5))
}

#[tauri::command]
pub fn classify_cleanup_run(keep_rolled_back: Option<usize>) -> Result<CleanupResult, String> {
    apply::cleanup_run(keep_rolled_back.unwrap_or(5))
}

#[tauri::command]
pub fn classify_rule_test(req: RuleTestRequest) -> Result<RuleTestResponse, String> {
    engine::rule_test(req)
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
