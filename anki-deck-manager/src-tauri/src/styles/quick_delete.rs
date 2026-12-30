//! 「删除此卡」按钮：模板注入/清理 + 配套 Anki 插件（ankihub_quick_delete）安装与状态。
//!
//! 设计：
//! - 按钮 HTML 由笔记模板承载（答案面末尾注入标记块），样式由微调覆盖层 `.ah-del-card` 控制；
//! - 点击通过 `pycmd('ankihub:delete-current-card')` 交由本插件处理：确认后仅删除当前这一张卡片；
//! - 模板注入/清理幂等：重复注入不会叠加，关闭开关后一键替换会剥离标记块与残留片段。

use crate::anki;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

pub const MARKER_START: &str = "<!-- ankihub:delete-card:start -->";
pub const MARKER_END: &str = "<!-- ankihub:delete-card:end -->";
pub const BRIDGE_CMD: &str = "ankihub:delete-current-card";
pub const BUTTON_CLASS: &str = "ah-del-card";
pub const DELETE_BUTTON_HTML: &str = r#"<button type="button" class="ah-del-card" onclick="pycmd('ankihub:delete-current-card')">删除此卡</button>"#;
/// 移动端（AnkiDroid / AnkiMobile）不支持桌面插件，自动隐藏按钮，避免出现点不动的按钮。
pub const MOBILE_HIDE_SCRIPT: &str = r#"<script>(function(){try{var ua=navigator.userAgent||"";var cls=(document.documentElement.className+" "+(document.body?document.body.className:"")+" "+(document.body?document.body.id:"")).toLowerCase();var mobile=/AnkiDroid|AnkiMobile|Android|iPhone|iPad|iPod/i.test(ua)||/\b(android|iphone|ipad|mobile)\b/.test(cls);if(mobile){var bs=document.querySelectorAll(".ah-del-card");for(var i=0;i<bs.length;i++)bs[i].style.display="none";}}catch(e){}})();</script>"#;

/// 从模板文本中剥离删除按钮标记块（幂等；兼容历史残留的裸按钮片段）。
pub fn strip_delete_block(text: &str) -> String {
    let mut cur = text.to_string();
    // 1) 剥离标记块（循环处理重复注入）
    loop {
        let Some(start) = cur.find(MARKER_START) else { break };
        let after_start = start + MARKER_START.len();
        let Some(rel_end) = cur[after_start..].find(MARKER_END) else {
            // 只有开始标记没有结束标记：从开始标记处截断到末尾（避免残留未闭合注释）
            cur.truncate(start);
            break;
        };
        let end = after_start + rel_end + MARKER_END.len();
        let before = cur[..start].trim_end_matches(['\n', '\r']);
        let after = cur[end..].trim_start_matches(['\n', '\r']);
        let mut next = String::with_capacity(before.len() + after.len() + 1);
        next.push_str(before);
        if !before.is_empty() && !after.is_empty() {
            next.push('\n');
        }
        next.push_str(after);
        cur = next;
    }
    // 2) 剥离没有标记包裹的残留按钮片段（用户手工粘贴或旧版本产物）
    if cur.contains(BRIDGE_CMD) && cur.contains(BUTTON_CLASS) {
        let mut out = String::new();
        for line in cur.lines() {
            if line.contains(BUTTON_CLASS) && line.contains(BRIDGE_CMD) && line.contains("<button") {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        // 保持原有结尾风格：最后一行若不是换行结尾则去掉补上的换行
        if !cur.ends_with('\n') {
            while out.ends_with('\n') {
                out.pop();
            }
        }
        cur = out;
    }
    cur
}

/// 答案面注入标记块（先清理再注入，确保幂等且位于末尾）。
pub fn inject_delete_block(afmt: &str) -> String {
    let base = strip_delete_block(afmt);
    let base_trim = base.trim_end_matches(['\n', '\r']);
    if base_trim.is_empty() {
        format!("{MARKER_START}\n{DELETE_BUTTON_HTML}\n{MOBILE_HIDE_SCRIPT}\n{MARKER_END}")
    } else {
        format!("{base_trim}\n{MARKER_START}\n{DELETE_BUTTON_HTML}\n{MOBILE_HIDE_SCRIPT}\n{MARKER_END}")
    }
}

pub fn has_delete_block(text: &str) -> bool {
    text.contains(MARKER_START) && text.contains(MARKER_END) && text.contains(BRIDGE_CMD)
}

/// 给一组模板（ord, name, qfmt, afmt）注入按钮：仅改答案面 afmt。
pub fn templates_with_delete_button(
    templates: &[(i64, String, String, String)],
) -> Vec<(String, String, String)> {
    templates
        .iter()
        .map(|(_, name, q, a)| (name.clone(), q.clone(), inject_delete_block(a)))
        .collect()
}

/// 给一组模板剥离按钮（保留其它内容不变）。
pub fn templates_without_delete_button(
    templates: &[(i64, String, String, String)],
) -> Vec<(String, String, String)> {
    templates
        .iter()
        .map(|(_, name, q, a)| (name.clone(), q.clone(), strip_delete_block(a)))
        .collect()
}

/// 模板组是否任一答案面含删除按钮标记。
pub fn templates_have_delete_button(templates: &[(i64, String, String, String)]) -> bool {
    templates.iter().any(|(_, _, _, a)| has_delete_block(a))
}

/// 模板组是否需要「清理删除按钮」：任一模板答案面含标记或残留桥接按钮。
pub fn templates_need_cleanup(templates: &[(i64, String, String, String)]) -> bool {
    templates
        .iter()
        .any(|(_, _, _, a)| a.contains(MARKER_START) || (a.contains(BRIDGE_CMD) && a.contains(BUTTON_CLASS)))
}

// ---------------------------------------------------------------- 配套 Anki 插件安装

pub const ADDON_DIR_NAME: &str = "ankihub_quick_delete";
pub const ADDON_VERSION: &str = "1.0.1";
pub const ADDON_NAME: &str = "AnkiHub 一键删卡";

const ADDON_FILES: &[(&str, &str)] = &[
    (
        "__init__.py",
        include_str!("../../resources/ankihub_quick_delete/__init__.py"),
    ),
    (
        "manifest.json",
        include_str!("../../resources/ankihub_quick_delete/manifest.json"),
    ),
];

pub fn addons_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Anki2")
        .join("addons21")
}

pub fn addon_dir() -> PathBuf {
    addons_dir().join(ADDON_DIR_NAME)
}

/// 插件安装状态：是否已安装、文件是否与内置版本一致、目录路径。
pub fn addon_status() -> Value {
    let dir = addon_dir();
    let mut installed = dir.join("manifest.json").is_file() && dir.join("__init__.py").is_file();
    let mut in_sync = installed;
    let mut version: Option<String> = None;
    if installed {
        for (rel, content) in ADDON_FILES {
            let p = dir.join(rel);
            match fs::read_to_string(&p) {
                Ok(s) => {
                    if s != *content {
                        in_sync = false;
                    }
                }
                Err(_) => {
                    installed = false;
                    in_sync = false;
                }
            }
        }
        if let Ok(text) = fs::read_to_string(dir.join("manifest.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                version = v.get("version").and_then(|x| x.as_str()).map(|s| s.to_string());
            }
        }
    }
    json!({
        "installed": installed,
        "inSync": in_sync,
        "needsUpdate": installed && !in_sync,
        "version": version,
        "bundledVersion": ADDON_VERSION,
        "name": ADDON_NAME,
        "dir": dir.to_string_lossy(),
        "addonsDir": addons_dir().to_string_lossy(),
        "restartRequired": false,
    })
}

/// 安装/更新配套插件到 Anki 的 addons21 目录（仅写插件目录，不触碰集合数据）。
pub fn install_addon() -> Result<Value, String> {
    let dir = addon_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建插件目录失败（{}）：{e}", dir.display()))?;
    let mut updated = false;
    for (rel, content) in ADDON_FILES {
        let p = dir.join(rel);
        let changed = fs::read_to_string(&p).map(|s| s != *content).unwrap_or(true);
        if changed {
            fs::write(&p, content).map_err(|e| format!("写入插件文件失败（{}）：{e}", p.display()))?;
            updated = true;
        }
    }
    // 让 Anki 在下次启动时重新扫描插件目录
    let _ = fs::write(
        addons_dir().join(format!("{ADDON_DIR_NAME}.installed-at")),
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    );
    let mut st = addon_status();
    if let Some(obj) = st.as_object_mut() {
        obj.insert("updated".into(), json!(updated));
        obj.insert(
            "message".into(),
            json!(if updated {
                "已安装/更新配套插件，请重启 Anki 后生效"
            } else {
                "配套插件已是最新，无需更新（如 Anki 此前未加载，请重启 Anki）"
            }),
        );
    }
    anki::write_log(
        "删除按钮配套插件",
        "本机 Anki",
        if updated { 1 } else { 0 },
        if updated { "已安装/更新 ankihub_quick_delete" } else { "配套插件已是最新" },
    );
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_is_idempotent_and_keeps_original_content() {
        let base = "<div class=\"sheet\">答案</div>\n";
        let once = inject_delete_block(base);
        let twice = inject_delete_block(&once);
        assert_eq!(once, twice, "重复注入必须字节一致");
        assert!(once.starts_with("<div class=\"sheet\">答案</div>\n"));
        assert!(once.contains(MARKER_START) && once.contains(MARKER_END));
        assert!(once.contains(DELETE_BUTTON_HTML));
        assert!(once.contains(MOBILE_HIDE_SCRIPT));
        assert!(once.contains("AnkiDroid") && once.contains("AnkiMobile"));
        assert!(once.trim_end().ends_with(MARKER_END));
        assert!(has_delete_block(&once));
    }

    #[test]
    fn strip_restores_original_and_removes_residue() {
        let base = "<div class=\"sheet\">答案</div>\n";
        let injected = inject_delete_block(base);
        let stripped = strip_delete_block(&injected);
        assert_eq!(stripped.trim_end(), base.trim_end());
        assert!(!has_delete_block(&stripped));
        // 空模板注入/剥离
        let e = inject_delete_block("");
        assert!(has_delete_block(&e));
        assert_eq!(strip_delete_block(&e), "");
        // 裸按钮残留片段
        let raw = format!("正文\n<button type=\"button\" class=\"{BUTTON_CLASS}\" onclick=\"pycmd('{BRIDGE_CMD}')\">删除此卡</button>\n尾行");
        let cleaned = strip_delete_block(&raw);
        assert!(!cleaned.contains(BRIDGE_CMD));
        assert!(cleaned.contains("正文") && cleaned.contains("尾行"));
    }

    #[test]
    fn template_helpers_cover_all_templates() {
        let tpls = vec![
            (0, "Card 1".to_string(), "{{Q}}".to_string(), "{{A}}".to_string()),
            (1, "Card 2".to_string(), "{{Q}}".to_string(), "{{A}}\n".to_string()),
        ];
        assert!(!templates_have_delete_button(&tpls));
        let with = templates_with_delete_button(&tpls);
        assert_eq!(with.len(), 2);
        assert!(with.iter().all(|(_, _, a)| has_delete_block(a)));
        let stripped = templates_without_delete_button(&tpls);
        assert_eq!(stripped[0].2, "{{A}}");
        assert_eq!(stripped[1].2, "{{A}}\n");
    }
}