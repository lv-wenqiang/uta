//! 网易云歌手：搜索、专辑列表、热门歌曲。

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::album::{album_id, album_singers};
use super::search::{SEARCH_PAGE, cloudsearch};
use super::{Session, date_from_ms, song_from_json};
use crate::model::{AlbumKind, AlbumOrder, ArtistAlbum, SingerHit, Song};

/// 歌手专辑分页大小（实测 limit=1000 一次返回 142 张）。
const ARTIST_ALBUM_PAGE: usize = 1000;
/// 歌手热门歌曲：接口固定返回 50 首（实测 2026-10-15，没有分页参数）。
pub const TOP_SONGS_MAX: usize = 50;

/// 搜索歌手。
pub async fn search_singers(
    session: &Session,
    keyword: &str,
    limit: usize,
) -> Result<Vec<SingerHit>> {
    let result = cloudsearch(session, keyword, 100, limit.clamp(1, SEARCH_PAGE), 0).await?;
    Ok(result
        .get("artists")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some(SingerHit {
                id: album_id(a)?,
                name: a
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                album_num: a.get("albumSize").and_then(Value::as_u64).unwrap_or(0),
                song_num: a.get("musicSize").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect())
}

/// 专辑类型：实测 `type` 为 专辑 / Single / EP，`subType` 为 录音室版 / 现场版 / 伴奏版 等。
fn album_kind(ty: &str, sub: &str) -> AlbumKind {
    if sub.contains("现场") {
        return AlbumKind::Live;
    }
    match ty.trim() {
        "Single" => AlbumKind::Single,
        t if t.starts_with("EP") => AlbumKind::Ep,
        "专辑" if sub.is_empty() || sub.contains("录音室") => AlbumKind::Studio,
        _ => AlbumKind::Other,
    }
}

fn artist_album(a: &Value) -> Option<ArtistAlbum> {
    let s = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let (ty, sub) = (s("type"), s("subType"));
    Some(ArtistAlbum {
        id: album_id(a)?,
        name: s("name"),
        singer: album_singers(a).join(", "),
        kind: album_kind(&ty, &sub),
        album_type: if sub.is_empty() {
            ty
        } else {
            format!("{ty}·{sub}")
        },
        publish_date: date_from_ms(a.get("publishTime").and_then(Value::as_i64).unwrap_or(0)),
        song_num: a.get("size").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// 歌手的全部专辑（`/api/artist/albums/{id}`，按 `more` 翻页）。
///
/// 接口只有一种顺序（实测按发行时间从新到旧）；`--order hot` 时保持接口顺序并提示。
pub async fn artist_albums(
    session: &Session,
    id: &str,
    order: AlbumOrder,
) -> Result<Vec<ArtistAlbum>> {
    if order == AlbumOrder::Hot {
        eprintln!("提示：网易云的歌手专辑没有热度排序，按发行时间列出");
    }
    let mut all: Vec<ArtistAlbum> = Vec::new();
    let mut offset = 0;
    for _ in 0..20 {
        let v = session
            .get_json(&format!(
                "https://music.163.com/api/artist/albums/{id}?limit={ARTIST_ALBUM_PAGE}&offset={offset}"
            ))
            .await
            // 实测不存在的歌手：code=404，hotAlbums=null
            .with_context(|| format!("网易云歌手 {id} 不存在"))?;
        let page: Vec<ArtistAlbum> = v
            .get("hotAlbums")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(artist_album).collect())
            .unwrap_or_default();
        let got = page.len();
        all.extend(page);
        if got == 0 || !v.get("more").and_then(Value::as_bool).unwrap_or(false) {
            break;
        }
        offset += got;
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|a| seen.insert(a.id.clone()));
    if all.is_empty() {
        bail!("网易云歌手 {id} 没有专辑");
    }
    Ok(all)
}

/// 歌手热门歌曲（`/api/artist/top/song`，与网页「热门 50 单曲」一致），最多 [`TOP_SONGS_MAX`] 首。
pub async fn artist_top_songs(session: &Session, id: &str) -> Result<Vec<Song>> {
    let v = session
        .get_json(&format!(
            "https://music.163.com/api/artist/top/song?id={id}"
        ))
        .await
        // 实测不存在的歌手：code=404
        .with_context(|| format!("网易云歌手 {id} 不存在"))?;
    Ok(v.get("songs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(song_from_json).collect())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds() {
        assert_eq!(album_kind("专辑", "录音室版"), AlbumKind::Studio);
        assert_eq!(album_kind("专辑", "现场版"), AlbumKind::Live);
        assert_eq!(album_kind("Single", "录音室版"), AlbumKind::Single);
        assert_eq!(album_kind("Single", "现场版"), AlbumKind::Live);
        assert_eq!(album_kind("EP/Single", "录音室版"), AlbumKind::Ep);
        assert_eq!(album_kind("专辑", "伴奏版"), AlbumKind::Other);
    }

    #[test]
    fn parse_artist_album() {
        // 实测字段（2026-10-09，田馥甄 artist/albums 第一张，节选）
        let a = json!({"id": 399723430, "name": "要去什么地方", "size": 10, "type": "专辑",
            "subType": "录音室版", "publishTime": 1790179200000i64,
            "artist": {"name": "田馥甄"}, "artists": [{"name": "田馥甄"}]});
        let x = artist_album(&a).unwrap();
        assert_eq!(
            (x.id.as_str(), x.name.as_str(), x.singer.as_str()),
            ("399723430", "要去什么地方", "田馥甄")
        );
        assert_eq!(
            (x.kind, x.album_type.as_str(), x.song_num),
            (AlbumKind::Studio, "专辑·录音室版", 10)
        );
        assert_eq!(x.publish_date, "2026-09-24");
        assert!(artist_album(&json!({"name": "无 id"})).is_none());
    }
}
