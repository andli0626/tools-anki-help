//! 极简 protobuf 解析，只取 length-delimited 字段。
//! 与 anki-card-generator 技能里 `anki_optimize.py` 的 `_pb_fields / _css_of / _style_of`
//! 语义一一对等：Anki 的 `notetypes.config`、`templates.config` 都是 protobuf 编码。

/// 解出所有 length-delimited（wire type 2）字段；其它 wire type 按长度跳过。
/// 解析失败（截断/非法）时返回已解析出的部分，不 panic。
pub fn fields(buf: &[u8]) -> Vec<(u64, &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let n = buf.len();
    while i < n {
        let mut key: u64 = 0;
        let mut shift = 0u32;
        loop {
            if i >= n {
                return out;
            }
            let b = buf[i];
            i += 1;
            key |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 63 {
                return out;
            }
        }
        let field = key >> 3;
        let wt = key & 7;
        match wt {
            0 => {
                while i < n && buf[i] & 0x80 != 0 {
                    i += 1;
                }
                i += 1;
                if i > n {
                    return out;
                }
            }
            2 => {
                let mut ln: u64 = 0;
                let mut shift = 0u32;
                loop {
                    if i >= n {
                        return out;
                    }
                    let b = buf[i];
                    i += 1;
                    ln |= ((b & 0x7f) as u64) << shift;
                    if b & 0x80 == 0 {
                        break;
                    }
                    shift += 7;
                    if shift > 63 {
                        return out;
                    }
                }
                let ln = ln as usize;
                if ln > n.saturating_sub(i) {
                    return out;
                }
                out.push((field, &buf[i..i + ln]));
                i += ln;
            }
            5 => {
                if i + 4 > n {
                    return out;
                }
                i += 4;
            }
            1 => {
                if i + 8 > n {
                    return out;
                }
                i += 8;
            }
            _ => break,
        }
    }
    out
}

/// 取 `notetypes.config` 里的样式相关字段：3（CSS）、5（latex pre）、6（latex post）。
/// 与原脚本 `_css_of` 一致，用 0x00 分隔无关，这里直接顺序拼接。
pub fn css_of(cfg_blob: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (f, v) in fields(cfg_blob) {
        if f == 3 || f == 5 || f == 6 {
            out.extend_from_slice(v);
        }
    }
    out
}

/// 从 CSS 第一个注释 `/* 样式名 ...` 里抽样式名；没有则返回「默认」。
pub fn style_of(cfg_blob: &[u8]) -> String {
    let css = String::from_utf8_lossy(&css_of(cfg_blob)).into_owned();
    let Some(rest) = css.strip_prefix("/*") else {
        return "默认".into();
    };
    let chars: Vec<char> = rest.chars().collect();
    let allowed = |c: char| !matches!(c, '：' | ':' | '*' | '/');
    // 模拟 Python `re.match(r"/\*\s*([^：:*/]{1,20})", css)`：
    // `\s*` 先贪心吃掉空白，若其后不是允许字符则回退一个空白字符再匹配。
    let mut p = 0usize;
    while p < chars.len() && chars[p].is_whitespace() {
        p += 1;
    }
    let start = if p < chars.len() && allowed(chars[p]) {
        p
    } else if p > 0 {
        p - 1
    } else {
        return "默认".into();
    };
    let mut take = 0usize;
    while start + take < chars.len() && take < 20 && allowed(chars[start + take]) {
        take += 1;
    }
    if take == 0 {
        return "默认".into();
    }
    let s: String = chars[start..start + take].iter().collect();
    s.trim().to_string()
}

/// 把字节流里的 `\d+(?:\.\d+)?%` 归一替换成 `#%`（对应原脚本 `_PCT.sub(b"#%", data)`）。
pub fn strip_percent(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0usize;
    while i < data.len() {
        if data[i].is_ascii_digit() {
            let mut j = i;
            while j < data.len() && data[j].is_ascii_digit() {
                j += 1;
            }
            let mut k = j;
            if k + 1 < data.len() && data[k] == b'.' && data[k + 1].is_ascii_digit() {
                k += 1;
                while k < data.len() && data[k].is_ascii_digit() {
                    k += 1;
                }
            }
            if k < data.len() && data[k] == b'%' {
                out.extend_from_slice(b"#%");
                i = k + 1;
                continue;
            }
            out.extend_from_slice(&data[i..j]);
            i = j;
            continue;
        }
        out.push(data[i]);
        i += 1;
    }
    out
}

/// 找出所有 `\d+(?:\.\d+)?%` 原始片段（用于合并预览里的「缩放」列表）。
pub fn percents(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if data[i].is_ascii_digit() {
            let mut j = i;
            while j < data.len() && data[j].is_ascii_digit() {
                j += 1;
            }
            let mut k = j;
            if k + 1 < data.len() && data[k] == b'.' && data[k + 1].is_ascii_digit() {
                k += 1;
                while k < data.len() && data[k].is_ascii_digit() {
                    k += 1;
                }
            }
            if k < data.len() && data[k] == b'%' {
                out.push(String::from_utf8_lossy(&data[i..=k]).into_owned());
                i = k + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 模板签名（与原脚本 `_template_signature` 对等）：
/// 每个模板 blob 先取全部 length-delimited 字段值并用 0x00 连接；
/// `ignore_percent` 时再把百分比归一，最后顺序拼成签名字节串，用于精确相等分组。
pub fn template_signature(blobs: &[Vec<u8>], ignore_percent: bool) -> Vec<u8> {
    let mut sig = Vec::new();
    for blob in blobs {
        let mut data = Vec::new();
        for (idx, (_f, v)) in fields(blob).into_iter().enumerate() {
            if idx > 0 {
                data.push(0);
            }
            data.extend_from_slice(v);
        }
        if ignore_percent {
            data = strip_percent(&data);
        }
        sig.extend_from_slice(&data);
    }
    sig
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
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
    }

    fn pb_string(field: u64, val: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_varint((field << 3) | 2, &mut out);
        encode_varint(val.len() as u64, &mut out);
        out.extend_from_slice(val);
        out
    }

    #[test]
    fn parse_css_and_style() {
        let mut cfg = Vec::new();
        cfg.extend(pb_string(1, &[8]));
        cfg.extend(pb_string(3, "/* 样式·问答 v2 */\n.card { width: 95%; }".as_bytes()));
        cfg.extend(pb_string(5, b"PRE"));
        assert_eq!(
            String::from_utf8(css_of(&cfg)).unwrap(),
            "/* 样式·问答 v2 */\n.card { width: 95%; }PRE"
        );
        assert_eq!(style_of(&cfg), "样式·问答 v2");
        assert_eq!(style_of(&pb_string(1, b"x")), "默认");
    }

    #[test]
    fn strip_percent_matches_regex_semantics() {
        assert_eq!(strip_percent(b"width:95%; height:12.5%;"), b"width:#%; height:#%;");
        assert_eq!(strip_percent(b"v12.5.3%"), b"v12.#%");
        assert_eq!(strip_percent(b"50 %"), b"50 %");
    }

    #[test]
    fn template_signature_ignores_percent_only_when_asked() {
        let a = pb_string(1, b"<div style='font-size:95%'>{{Front}}</div>");
        let b = pb_string(1, b"<div style='font-size:100%'>{{Front}}</div>");
        assert_ne!(template_signature(&[a.clone()], false), template_signature(&[b.clone()], false));
        assert_eq!(template_signature(&[a], true), template_signature(&[b], true));
    }
}