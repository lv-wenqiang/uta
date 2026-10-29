//! 网易云歌单：详情与搜索。

use anyhow::{Context, Result};
use serde_json::Value;
use tracing::debug;

use super::Session;
use super::search::{SEARCH_PAGE, cloudsearch, details};
use crate::model::{Playlist, PlaylistHit};

const PLAYLIST: &str = "https://music.163.com/api/v6/playlist/detail";

/// 歌单：`v6/playlist/detail` 只给前 10 首完整信息，全部曲目从 `trackIds` 再查详情。
pub async fn playlist(session: &Session, id: &str) -> Result<Playlist> {
    let v = session
        .post_form(PLAYLIST, &[("id", id)])
        .await
        .with_context(|| format!("网易云歌单 {id} 不存在或不可见"))?;
    let pl = v
        .get("playlist")
        .filter(|p| !p.is_null())
        .with_context(|| format!("网易云歌单 {id} 不存在或不可见"))?;
    let ids: Vec<String> = pl
        .get("trackIds")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.get("id").and_then(Value::as_u64))
                .map(|i| i.to_string())
                .collect()
        })
        .unwrap_or_default();
    let name = pl
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(|| format!("playlist-{id}"), str::to_string);
    let songs = details(session, &ids).await?;
    debug!(id, ids = ids.len(), songs = songs.len(), "网易云歌单");
    Ok(Playlist {
        id: id.to_string(),
        name,
        songs,
    })
}

/// cloudsearch `type=1000` 结果 `result.playlists[]` 的一项。
fn hit_from_json(p: &Value) -> Option<PlaylistHit> {
    let n = |k: &str| p.get(k).and_then(Value::as_u64).unwrap_or(0);
    let s = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(|x| x.trim().to_string())
            .unwrap_or_default()
    };
    Some(PlaylistHit {
        id: p
            .get("id")
            .and_then(Value::as_u64)
            .filter(|&i| i > 0)?
            .to_string(),
        name: s(p.get("name")),
        creator: s(p.pointer("/creator/nickname")),
        song_num: n("trackCount"),
        play_count: n("playCount"),
    })
}

/// 按关键词搜索歌单。
pub async fn search(session: &Session, keyword: &str, limit: usize) -> Result<Vec<PlaylistHit>> {
    let result = cloudsearch(session, keyword, 1000, limit.clamp(1, SEARCH_PAGE), 0).await?;
    Ok(result
        .get("playlists")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(hit_from_json)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hit_from_search_item() {
        // 实测字段（2026-10-29，搜索"周杰伦" type=1000，节选）
        let p = json!({
            "id": 6792103822u64, "name": "周杰伦-Jay 『网易云精选』", "trackCount": 144,
            "playCount": 34233752, "creator": {"nickname": "Buradarrr"}
        });
        let h = hit_from_json(&p).unwrap();
        assert_eq!(
            (h.id.as_str(), h.creator.as_str(), h.song_num, h.play_count),
            ("6792103822", "Buradarrr", 144, 34233752)
        );
        assert!(hit_from_json(&json!({"name": "无 id"})).is_none());
    }
}
