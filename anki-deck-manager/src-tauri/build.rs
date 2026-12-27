use std::path::PathBuf;

/// 把「三方自建服务内置默认密码」在编译期注入到 OUT_DIR：
/// 优先读环境变量 ANKIHUB_BUILTIN_SYNC_PASSWORD，其次读本机 gitignored 文件
/// `.secrets/builtin_sync_password`；两者都没有时注入空串（连接时需手动输入密码）。
fn inject_builtin_sync_secret() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let secret_path = PathBuf::from(&manifest_dir)
        .join(".secrets")
        .join("builtin_sync_password");
    println!("cargo:rerun-if-env-changed=ANKIHUB_BUILTIN_SYNC_PASSWORD");
    println!("cargo:rerun-if-changed={}", secret_path.display());

    let from_env = std::env::var("ANKIHUB_BUILTIN_SYNC_PASSWORD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let from_file = if from_env.is_none() {
        std::fs::read_to_string(&secret_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let password = from_env.or(from_file).unwrap_or_default();

    let profile = std::env::var("PROFILE").unwrap_or_default();
    if password.is_empty() && profile == "release" {
        println!(
            "cargo:warning=未提供 ANKIHUB_BUILTIN_SYNC_PASSWORD（环境变量或 .secrets/builtin_sync_password），三方自建默认配置将不能免密连接"
        );
    }

    let out_dir = match std::env::var("OUT_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => return,
    };
    let dest = out_dir.join("builtin_sync_secret.rs");
    let body = format!(
        "// 由 build.rs 生成，请勿提交或手工修改\npub(crate) const BUILTIN_SYNC_PASSWORD: &str = {:?};\n",
        password
    );
    if let Err(e) = std::fs::write(&dest, body) {
        println!("cargo:warning=写入 builtin_sync_secret.rs 失败：{e}");
    }
}

fn main() {
    inject_builtin_sync_secret();
    tauri_build::build()
}