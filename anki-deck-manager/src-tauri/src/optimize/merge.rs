//! 笔记类型（notetype）重复检测与合并。
//! 与 `anki_optimize.py` 的 `plan_model_merge / apply_model_merge / merge_duplicate_models` 对等：
//! - `strict`：字段 + 模板 + CSS 完全一致才合并（深度压缩用）
//! - `style`：忽略模板里的百分比（缩放）差异后再比（样式去重 / 无损用）

use super::pb;
use rusqlite::{params, params_from_iter, Connection};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MergePlanItem {
    pub canon: i64,
    pub rest: Vec<i64>,
    pub name: String,
    pub fields: Vec<String>,
    pub style: String,
    pub zooms: Vec<String>,
    pub samples: Vec<String>,
    pub notes: i64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MergePlanInfo {
    pub mode: String,
    pub before: usize,
    pub after: usize,
    pub groups: usize,
    pub types: usize,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct AppliedMerge {
    pub merged_notes: i64,
    pub removed: i64,
    pub groups: usize,
}

/// 集合是否具备新版笔记类型表（notetypes / fields / templates）。
pub fn has_notetype_tables(conn: &Connection) -> bool {
    let mut stmt = match conn.prepare(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('notetypes','fields','templates')",
    ) {
        Ok(s) => s,
        Err(_) => return false,
    };
    stmt.query_row([], |r| r.get::<_, i64>(0)).unwrap_or(0) >= 3
}

struct ModelMeta {
    fields: HashMap<i64, Vec<String>>,
    templates: HashMap<i64, Vec<Vec<u8>>>,
    /// 按 id 升序的 (id, name, config)，与原脚本 `select id, name, config from notetypes` 的 rowid 顺序一致
    notetypes: Vec<(i64, String, Vec<u8>)>,
    counts: HashMap<i64, i64>,
}

fn load_meta(conn: &Connection) -> Result<ModelMeta, String> {
    let mut fields_map: HashMap<i64, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT ntid, ord, name FROM fields ORDER BY ntid, ord")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (ntid, name) = row.map_err(|e| e.to_string())?;
            fields_map.entry(ntid).or_default().push(name);
        }
    }
    let mut tpl_map: HashMap<i64, Vec<Vec<u8>>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT ntid, ord, config FROM templates ORDER BY ntid, ord")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(2)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (ntid, blob) = row.map_err(|e| e.to_string())?;
            tpl_map.entry(ntid).or_default().push(blob);
        }
    }
    let mut notetypes: Vec<(i64, String, Vec<u8>)> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, name, config FROM notetypes")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let row = row.map_err(|e| e.to_string())?;
            notetypes.push(row);
        }
    }
    notetypes.sort_by_key(|x| x.0);

    let mut counts: HashMap<i64, i64> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT mid, count(*) FROM notes GROUP BY mid")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (mid, cnt) = row.map_err(|e| e.to_string())?;
            counts.insert(mid, cnt);
        }
    }
    Ok(ModelMeta {
        fields: fields_map,
        templates: tpl_map,
        notetypes,
        counts,
    })
}

/// 字段名列表 → 唯一签名（用长度前缀编码，保证不同列表不会撞签名）。
fn field_sig(fields: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for f in fields {
        out.extend_from_slice(&(f.len() as u32).to_le_bytes());
        out.extend_from_slice(f.as_bytes());
    }
    out
}

pub fn plan_model_merge(
    conn: &Connection,
    mode: &str,
) -> Result<(Vec<MergePlanItem>, MergePlanInfo), String> {
    let ignore_percent = mode == "style";
    let meta = load_meta(conn)?;
    let empty_fields: Vec<String> = Vec::new();
    let empty_tpls: Vec<Vec<u8>> = Vec::new();

    // 按 notetypes 顺序首次出现分组，复刻 Python dict 插入顺序
    let mut order: Vec<Vec<u8>> = Vec::new();
    let mut groups: HashMap<Vec<u8>, Vec<i64>> = HashMap::new();
    for (nid, _name, cfg) in meta.notetypes.iter() {
        let mut sig = field_sig(meta.fields.get(nid).unwrap_or(&empty_fields));
        sig.extend_from_slice(&pb::css_of(cfg));
        sig.extend_from_slice(&pb::template_signature(
            meta.templates.get(nid).unwrap_or(&empty_tpls),
            ignore_percent,
        ));
        if !groups.contains_key(&sig) {
            order.push(sig.clone());
        }
        groups.entry(sig).or_default().push(*nid);
    }

    let merges: Vec<Vec<i64>> = order
        .into_iter()
        .filter_map(|k| groups.remove(&k))
        .filter(|g| g.len() > 1)
        .collect();

    let mut info = MergePlanInfo {
        mode: if ignore_percent { "style" } else { "strict" }.to_string(),
        before: meta.notetypes.len(),
        after: meta.notetypes.len(),
        groups: merges.len(),
        types: merges.iter().map(|g| g.len()).sum(),
    };
    if merges.is_empty() {
        return Ok((Vec::new(), info));
    }

    let mut existing_names: HashSet<String> = meta
        .notetypes
        .iter()
        .map(|(_, n, _)| n.clone())
        .collect();
    let mut plan: Vec<MergePlanItem> = Vec::new();
    let mut removed_total = 0usize;

    for group in merges {
        // 规范类型 = 笔记数最多者；相同则取 id 较小者（同 Python `key=(count, -id)`）
        let canon = *group
            .iter()
            .max_by_key(|id| (*meta.counts.get(id).unwrap_or(&0), -**id))
            .unwrap();
        let rest: Vec<i64> = group.iter().copied().filter(|x| *x != canon).collect();
        let canon_entry = meta
            .notetypes
            .iter()
            .find(|(id, _, _)| *id == canon)
            .ok_or_else(|| format!("找不到笔记类型 {canon}"))?;
        let style = pb::style_of(&canon_entry.2);
        let fields = meta
            .fields
            .get(&canon)
            .cloned()
            .unwrap_or_default();
        let kind = if fields.iter().any(|f| f == "正面" || f == "Front") {
            "问答"
        } else if fields.iter().any(|f| f == "Text") {
            "填空"
        } else {
            "卡片"
        };
        let base = format!("{style}·{kind}");
        let mut name = base.clone();
        let mut i = 2;
        while existing_names.contains(&name) && name != canon_entry.1 {
            name = format!("{base}·{i}");
            i += 1;
        }
        existing_names.remove(&canon_entry.1);
        existing_names.insert(name.clone());

        let mut zooms: BTreeSet<String> = BTreeSet::new();
        let empty_tpls: Vec<Vec<u8>> = Vec::new();
        for nid in group.iter() {
            for blob in meta.templates.get(nid).unwrap_or(&empty_tpls) {
                for (_f, v) in pb::fields(blob) {
                    for p in pb::percents(v) {
                        zooms.insert(p);
                    }
                }
            }
        }
        let samples: Vec<String> = group
            .iter()
            .take(3)
            .filter_map(|id| {
                meta.notetypes
                    .iter()
                    .find(|(x, _, _)| x == id)
                    .map(|(_, n, _)| n.clone())
            })
            .collect();
        let notes: i64 = group.iter().map(|id| *meta.counts.get(id).unwrap_or(&0)).sum();
        removed_total += rest.len();
        plan.push(MergePlanItem {
            canon,
            rest,
            name,
            fields,
            style,
            zooms: zooms.into_iter().collect(),
            samples,
            notes,
        });
    }
    info.after = meta.notetypes.len().saturating_sub(removed_total);
    Ok((plan, info))
}

/// 把合并计划写入连接（调用方负责事务/提交）。返回改写笔记数、删除类型数、组数。
pub fn apply_model_merge(conn: &Connection, plan: &[MergePlanItem], now_secs: i64) -> Result<AppliedMerge, String> {
    let mut merged_notes = 0i64;
    let mut removed = 0i64;
    for item in plan {
        if !item.rest.is_empty() {
            let placeholders: Vec<String> = (0..item.rest.len()).map(|i| format!("?{}", i + 3)).collect();
            let sql = format!(
                "UPDATE notes SET mid = ?1, usn = -1, mod = ?2 WHERE mid IN ({})",
                placeholders.join(",")
            );
            let mut values: Vec<rusqlite::types::Value> = Vec::new();
            values.push(rusqlite::types::Value::Integer(item.canon));
            values.push(rusqlite::types::Value::Integer(now_secs));
            for old in item.rest.iter() {
                values.push(rusqlite::types::Value::Integer(*old));
            }
            merged_notes += conn
                .execute(&sql, params_from_iter(values.iter()))
                .map_err(|e| format!("改写笔记所属类型失败：{e}"))? as i64;
        }
        for old in item.rest.iter() {
            conn.execute("DELETE FROM templates WHERE ntid = ?1", params![old])
                .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM fields WHERE ntid = ?1", params![old])
                .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM notetypes WHERE id = ?1", params![old])
                .map_err(|e| e.to_string())?;
            removed += 1;
        }
        conn.execute(
            "UPDATE notetypes SET name = ?1, usn = -1, mtime_secs = ?2 WHERE id = ?3",
            params![item.name, now_secs, item.canon],
        )
        .map_err(|e| format!("更新笔记类型名称失败：{e}"))?;
    }
    Ok(AppliedMerge {
        merged_notes,
        removed,
        groups: plan.len(),
    })
}