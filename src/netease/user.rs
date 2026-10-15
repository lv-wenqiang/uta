//! 网易云用户的公开歌单。

use anyhow::{Context, Result};
use serde_json::Value;

use super::Session;
use crate::model::{UserPlaylist, UserPlaylists};

/// 用户歌单分页大小。
const USER_PLAYLIST_PAGE: usize = 100;

/// 解析 `/api/user/playlist` 的一页：(用户昵称, 歌单)。
/// 创建者不是该用户的是收藏的歌单；昵称取自用户自己创建的歌单。
pub fn parse_user_playlists(uid: &str, v: &Value) -> (Option<String>, Vec<UserPlaylist>) {
    let mut nick = None;
    let lists = v
        .get("playlist")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let id = p.get("id").and_then(Value::as_u64)?;
                    let creator = p.get("creator");
                    let own = creator
                        .and_then(|c| c.get("userId"))
                        .and_then(Value::as_u64)
                        .is_some_and(|c| c.to_string() == uid);
                    if own && nick.is_none() {
                        nick = creator
                            .and_then(|c| c.get("nickname"))
                            .and_then(Value::as_str)
                            .map(|n| n.trim().to_string())
                            .filter(|n| !n.is_empty());
                    }
                    Some(UserPlaylist {
                        id: id.to_string(),
                        name: p
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string(),
                        count: p.get("trackCount").and_then(Value::as_u64).unwrap_or(0),
                        subscribed: !own,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (nick, lists)
}

/// 用户的公开歌单（创建的 + 收藏的，按 `more` 翻页）。
/// 「喜欢的音乐」默认公开，排在第一个。实测不存在的用户返回空列表。
pub async fn user_playlists(session: &Session, uid: &str) -> Result<UserPlaylists> {
    let mut nick = None;
    let mut all: Vec<UserPlaylist> = Vec::new();
    let mut offset = 0;
    for _ in 0..50 {
        let v = session
            .get_json(&format!(
                "https://music.163.com/api/user/playlist?uid={uid}&limit={USER_PLAYLIST_PAGE}&offset={offset}"
            ))
            .await
            .with_context(|| format!("获取网易云用户 {uid} 的歌单失败"))?;
        let (n, page) = parse_user_playlists(uid, &v);
        nick = nick.or(n);
        let got = page.len();
        all.extend(page);
        if got == 0 || !v.get("more").and_then(Value::as_bool).unwrap_or(false) {
            break;
        }
        offset += got;
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|p| seen.insert(p.id.clone()));
    Ok(UserPlaylists {
        uid: uid.to_string(),
        nick,
        lists: all,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_playlist_page() {
        let v = json!({"code": 200, "more": false, "playlist": [
            {"id": 24381616, "name": "binaryify喜欢的音乐", "trackCount": 1267,
             "creator": {"userId": 32953014, "nickname": "binaryify"}},
            {"id": 3778678, "name": " 热歌榜 ", "trackCount": 200,
             "creator": {"userId": 1, "nickname": "网易云音乐"}},
            {"name": "无 id"}
        ]});
        let (nick, lists) = parse_user_playlists("32953014", &v);
        assert_eq!(nick.as_deref(), Some("binaryify"));
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0].id, "24381616");
        assert!(!lists[0].subscribed);
        assert_eq!(lists[1].name, "热歌榜");
        assert!(lists[1].subscribed);
        assert_eq!(lists[1].count, 200);
        assert_eq!(parse_user_playlists("1", &json!({})).1.len(), 0);
    }
}
