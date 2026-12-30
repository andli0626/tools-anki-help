//! 只读探针：在给定的 ANKIHUB_SETTINGS_DIR（必须是临时隔离目录）下调用 load_rule_sets()，
//! 打印各方案升级后的名称与规则数。绝不直接读写真实配置目录。
#[path = "../src/collection.rs"]
mod collection;
#[path = "../src/anki.rs"]
mod anki;
#[path = "../src/classify/mod.rs"]
mod classify;

fn main() {
    let dir = std::env::var("ANKIHUB_SETTINGS_DIR").expect("必须显式设置 ANKIHUB_SETTINGS_DIR");
    assert!(dir.starts_with("/tmp") || dir.starts_with("/var/folders"), "拒绝在非临时目录运行探针: {dir}");
    let list = classify::rules::load_rule_sets().expect("load_rule_sets failed");
    for rs in &list {
        println!("{}\t{}\t{}", rs.id, rs.name, rs.rules.len());
    }
}
