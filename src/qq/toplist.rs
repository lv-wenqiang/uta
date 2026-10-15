//! 排行榜：`musicToplist.ToplistInfoServer` 的 `GetAll`（榜单列表）与 `GetDetail`（曲目，分页）。
//!
//! 实测 `GetDetail` 的 `songInfoList` 与专辑曲目的 `songInfo` 结构相同；每页最多 100 首，
//! `data.totalNum` 为总数（热歌榜 300 左右）。

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tracing::debug;

use super::Session;
use super::search::{clean_text, song_from_item};
use crate::model::{Chart, Playlist, Song};

const MODULE: &str = "musicToplist.ToplistInfoServer";
const PAGE: usize = 100;
/// 最多翻几页（榜单最长约 300 首）
const MAX_PAGES: usize = 10;

fn text(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default()
}

/// 解析 `GetAll`：`data.group[].toplist[]`。
pub fn parse_all(node: &Value) -> Vec<Chart> {
    let groups = node
        .pointer("/data/group")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    groups
        .iter()
        .flat_map(|g| {
            let group = text(g, "groupName");
            g.get("toplist")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(move |t| {
                    let id = t.get("topId").and_then(Value::as_u64)?;
                    Some(Chart {
                        id: id.to_string(),
                        name: text(t, "title"),
                        group: group.clone(),
                        update: text(t, "updateTips"),
                        count: t.get("totalNum").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
        })
        .collect()
}

pub async fn list(session: &Session) -> Result<Vec<Chart>> {
    let qimei36 = session.qimei36().await;
    let node = session
        .call(&qimei36, "11", MODULE, "GetAll", json!({}))
        .await
        .context("获取 QQ 音乐榜单列表失败")?;
    let charts = parse_all(&node);
    if charts.is_empty() {
        bail!("QQ 音乐榜单列表为空");
    }
    Ok(charts)
}

/// 解析 `GetDetail` 的一页：(榜单名, 总数, 曲目)。
pub fn parse_detail(node: &Value) -> (String, usize, Vec<Song>) {
    let name = node
        .pointer("/data/data/title")
        .and_then(Value::as_str)
        .map(clean_text)
        .unwrap_or_default();
    let total = node
        .pointer("/data/data/totalNum")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let songs = node
        .pointer("/data/songInfoList")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(song_from_item).collect())
        .unwrap_or_default();
    (name, total, songs)
}

/// 取榜单全部曲目（自动翻页）。
pub async fn songs(session: &Session, top_id: &str) -> Result<Playlist> {
    let id: u64 = top_id
        .trim()
        .parse()
        .with_context(|| format!("QQ 音乐榜单 id 应为数字，收到：{top_id}"))?;
    let mut name = String::new();
    let mut all: Vec<Song> = Vec::new();
    for page in 0..MAX_PAGES {
        let qimei36 = session.qimei36().await;
        let node = session
            .call(
                &qimei36,
                "11",
                MODULE,
                "GetDetail",
                json!({"topId": id, "offset": page * PAGE, "num": PAGE, "period": ""}),
            )
            .await
            .with_context(|| format!("获取 QQ 音乐榜单 {id} 失败（榜单可能不存在）"))?;
        let (n, total, got) = parse_detail(&node);
        debug!(id, page, got = got.len(), total, "榜单曲目页");
        if !n.is_empty() {
            name = n;
        }
        let empty = got.is_empty();
        all.extend(got);
        if empty || all.len() >= total {
            break;
        }
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|s| seen.insert(s.id.clone()));
    if name.is_empty() {
        name = format!("toplist-{id}");
    }
    Ok(Playlist {
        id: id.to_string(),
        name,
        songs: all,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_list() {
        let v = json!({"data": {"group": [
            {"groupName": "巅峰榜", "toplist": [
                {"topId": 62, "title": "飙升榜", "updateTips": "每日更新", "totalNum": 100},
                {"topId": 26, "title": "热歌榜", "updateTips": "每日更新", "totalNum": 299}
            ]},
            {"groupName": "全球榜", "toplist": [{"topId": 108, "title": "美国公告牌榜"}, {"title": "无 id"}]}
        ]}});
        let c = parse_all(&v);
        assert_eq!(c.len(), 3);
        assert_eq!(
            (
                c[1].id.as_str(),
                c[1].name.as_str(),
                c[1].group.as_str(),
                c[1].count
            ),
            ("26", "热歌榜", "巅峰榜", 299)
        );
        assert_eq!((c[2].group.as_str(), c[2].update.as_str()), ("全球榜", ""));
        assert!(parse_all(&json!({})).is_empty());
    }

    #[test]
    fn parse_page() {
        let v = json!({"data": {
            "data": {"title": "热歌榜", "totalNum": 299},
            "songInfoList": [{
                "mid": "001fsNdn1zuZnA", "name": "我不难过", "title": "我不难过",
                "singer": [{"name": "孙燕姿"}],
                "album": {"mid": "004VSvF52mQoQp", "name": "未完成"},
                "interval": 290
            }, {"mid": ""}]
        }});
        let (name, total, songs) = parse_detail(&v);
        assert_eq!((name.as_str(), total, songs.len()), ("热歌榜", 299, 1));
        assert_eq!(songs[0].id, "001fsNdn1zuZnA");
        assert_eq!(songs[0].singers, ["孙燕姿"]);
        assert_eq!(songs[0].album, "未完成");
        assert!(songs[0].track.is_none());
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::config::QqConfig;
    use std::time::Duration;

    fn session() -> Session {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        Session::new(client, QqConfig::default())
    }

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn live_hot_chart() {
        let session = session();
        let charts = list(&session).await.unwrap();
        assert!(charts.iter().any(|c| c.id == "26"));
        let Playlist { name, songs, .. } = songs(&session, "26").await.unwrap();
        assert_eq!(name, "热歌榜");
        assert!(songs.len() > 100, "{}", songs.len());
    }
}
