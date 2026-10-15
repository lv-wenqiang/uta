//! 网易云歌词。

use anyhow::{Context, Result};
use serde_json::Value;

use super::Session;

const LYRIC: &str = "https://interface3.music.163.com/api/song/lyric";

/// 歌词（已清理的 LRC）。实测不存在的 id 返回 `uncollected: true` 加一行"暂无歌词"，纯音乐有 `nolyric: true`。
pub async fn lyric(session: &Session, id: &str) -> Result<Option<String>> {
    let v = session
        .post_form(
            LYRIC,
            &[
                ("id", id),
                ("cp", "false"),
                ("tv", "0"),
                ("lv", "0"),
                ("rv", "0"),
                ("kv", "0"),
                ("yv", "0"),
                ("ytv", "0"),
                ("yrv", "0"),
            ],
        )
        .await
        .context("请求网易云歌词失败")?;
    Ok(parse_lyric(&v))
}

fn parse_lyric(v: &Value) -> Option<String> {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    if flag("nolyric") || flag("uncollected") {
        return None;
    }
    let text = v.pointer("/lrc/lyric").and_then(Value::as_str)?;
    let cleaned = crate::lrc::clean(text);
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lyric_flags() {
        // 实测不存在的 id
        let none = json!({"uncollected": true, "lrc": {"version": 1, "lyric": "[00:00.00]暂无歌词"}, "code": 200});
        assert_eq!(parse_lyric(&none), None);
        assert_eq!(parse_lyric(&json!({"nolyric": true, "code": 200})), None);
        let ok = json!({"lrc": {"lyric": "[00:00.00] 作词 : 葛大为\n[00:01.00] 作曲 : 谢馨哲\n"}, "code": 200});
        assert_eq!(
            parse_lyric(&ok).unwrap(),
            "[00:00.00] 作词 : 葛大为\n[00:01.00] 作曲 : 谢馨哲"
        );
        assert_eq!(parse_lyric(&json!({"lrc": {"lyric": ""}})), None);
    }
}
