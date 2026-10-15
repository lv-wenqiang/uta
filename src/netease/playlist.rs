//! 网易云歌单。

use anyhow::{Context, Result};
use serde_json::Value;
use tracing::debug;

use super::Session;
use super::search::details;
use crate::model::Playlist;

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
