use crate::collection::{self, Filter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

const ENDPOINT: &str = "http://127.0.0.1:8765";

async fn ac(action: &str, params: Value) -> Result<Value, String> {
    let client = reqwest::Client::new();
    let body = json!({ "action": action, "version": 6, "params": params });
    let resp = client
        .post(ENDPOINT)
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("无法连接 AnkiConnect（127.0.0.1:8765）：{e}"))?;
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 AnkiConnect 返回失败：{e}"))?;
    if !v["error"].is_null() {
        return Err(v["error"].as_str().unwrap_or("AnkiConnect 调用失败").to_string());
    }
    Ok(v["result"].clone())
}

fn log_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join("AnkiBackups/AnkiDeckManager/operations.jsonl")
}

#[derive(Serialize, Deserialize, Clone)]
pub struct LogEntry {
    pub time: String,
    pub action: String,
    pub scope: String,
    pub count: i64,
    pub result: String,
}

fn write_log(action: &str, scope: &str, count: i64, result: &str) {
    let path = log_path();
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let entry = LogEntry {
        time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        action: action.to_string(),
        scope: scope.to_string(),
        count,
        result: result.to_string(),
    };
    if let Ok(line) = serde_json::to_string(&entry) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn backup_dir() -> Result<PathBuf, String> {
    let src = collection::collection_path()?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dir = dirs::home_dir()
        .unwrap_or_default()
        .join("AnkiBackups/AnkiDeckManager")
        .join(stamp.to_string());
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for suffix in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{}", src.display(), suffix));
        if from.exists() {
            fs::copy(&from, dir.join(format!("collection.anki2{suffix}")))
                .map_err(|e| format!("备份失败：{e}"))?;
        }
    }
    Ok(dir)
}

fn anki_running() -> bool {
    use std::net::TcpStream;
    "127.0.0.1:8765"
        .parse()
        .ok()
        .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok())
        .is_some()
}

#[derive(Serialize)]
pub struct Health {
    api_version: i64,
    collection: String,
    deck_count: usize,
}

#[tauri::command]
pub async fn health() -> Result<Health, String> {
    let v = ac("version", json!({})).await?;
    let api_version = v.as_i64().unwrap_or(0);
    let path = collection::collection_path()?;
    let deck_count = tauri::async_runtime::spawn_blocking(|| {
        collection::snapshot()
            .ok()
            .and_then(|s| collection::deck_map(&s).ok())
            .map(|m| m.len())
            .unwrap_or(0)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(Health {
        api_version,
        collection: path.display().to_string(),
        deck_count,
    })
}

#[tauri::command]
pub async fn deck_tree() -> Result<Vec<collection::DeckNode>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let snap = collection::snapshot()?;
        collection::build_tree(&snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct RunResult {
    pub matched: usize,
    pub done: usize,
    pub failed: usize,
    pub error: Option<String>,
}

fn emit_progress(app: &AppHandle, done: usize, total: usize, failed: usize) {
    let _ = app.emit(
        "op-progress",
        json!({ "done": done, "total": total, "failed": failed }),
    );
}

#[tauri::command]
pub async fn run_easy(
    app: AppHandle,
    decks: Vec<String>,
    batch: Option<usize>,
    card_type: Option<String>,
) -> Result<RunResult, String> {
    let deck_total = decks.len();
    let review = card_type.as_deref() == Some("review");
    let filter = if review { Filter::DueToday } else { Filter::New };
    let scope = if review { "今日到期复习卡" } else { "新卡" };
    let backup = make_backup().await?;
    let mut progress = |done: usize, total: usize, failed: usize| {
        emit_progress(&app, done, total, failed);
    };
    let result = run_easy_core(decks, batch, filter, &mut progress).await?;
    let _ = app.emit("deck-refresh", json!({}));
    let mut detail = format!("成功 {} / 失败 {}", result.done, result.failed);
    if let Some(e) = &result.error {
        detail.push_str(" · ");
        detail.push_str(e);
    }
    if result.matched > 0 {
        detail.push_str(&format!(" · 备份 {}", backup));
    }
    write_log(
        "批量标记简单",
        &format!("{} 个牌组 · {}", deck_total, scope),
        result.done as i64,
        &detail,
    );
    Ok(result)
}

/// 可独立测试的核心实现：新卡按 Easy 分批送入复习队列。
pub async fn run_easy_core<F>(
    decks: Vec<String>,
    batch: Option<usize>,
    filter: Filter,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    let batch = batch.unwrap_or(60).clamp(1, 500);
    let ids = tauri::async_runtime::spawn_blocking(move || collection::card_ids(&decks, filter, None))
        .await
        .map_err(|e| e.to_string())??;
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None });
    }
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    progress(0, total, 0);
    for chunk in ids.chunks(batch) {
        let answers: Vec<Value> = chunk
            .iter()
            .map(|id| json!({ "cardId": id, "ease": 4 }))
            .collect();
        match ac("answerCards", json!({ "answers": answers })).await {
            Ok(v) => {
                let ok = v
                    .as_array()
                    .map(|arr| arr.iter().filter(|x| x.as_bool() == Some(true)).count())
                    .unwrap_or(0);
                done += ok;
                failed += chunk.len() - ok;
                if ok < chunk.len() && first_err.is_none() {
                    first_err = Some("部分卡片未能作答（可能已不在目标队列）".to_string());
                }
            }
            Err(e) => {
                failed += chunk.len();
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        progress(done, total, failed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    Ok(RunResult { matched: total, done, failed, error: first_err })
}

#[tauri::command]
pub async fn move_cards(
    app: AppHandle,
    decks: Vec<String>,
    target: String,
    card_type: String,
) -> Result<RunResult, String> {
    let filter = match card_type.as_str() {
        "learn" => Filter::Learn,
        "due" => Filter::Due,
        "all" => Filter::All,
        _ => Filter::New,
    };
    let deck_total = decks.len();
    let ids = tauri::async_runtime::spawn_blocking(move || collection::card_ids(&decks, filter, None))
        .await
        .map_err(|e| e.to_string())??;
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None });
    }
    ac("createDeck", json!({ "deck": target })).await?;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    emit_progress(&app, 0, total, 0);
    for chunk in ids.chunks(500) {
        let cards: Vec<i64> = chunk.to_vec();
        match ac("changeDeck", json!({ "cards": cards, "deck": target })).await {
            Ok(_) => done += chunk.len(),
            Err(e) => {
                failed += chunk.len();
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        emit_progress(&app, done, total, failed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = app.emit("deck-refresh", json!({}));
    write_log(
        "分组变更",
        &format!("{} 个牌组 → {}", deck_total, target),
        done as i64,
        &format!("成功 {} / 失败 {}", done, failed),
    );
    Ok(RunResult { matched: total, done, failed, error: first_err })
}

#[tauri::command]
pub async fn delete_decks(
    app: AppHandle,
    decks: Vec<String>,
    cards_too: bool,
) -> Result<String, String> {
    backup_dir()?;
    ac("deleteDecks", json!({ "decks": decks, "cardsToo": cards_too })).await?;
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组删除", &decks.join("、"), decks.len() as i64, "已删除");
    Ok("已删除".into())
}

#[tauri::command]
pub async fn rename_online(
    app: AppHandle,
    old: String,
    new: String,
) -> Result<RunResult, String> {
    let snap = tauri::async_runtime::spawn_blocking({
        let old = old.clone();
        move || -> Result<(Vec<(String, i64, Vec<i64>)>,), String> {
            let snap = collection::snapshot()?;
            let map = collection::deck_map(&snap)?;
            let prefix = format!("{}\u{1f}", old);
            let mut decks = Vec::new();
            for (id, name) in map.iter() {
                if name == &old || name.starts_with(&prefix) {
                    let (_, ids) = collection::exact_card_ids(&snap, name)?;
                    decks.push((name.clone(), *id, ids));
                }
            }
            Ok((decks,))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let (decks,) = snap;
    if decks.is_empty() {
        return Err("未找到该牌组".into());
    }
    let total: usize = decks.iter().map(|d| d.2.len()).sum();
    // 1. 依次创建新牌组
    for (name, _, _) in decks.iter() {
        let rest = name.strip_prefix(&old).unwrap_or("");
        let new_name = format!("{new}{rest}").replace('\u{1f}', "::");
        ac("createDeck", json!({ "deck": new_name })).await?;
    }
    // 2. 逐牌组移卡
    let mut done = 0usize;
    let mut failed = 0usize;
    emit_progress(&app, 0, total, 0);
    for (name, _, ids) in decks.iter() {
        if ids.is_empty() {
            continue;
        }
        let rest = name.strip_prefix(&old).unwrap_or("");
        let new_name = format!("{new}{rest}").replace('\u{1f}', "::");
        for chunk in ids.chunks(500) {
            let cards: Vec<i64> = chunk.to_vec();
            match ac("changeDeck", json!({ "cards": cards, "deck": new_name })).await {
                Ok(_) => done += chunk.len(),
                Err(_) => failed += chunk.len(),
            }
            emit_progress(&app, done, total, failed);
        }
    }
    // 3. 删除旧牌组（含子牌组），此时卡片已迁空；有失败时保留旧牌组，避免丢卡
    if failed > 0 {
        return Err(format!(
            "有 {} 张卡片未能迁移，已保留旧牌组「{}」，请检查后重试",
            failed, old
        ));
    }
    let old_names: Vec<String> = decks.iter().map(|d| d.0.replace('\u{1f}', "::")).collect();
    ac("deleteDecks", json!({ "decks": old_names, "cardsToo": true })).await?;
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组重命名（在线）", &format!("{} → {}", old, new), done as i64, &format!("成功 {} / 失败 {}", done, failed));
    Ok(RunResult { matched: total, done, failed, error: None })
}

#[tauri::command]
pub async fn rename_offline(
    app: AppHandle,
    old: String,
    new: String,
) -> Result<String, String> {
    if anki_running() {
        return Err("Anki 正在运行，请先完全退出 Anki 再执行离线改名".into());
    }
    backup_dir()?;
    let db = collection::collection_path()?;
    let old_sep = old.replace("::", "\u{1f}");
    let new_sep = new.replace("::", "\u{1f}");
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let mut conn = rusqlite::Connection::open(&db).map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT id, name FROM decks")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        let mut targets: Vec<(i64, String)> = Vec::new();
        let mut existing = std::collections::HashSet::new();
        for row in rows {
            let (id, name) = row.map_err(|e| e.to_string())?;
            existing.insert(name.clone());
            let prefix = format!("{}\u{1f}", old_sep);
            let new_name = if name == old_sep {
                Some(new_sep.clone())
            } else if name.starts_with(&prefix) {
                Some(format!("{}{}", new_sep, &name[old_sep.len()..]))
            } else {
                None
            };
            if let Some(n) = new_name {
                if existing.contains(&n) || targets.iter().any(|(_, x)| x == &n) {
                    return Err(format!("目标名称已存在：{}", n.replace('\u{1f}', "::")));
                }
                targets.push((id, n));
            }
        }
        drop(stmt);
        if targets.is_empty() {
            return Err("未找到该牌组".into());
        }
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for (id, name) in targets.iter() {
            tx.execute("UPDATE decks SET name = ?1 WHERE id = ?2", rusqlite::params![name, id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组重命名（离线）", &format!("{} → {}", old, new), 1, "已改名");
    Ok("改名完成，请重新打开 Anki 校验".into())
}

#[tauri::command]
pub async fn make_backup() -> Result<String, String> {
    let dir = backup_dir()?;
    Ok(dir.display().to_string())
}

#[tauri::command]
pub async fn logs(limit: Option<usize>) -> Result<Vec<LogEntry>, String> {
    let limit = limit.unwrap_or(100);
    let path = log_path();
    if !path.exists() {
        return Ok(vec![]);
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut out: Vec<LogEntry> = content
        .lines()
        .filter_map(|l| serde_json::from_str::<LogEntry>(l).ok())
        .collect();
    if out.len() > limit {
        out = out.split_off(out.len() - limit);
    }
    out.reverse();
    Ok(out)
}
