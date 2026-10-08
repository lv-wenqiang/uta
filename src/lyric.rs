//! 歌词：官方 `fcg_query_lyric_new.fcg`，响应 `lyric` 为 base64 编码的 LRC。

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Value;

const ENDPOINT: &str = "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg";

/// 取歌词并清理；没有歌词时返回 `Ok(None)`。
pub async fn fetch(client: &reqwest::Client, mid: &str) -> Result<Option<String>> {
    let v: Value = crate::net::send(
        client
            .get(ENDPOINT)
            .query(&[
                ("songmid", mid),
                ("g_tk", "5381"),
                ("loginUin", "0"),
                ("hostUin", "0"),
                ("format", "json"),
                ("inCharset", "utf8"),
                ("outCharset", "utf-8"),
                ("platform", "yqq"),
            ])
            .header("Referer", "https://y.qq.com/portal/player.html"),
    )
    .await
    .context("请求歌词失败")?
    .error_for_status()?
    .json()
    .await
    .context("歌词响应不是 JSON")?;
    match v.get("code").and_then(Value::as_i64) {
        Some(0) => {}
        // 实测：无歌词（含不存在的 mid）返回 1101
        Some(1101) => return Ok(None),
        other => bail!("歌词接口返回 code={other:?}"),
    }
    let Some(b64) = v.get("lyric").and_then(Value::as_str) else {
        return Ok(None);
    };
    decode(b64)
}

/// base64 → UTF-8 → 清理；结果为空返回 None。
pub fn decode(b64: &str) -> Result<Option<String>> {
    let bytes = B64.decode(b64.trim()).context("歌词 base64 解码失败")?;
    let text = String::from_utf8_lossy(&bytes);
    let cleaned = clean(&text);
    Ok((!cleaned.is_empty()).then_some(cleaned))
}

/// 移植自 Python `cleanlrc`：统一换行、去掉每行首尾空白与 BOM/零宽字符，
/// 丢弃空行和只有时间戳的行。
pub fn clean(text: &str) -> String {
    const STRIP: &[char] = &[
        '\u{feff}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{a0}', ' ', '\t',
    ];
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(|l| l.trim_matches(STRIP).trim())
        .filter(|l| !l.is_empty() && !is_bare_timestamp(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 匹配 `[mm:ss]`、`[mm:ss.xx]`、`[hh:mm:ss.xxx]` 这类整行只有时间戳的行。
fn is_bare_timestamp(line: &str) -> bool {
    let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
        return false;
    };
    let (main, frac) = match inner.split_once('.') {
        Some((m, f)) => (m, Some(f)),
        None => (inner, None),
    };
    if let Some(f) = frac
        && (!(1..=3).contains(&f.len()) || !f.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let parts: Vec<&str> = main.split(':').collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_rules() {
        let raw = "\u{feff}[ti:夜曲]\r\n\r\n  [00:04.99]词：方文山  \r[00:10.00]\n[01:02:03.5]\n\t\n[00:12.81]一闪一闪";
        assert_eq!(
            clean(raw),
            "[ti:夜曲]\n[00:04.99]词：方文山\n[00:12.81]一闪一闪"
        );
    }

    #[test]
    fn bare_timestamps() {
        assert!(is_bare_timestamp("[00:10]"));
        assert!(is_bare_timestamp("[00:10.1]"));
        assert!(is_bare_timestamp("[00:10.123]"));
        assert!(is_bare_timestamp("[01:00:10.12]"));
        assert!(!is_bare_timestamp("[00:10.1234]"));
        assert!(!is_bare_timestamp("[ti:x]"));
        assert!(!is_bare_timestamp("[00:10]歌词"));
        assert!(!is_bare_timestamp("[0:10]"));
    }

    #[test]
    fn decode_real_prefix() {
        // 实测夜曲歌词开头
        let b64 = B64.encode("[ti:夜曲]\n[ar:周杰伦]\n[by:]\n[00:00.00]夜曲 - 周杰伦\n");
        assert_eq!(
            decode(&b64).unwrap().unwrap(),
            "[ti:夜曲]\n[ar:周杰伦]\n[by:]\n[00:00.00]夜曲 - 周杰伦"
        );
        assert_eq!(decode("").unwrap(), None);
        assert!(decode("!!!").is_err());
    }
}
