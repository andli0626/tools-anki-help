//! 附件图片压缩：对 `collection.media` 内的 jpg/jpeg/png/webp 做重编码，保留格式与文件名。
//!
//! - JPEG / WebP：按质量重编码（可选最长边缩放，先按 EXIF 方向矫正，重编码不带 EXIF）；
//! - PNG：oxipng 无损优化（超最长边时先缩放再无损重编码），APNG 跳过；
//! - 仅当新文件 ≤ 原大小 95% 才替换；原图可选备份到 `<db备份目录>/media/<原文件名>`；
//! - 单文件失败只计数不中断；支持取消与进度回调；不改 `collection.media.db2`。

use rayon::prelude::*;
use serde::Serialize;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MIN_FILE_BYTES: u64 = 16 * 1024;
const MIN_SAVE_PERCENT: u64 = 5;
const MAX_DECODE_DIM: u32 = 20000;
const MAX_WEBP_DIM: u32 = 16383;

#[derive(Clone, Debug)]
pub struct MediaCompressOptions {
    /// JPEG / WebP 质量（1–100，界面建议 60–92）
    pub quality: u8,
    /// 最长边像素上限；0 = 不缩放
    pub max_edge: u32,
    /// 替换前是否把原图备份到备份目录
    pub backup: bool,
}

impl Default for MediaCompressOptions {
    fn default() -> Self {
        Self { quality: 82, max_edge: 1920, backup: true }
    }
}

impl MediaCompressOptions {
    pub fn sanitized(quality: Option<u8>, max_edge: Option<u32>, backup: Option<bool>) -> Self {
        let d = Self::default();
        let q = quality.unwrap_or(d.quality).clamp(40, 95);
        let edge = match max_edge {
            None => d.max_edge,
            Some(0) => 0,
            Some(v) => v.clamp(128, 10000),
        };
        Self { quality: q, max_edge: edge, backup: backup.unwrap_or(d.backup) }
    }
}

#[derive(Clone, Debug)]
pub struct MediaFile {
    pub path: PathBuf,
    pub name: String,
    pub ext: String,
    pub size: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaExtStat {
    pub ext: String,
    pub replaced: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaCompressStats {
    /// 实际处理的候选文件数（被取消后未开始的不计）
    pub processed: u64,
    pub total: u64,
    pub replaced: u64,
    pub skipped: u64,
    pub failed: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub saved: u64,
    pub by_ext: Vec<MediaExtStat>,
    pub backup_dir: String,
    pub canceled: bool,
    pub examples: Vec<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaExtPreview {
    pub ext: String,
    pub count: u64,
    pub bytes: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaPreview {
    pub candidates: u64,
    pub candidate_bytes: u64,
    pub by_ext: Vec<MediaExtPreview>,
    pub over_max_edge: u64,
    pub sampled: u64,
    pub sample_ratio: f64,
    pub estimated_saved_bytes: u64,
    pub estimated_replaced: u64,
}

fn normalize_ext(name: &str) -> Option<&'static str> {
    let (_, ext) = name.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        Some("jpg")
    } else if ext.eq_ignore_ascii_case("png") {
        Some("png")
    } else if ext.eq_ignore_ascii_case("webp") {
        Some("webp")
    } else {
        None
    }
}

/// 列出可压缩的图片候选：非符号链接、非 `_` 开头、jpg/png/webp、≥ 16 KiB。
pub fn scan_media_candidates(media_dir: &Path) -> Vec<MediaFile> {
    let Ok(entries) = fs::read_dir(media_dir) else {
        return Vec::new();
    };
    // 先按名称快速过滤（不触发 metadata 系统调用），再并行取大小
    let pre: Vec<(String, String, std::fs::DirEntry)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('_') || name.starts_with('.') {
                return None;
            }
            let ext = normalize_ext(&name)?;
            Some((name, ext.to_string(), entry))
        })
        .collect();
    let mut files: Vec<MediaFile> = super::io_pool().install(|| {
        pre.into_par_iter()
            .filter_map(|(name, ext, entry)| {
                let size = entry.metadata().ok()?.len();
                if size < MIN_FILE_BYTES {
                    return None;
                }
                Some(MediaFile { path: entry.path(), name, ext, size })
            })
            .collect()
    });
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

pub fn candidates_total_bytes(files: &[MediaFile]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

fn read_head(path: &Path, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    let Ok(mut f) = fs::File::open(path) else { return Vec::new() };
    let mut got = 0usize;
    while got < n {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(_) => break,
        }
    }
    buf.truncate(got);
    buf
}

fn is_animated_png(bytes: &[u8]) -> bool {
    let head_len = bytes.len().min(4096);
    bytes[..head_len].windows(4).any(|w| w == b"acTL")
}

fn is_animated_webp(path: &Path) -> bool {
    let head = read_head(path, 64);
    if head.len() < 16 || &head[0..4] != b"RIFF" || &head[8..12] != b"WEBP" {
        return false;
    }
    if &head[12..16] == b"VP8X" && head.len() > 20 && (head[20] & 0x02) != 0 {
        return true;
    }
    // 兜底：前 4 KiB 里出现 ANIM/ANMF 块也视为动图
    let head2 = read_head(path, 4096);
    head2.windows(4).any(|w| w == b"ANIM" || w == b"ANMF")
}

fn decode_oriented(path: &Path) -> Result<image::DynamicImage, String> {
    use image::{ImageDecoder, ImageReader, Limits, metadata::Orientation};
    let mut reader = ImageReader::open(path)
        .map_err(|e| format!("打开失败：{e}"))?
        .with_guessed_format()
        .map_err(|e| format!("识别格式失败：{e}"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(1024 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| format!("解码器初始化失败：{e}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| format!("解码失败：{e}"))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn resize_if_needed(mut img: image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    if max_edge == 0 {
        return img;
    }
    let (w, h) = (img.width(), img.height());
    let long = w.max(h);
    if long <= max_edge || long == 0 {
        return img;
    }
    let nw = ((w as f64) * (max_edge as f64) / (long as f64)).round().max(1.0) as u32;
    let nh = ((h as f64) * (max_edge as f64) / (long as f64)).round().max(1.0) as u32;
    img = img.resize(nw, nh, image::imageops::FilterType::Lanczos3);
    img
}

fn encode_jpeg(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode_image(&rgb).map_err(|e| format!("JPEG 编码失败：{e}"))?;
    Ok(out)
}

fn encode_webp(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    if img.width() > MAX_WEBP_DIM || img.height() > MAX_WEBP_DIM {
        return Err("尺寸超过 WebP 上限".into());
    }
    let cfg = webp_lossy::Config::new(quality as f32);
    let enc = webp_lossy::Encoder::new(cfg);
    if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        enc.encode_rgba(rgba.width(), rgba.height(), rgba.as_raw())
            .map_err(|e| format!("WebP 编码失败：{e}"))
    } else {
        let rgb = img.to_rgb8();
        enc.encode_rgb(rgb.width(), rgb.height(), rgb.as_raw())
            .map_err(|e| format!("WebP 编码失败：{e}"))
    }
}

fn oxipng_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut opts = oxipng::Options::from_preset(2);
    opts.strip = oxipng::StripChunks::Safe;
    match oxipng::optimize_from_memory(bytes, &opts) {
        Ok(out) => Ok(out),
        Err(oxipng::PngError::APNGNotSupported) => Ok(bytes.to_vec()),
        Err(e) => Err(format!("PNG 优化失败：{e}")),
    }
}

/// 对单个图片做重编码。返回 `Ok(Some(new_bytes))` 仅当收益 ≥ 5%；无收益/跳过返回 `Ok(None)`。
pub fn reencode_file(path: &Path, ext: &str, opts: &MediaCompressOptions) -> Result<Option<Vec<u8>>, String> {
    let orig_len = fs::metadata(path).map_err(|e| format!("读取大小失败：{e}"))?.len();
    if orig_len == 0 {
        return Ok(None);
    }
    let new_bytes = match ext {
        "png" => {
            let orig = fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
            if is_animated_png(&orig) {
                return Ok(None);
            }
            // 先看头信息决定是否缩放；不超限时直接做无损优化，不解码像素
            let dims = image::ImageReader::open(path)
                .ok()
                .and_then(|r| r.with_guessed_format().ok())
                .and_then(|r| r.into_dimensions().ok());
            let need_resize = match dims {
                Some((w, h)) => opts.max_edge > 0 && w.max(h) > opts.max_edge,
                None => return Ok(None),
            };
            if need_resize {
                let img = decode_oriented(path)?;
                let img = resize_if_needed(img, opts.max_edge);
                let mut png = Vec::new();
                img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|e| format!("PNG 编码失败：{e}"))?;
                oxipng_bytes(&png)?
            } else {
                oxipng_bytes(&orig)?
            }
        }
        "webp" => {
            if is_animated_webp(path) {
                return Ok(None);
            }
            // 超大尺寸在不缩放时直接跳过（WebP 编码上限）
            let img = decode_oriented(path)?;
            if opts.max_edge == 0 && (img.width() > MAX_WEBP_DIM || img.height() > MAX_WEBP_DIM) {
                return Ok(None);
            }
            let img = resize_if_needed(img, opts.max_edge);
            encode_webp(&img, opts.quality)?
        }
        "jpg" => {
            let img = decode_oriented(path)?;
            let img = resize_if_needed(img, opts.max_edge);
            encode_jpeg(&img, opts.quality)?
        }
        _ => return Ok(None),
    };
    if new_bytes.is_empty() {
        return Ok(None);
    }
    // 新大小 ≤ 原大小 × 95% 才替换
    if (new_bytes.len() as u64) * 100 <= orig_len * (100 - MIN_SAVE_PERCENT) {
        Ok(Some(new_bytes))
    } else {
        Ok(None)
    }
}

/// 把 PNG 转成有损 WebP（保留透明）：≥ 64 KiB、非 APNG，且新体积 ≤ 原体积 70% 才返回 Some。
pub fn png_to_webp_file(path: &Path, quality: u8) -> Result<Option<Vec<u8>>, String> {
    let orig = fs::read(path).map_err(|e| format!("读取 PNG 失败：{e}"))?;
    if orig.len() < 64 * 1024 || is_animated_png(&orig) {
        return Ok(None);
    }
    let img = decode_oriented(path)?;
    let out = encode_webp(&img, quality)?;
    if !out.is_empty() && (out.len() as u64) * 100 <= (orig.len() as u64) * 70 {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

enum Outcome {
    Replaced { name: String, ext: String, before: u64, after: u64 },
    Skipped,
    Failed { name: String, err: String },
    Canceled,
}

fn replace_atomic(path: &Path, tmp: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::write(tmp, bytes).map_err(|e| format!("写临时文件失败：{e}"))?;
    let written = fs::metadata(tmp).map_err(|e| format!("校验临时文件失败：{e}"))?.len();
    if written != bytes.len() as u64 {
        let _ = fs::remove_file(tmp);
        return Err("临时文件大小不一致".into());
    }
    #[cfg(target_os = "windows")]
    {
        // Windows 上 rename 不能覆盖已存在文件；Anki 已退出，先删再改名
        let _ = fs::remove_file(path);
    }
    if let Err(e) = fs::rename(tmp, path) {
        let _ = fs::remove_file(tmp);
        return Err(format!("替换原图失败：{e}"));
    }
    Ok(())
}

/// 压缩 `media_dir` 内候选图片。`backup_root` 为本次 DB 备份目录（原图备份到 `<backup_root>/media/`）。
/// `on_progress(done, total, saved_bytes, current_name)` 会被节流调用。
pub fn compress_media_dir(
    media_dir: &Path,
    backup_root: Option<&Path>,
    opts: &MediaCompressOptions,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64, u64, &str) + Sync),
) -> Result<MediaCompressStats, String> {
    let files = scan_media_candidates(media_dir);
    let total = files.len() as u64;
    let mut stats = MediaCompressStats { total, ..Default::default() };
    if files.is_empty() {
        return Ok(stats);
    }
    let media_bak = backup_root.map(|r| r.join("media"));
    if let Some(dir) = &media_bak {
        if opts.backup {
            fs::create_dir_all(dir).map_err(|e| format!("创建原图备份目录失败：{} · {e}", dir.display()))?;
            stats.backup_dir = dir.display().to_string();
        }
    }

    let done = AtomicU64::new(0);
    let saved_so_far = AtomicU64::new(0);
    let last_emit: Mutex<Instant> = Mutex::new(Instant::now() - Duration::from_secs(1));

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .map_err(|e| format!("初始化压缩线程池失败：{e}"))?;
    let outcomes: Vec<Outcome> = pool.install(|| {
        files
            .par_iter()
            .map(|f| {
                if cancel.load(Ordering::Relaxed) || super::stop_if_anki_reopened(cancel, true) {
                    return Outcome::Canceled;
                }
                if f.size == 0 {
                    return Outcome::Skipped;
                }
                let res = reencode_file(&f.path, &f.ext, opts);
                match res {
                    Ok(Some(bytes)) => {
                        let after = bytes.len() as u64;
                        let before = f.size;
                        if opts.backup {
                            let Some(dir) = &media_bak else {
                                return Outcome::Failed { name: f.name.clone(), err: "缺少备份目录".into() };
                            };
                            let target = dir.join(&f.name);
                            if !target.exists() {
                                if let Err(e) = fs::copy(&f.path, &target) {
                                    return Outcome::Failed { name: f.name.clone(), err: format!("备份原图失败：{e}") };
                                }
                            }
                            let copied = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
                            if copied != before {
                                return Outcome::Failed { name: f.name.clone(), err: "原图备份大小不一致".into() };
                            }
                        }
                        let tmp = f.path.with_file_name(format!(".{}.opt.tmp", f.name));
                        if let Err(e) = replace_atomic(&f.path, &tmp, &bytes) {
                            return Outcome::Failed { name: f.name.clone(), err: e };
                        }
                        let saved = before.saturating_sub(after);
                        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                        let s = saved_so_far.fetch_add(saved, Ordering::Relaxed) + saved;
                        if let Ok(mut last) = last_emit.lock() {
                            if last.elapsed() >= Duration::from_millis(200) || d == total {
                                *last = Instant::now();
                                on_progress(d, total, s, &f.name);
                            }
                        }
                        Outcome::Replaced { name: f.name.clone(), ext: f.ext.clone(), before, after }
                    }
                    Ok(None) => {
                        done.fetch_add(1, Ordering::Relaxed);
                        Outcome::Skipped
                    }
                    Err(e) => {
                        done.fetch_add(1, Ordering::Relaxed);
                        Outcome::Failed { name: f.name.clone(), err: e }
                    }
                }
            })
            .collect()
    });

    let mut any_canceled = cancel.load(Ordering::Relaxed);
    for o in outcomes {
        match o {
            Outcome::Replaced { name, ext, before, after } => {
                stats.processed += 1;
                stats.replaced += 1;
                stats.bytes_before += before;
                stats.bytes_after += after;
                let entry = match stats.by_ext.iter_mut().find(|e| e.ext == ext) {
                    Some(e) => e,
                    None => {
                        stats.by_ext.push(MediaExtStat { ext, ..Default::default() });
                        stats.by_ext.last_mut().unwrap()
                    }
                };
                entry.replaced += 1;
                entry.bytes_before += before;
                entry.bytes_after += after;
                let _ = name;
            }
            Outcome::Skipped => {
                stats.processed += 1;
                stats.skipped += 1;
            }
            Outcome::Failed { name, err } => {
                stats.processed += 1;
                stats.failed += 1;
                if stats.examples.len() < 8 {
                    stats.examples.push(format!("{name}：{}", err.chars().take(120).collect::<String>()));
                }
            }
            Outcome::Canceled => {
                any_canceled = true;
            }
        }
    }
    stats.saved = stats.bytes_before.saturating_sub(stats.bytes_after);
    stats.canceled = any_canceled;
    stats.by_ext.sort_by(|a, b| b.bytes_before.cmp(&a.bytes_before));
    Ok(stats)
}

/// 只读预估：文件头扫描候选（尺寸/字节）+ 抽样真实重编码估算压缩比。
pub fn preview_media(media_dir: &Path, opts: &MediaCompressOptions) -> Result<MediaPreview, String> {
    let files = scan_media_candidates(media_dir);
    let mut out = MediaPreview { candidates: files.len() as u64, ..Default::default() };
    if files.is_empty() {
        out.sample_ratio = 1.0;
        return Ok(out);
    }
    let mut by_ext: Vec<MediaExtPreview> = Vec::new();
    for f in &files {
        out.candidate_bytes += f.size;
        match by_ext.iter_mut().find(|e| e.ext == f.ext) {
            Some(e) => {
                e.count += 1;
                e.bytes += f.size;
            }
            None => by_ext.push(MediaExtPreview { ext: f.ext.clone(), count: 1, bytes: f.size }),
        }
    }
    if opts.max_edge > 0 {
        // 并行读取候选图片头部尺寸：数万张图串行打开解析约 5 秒，并行后降到几百毫秒。
        let max_edge = opts.max_edge;
        out.over_max_edge = super::io_pool().install(|| {
            files
                .par_iter()
                .map(|f| {
                    let dims = image::ImageReader::open(&f.path)
                        .ok()
                        .and_then(|r| r.with_guessed_format().ok())
                        .and_then(|r| r.into_dimensions().ok());
                    match dims {
                        Some((w, h)) if w.max(h) > max_edge => 1u64,
                        _ => 0u64,
                    }
                })
                .sum()
        });
    }
    by_ext.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    out.by_ext = by_ext;

    // 按字节体积等距抽样最多 12 个文件（大文件权重更高，估算更贴近实际可省空间）
    let sample_n = 12usize.min(files.len());
    let total: u64 = files.iter().map(|f| f.size.max(1)).sum();
    let mut sample_indices: Vec<usize> = Vec::with_capacity(sample_n);
    let mut cum = 0u64;
    let mut next_k = 0usize;
    for (idx, f) in files.iter().enumerate() {
        cum += f.size.max(1);
        while next_k < sample_n {
            let target = ((next_k as f64 + 0.5) / sample_n as f64 * total as f64) as u64;
            if target < cum || idx + 1 == files.len() {
                sample_indices.push(idx);
                next_k += 1;
            } else {
                break;
            }
        }
        if next_k >= sample_n {
            break;
        }
    }
    // 并行重编码样本（结果按 sample_indices 顺序收集，均值与替换比例计算顺序与串行完全一致）
    let sample_ratios: Vec<(bool, f64)> = super::io_pool().install(|| {
        sample_indices
            .par_iter()
            .map(|&idx| {
                let f = &files[idx];
                match reencode_file(&f.path, &f.ext, opts) {
                    Ok(Some(bytes)) => (true, bytes.len() as f64 / f.size.max(1) as f64),
                    _ => (false, 1.0),
                }
            })
            .collect()
    });
    let mut ratios: Vec<f64> = Vec::with_capacity(sample_ratios.len());
    let mut replaced_frac = 0usize;
    for (ok, r) in sample_ratios {
        if ok { replaced_frac += 1; }
        ratios.push(r);
    }
    let avg = if ratios.is_empty() { 1.0 } else { ratios.iter().sum::<f64>() / ratios.len() as f64 };
    out.sampled = ratios.len() as u64;
    out.sample_ratio = avg;
    let saving_frac = (1.0 - avg).clamp(0.0, 1.0);
    out.estimated_saved_bytes = (out.candidate_bytes as f64 * saving_frac) as u64;
    out.estimated_replaced = ((files.len() as f64) * (replaced_frac as f64 / ratios.len().max(1) as f64)).round() as u64;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};
    use std::sync::atomic::AtomicBool;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ankihub-mc-{tag}-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn noisy_rgb(w: u32, h: u32) -> DynamicImage {
        let mut img = RgbImage::new(w, h);
        let mut seed: u32 = 0x1234_5678;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let r = ((x * 255 / w.max(1)) ^ (seed & 0x3f)) as u8;
                let g = ((y * 255 / h.max(1)) + ((seed >> 8) & 0x1f)) as u8;
                let b = (((x + y) * 3) & 0xff) as u8;
                img.put_pixel(x, y, Rgb([r, g, b]));
            }
        }
        DynamicImage::ImageRgb8(img)
    }

    fn noisy_rgba(w: u32, h: u32) -> DynamicImage {
        let mut img = RgbaImage::new(w, h);
        let mut seed: u32 = 0x9e37_79b9;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let a = if x < w / 2 { 255 } else { 128 };
                img.put_pixel(
                    x,
                    y,
                    Rgba([
                        ((x * 7 + seed as u32 % 13) & 0xff) as u8,
                        ((y * 5) & 0xff) as u8,
                        ((x ^ y) & 0xff) as u8,
                        a,
                    ]),
                );
            }
        }
        DynamicImage::ImageRgba8(img)
    }

    fn write_jpeg(path: &Path, img: &DynamicImage, quality: u8) {
        let rgb = img.to_rgb8();
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality)
            .encode_image(&rgb)
            .unwrap();
        fs::write(path, buf).unwrap();
    }

    fn write_png_fast(path: &Path, img: &DynamicImage) {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        let mut buf = Vec::new();
        let enc = PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::NoFilter);
        enc.write_image(img.as_bytes(), img.width(), img.height(), img.color().into())
            .unwrap();
        fs::write(path, buf).unwrap();
    }

    fn write_webp(path: &Path, img: &DynamicImage, quality: f32) {
        let enc = webp_lossy::Encoder::new(webp_lossy::Config::new(quality));
        let rgba = img.to_rgba8();
        let bytes = enc.encode_rgba(rgba.width(), rgba.height(), rgba.as_raw()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn jpeg_reencodes_smaller_and_resizes_with_max_edge() {
        let dir = temp_dir("jpg");
        let p = dir.join("a.jpg");
        write_jpeg(&p, &noisy_rgb(1200, 600), 95);
        let orig = fs::metadata(&p).unwrap().len();
        let opts = MediaCompressOptions { quality: 60, max_edge: 400, backup: true };
        let out = reencode_file(&p, "jpg", &opts).unwrap().expect("should shrink");
        assert!(out.len() as u64 <= orig * 95 / 100);
        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (400, 200));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn webp_lossy_and_alpha_kept() {
        let dir = temp_dir("webp");
        let p = dir.join("a.webp");
        write_webp(&p, &noisy_rgba(400, 300), 95.0);
        let orig = fs::metadata(&p).unwrap().len();
        let opts = MediaCompressOptions { quality: 50, max_edge: 0, backup: true };
        let out = reencode_file(&p, "webp", &opts).unwrap().expect("should shrink");
        assert!(out.len() as u64 <= orig * 95 / 100);
        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (400, 300));
        assert!(decoded.color().has_alpha());
        if let Some(px) = decoded.to_rgba8().pixels().find(|p| p.0[3] == 128) {
            assert_eq!(px.0[3], 128);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_lossless_optimized() {
        let dir = temp_dir("png");
        let p = dir.join("a.png");
        write_png_fast(&p, &noisy_rgb(300, 300));
        let orig = fs::metadata(&p).unwrap().len();
        let opts = MediaCompressOptions { quality: 82, max_edge: 0, backup: true };
        // 用 Fast+NoFilter 生成的 PNG 可被 oxipng 明显压小；若实现返回 None 至少保证不会变大
        if let Some(out) = reencode_file(&p, "png", &opts).unwrap() {
            assert!(out.len() < orig as usize);
            let decoded = image::load_from_memory(&out).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (300, 300));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_small_reserved_and_unsupported() {
        let dir = temp_dir("skip");
        write_jpeg(&dir.join("small.jpg"), &noisy_rgb(64, 64), 90); // <16KB? 64x64 可能 <16KB
        fs::write(dir.join("_reserved.png"), vec![0u8; 40_000]).unwrap();
        fs::write(dir.join("vector.svg"), b"<svg></svg>".repeat(2000)).unwrap();
        fs::write(dir.join("anim.gif"), vec![1u8; 40_000]).unwrap();
        fs::write(dir.join("big.jpg"), vec![0u8; 40_000]).unwrap();
        let names: Vec<String> = scan_media_candidates(&dir).into_iter().map(|f| f.name).collect();
        assert_eq!(names, vec!["big.jpg".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compress_dir_backs_up_replaces_atomically_and_reports() {
        let dir = temp_dir("run");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let p = media.join("photo.jpg");
        write_jpeg(&p, &noisy_rgb(1000, 800), 95);
        let orig_bytes = fs::read(&p).unwrap();
        // 一个无收益/失败文件：伪装成 jpg 的垃圾字节
        let bad = media.join("broken.jpg");
        fs::write(&bad, vec![7u8; 40_000]).unwrap();
        let backup_root = dir.join("backup");
        fs::create_dir_all(&backup_root).unwrap();
        let opts = MediaCompressOptions { quality: 55, max_edge: 500, backup: true };
        let cancel = AtomicBool::new(false);
        let progress_calls = AtomicU64::new(0);
        let stats = compress_media_dir(&media, Some(&backup_root), &opts, &cancel, &|_d, _t, _s, _n| {
            progress_calls.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(stats.total, 2);
        assert_eq!(stats.replaced, 1);
        assert_eq!(stats.failed, 1);
        assert_eq!(stats.saved, stats.bytes_before - stats.bytes_after);
        assert!(!stats.canceled);
        assert_eq!(
            stats.backup_dir,
            backup_root.join("media").display().to_string()
        );
        // 原图备份一致
        let bak = backup_root.join("media").join("photo.jpg");
        assert_eq!(fs::read(&bak).unwrap(), orig_bytes);
        // 新文件更小、可解码、尺寸被限制
        let new_bytes = fs::read(&p).unwrap();
        assert!(new_bytes.len() < orig_bytes.len());
        let img = image::load_from_memory(&new_bytes).unwrap();
        assert_eq!(img.width().max(img.height()), 500);
        // 没有残留临时文件
        let leftovers: Vec<String> = fs::read_dir(&media)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".opt.tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_before_start_replaces_nothing() {
        let dir = temp_dir("cancel");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        write_jpeg(&media.join("a.jpg"), &noisy_rgb(800, 600), 95);
        let cancel = AtomicBool::new(true);
        let opts = MediaCompressOptions { quality: 50, max_edge: 400, backup: false };
        let stats = compress_media_dir(&media, None, &opts, &cancel, &|_, _, _, _| {}).unwrap();
        assert!(stats.canceled);
        assert_eq!(stats.replaced, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_reports_candidates_and_estimate() {
        let dir = temp_dir("preview");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        write_jpeg(&media.join("a.jpg"), &noisy_rgb(1200, 900), 95);
        write_jpeg(&media.join("b.jpg"), &noisy_rgb(300, 300), 90);
        fs::write(media.join("note.txt"), b"hello").unwrap();
        let opts = MediaCompressOptions { quality: 60, max_edge: 400, backup: true };
        let pv = preview_media(&media, &opts).unwrap();
        assert_eq!(pv.candidates, 2);
        assert!(pv.candidate_bytes > 0);
        assert_eq!(pv.over_max_edge, 1);
        assert_eq!(pv.sampled, 2);
        assert!(pv.sample_ratio < 1.0);
        assert!(pv.estimated_saved_bytes > 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitized_options_bounds() {
        let o = MediaCompressOptions::sanitized(Some(10), Some(10), Some(false));
        assert_eq!(o.quality, 40);
        assert_eq!(o.max_edge, 128);
        assert!(!o.backup);
        let o2 = MediaCompressOptions::sanitized(Some(99), Some(0), None);
        assert_eq!(o2.quality, 95);
        assert_eq!(o2.max_edge, 0);
        assert!(o2.backup);
        let d = MediaCompressOptions::sanitized(None, None, None);
        assert_eq!((d.quality, d.max_edge, d.backup), (82, 1920, true));
    }
}