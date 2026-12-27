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
pub(crate) mod rules;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

pub(crate) const KEEP_TARGET: &str = rules::KEEP_TARGET;

pub(crate) fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(crate) fn now_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RuleDefaults {
    /// 保护牌组前缀：命中这些前缀的笔记不参与迁移（如 ["管个人::一人公司"]）
    #[serde(default)]
    pub protected_deck_prefixes: Vec<String>,
    /// 未命中规则时原位保留（固定为 true，仅作为方案元信息）
    #[serde(default = "default_true")]
    pub keep_unmatched: bool,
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
}

#[derive(Serialize, Clone, Debug)]
pub struct TargetStat {
    pub target_deck: String,
    pub notes: usize,
    pub cards: usize,
}

#[derive(Serialize, Clone, Debug)]
pub struct RuleStat {
    pub rule_id: String,
    pub rule_name: String,
    pub target_deck: String,
    pub notes: usize,
}

#[derive(Serialize, Clone, Debug)]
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
    pub protected_notes: usize,
    pub unmatched_notes: usize,
    pub invalid_target_notes: usize,
    pub orphan_notes: usize,
    pub missing_targets: Vec<String>,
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
    pub answer_preview: String,
    pub cards: usize,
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
}

#[derive(Deserialize, Clone, Debug)]
pub struct ExecuteRequest {
    pub job_id: String,
    #[serde(default)]
    pub sync_after: bool,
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
pub struct RollbackResult {
    pub run_id: String,
    pub total_cards: usize,
    pub done_cards: usize,
    pub failed_cards: usize,
    pub error: Option<String>,
    pub summary: String,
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
pub fn classify_job_rows(job_id: String, filter: RowFilter) -> Result<RowPage, String> {
    engine::job_rows(&job_id, filter)
}

#[tauri::command]
pub async fn classify_export_plan(job_id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || engine::export_plan_csv(&job_id))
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
pub fn classify_history() -> Result<Vec<RunRecord>, String> {
    apply::history()
}
