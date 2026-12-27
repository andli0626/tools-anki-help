//! 三方自建同步服务内置默认配置。
//!
//! - 默认地址 / 账号 / Profile 写死在本文件，新装与老用户升级后自动补齐（一次性，按规范化 URL + 账号去重）；
//! - 默认同步密码不落仓库、不写 settings.json、不返回前端：由 build.rs 在编译期从
//!   `ANKIHUB_BUILTIN_SYNC_PASSWORD` 或 `.secrets/builtin_sync_password` 注入；
//! - 仅当连接/测试的 URL + 账号匹配内置默认且用户未手输密码时，才在 Rust 侧使用默认密码。

use crate::anki::{AppSettings, ThirdPartyProfile};
use crate::sync_targets::normalize_url;

include!(concat!(env!("OUT_DIR"), "/builtin_sync_secret.rs"));

pub(crate) struct BuiltinSyncProfile {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub username: &'static str,
    pub profile: &'static str,
    pub preferred: bool,
}

/// 内置默认的三方自建服务（节点小宝为默认首选）。
pub(crate) const BUILTIN_PROFILES: &[BuiltinSyncProfile] = &[
    BuiltinSyncProfile {
        id: "builtin_nas_zerotier",
        name: "NAS 自建（节点小宝）",
        url: "http://100.66.1.2:27701/",
        username: "843184317@qq.com",
        profile: "账户 1",
        preferred: true,
    },
    BuiltinSyncProfile {
        id: "builtin_nas_lan",
        name: "NAS 自建（家庭内网）",
        url: "http://192.168.10.222:27701/",
        username: "843184317@qq.com",
        profile: "账户 1",
        preferred: false,
    },
];

/// URL（规范化后忽略大小写）+ 账号（忽略大小写与首尾空白）是否指向同一目标。
pub(crate) fn same_target(url_a: &str, user_a: &str, url_b: &str, user_b: &str) -> bool {
    let na = normalize_url(url_a).unwrap_or_else(|_| url_a.trim().to_ascii_lowercase());
    let nb = normalize_url(url_b).unwrap_or_else(|_| url_b.trim().to_ascii_lowercase());
    na.eq_ignore_ascii_case(&nb) && user_a.trim().eq_ignore_ascii_case(user_b.trim())
}

/// 查找 URL + 账号匹配的内置默认配置。
pub(crate) fn builtin_for(url: &str, username: &str) -> Option<&'static BuiltinSyncProfile> {
    BUILTIN_PROFILES
        .iter()
        .find(|b| same_target(url, username, b.url, b.username))
}

/// 默认首选配置（节点小宝）。
pub(crate) fn preferred_builtin() -> &'static BuiltinSyncProfile {
    BUILTIN_PROFILES
        .iter()
        .find(|b| b.preferred)
        .unwrap_or(&BUILTIN_PROFILES[0])
}

/// 编译期注入的默认密码是否可用。
pub(crate) fn has_builtin_password() -> bool {
    !BUILTIN_SYNC_PASSWORD.trim().is_empty()
}

/// 该 URL + 账号是否可使用内置默认密码。
pub(crate) fn has_default_password(url: &str, username: &str) -> bool {
    builtin_for(url, username).is_some() && has_builtin_password()
}

/// 取内置默认密码（仅匹配内置默认目标且密码非空时返回）。
pub(crate) fn default_password_for(url: &str, username: &str) -> Option<&'static str> {
    if builtin_for(url, username).is_some() && has_builtin_password() {
        Some(BUILTIN_SYNC_PASSWORD)
    } else {
        None
    }
}

/// 把缺失的内置默认配置补进设置（就地修改）：
/// - 已 `seeded=true` 时不做任何事（用户删除后不会复活）；
/// - 按规范化 URL + 账号去重，不覆盖已有配置的名称 / Profile / id；
/// - 缺失项按内置顺序（节点小宝在前）插入列表头部。
/// 返回是否修改了设置（含 seeded 标记）。
pub(crate) fn apply_builtin_defaults(settings: &mut AppSettings) -> bool {
    if settings.builtin_sync_defaults_seeded {
        return false;
    }
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut missing: Vec<ThirdPartyProfile> = Vec::new();
    for b in BUILTIN_PROFILES {
        let exists = settings
            .third_party_profiles
            .iter()
            .chain(missing.iter())
            .any(|p| same_target(&p.url, &p.username, b.url, b.username));
        if !exists {
            missing.push(ThirdPartyProfile {
                id: b.id.to_string(),
                name: b.name.to_string(),
                url: b.url.to_string(),
                username: b.username.to_string(),
                profile: b.profile.to_string(),
                updated_at: now.clone(),
            });
        }
    }
    if !missing.is_empty() {
        missing.extend(std::mem::take(&mut settings.third_party_profiles));
        settings.third_party_profiles = missing;
    }
    settings.builtin_sync_defaults_seeded = true;
    true
}

/// 启动 / 读取状态时调用：首次补齐并写回 settings.json。返回是否写入了设置。
pub(crate) fn ensure_builtin_profiles() -> Result<bool, String> {
    let mut settings = crate::anki::load_settings();
    if !apply_builtin_defaults(&mut settings) {
        return Ok(false);
    }
    crate::anki::save_settings(&settings)?;
    Ok(true)
}

/// 默认首选的 profile id（若用户已有匹配配置则用其 id）。
pub(crate) fn preferred_profile_id(profiles: &[ThirdPartyProfile]) -> String {
    let b = preferred_builtin();
    profiles
        .iter()
        .find(|p| same_target(&p.url, &p.username, b.url, b.username))
        .map(|p| p.id.clone())
        .unwrap_or_else(|| b.id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_settings(profiles: Vec<ThirdPartyProfile>) -> AppSettings {
        let mut s: AppSettings = serde_json::from_value(serde_json::json!({
            "retention_days": 7,
            "backup_keep_count": 3,
        }))
        .unwrap();
        s.third_party_profiles = profiles;
        s
    }

    fn make_profile(id: &str, name: &str, url: &str, user: &str) -> ThirdPartyProfile {
        ThirdPartyProfile {
            id: id.into(),
            name: name.into(),
            url: url.into(),
            username: user.into(),
            profile: "账户 1".into(),
            updated_at: "".into(),
        }
    }

    #[test]
    fn apply_defaults_seeds_both_with_preferred_first() {
        let mut s = base_settings(vec![]);
        assert!(!s.builtin_sync_defaults_seeded);
        assert!(apply_builtin_defaults(&mut s));
        assert!(s.builtin_sync_defaults_seeded);
        assert_eq!(s.third_party_profiles.len(), 2);
        assert_eq!(s.third_party_profiles[0].id, "builtin_nas_zerotier");
        assert_eq!(s.third_party_profiles[0].url, "http://100.66.1.2:27701/");
        assert_eq!(s.third_party_profiles[1].id, "builtin_nas_lan");
        // 幂等：第二次不再变化
        assert!(!apply_builtin_defaults(&mut s));
        assert_eq!(s.third_party_profiles.len(), 2);
    }

    #[test]
    fn apply_defaults_dedupes_existing_with_normalized_url_and_case() {
        let existing = vec![
            make_profile("tp_old", "我的节点小宝", "100.66.1.2:27701", "843184317@QQ.COM"),
            make_profile("tp_lan", "家里 NAS", "HTTP://192.168.10.222:27701", " 843184317@qq.com "),
        ];
        let mut s = base_settings(existing);
        assert!(apply_builtin_defaults(&mut s));
        assert_eq!(s.third_party_profiles.len(), 2);
        // 不覆盖用户已有名称与 id
        assert_eq!(s.third_party_profiles[0].id, "tp_old");
        assert_eq!(s.third_party_profiles[0].name, "我的节点小宝");
        assert_eq!(s.third_party_profiles[1].id, "tp_lan");
        assert_eq!(preferred_profile_id(&s.third_party_profiles), "tp_old");
    }

    #[test]
    fn apply_defaults_keeps_existing_and_prepends_missing() {
        let existing = vec![make_profile("tp_custom", "自建机房", "http://10.0.0.9:27701/", "bob")];
        let mut s = base_settings(existing);
        assert!(apply_builtin_defaults(&mut s));
        assert_eq!(s.third_party_profiles.len(), 3);
        assert_eq!(s.third_party_profiles[0].id, "builtin_nas_zerotier");
        assert_eq!(s.third_party_profiles[1].id, "builtin_nas_lan");
        assert_eq!(s.third_party_profiles[2].id, "tp_custom");
    }

    #[test]
    fn deleted_default_does_not_resurrect_after_seeded() {
        let mut s = base_settings(vec![]);
        assert!(apply_builtin_defaults(&mut s));
        s.third_party_profiles.retain(|p| p.id != "builtin_nas_zerotier");
        assert_eq!(s.third_party_profiles.len(), 1);
        // seeded=true 后不再补齐
        assert!(!apply_builtin_defaults(&mut s));
        assert_eq!(s.third_party_profiles.len(), 1);
    }

    #[test]
    fn builtin_matching_is_strict_on_url_and_username() {
        let b = builtin_for("http://100.66.1.2:27701", "843184317@QQ.COM").unwrap();
        assert!(b.preferred);
        assert_eq!(b.id, "builtin_nas_zerotier");
        assert!(builtin_for("http://100.66.1.2:27702/", "843184317@qq.com").is_none());
        assert!(builtin_for("http://100.66.1.2:27701/", "other@qq.com").is_none());
        assert!(builtin_for("https://evil.example.com/", "843184317@qq.com").is_none());
    }

    #[test]
    fn default_password_only_resolves_for_builtin_targets() {
        // 编译期注入的密码可能为空（本地未配置 secret），分别验证两种情况
        if has_builtin_password() {
            assert_eq!(
                default_password_for("http://100.66.1.2:27701/", "843184317@qq.com"),
                Some(BUILTIN_SYNC_PASSWORD)
            );
            assert!(has_default_password("http://192.168.10.222:27701/", "843184317@qq.com"));
            assert!(default_password_for("http://10.0.0.9:27701/", "843184317@qq.com").is_none());
            assert!(default_password_for("http://100.66.1.2:27701/", "other@qq.com").is_none());
        } else {
            assert!(default_password_for("http://100.66.1.2:27701/", "843184317@qq.com").is_none());
            assert!(!has_default_password("http://100.66.1.2:27701/", "843184317@qq.com"));
        }
    }

    #[test]
    fn serialized_settings_never_contains_builtin_password() {
        let mut s = base_settings(vec![]);
        apply_builtin_defaults(&mut s);
        let text = serde_json::to_string(&s).unwrap();
        assert!(!text.contains("password"));
        assert!(text.contains("builtin_nas_zerotier"));
        assert!(text.contains("builtin_nas_lan"));
        if has_builtin_password() {
            assert!(!text.contains(BUILTIN_SYNC_PASSWORD));
        }
    }
}