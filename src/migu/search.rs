//! 咪咕：`search_all.do` 搜索（明文接口，实测 2026-10-19）。

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Session, check_code, song_from_json};
use crate::model::Song;

const SEARCH: &str = "https://c.musicapp.migu.cn/v1.0/content/search_all.do";
/// 实测 `pageSize` 超过 20 也只返回 20 条。
const PAGE: usize = 20;

/// 取第 `page_no` 页（从 1 开始）。
async fn page(session: &Session, keyword: &str, page_no: usize) -> Result<Vec<Song>> {
    let switch =
        json!({"song": 1, "album": 0, "singer": 0, "tagSong": 1, "mvSong": 0, "bestShow": 1});
    let (page_no, size, switch) = (page_no.to_string(), PAGE.to_string(), switch.to_string());
    let v: Value = crate::net::send(session.get(SEARCH).query(&[
        ("text", keyword),
        ("pageNo", &page_no),
        ("pageSize", &size),
        ("isCopyright", "1"),
        ("sort", "1"),
        ("searchSwitch", &switch),
    ]))
    .await
    .context("请求咪咕搜索失败")?
    .error_for_status()?
    .json()
    .await
    .context("咪咕搜索响应不是 JSON")?;
    let v = check_code(v).context("咪咕搜索失败")?;
    Ok(v.pointer("/songResultData/result")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(song_from_json).collect())
        .unwrap_or_default())
}

/// 搜索歌曲，跳过前 `offset` 条后返回最多 `limit` 条（按 id 去重）。
pub async fn search(
    session: &Session,
    keyword: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Song>> {
    let mut out: Vec<Song> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut page_no = offset / PAGE + 1;
    let mut skip = offset % PAGE;
    while out.len() < limit {
        let songs = page(session, keyword, page_no).await?;
        let got = songs.len();
        out.extend(
            songs
                .into_iter()
                .skip(skip)
                .filter(|s| seen.insert(s.id.clone())),
        );
        if got < PAGE {
            break;
        }
        page_no += 1;
        skip = 0;
    }
    out.truncate(limit);
    Ok(out)
}

/// 单曲详情（取链接口的 `data.song`）。
pub async fn song_detail(session: &Session, id: &str) -> Result<Song> {
    let data = super::resolve::listen(session, id)
        .await
        .with_context(|| format!("获取咪咕歌曲 {id} 失败"))?;
    data.get("song")
        .and_then(super::song_from_listen)
        .with_context(|| format!("咪咕歌曲 {id} 不存在"))
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::model::{Level, ResolveOptions};
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn migu_real() {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let s = Session::new(client);
        let songs = search(&s, "十一月的萧邦", 0, 25).await.unwrap();
        assert_eq!(songs.len(), 25);
        let next = search(&s, "十一月的萧邦", 25, 10).await.unwrap();
        assert!(next.iter().all(|n| songs.iter().all(|s| s.id != n.id)));
        let song = songs
            .iter()
            .find(|x| x.title.starts_with("一路向北"))
            .expect("应搜到一路向北");
        let opts = ResolveOptions {
            lossless_only: false,
            max_level: Level::Master,
        };
        let r = super::super::resolve::resolve(&s, song, opts)
            .await
            .unwrap();
        assert_eq!((r.level, r.probe.ext.as_str()), (Level::Hq, "mp3"));
        assert_eq!(r.probe.size, song.size_320mp3);
        let std = ResolveOptions {
            max_level: Level::Std,
            ..opts
        };
        let r = super::super::resolve::resolve(&s, song, std).await.unwrap();
        assert_eq!(r.level, Level::Std);
        let lossless = ResolveOptions {
            lossless_only: true,
            ..opts
        };
        assert!(
            super::super::resolve::resolve(&s, song, lossless)
                .await
                .is_none()
        );
        let lrc = super::super::lyric::lyric(&s, &song.id)
            .await
            .unwrap()
            .unwrap();
        assert!(lrc.contains("后视镜里的世界"));
        let d = song_detail(&s, &song.id).await.unwrap();
        assert_eq!((d.title.as_str(), d.interval), (song.title.as_str(), 296));
        assert!(
            song_detail(&s, "600902000000000000_60000000000")
                .await
                .is_err()
        );
    }
}
