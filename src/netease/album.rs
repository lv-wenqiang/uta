//! 网易云专辑：搜索与详情。

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::search::{SEARCH_PAGE, cloudsearch};
use super::{Session, date_from_ms, names, song_from_json};
use crate::model::{Album, AlbumHit, Song, tracks_for};

/// 专辑的歌手：`artists[]`，没有则 `artist.name`。
pub(super) fn album_singers(a: &Value) -> Vec<String> {
    let list = names(a.get("artists"));
    if !list.is_empty() {
        return list;
    }
    a.pointer("/artist/name")
        .and_then(Value::as_str)
        .map(|n| vec![n.trim().to_string()])
        .unwrap_or_default()
}

pub(super) fn album_id(a: &Value) -> Option<String> {
    a.get("id")
        .and_then(Value::as_u64)
        .filter(|&i| i > 0)
        .map(|i| i.to_string())
}

/// 搜索专辑。
pub async fn search_albums(
    session: &Session,
    keyword: &str,
    limit: usize,
) -> Result<Vec<AlbumHit>> {
    let result = cloudsearch(session, keyword, 10, limit.clamp(1, SEARCH_PAGE), 0).await?;
    Ok(result
        .get("albums")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some(AlbumHit {
                id: album_id(a)?,
                name: a
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                singer: album_singers(a).join(", "),
                song_num: a.get("size").and_then(Value::as_u64).unwrap_or(0),
                publish_date: date_from_ms(
                    a.get("publishTime").and_then(Value::as_i64).unwrap_or(0),
                ),
            })
        })
        .collect())
}

/// 专辑详情与曲目（`/api/v1/album/{id}`）；曲序按列表位置，`cd`（"01"）多碟时写碟号。
pub async fn album(session: &Session, id: &str) -> Result<Album> {
    let v = session
        .get_json(&format!("https://music.163.com/api/v1/album/{id}"))
        .await
        // 实测不存在的专辑：{"resourceState":false,"code":404}
        .with_context(|| format!("网易云专辑 {id} 不存在"))?;
    let info = v.get("album").cloned().unwrap_or(Value::Null);
    let list = v
        .get("songs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut songs: Vec<Song> = Vec::new();
    let mut cds: Vec<u32> = Vec::new();
    for item in &list {
        if let Some(s) = song_from_json(item) {
            let cd = item
                .get("cd")
                .and_then(Value::as_str)
                .and_then(|c| c.trim().parse::<u32>().ok())
                .unwrap_or(1);
            cds.push(cd.saturating_sub(1));
            songs.push(s);
        }
    }
    if songs.is_empty() {
        bail!("专辑没有可用曲目");
    }
    for (s, t) in songs.iter_mut().zip(tracks_for(&cds)) {
        s.track = Some(t);
    }
    let mut name = info
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut singers = album_singers(&info);
    if name.is_empty() {
        name = songs[0].album.clone();
    }
    if singers.is_empty() {
        singers = songs[0].singers.clone();
    }
    Ok(Album {
        id: id.to_string(),
        name,
        singers,
        publish_date: date_from_ms(info.get("publishTime").and_then(Value::as_i64).unwrap_or(0)),
        songs,
    })
}
