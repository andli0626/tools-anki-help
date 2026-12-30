//! 体检压缩模块单测：全部在临时目录的集合副本上运行，不触碰真实 Anki 库。

use super::media;
use super::merge;
use super::*;
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;

fn pb_string(field: u64, val: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut v = (field << 3) | 2;
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
    let mut len = val.len() as u64;
    loop {
        let mut b = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            b |= 0x80;
        }
        out.push(b);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(val);
    out
}

fn notetype_cfg(css: &str) -> Vec<u8> {
    let mut cfg = pb_string(1, &[0]);
    cfg.extend(pb_string(3, css.as_bytes()));
    cfg
}

fn template_cfg(html: &str) -> Vec<u8> {
    pb_string(1, html.as_bytes())
}

struct Fixture {
    dir: PathBuf,
    db: PathBuf,
    media: PathBuf,
    backups: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn new_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ankihub-opt-test-{tag}-{}-{}",
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_fixture(tag: &str) -> Fixture {
    let dir = new_dir(tag);
    let db = dir.join("collection.anki2");
    let media = dir.join("collection.media");
    let backups = dir.join("backups");
    fs::create_dir_all(&media).unwrap();
    fs::create_dir_all(&backups).unwrap();

    let conn = Connection::open(&db).unwrap();
    conn.create_collation("unicase", |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase()))
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER, mod INTEGER, scm INTEGER, ver INTEGER, usn INTEGER, ls INTEGER);
         CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
         CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER, queue INTEGER, due INTEGER);
         CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER, usn INTEGER, ease INTEGER, ivl INTEGER, lastIvl INTEGER, factor INTEGER, time INTEGER, type INTEGER);
         CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT NOT NULL, mtime_secs INTEGER NOT NULL, usn INTEGER NOT NULL, config BLOB NOT NULL);
         CREATE TABLE fields (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (ntid, ord));
         CREATE TABLE templates (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL, mtime_secs INTEGER NOT NULL, usn INTEGER NOT NULL, config BLOB NOT NULL, PRIMARY KEY (ntid, ord));
         CREATE UNIQUE INDEX idx_notetypes_name ON notetypes (name COLLATE unicase);",
    )
    .unwrap();

    let now = chrono::Local::now().timestamp();
    let now_ms = chrono::Local::now().timestamp_millis();
    conn.execute(
        "INSERT INTO col (id, crt, mod, scm, ver, usn, ls) VALUES (1, ?1, ?2, 1000, 18, 5, ?3)",
        params![now - 86400 * 10, now, now_ms - 3_600_000],
    )
    .unwrap();
    conn.execute("INSERT INTO decks (id, name) VALUES (1, '默认')", [])
        .unwrap();

    let css_a = "/* 样式甲 */\n.card { font-family: Arial; }";
    let css_b = "/* 样式乙 */\n.card { color: #333; }";
    let types: [(i64, &str, &str, &[&str], &str); 4] = [
        (101, "基础-问答A", css_a, &["正面", "背面"], "<div style='font-size:100%'>{{正面}}</div>"),
        (102, "基础-问答B", css_a, &["正面", "背面"], "<div style='font-size:100%'>{{正面}}</div>"),
        (103, "问答缩放", css_a, &["正面", "背面"], "<div style='font-size:95%'>{{正面}}</div>"),
        (104, "填空卡", css_b, &["Text", "Back Extra"], "<div>{{Text}}</div>"),
    ];
    for (id, name, css, fields, tpl) in types {
        conn.execute(
            "INSERT INTO notetypes (id, name, mtime_secs, usn, config) VALUES (?1, ?2, 0, 0, ?3)",
            params![id, name, notetype_cfg(css)],
        )
        .unwrap();
        for (ord, f) in fields.iter().enumerate() {
            conn.execute(
                "INSERT INTO fields (ntid, ord, name) VALUES (?1, ?2, ?3)",
                params![id, ord as i64, f],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO templates (ntid, ord, name, mtime_secs, usn, config) VALUES (?1, 0, '卡1', 0, 0, ?2)",
            params![id, template_cfg(tpl)],
        )
        .unwrap();
    }

    let notes: [(i64, i64, &str); 5] = [
        (1, 101, r#"<img src="a.png"> 内容 <b>加粗</b>"#),
        (2, 102, r#"<img src="b.png"> 第二张"#),
        (3, 102, "第三张纯文本"),
        (4, 103, "缩放类型"),
        (5, 104, "{{c1::填空}}"),
    ];
    for (id, mid, flds) in notes {
        conn.execute(
            "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?1, 'g', ?2, 0, 0, '', ?3, '', 0, 0, '')",
            params![id, mid, flds],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cards (id, nid, did, ord, queue, due) VALUES (?1, ?1, 1, 0, 0, 0)",
            params![id],
        )
        .unwrap();
    }
    // 旧复习记录（400 天前）与近期记录各一条
    conn.execute(
        "INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (?1, 1, 0, 3, 1, 0, 2500, 1000, 0)",
        params![(now - 86400 * 400) * 1000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO revlog (id, cid, usn, ease, ivl, lastIvl, factor, time, type) VALUES (?1, 1, 0, 3, 1, 0, 2500, 1000, 0)",
        params![(now - 86400) * 1000],
    )
    .unwrap();

    // 附件：a.png / b.png 内容完全相同（2048 B），big-unused.jpg 未被引用（1500 B）
    fs::write(media.join("a.png"), vec![b'A'; 2048]).unwrap();
    fs::write(media.join("b.png"), vec![b'A'; 2048]).unwrap();
    fs::write(media.join("big-unused.jpg"), vec![b'U'; 1500]).unwrap();

    Fixture {
        dir,
        db,
        media,
        backups,
    }
}

#[test]
fn report_collects_stats_and_duplicate_types() {
    let fx = build_fixture("report");
    let conn = open_live(&fx.db).unwrap();
    let st = report::collect_report(&conn, &fx.db, &fx.media).unwrap();
    assert_eq!(st.notes, 5);
    assert_eq!(st.cards, 5);
    assert_eq!(st.decks, 1);
    assert_eq!(st.notetypes, 4);
    assert_eq!(st.revlog, 2);
    assert_eq!(st.orphan_notes, 0);
    assert_eq!(st.orphan_cards, 0);
    assert_eq!(st.schema_version, 18);
    assert_eq!(st.usn, 5);
    assert!(st.last_sync.is_some());
    assert_eq!(st.dup_groups, 1);
    assert_eq!(st.dup_types, 2);
    assert_eq!(st.dup_examples[0].names.len(), 2);
    assert_eq!(st.media_files, 3);
    assert_eq!(st.media_bytes, 2048 * 2 + 1500);
    assert_eq!(st.media_ext[0].ext, ".png");
    assert_eq!(st.media_ext[0].count, 2);
    assert!(st.has_notetype_tables);
    assert!(st.text_raw_bytes > st.text_plain_bytes);
    assert_eq!(st.limit_bytes, 314_572_800);
    assert!((st.percent - st.db_bytes as f64 * 100.0 / 314_572_800.0).abs() < 0.11);
    // 牌组占用估算：唯一牌组「默认」包含全部 5 张卡片，引用附件 a.png + b.png
    assert_eq!(st.deck_usage.len(), 1);
    let du = &st.deck_usage[0];
    assert_eq!(du.name, "默认");
    assert_eq!(du.cards, 5);
    assert_eq!(du.total_cards, 5);
    assert_eq!(du.media_bytes, 4096);
    assert!(du.db_bytes > 0);
    assert_eq!(du.total_bytes, du.db_bytes + du.media_bytes);
    assert_eq!(du.tree_total_bytes, du.total_bytes);
    assert_eq!(st.top_decks[0].media_bytes, 4096);
    assert_eq!(st.top_decks[0].tree_total_bytes, du.total_bytes);
    assert!(st.deck_unattributed_bytes >= 1500);
}

#[test]
fn strict_plan_only_merges_exact_duplicates() {
    let fx = build_fixture("strict");
    let conn = open_live(&fx.db).unwrap();
    let (plan, info) = merge::plan_model_merge(&conn, "strict").unwrap();
    assert_eq!(info.groups, 1);
    assert_eq!(info.types, 2);
    assert_eq!(plan[0].canon, 102); // 笔记数 2 > 1，规范取 102
    assert_eq!(plan[0].rest, vec![101]);
    assert_eq!(plan[0].name, "样式甲·问答");
    assert_eq!(plan[0].notes, 3);
    assert_eq!(info.after, 3);
}

#[test]
fn style_plan_merges_percent_differences_and_applies_cleanly() {
    let fx = build_fixture("style");
    let conn = open_live(&fx.db).unwrap();
    let (plan, info) = merge::plan_model_merge(&conn, "style").unwrap();
    assert_eq!(info.groups, 1);
    assert_eq!(info.types, 3);
    assert_eq!(info.before, 4);
    assert_eq!(info.after, 2);
    let item = &plan[0];
    assert_eq!(item.canon, 102);
    assert_eq!(item.rest, vec![101, 103]);
    assert_eq!(item.name, "样式甲·问答");
    assert_eq!(item.notes, 4);
    assert!(item.zooms.contains(&"95%".to_string()));
    assert!(item.zooms.contains(&"100%".to_string()));

    let applied = merge::apply_model_merge(&conn, &plan, 1_700_000_000).unwrap();
    assert_eq!(applied.groups, 1);
    assert_eq!(applied.merged_notes, 2); // 101 与 103 各 1 条笔记
    assert_eq!(applied.removed, 2);

    let left: i64 = conn
        .query_row("SELECT count(*) FROM notetypes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 2);
    let orphan_fields: i64 = conn
        .query_row("SELECT count(*) FROM fields WHERE ntid NOT IN (SELECT id FROM notetypes)", [], |r| r.get(0))
        .unwrap();
    let orphan_tpls: i64 = conn
        .query_row("SELECT count(*) FROM templates WHERE ntid NOT IN (SELECT id FROM notetypes)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(orphan_fields, 0);
    assert_eq!(orphan_tpls, 0);
    let migrated: i64 = conn
        .query_row("SELECT count(*) FROM notes WHERE mid = 102", [], |r| r.get(0))
        .unwrap();
    assert_eq!(migrated, 4);
    let name: String = conn
        .query_row("SELECT name FROM notetypes WHERE id = 102", [], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "样式甲·问答");
    assert!(integrity_ok(&conn).unwrap());
}

#[test]
fn media_analysis_and_dedupe_rewrite_refs_only() {
    let fx = build_fixture("media");
    let conn = open_live(&fx.db).unwrap();
    let info = media::analyze_media(&conn, &fx.media).unwrap();
    assert_eq!(info.files.len(), 3);
    assert_eq!(info.unused, vec!["big-unused.jpg".to_string()]);
    assert_eq!(info.unused_bytes, 1500);
    assert_eq!(info.missing.len(), 0);
    assert_eq!(info.dup_files, 1);
    assert_eq!(info.dup_bytes, 2048);
    assert_eq!(info.dup_groups.len(), 1);

    let rep = media::to_report(&info);
    assert_eq!(rep.dup_group_count, 1);
    assert_eq!(rep.unused_count, 1);

    let res = media::dedupe_media(&conn, &info).unwrap();
    assert_eq!(res.files, 1);
    assert_eq!(res.notes, 1);
    let flds2: String = conn
        .query_row("SELECT flds FROM notes WHERE id = 2", [], |r| r.get(0))
        .unwrap();
    assert!(flds2.contains("src=\"a.png\""));
    assert!(!flds2.contains("b.png"));
    // 文件本身不删
    assert!(fx.media.join("b.png").exists());
    assert!(integrity_ok(&conn).unwrap());

    // CSV 导出
    let csv_path = fx.dir.join("audit.csv");
    media::export_media_csv(&info, &csv_path).unwrap();
    let csv = fs::read_to_string(&csv_path).unwrap();
    assert!(csv.starts_with("类型,文件名,字节\n"));
    assert!(csv.contains("未引用,big-unused.jpg,1500"));
    assert!(csv.contains("重复,a.png,2048"));
}

#[test]
fn fold_wal_is_noop_on_clean_db() {
    let fx = build_fixture("fold");
    let res = fold_wal_impl(&fx.db).unwrap();
    assert_eq!(res.wal_after, 0);
    assert!(res.db_bytes > 0);
}

#[test]
fn compress_purges_old_revlog_merges_models_and_bumps_scm() {
    let fx = build_fixture("compress");
    let before = fs::metadata(&fx.db).unwrap().len();
    let res = compress_impl(&fx.db, &fx.backups, Some(365), true).unwrap();
    assert_eq!(res.before, before);
    assert_eq!(res.purged, 1);
    assert_eq!(res.merge_groups, 1);
    assert_eq!(res.merged_notes, 1);
    assert_eq!(res.removed_types, 1);
    assert!(res.freed <= res.before);
    // 备份存在且大小与压缩前一致
    let backup_file = PathBuf::from(&res.backup).join("collection.anki2");
    assert!(backup_file.exists());
    assert_eq!(fs::metadata(&backup_file).unwrap().len(), before);

    let conn = open_live(&fx.db).unwrap();
    let scm: i64 = conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap();
    assert!(scm > 1000);
    assert!((scm - chrono::Local::now().timestamp_millis()).abs() < 60_000);
    let revlog: i64 = conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get(0)).unwrap();
    assert_eq!(revlog, 1);
    let types: i64 = conn.query_row("SELECT count(*) FROM notetypes", [], |r| r.get(0)).unwrap();
    assert_eq!(types, 3);
    assert!(integrity_ok(&conn).unwrap());
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
}

#[test]
fn compress_without_purge_and_merge_keeps_data() {
    let fx = build_fixture("compress-light");
    let res = compress_impl(&fx.db, &fx.backups, None, false).unwrap();
    assert_eq!(res.purged, 0);
    assert_eq!(res.merged_notes, 0);
    let conn = open_live(&fx.db).unwrap();
    let revlog: i64 = conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get(0)).unwrap();
    assert_eq!(revlog, 2);
    let notes: i64 = conn.query_row("SELECT count(*) FROM notes", [], |r| r.get(0)).unwrap();
    assert_eq!(notes, 5);
    assert!(integrity_ok(&conn).unwrap());
}

#[test]
fn compress_aborts_when_backup_dir_unavailable() {
    let fx = build_fixture("compress-nobackup");
    let blocked = fx.dir.join("blocked");
    fs::write(&blocked, b"x").unwrap();
    let err = compress_impl(&fx.db, &blocked, Some(365), true).unwrap_err();
    assert!(err.contains("备份"), "err={err}");
    let conn = open_live(&fx.db).unwrap();
    let scm: i64 = conn.query_row("SELECT scm FROM col", [], |r| r.get(0)).unwrap();
    assert_eq!(scm, 1000); // 没有写库
    let revlog: i64 = conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get(0)).unwrap();
    assert_eq!(revlog, 2);
}

#[test]
fn style_merge_impl_and_media_dedupe_impl_are_safe() {
    let fx = build_fixture("ops");
    let res = style_merge_impl(&fx.db, &fx.backups).unwrap();
    assert_eq!(res.before_types, 4);
    assert_eq!(res.after_types, 2);
    assert_eq!(res.merged_notes, 2); // 101 与 103 各 1 条笔记改挂到 102
    assert_eq!(res.removed_types, 2);
    assert!(PathBuf::from(&res.backup).join("collection.anki2").exists());

    // 第二次执行没有可合并项：不写库、仍返回备份
    let res2 = style_merge_impl(&fx.db, &fx.backups).unwrap();
    assert_eq!(res2.groups, 0);
    assert_eq!(res2.merged_notes, 0);

    let m = media_dedupe_impl(&fx.db, &fx.media, &fx.backups).unwrap();
    assert_eq!(m.files, 1);
    assert_eq!(m.notes, 1);
    assert_eq!(m.dup_bytes, 2048);
    assert!(PathBuf::from(&m.backup).join("collection.anki2").exists());

    let conn = open_live(&fx.db).unwrap();
    assert!(integrity_ok(&conn).unwrap());
}

#[test]
fn preview_styles_on_snapshot_connection() {
    let fx = build_fixture("preview");
    let conn = open_live(&fx.db).unwrap();
    let p = preview_styles_impl(&conn).unwrap();
    assert!(p.supported);
    assert_eq!(p.before, 4);
    assert_eq!(p.after, 2);
    assert_eq!(p.groups, 1);
    assert_eq!(p.types, 3);
    assert_eq!(p.items[0].notes, 4);
}

fn write_noisy_jpeg(path: &std::path::Path, w: u32, h: u32, quality: u8) {
    use image::{DynamicImage, Rgb, RgbImage};
    let mut img = RgbImage::new(w, h);
    let mut seed: u32 = 0x2468_ace1;
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = (((x * 255) / w.max(1)) ^ (seed & 0x3f)) as u8;
            let g = (((y * 255) / h.max(1)) + ((seed >> 8) & 0x1f)) as u8;
            let b = (((x + y) * 3) & 0xff) as u8;
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality)
        .encode_image(&DynamicImage::ImageRgb8(img))
        .unwrap();
    fs::write(path, buf).unwrap();
}

#[test]
fn compress_full_handles_notes_content_and_media_images() {
    let fx = build_fixture("compress-full");
    // 给 1 号笔记换成可压缩 HTML
    {
        let conn = open_live(&fx.db).unwrap();
        conn.execute(
            "UPDATE notes SET flds = ?1 WHERE id = 1",
            params!["<div>\n  <img src=\"a.png\">   内容 <b>加粗</b> <!-- note -->\n</div>"],
        )
        .unwrap();
    }
    let photo = fx.media.join("photo.jpg");
    write_noisy_jpeg(&photo, 1000, 800, 95);
    let orig_photo = fs::read(&photo).unwrap();

    let opts = CompressOptions {
        purge_days: None,
        merge_models: false,
        compress_notes: true,
        compress_media: true,
        media: media_compress::MediaCompressOptions { quality: 55, max_edge: 400, backup: true },
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let phases = std::sync::Mutex::new(Vec::<String>::new());
    let res = compress_full_impl(&fx.db, &fx.backups, &opts, &cancel, &|phase, _d, _t, _s, _c| {
        phases.lock().unwrap().push(phase.to_string());
    })
    .unwrap();

    // 笔记内容
    assert_eq!(res.notes_changed, 1);
    assert!(res.notes_saved > 0);
    assert_eq!(res.notes_raw_before - res.notes_raw_after, res.notes_saved);
    // 附件图片
    assert_eq!(res.media.total, 1);
    assert_eq!(res.media.replaced, 1);
    assert_eq!(res.media.failed, 0);
    assert!(!res.media.canceled);
    assert!(res.media.saved > 0);
    assert_eq!(res.media.bytes_before, orig_photo.len() as u64);
    // 原图备份与原文件一致
    let bak = PathBuf::from(&res.media.backup_dir).join("photo.jpg");
    assert_eq!(fs::read(&bak).unwrap(), orig_photo);
    let new_photo = fs::read(&photo).unwrap();
    assert!(new_photo.len() < orig_photo.len());
    let img = image::load_from_memory(&new_photo).unwrap();
    assert_eq!(img.width().max(img.height()), 400);
    // 数据库状态
    let conn = open_live(&fx.db).unwrap();
    assert!(integrity_ok(&conn).unwrap());
    let (flds, usn): (String, i64) = conn
        .query_row("SELECT flds, usn FROM notes WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert!(!flds.contains('\n'));
    assert!(!flds.contains("<!--"));
    assert_eq!(usn, -1);
    let phase_log = phases.lock().unwrap().clone();
    assert!(phase_log.iter().any(|p| p == "content"));
    assert!(phase_log.iter().any(|p| p == "media"));
    drop(conn);

    // 再压一次：笔记无变化
    let opts2 = CompressOptions { compress_notes: true, compress_media: false, ..Default::default() };
    let cancel2 = AtomicBool::new(false);
    let res2 = compress_full_impl(&fx.db, &fx.backups, &opts2, &cancel2, &|_, _, _, _, _| {}).unwrap();
    assert_eq!(res2.notes_changed, 0);
}
#[test]
fn full_pipeline_cleanup_and_inline_extract() {
    let fx = build_fixture("cleanup-inline");
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lkV9WQAAAABJRU5ErkJggg==";
    let inline_field = format!("<img src=\"data:image/png;base64,{png_b64}\"> 内联图\x1f背面");
    let conn = Connection::open(&fx.db).unwrap();
    conn.execute(
        "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (6, 'g6', 102, 0, 0, '', ?1, '', 0, 0, '')",
        params![inline_field],
    )
    .unwrap();
    conn.execute("INSERT INTO cards (id, nid, did, ord, queue, due) VALUES (6, 6, 1, 0, 0, 0)", []).unwrap();
    // 重复笔记（9 与 10 同内容，保留 9 并合并标签）
    for (id, tags) in [(9, ""), (10, "dup")] {
        conn.execute(
            "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?1, 'g', 102, 0, 0, ?2, '重复内容\x1f背面', '', 0, 0, '')",
            params![id, tags],
        )
        .unwrap();
        conn.execute("INSERT INTO cards (id, nid, did, ord, queue, due) VALUES (?1, ?1, 1, 0, 0, 0)", params![id]).unwrap();
    }
    // 空笔记
    conn.execute(
        "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (8, 'g8', 102, 0, 0, '', '  ', '', 0, 0, '')",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO cards (id, nid, did, ord, queue, due) VALUES (8, 8, 1, 0, 0, 0)", []).unwrap();
    drop(conn);

    let opts = CompressOptions {
        cleanup: cleanup::CleanupOptions::default(),
        extract_inline_media: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let phases = std::sync::Mutex::new(Vec::<String>::new());
    let res = compress_full_impl(&fx.db, &fx.backups, &opts, &cancel, &|phase, _d, _t, _s, _c| {
        phases.lock().unwrap().push(phase.to_string());
    })
    .unwrap();
    assert!(phases.lock().unwrap().iter().any(|p| p == "cleanup"));
    assert!(res.cleanup.empty_notes >= 1);
    assert!(res.cleanup.duplicate_notes >= 1);
    assert!(res.cleanup.media_removed_files >= 1);
    let removed = PathBuf::from(&res.cleanup.media_backup_dir).join("big-unused.jpg");
    assert!(removed.exists(), "未引用附件应移入备份：{}", removed.display());
    assert!(res.inline_media.new_files >= 1);
    assert!(res.inline_media.notes_changed >= 1);
    assert!(res.inline_media.db_shrink_bytes > 0);

    let conn = open_live(&fx.db).unwrap();
    assert!(integrity_ok(&conn).unwrap());
    let flds: String = conn.query_row("SELECT flds FROM notes WHERE id = 6", [], |r| r.get(0)).unwrap();
    assert!(flds.contains("inline_"), "flds={flds}");
    assert!(!flds.contains("data:image"));
    let gone: i64 = conn.query_row("SELECT count(*) FROM notes WHERE id IN (7, 8, 10)", [], |r| r.get(0)).unwrap();
    assert_eq!(gone, 0);
    drop(conn);
}

#[test]
fn preview_compress_parallel_matches_serial_on_fixture() {
    let fx = build_fixture("parallel-preview");
    let conn = Connection::open(&fx.db).unwrap();
    register_collations(&conn).unwrap();
    let serial_content = content::preview_content_in(&conn).unwrap();
    let opts = media_compress::MediaCompressOptions::sanitized(Some(78), Some(1600), None);
    let serial_media = media_compress::preview_media(&fx.media, &opts).unwrap();
    let serial_cleanup = cleanup::scan_cleanup_preview(&conn, &fx.media).unwrap();
    let serial_inline = inline_media::preview_inline_media(&conn, &fx.media).unwrap();

    let par = preview_compress_parallel(&fx.db, &fx.media, Some(78), Some(1600)).unwrap();
    assert_eq!(par.content, serial_content);
    assert_eq!(par.media.candidates, serial_media.candidates);
    assert_eq!(par.media.estimated_saved_bytes, serial_media.estimated_saved_bytes);
    assert_eq!(par.cleanup.estimated_reclaim_bytes, serial_cleanup.estimated_reclaim_bytes);
    assert_eq!(par.cleanup.unused_media.count, serial_cleanup.unused_media.count);
    assert_eq!(par.cleanup.duplicate_notes.groups, serial_cleanup.duplicate_notes.groups);
    assert_eq!(par.inline_media.items, serial_inline.items);
    assert_eq!(par.inline_media.notes, serial_inline.notes);
    assert_eq!(par.inline_media.db_shrink_estimate, serial_inline.db_shrink_estimate);

    // collect_report 在合并 dbstat/notes 后字段仍与旧口径一致
    let st = report::collect_report(&conn, &fx.db, &fx.media).unwrap();
    assert_eq!(st.notes, 5);
    assert_eq!(st.media_files, 3);
    assert!(!st.tables.is_empty(), "dbstat 表占用应非空");
    assert!(st.text_raw_bytes > st.text_plain_bytes);
}
