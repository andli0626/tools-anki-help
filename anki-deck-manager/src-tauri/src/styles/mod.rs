//! 笔记样式模块：内置样式资产、微调、范围统计、模拟、备份、替换与回滚。
//!
//! 目录：
//! - `assets`   内置三套 paper-sheet CSS 与 manifest 校验
//! - `tweak`    参数白名单、规范化（clamp/颜色校验/稀疏存储）、确定性覆盖层
//! - `detect`   paper-sheet 家族判定、CSS 指纹、模板兼容性
//! - `scope`    全库/指定牌组范围解析与快照统计
//! - `backup`   样式备份（每份只含被改类型的原始 CSS + 当时微调参数）
//! - `apply`    替换执行（AnkiConnect 写入 + 回读校验 + 设为默认 + 自动同步）
//! - `rollback` 备份回滚
//! - `skill_publish` 技能同步发布（仅用户手动触发）
//! - `template_fix` 历史类型模板统一（B 桶：不含 sheet 容器的模板适配为 paper-sheet 双卡结构）
//! - `compat`   历史兼容层（有效样式追加段，版本化 + 可开关，随一键替换写入）
//! - `legacy`   历史笔记只读扫描（统计兼容层要修复的历史形态命中）
//! - `commands` 对外 Tauri 命令

pub mod apply;
pub mod assets;
pub mod backup;
pub mod commands;
pub mod compat;
pub mod detect;
pub mod hash;
pub mod legacy;
pub mod quick_delete;
pub mod skill_publish;
pub mod rollback;
pub mod scope;
pub mod template_fix;
pub mod template_ops;
pub mod tweak;