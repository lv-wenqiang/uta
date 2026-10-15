//! 用户主页的公开歌单：`fcg_user_created_diss`（实测 2026-10-15）。
//!
//! `hostuin` 可以是 QQ 号，也可以是主页链接里的加密 uin（如 `owEz7enz7eolov**`，以 `*` 结尾）；
//! 必须带 `Referer: https://y.qq.com/`，否则返回 code=5000 "Referer error!"。
//! 只能取到用户自己创建的歌单：「我喜欢」与收藏的歌单接口要登录（code=1000 / 4000 "privacy"）。

use anyhow::{Context, Result, bail};
use serde_json::Value;
use tracing::debug;

use super::search::clean_text;
use super::{Session, is_qq_host};
use crate::model::{UserPlaylist, UserPlaylists};

const ENDPOINT: &str = "https://c.y.qq.com/rsc/fcgi-bin/fcg_user_created_diss";
/// 实测 size=100 一次返回 100 个。
const PAGE: usize = 100;
/// 翻页上限（实测编辑账号有 6000+ 个歌单）。
const MAX_PAGES: usize = 100;

/// QQ 号（5–12 位数字）或加密 uin（字母数字、`-`、`_`，以 `*` 结尾）。
fn is_uin(s: &str) -> bool {
    let qq = (5..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let body = s.trim_end_matches('*');
    let encrypted = s.len() <= 64
        && body.len() < s.len()
        && !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    qq || encrypted
}

/// 从 QQ 号、加密 uin 或主页链接（`?uin=` / `?userid=` / `?hostuin=`）中取出 uin；取不到返回 None。
pub fn parse_uin(input: &str) -> Option<String> {
    let input = input.trim();
    if is_uin(input) {
        return Some(input.to_string());
    }
    if !input.contains("://") || !is_qq_host(input) {
        return None;
    }
    // 单页应用的参数可能在 # 后面
    input
        .split(['?', '#', '&'])
        .filter_map(|p| p.split_once('='))
        .filter(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "uin" | "userid" | "hostuin"
            )
        })
        .map(|(_, v)| v.replace("%2A", "*").replace("%2a", "*"))
        .find(|v| is_uin(v))
}

/// 解析一页：(昵称, 总数, 歌单)。去掉 tid=0（「QZone背景音乐」）的项。
pub fn parse_page(v: &Value) -> Result<(String, usize, Vec<UserPlaylist>)> {
    let code = v.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or_default();
        bail!("QQ 音乐用户歌单接口返回 code={code} {msg}");
    }
    let data = v.get("data").context("响应缺少 data")?;
    let nick = data
        .get("hostname")
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    // 接口拼写如此
    let total = data.get("totoal").and_then(Value::as_u64).unwrap_or(0) as usize;
    let lists = data
        .get("disslist")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    let tid = d.get("tid").and_then(Value::as_u64).filter(|&t| t > 0)?;
                    Some(UserPlaylist {
                        id: tid.to_string(),
                        name: d
                            .get("diss_name")
                            .and_then(Value::as_str)
                            .map(clean_text)
                            .unwrap_or_default(),
                        count: d.get("song_cnt").and_then(Value::as_u64).unwrap_or(0),
                        subscribed: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((nick, total, lists))
}

/// 把输入解析成 uin；短链等取不到的 QQ 链接先跟随跳转。
pub async fn resolve_uin(session: &Session, input: &str) -> Result<String> {
    if let Some(u) = parse_uin(input) {
        return Ok(u);
    }
    let input = input.trim();
    if !input.contains("://") || !is_qq_host(input) {
        bail!("无法识别的 QQ 音乐用户：{input}（需要 QQ 号、主页链接或链接里的加密 uin）");
    }
    let resp = crate::net::send(session.client.get(input))
        .await
        .context("访问链接失败")?;
    let final_url = resp.url().to_string();
    debug!(final_url, "用户链接跳转");
    parse_uin(&final_url).with_context(|| format!("无法从链接中找到用户：{final_url}"))
}

/// 用户创建的全部公开歌单（自动翻页）。
pub async fn playlists(session: &Session, uin: &str) -> Result<UserPlaylists> {
    let mut nick = String::new();
    let mut all: Vec<UserPlaylist> = Vec::new();
    let mut sin = 0;
    for _ in 0..MAX_PAGES {
        let v: Value = crate::net::send(
            session
                .client
                .get(ENDPOINT)
                .header("Referer", "https://y.qq.com/")
                .query(&[
                    ("hostuin", uin),
                    ("sin", &sin.to_string()),
                    ("size", &PAGE.to_string()),
                    ("format", "json"),
                ]),
        )
        .await
        .context("获取 QQ 音乐用户歌单失败")?
        .error_for_status()?
        .json()
        .await
        .context("QQ 音乐用户歌单响应不是 JSON")?;
        let (n, total, page) = parse_page(&v).with_context(|| format!("QQ 音乐用户 {uin}"))?;
        debug!(sin, got = page.len(), total, "用户歌单页");
        if !n.is_empty() {
            nick = n;
        }
        // 页内会去掉 tid=0 的项，用接口给的条数翻页
        let raw = v
            .pointer("/data/disslist")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        all.extend(page);
        sin += raw;
        if raw == 0 || sin >= total {
            break;
        }
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|p| seen.insert(p.id.clone()));
    Ok(UserPlaylists {
        uid: uin.to_string(),
        nick: (!nick.is_empty()).then_some(nick),
        lists: all,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uins() {
        for s in [
            "10001",
            "3931641530",
            "owEz7enz7eolov**",
            "oKnzoe6*",
            "oiEi-oK_Po**",
        ] {
            assert_eq!(parse_uin(s).as_deref(), Some(s), "{s}");
        }
        for s in ["1234", "abc", "*", "周杰伦", "0039MnYb0qxYhV"] {
            assert_eq!(parse_uin(s), None, "{s}");
        }
        let u = Some("owEz7enz7eolov**".to_string());
        assert_eq!(
            parse_uin("https://y.qq.com/n/ryqq/profile/create?uin=owEz7enz7eolov**"),
            u
        );
        assert_eq!(
            parse_uin("https://y.qq.com/n/ryqq/profile?uin=owEz7enz7eolov%2A%2A"),
            u
        );
        assert_eq!(
            parse_uin(
                "https://i.y.qq.com/n2/m/share/profile_v2/index.html?ADTAG=x&userid=owEz7enz7eolov**"
            ),
            u
        );
        assert_eq!(
            parse_uin("https://y.qq.com/portal/profile.html#sub=other&tab=create&hostuin=10001"),
            Some("10001".into())
        );
        assert_eq!(parse_uin("https://example.com/?uin=10001"), None);
    }

    #[test]
    fn page() {
        let v = json!({"code": 0, "data": {"hostname": "pony", "totoal": 2, "disslist": [
            {"diss_name": "QZone背景音乐", "song_cnt": 1, "dirid": 205, "tid": 0},
            {"diss_name": "***music1", "song_cnt": 3, "dirid": 1, "tid": 900756426}
        ]}});
        let (nick, total, lists) = parse_page(&v).unwrap();
        assert_eq!(nick, "pony");
        assert_eq!(total, 2);
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].id, "900756426");
        assert_eq!(lists[0].count, 3);
        assert!(parse_page(&json!({"code": 2000, "message": "hostuin para invalid!"})).is_err());
    }
}
