//! 样式替换备份：每次替换前保存“被改类型的原始 CSS + 当时的微调参数 + 默认资产”。
//!
//! 与 Anki 的 `createBackup` 双保险：Anki 自带备份用于整库恢复，这里的小快照只含
//! 样式，体积小、可一键按类型精确回滚；默认保留 5 份（1–20 可调），超出自动删最旧。

use crate::anki;
use crate::styles::hash;
use crate::styles::tweak::{TweakDoc, TweakParams};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupTotals {
    pub notetypes: usize,
    pub notes: i64,
    pub md5: String,
    #[serde(rename = "sha1_8")]
    pub sha1_8: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupMeta {
    pub id: String,
    pub created_at: String,
    pub asset_id: String,
    pub asset_name: String,
    pub totals: BackupTotals,
    #[serde(default)]
    pub restored_at: Option<String>,
    pub dir: String,
    /// 该备份对应写入的 CSS 是否包含历史兼容层与版本（旧备份缺省为 None）
    #[serde(default)]
    pub compat_version: Option<u32>,
    #[serde(default)]
    pub compat_enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupItem {
    pub name: String,
    pub css: String,
    pub css_md5: String,
    #[serde(default)]
    pub tweak: TweakParams,
    #[serde(default)]
    pub tweak_sha1: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPayload {
    pub schema: u32,
    pub created_at: String,
    pub asset_id: String,
    pub asset_name: String,
    #[serde(default)]
    pub default_before: Option<String>,
    #[serde(default)]
    pub tweak_before: Option<TweakDoc>,
    /// 同次替换若改了卡片模板（如删除按钮注入/清理），关联的模板备份 id（回滚时一并恢复）
    #[serde(default)]
    pub template_backup_id: Option<String>,
    pub items: Vec<BackupItem>,
}

pub fn style_backup_root() -> PathBuf {
    anki::backup_root().join("style-backups")
}

fn now_local() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 新建备份目录并写入 payload + meta，返回 meta。
pub fn create_backup(
    asset_id: &str,
    asset_name: &str,
    default_before: Option<String>,
    tweak_before: Option<TweakDoc>,
    items: Vec<(String, String)>,
    target_notes: i64,
    target_md5: &str,
    target_sha1_8: &str,
) -> Result<BackupMeta, String> {
    let root = style_backup_root();
    fs::create_dir_all(&root).map_err(|e| format!("创建样式备份目录失败：{e}"))?;
    let now = chrono::Local::now();
    let nanos = now.timestamp_subsec_nanos();
    let id = format!("{}-{:04x}", now.format("%Y%m%d-%H%M%S"), (nanos / 1000) & 0xffff);
    let created_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let dir = root.join(&id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建样式备份目录失败：{e}"))?;

    let payload_items: Vec<BackupItem> = items
        .into_iter()
        .map(|(name, css)| {
            let md5 = hash::md5_hex(css.as_bytes());
            BackupItem {
                name,
                css,
                css_md5: md5,
                tweak: TweakParams::default(),
                tweak_sha1: String::new(),
            }
        })
        .collect();
    let payload = BackupPayload {
        schema: 1,
        created_at: created_at.clone(),
        asset_id: asset_id.to_string(),
        asset_name: asset_name.to_string(),
        default_before,
        tweak_before,
        template_backup_id: None,
        items: payload_items,
    };
    let meta = BackupMeta {
        id: id.clone(),
        created_at,
        asset_id: asset_id.to_string(),
        asset_name: asset_name.to_string(),
        totals: BackupTotals {
            notetypes: payload.items.len(),
            notes: target_notes,
            md5: target_md5.to_string(),
            sha1_8: target_sha1_8.to_string(),
        },
        restored_at: None,
        dir: dir.to_string_lossy().to_string(),
        compat_version: None,
        compat_enabled: None,
    };
    write_json(&dir.join("styles-backup.json"), &payload)?;
    write_json(&dir.join("meta.json"), &meta)?;
    Ok(meta)
}

/// 给已创建的样式备份补写历史兼容层信息（备份列表展示「含兼容层 vN」用）。
pub fn set_compat_info(id: &str, compat_version: Option<u32>, compat_enabled: bool) -> Result<(), String> {
    if !valid_id(id) {
        return Err("备份 id 不合法".into());
    }
    let path = style_backup_root().join(id).join("meta.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("读取备份元信息失败：{e}"))?;
    let mut meta: BackupMeta = serde_json::from_str(&text).map_err(|e| format!("解析备份元信息失败：{e}"))?;
    meta.compat_version = compat_version;
    meta.compat_enabled = Some(compat_enabled);
    write_json(&path, &meta)
}

fn write_json<T: Serialize>(path: &PathBuf, v: &T) -> Result<(), String> {
    let text = serde_json::to_string(v).map_err(|e| format!("序列化样式备份失败：{e}"))?;
    fs::write(path, text).map_err(|e| format!("写入样式备份失败（{}）：{e}", path.display()))
}

pub fn list_backups() -> Vec<BackupMeta> {
    let root = style_backup_root();
    let mut out: Vec<BackupMeta> = Vec::new();
    let Ok(rd) = fs::read_dir(&root) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        if let Ok(text) = fs::read_to_string(p.join("meta.json")) {
            if let Ok(m) = serde_json::from_str::<BackupMeta>(&text) {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    out
}

/// 只保留最近 keep 份，返回删除的份数（新备份刚创建，不会被删）。
pub fn prune_backups(keep: usize) -> usize {
    let keep = keep.max(1);
    let list = list_backups();
    if list.len() <= keep {
        return 0;
    }
    let mut removed = 0usize;
    for m in list.iter().skip(keep) {
        if !valid_id(&m.id) {
            continue;
        }
        let dir = style_backup_root().join(&m.id);
        if fs::remove_dir_all(&dir).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub fn read_backup(id: &str) -> Result<(BackupMeta, BackupPayload), String> {
    if !valid_id(id) {
        return Err(format!("非法的备份 id：{id}"));
    }
    let dir = style_backup_root().join(id);
    let meta_text = fs::read_to_string(dir.join("meta.json"))
        .map_err(|_| format!("备份不存在或已过期：{id}"))?;
    let meta: BackupMeta =
        serde_json::from_str(&meta_text).map_err(|e| format!("解析备份元信息失败：{e}"))?;
    let payload_text = fs::read_to_string(dir.join("styles-backup.json"))
        .map_err(|e| format!("读取备份内容失败：{e}"))?;
    let payload: BackupPayload =
        serde_json::from_str(&payload_text).map_err(|e| format!("解析备份内容失败：{e}"))?;
    Ok((meta, payload))
}

/// 把模板备份 id 关联进样式备份（供回滚时一并恢复被修改的模板）。
pub fn attach_template_backup(id: &str, template_backup_id: &str) -> Result<(), String> {
    if !valid_id(id) || !valid_id(template_backup_id) {
        return Err("非法的备份 id".into());
    }
    let path = style_backup_root().join(id).join("styles-backup.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("读取样式备份内容失败：{e}"))?;
    let mut payload: BackupPayload =
        serde_json::from_str(&text).map_err(|e| format!("解析样式备份内容失败：{e}"))?;
    payload.template_backup_id = Some(template_backup_id.to_string());
    write_json(&path, &payload)
}

pub fn mark_restored(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("非法的备份 id：{id}"));
    }
    let path = style_backup_root().join(id).join("meta.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("读取备份元信息失败：{e}"))?;
    let mut meta: BackupMeta =
        serde_json::from_str(&text).map_err(|e| format!("解析备份元信息失败：{e}"))?;
    meta.restored_at = Some(now_local());
    write_json(&path, &meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_roundtrip_and_prune() {
        // 独立临时备份根目录，不触碰用户真实备份
        let tmp = std::env::temp_dir().join(format!("ankihub-style-backup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("ANKIHUB_BACKUP_DIR", &tmp);
        let mut ids = Vec::new();
        for i in 0..3 {
            let m = create_backup(
                "paper-sheet-v2",
                "测试样式",
                None,
                None,
                vec![("测试类型".into(), format!(".card {{ color: red; }} /* {i} */"))],
                10,
                "m",
                "s",
            )
            .unwrap();
            ids.push(m.id.clone());
        }
        let (meta, payload) = read_backup(&ids[0]).unwrap();
        assert_eq!(meta.asset_id, "paper-sheet-v2");
        assert_eq!(payload.items.len(), 1);
        assert_eq!(payload.items[0].css_md5, hash::md5_hex(payload.items[0].css.as_bytes()));
        assert!(read_backup("../etc").is_err());
        assert_eq!(list_backups().len(), 3);
        // 保留 2 份：删除最旧 1 份
        let removed = prune_backups(2);
        assert_eq!(removed, 1);
        assert_eq!(list_backups().len(), 2);
        assert!(read_backup(&ids[0]).is_err(), "最旧的一份应已被清理");
        let _ = fs::remove_dir_all(&tmp);
        std::env::remove_var("ANKIHUB_BACKUP_DIR");
    }
}