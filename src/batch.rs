//! `get` 的批量输入：命令行参数与 `-i <文件|->` 的每一行。
//!
//! 每项是歌曲 id / 链接，或「歌名 - 歌手」（按关键词搜索，歌名与歌手一致才下载）。

use std::io::Read;

use anyhow::{Context, Result};

/// 一项输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// 歌曲 id 或链接，原样交给音源解析
    Ref(String),
    /// 「歌名 - 歌手」；没有 ` - ` 时只有歌名
    Query {
        title: String,
        artist: Option<String>,
    },
}

impl std::fmt::Display for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Entry::Ref(r) => f.write_str(r),
            Entry::Query {
                title,
                artist: Some(a),
            } => write!(f, "{title} - {a}"),
            Entry::Query {
                title,
                artist: None,
            } => f.write_str(title),
        }
    }
}

/// 是否像歌曲 id：纯数字（QQ songid / 网易 id），14 位字母数字（QQ songmid），
/// 或「数字_数字」（咪咕 contentId_copyrightId）。
/// 不用更宽的规则，免得把 `Yesterday` 这类英文歌名当成 mid。
fn looks_like_id(s: &str) -> bool {
    let num = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit());
    let mid = s.len() == 14 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    let migu = s.split_once('_').is_some_and(|(a, b)| num(a) && num(b));
    num(s) || mid || migu
}

/// 解析一项；空行与 `#` 注释返回 None。
pub fn parse_entry(line: &str) -> Option<Entry> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if line.contains("://") || looks_like_id(line) {
        return Some(Entry::Ref(line.to_string()));
    }
    // 歌名里也可能有 " - "（如「XX - Live」），歌手取最后一段
    match line.rsplit_once(" - ") {
        Some((t, a)) if !t.trim().is_empty() && !a.trim().is_empty() => Some(Entry::Query {
            title: t.trim().to_string(),
            artist: Some(a.trim().to_string()),
        }),
        _ => Some(Entry::Query {
            title: line.to_string(),
            artist: None,
        }),
    }
}

/// 读取输入文件（`-` 为标准输入）的全部行。
pub fn read_input(path: &str) -> Result<Vec<String>> {
    let text = if path == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .context("读取标准输入失败")?;
        s
    } else {
        std::fs::read_to_string(path).with_context(|| format!("无法读取输入文件 {path}"))?
    };
    Ok(text.lines().map(str::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(title: &str, artist: Option<&str>) -> Option<Entry> {
        Some(Entry::Query {
            title: title.into(),
            artist: artist.map(Into::into),
        })
    }

    #[test]
    fn refs() {
        for s in [
            "0039MnYb0qxYhV",
            "97773",
            "https://y.qq.com/n/ryqq/songDetail/0039MnYb0qxYhV",
            "https://music.163.com/#/song?id=1481929839",
        ] {
            assert_eq!(parse_entry(s), Some(Entry::Ref(s.into())), "{s}");
        }
        assert_eq!(parse_entry("  97773  "), Some(Entry::Ref("97773".into())));
        assert_eq!(
            parse_entry("600902000006889222_60054701958"),
            Some(Entry::Ref("600902000006889222_60054701958".into()))
        );
        assert_eq!(parse_entry("1_晴天"), q("1_晴天", None));
    }

    #[test]
    fn queries() {
        assert_eq!(parse_entry("晴天 - 周杰伦"), q("晴天", Some("周杰伦")));
        assert_eq!(
            parse_entry("你要的全拿走 - Live - 胡彦斌"),
            q("你要的全拿走 - Live", Some("胡彦斌"))
        );
        assert_eq!(parse_entry("Yesterday"), q("Yesterday", None));
        assert_eq!(parse_entry("夜曲"), q("夜曲", None));
        assert_eq!(parse_entry("Shape of You"), q("Shape of You", None));
        assert_eq!(parse_entry("A-B"), q("A-B", None));
        assert_eq!(parse_entry(" - 周杰伦"), q("- 周杰伦", None));
    }

    #[test]
    fn skipped_lines() {
        assert_eq!(parse_entry(""), None);
        assert_eq!(parse_entry("   "), None);
        assert_eq!(parse_entry("# 注释"), None);
    }

    #[test]
    fn display_roundtrip() {
        for s in ["晴天 - 周杰伦", "夜曲", "97773"] {
            assert_eq!(parse_entry(s).unwrap().to_string(), s);
        }
    }
}
