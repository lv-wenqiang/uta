//! 网易云：cloudsearch 搜索与歌曲详情（明文接口，实测 2026-10-09）。

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Session, song_from_json};
use crate::model::Song;

const SEARCH: &str = "https://music.163.com/api/cloudsearch/pc";
const DETAIL: &str = "https://interface3.music.163.com/api/v3/song/detail";
/// 实测 cloudsearch 单页最多 100 条。
pub(super) const SEARCH_PAGE: usize = 100;
/// 详情批量大小（实测 200 个一次返回 200 条）。
const DETAIL_BATCH: usize = 200;

/// cloudsearch：`type` 1 歌曲、10 专辑、100 歌手、1000 歌单。返回 `result` 节点。
pub(super) async fn cloudsearch(
    session: &Session,
    keyword: &str,
    ty: u32,
    limit: usize,
    offset: usize,
) -> Result<Value> {
    let (ty, limit, offset) = (ty.to_string(), limit.to_string(), offset.to_string());
    let v = session
        .post_form(
            SEARCH,
            &[
                ("s", keyword),
                ("type", &ty),
                ("limit", &limit),
                ("offset", &offset),
            ],
        )
        .await
        .context("网易云搜索失败")?;
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// 搜索歌曲，跳过前 `offset` 条后返回最多 `limit` 条（按 id 去重）。
pub async fn search(
    session: &Session,
    keyword: &str,
    mut offset: usize,
    limit: usize,
) -> Result<Vec<Song>> {
    let mut out: Vec<Song> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while out.len() < limit {
        let n = (limit - out.len()).min(SEARCH_PAGE);
        let result = cloudsearch(session, keyword, 1, n, offset).await?;
        let page: Vec<Song> = result
            .get("songs")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(song_from_json).collect())
            .unwrap_or_default();
        let got = page.len();
        out.extend(page.into_iter().filter(|s| seen.insert(s.id.clone())));
        if got < n {
            break;
        }
        offset += got;
    }
    out.truncate(limit);
    Ok(out)
}

/// 按 id 批量取歌曲详情，保持输入顺序；不存在的 id 被跳过。
pub async fn details(session: &Session, ids: &[String]) -> Result<Vec<Song>> {
    let mut by_id = std::collections::HashMap::new();
    for chunk in ids.chunks(DETAIL_BATCH) {
        let c: Vec<Value> = chunk
            .iter()
            .filter_map(|i| i.parse::<u64>().ok())
            .map(|i| json!({"id": i, "v": 0}))
            .collect();
        let v = session
            .post_form(DETAIL, &[("c", &Value::Array(c).to_string())])
            .await
            .context("获取网易云歌曲详情失败")?;
        for s in v
            .get("songs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(song_from_json)
        {
            by_id.insert(s.id.clone(), s);
        }
    }
    Ok(ids.iter().filter_map(|i| by_id.remove(i)).collect())
}

/// 单首详情。
pub async fn song_detail(session: &Session, id: &str) -> Result<Song> {
    details(session, &[id.to_string()])
        .await?
        .pop()
        .with_context(|| format!("网易云歌曲 {id} 不存在"))
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::config::NeteaseConfig;
    use crate::model::AlbumOrder;
    use crate::netease::{
        album::album,
        artist::{artist_albums, search_singers},
        lyric::lyric,
        playlist::playlist,
    };
    use std::time::Duration;

    fn session() -> Session {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        Session::new(client, NeteaseConfig::default())
    }

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn netease_real() {
        let s = session();
        let songs = search(&s, "田馥甄", 0, 15).await.unwrap();
        assert_eq!(songs.len(), 15);
        let next = search(&s, "田馥甄", 15, 15).await.unwrap();
        assert_eq!(next.len(), 15);
        assert!(
            next.iter().all(|n| songs.iter().all(|s| s.id != n.id)),
            "第 2 页与第 1 页重复"
        );
        let d = song_detail(&s, "1481929839").await.unwrap();
        assert_eq!(
            (d.title.as_str(), d.album.as_str()),
            ("无人知晓", "无人知晓")
        );
        assert!(song_detail(&s, "1").await.is_err());
        assert!(
            lyric(&s, "1481929839")
                .await
                .unwrap()
                .unwrap()
                .contains("葛大为")
        );
        assert_eq!(lyric(&s, "1").await.unwrap(), None);
        let al = album(&s, "95902047").await.unwrap();
        assert_eq!((al.name.as_str(), al.songs.len()), ("无人知晓", 11));
        assert_eq!(al.songs[0].track.unwrap().number, 1);
        assert!(album(&s, "1").await.is_err());
        let singers = search_singers(&s, "田馥甄", 5).await.unwrap();
        assert_eq!(singers[0].id, "9548");
        let albums = artist_albums(&s, "9548", AlbumOrder::New).await.unwrap();
        assert!(albums.len() >= 28);
        assert!(artist_albums(&s, "1", AlbumOrder::New).await.is_err());
        let lists = crate::netease::playlist::search(&s, "周杰伦", 10)
            .await
            .unwrap();
        assert_eq!(lists.len(), 10);
        let pl = playlist(&s, "3778678").await.unwrap();
        assert!(
            pl.songs.len() > 100,
            "热歌榜应有 200 首，实际 {}",
            pl.songs.len()
        );
    }
}
