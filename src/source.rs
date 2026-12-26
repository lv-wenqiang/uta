//! 按音源分发：搜索、取直链、歌词、单曲、歌单、专辑、歌手。各音源的具体协议在各自模块（`qq/`、`netease/`、`migu/`）中。
//! 咪咕只支持搜索、单曲 id、取链和歌词，其他入口返回错误。
//!
//! 用枚举分发而不是 trait object：音源数量少且固定，async fn 不需要 `async-trait`。

use anyhow::{Context, Result};
use tracing::debug;

use crate::config::Config;
use crate::model::{
    Album, AlbumHit, AlbumOrder, ArtistAlbum, Chart, Playlist, PlaylistHit, ResolveOptions,
    Resolved, SingerHit, Song, SourceKind, UserPlaylists,
};
use crate::{migu, netease, qq};

/// 一次运行共享的全部音源上下文。
pub struct Sources {
    /// 接口请求用的客户端（连接 5s、总计 15s），封面下载也用它
    pub client: reqwest::Client,
    pub qq: qq::Session,
    pub netease: netease::Session,
    pub migu: migu::Session,
    /// 下载客户端也用这个代理设置
    pub proxy: crate::net::ProxySetting,
}

/// 专辑标识。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlbumKey {
    Qq(qq::album::AlbumRef),
    Netease(String),
}

impl AlbumKey {
    /// 从搜索结果 / 歌手专辑列表中的 id 构造。
    pub fn from_id(kind: SourceKind, id: &str) -> AlbumKey {
        match kind {
            SourceKind::Qq => AlbumKey::Qq(qq::album::AlbumRef::Mid(id.to_string())),
            SourceKind::Netease | SourceKind::Migu => AlbumKey::Netease(id.to_string()),
        }
    }
}

/// 补链用的搜索词与条数：先"歌名 歌手"，有专辑名时再加"歌名 歌手 专辑"。
fn fallback_queries(song: &Song) -> Vec<(String, usize)> {
    let base = match song.singers.first() {
        Some(s) => format!("{} {s}", song.title),
        None => song.title.clone(),
    };
    let mut queries = vec![(base.clone(), 5)];
    if !song.album.is_empty() && song.album != song.title {
        queries.push((format!("{base} {}", song.album), 15));
    }
    queries
}

/// 只做搜索下载的音源用在其他入口时的错误。
fn only_search(kind: SourceKind) -> anyhow::Error {
    anyhow::anyhow!(
        "{} 只支持搜索下载（uta search / uta get -s {kind}）",
        kind.label()
    )
}

/// 歌单 / 专辑 / 歌手等入口：只做搜索下载的音源（咪咕）直接报错。
pub fn ensure_full_featured(kind: SourceKind) -> Result<()> {
    match kind {
        SourceKind::Migu => Err(only_search(kind)),
        SourceKind::Qq | SourceKind::Netease => Ok(()),
    }
}

/// 链接属于哪个音源；不是已知音源的链接返回 None。
pub fn detect(input: &str) -> Option<SourceKind> {
    let input = input.trim();
    if !input.contains("://") {
        None
    } else if qq::is_qq_host(input) {
        Some(SourceKind::Qq)
    } else if netease::is_netease_host(input) {
        Some(SourceKind::Netease)
    } else {
        None
    }
}

/// 专辑链接或 id（QQ：albummid / 数字 albumID；网易：数字 id）；不是则返回 None。
pub fn parse_album(kind: SourceKind, input: &str) -> Option<AlbumKey> {
    match kind {
        SourceKind::Qq => qq::album::parse_link(input)
            .or_else(|| qq::album::parse_mid_arg(input))
            .map(AlbumKey::Qq),
        SourceKind::Netease => netease::parse_link(input, "album")
            .or_else(|| netease::parse_id_arg(input))
            .map(AlbumKey::Netease),
        SourceKind::Migu => None,
    }
}

/// 歌手链接或 id（QQ：14 位 singermid；网易：数字 id）；不是则返回 None。
pub fn parse_singer(kind: SourceKind, input: &str) -> Option<String> {
    match kind {
        SourceKind::Qq => {
            qq::artist::parse_link(input).or_else(|| qq::artist::parse_mid_arg(input))
        }
        SourceKind::Netease => {
            netease::parse_link(input, "artist").or_else(|| netease::parse_id_arg(input))
        }
        SourceKind::Migu => None,
    }
}

impl Sources {
    pub fn new(
        client: reqwest::Client,
        config: &Config,
        proxy: crate::net::ProxySetting,
        breakers: std::sync::Arc<crate::breaker::Breakers>,
    ) -> Self {
        Self {
            proxy,
            qq: qq::Session::new(client.clone(), config.qq()).with_breakers(breakers.clone()),
            netease: netease::Session::new(client.clone(), config.netease.clone())
                .with_breakers(breakers),
            migu: migu::Session::new(client.clone()),
            client,
        }
    }

    /// 搜索歌曲，跳过前 `offset` 条后最多取 `limit` 条。
    pub async fn search(
        &self,
        kind: SourceKind,
        keyword: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Song>> {
        match kind {
            SourceKind::Qq => qq::search::search(&self.qq, keyword, offset, limit).await,
            SourceKind::Netease => {
                netease::search::search(&self.netease, keyword, offset, limit).await
            }
            SourceKind::Migu => migu::search::search(&self.migu, keyword, offset, limit).await,
        }
    }

    /// 解析下载直链；拿不到返回 None。
    pub async fn resolve(&self, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
        match song.source {
            SourceKind::Qq => qq::resolve::resolve(&self.qq, song, opts).await,
            SourceKind::Netease => netease::resolve::resolve(&self.netease, song, opts).await,
            SourceKind::Migu => migu::resolve::resolve(&self.migu, song, opts).await,
        }
    }

    /// 本音源拿不到链接时，到其他音源找同一首歌补链接。
    ///
    /// 先搜"歌名 歌手"（前 5 条）；没有匹配且有专辑名时再搜"歌名 歌手 专辑"（前 15 条）——
    /// 实测单字歌名（如《田》）只搜歌名 + 歌手时被淹没，加上专辑名后排第 8。
    /// 用与合并搜索相同的判定（歌名、第一歌手一致，时长相差 ≤5s），避免补成别的版本；
    /// 每次搜索最多试前 2 个匹配。返回的链接带 `fallback` 标记，歌曲信息仍用原来的。
    /// 咪咕不参与（既不被补，也不做补链来源）。
    pub async fn resolve_fallback(&self, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
        if !song.source.fallback_enabled() {
            return None;
        }
        let queries = fallback_queries(song);
        for kind in SourceKind::ALL
            .into_iter()
            .filter(|&k| k != song.source && k.fallback_enabled())
        {
            for (query, limit) in &queries {
                let hits = match self.search(kind, query, 0, *limit).await {
                    Ok(h) => h,
                    Err(e) => {
                        debug!(id = %song.id, %kind, query, "补链搜索失败: {e:#}");
                        break;
                    }
                };
                let matches: Vec<&Song> = hits
                    .iter()
                    .filter(|c| crate::merge::same_song(song, c))
                    .take(2)
                    .collect();
                debug!(id = %song.id, %kind, query, hits = hits.len(), matches = matches.len(), "补链搜索");
                if matches.is_empty() {
                    continue;
                }
                for cand in matches {
                    if let Some(mut r) = self.resolve(cand, opts).await {
                        debug!(id = %song.id, %kind, other = %cand.id, "已从其他音源补上链接");
                        r.fallback = Some(kind);
                        return Some(r);
                    }
                }
                // 找到了同一首但对方也拿不到链接，不必再换搜索词
                break;
            }
        }
        None
    }

    /// 取歌词（已清理的 LRC）；没有歌词返回 `Ok(None)`。
    pub async fn lyric(&self, song: &Song) -> Result<Option<String>> {
        match song.source {
            SourceKind::Qq => qq::lyric::fetch(&self.qq, &song.id).await,
            SourceKind::Netease => netease::lyric::lyric(&self.netease, &song.id).await,
            SourceKind::Migu => migu::lyric::lyric(&self.migu, &song.id).await,
        }
    }

    /// 单曲：id 或链接（含短链）；咪咕只认搜索结果里的 id（`contentId_copyrightId`）。
    pub async fn song(&self, kind: SourceKind, input: &str) -> Result<Song> {
        match kind {
            SourceKind::Qq => {
                let r = qq::song::resolve_ref(&self.qq, input).await?;
                qq::search::song_detail(&self.qq, &r).await
            }
            SourceKind::Netease => {
                let id = netease::resolve_id(&self.netease, input, "song").await?;
                netease::search::song_detail(&self.netease, &id).await
            }
            SourceKind::Migu => migu::search::song_detail(&self.migu, input.trim()).await,
        }
    }

    /// 歌单：输入为歌单 id 或链接（含短链）。
    pub async fn playlist(&self, kind: SourceKind, input: &str) -> Result<Playlist> {
        match kind {
            SourceKind::Qq => {
                let id = qq::playlist::resolve_id(&self.qq, input).await?;
                qq::playlist::fetch(&self.qq, &id).await
            }
            SourceKind::Netease => {
                let id = netease::resolve_id(&self.netease, input, "playlist").await?;
                netease::playlist::playlist(&self.netease, &id).await
            }
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    /// 按关键词搜索歌单。
    pub async fn search_playlists(
        &self,
        kind: SourceKind,
        keyword: &str,
        limit: usize,
    ) -> Result<Vec<PlaylistHit>> {
        match kind {
            SourceKind::Qq => qq::playlist::search(&self.qq, keyword, limit).await,
            SourceKind::Netease => netease::playlist::search(&self.netease, keyword, limit).await,
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    /// 排行榜列表。
    pub async fn charts(&self, kind: SourceKind) -> Result<Vec<Chart>> {
        match kind {
            SourceKind::Qq => qq::toplist::list(&self.qq).await,
            SourceKind::Netease => netease::toplist::toplist(&self.netease).await,
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    /// 排行榜曲目。网易榜单即歌单。
    pub async fn chart_songs(&self, kind: SourceKind, id: &str) -> Result<Playlist> {
        match kind {
            SourceKind::Qq => qq::toplist::songs(&self.qq, id).await,
            SourceKind::Netease => netease::playlist::playlist(&self.netease, id).await,
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    pub async fn search_albums(
        &self,
        kind: SourceKind,
        keyword: &str,
        limit: usize,
    ) -> Result<Vec<AlbumHit>> {
        match kind {
            SourceKind::Qq => qq::album::search(&self.qq, keyword, limit).await,
            SourceKind::Netease => {
                netease::album::search_albums(&self.netease, keyword, limit).await
            }
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    pub async fn album(&self, key: &AlbumKey) -> Result<Album> {
        match key {
            AlbumKey::Qq(r) => qq::album::fetch(&self.qq, r).await,
            AlbumKey::Netease(id) => netease::album::album(&self.netease, id).await,
        }
    }

    /// 只取专辑曲目列表（带曲序），避免 QQ 额外请求一次专辑详情。
    pub async fn album_songs(&self, key: &AlbumKey) -> Result<Vec<Song>> {
        match key {
            AlbumKey::Qq(r) => qq::album::fetch_songs(&self.qq, r)
                .await
                .map(|(_, songs)| songs),
            AlbumKey::Netease(id) => netease::album::album(&self.netease, id)
                .await
                .map(|a| a.songs),
        }
    }

    pub async fn search_singers(
        &self,
        kind: SourceKind,
        keyword: &str,
        limit: usize,
    ) -> Result<Vec<SingerHit>> {
        match kind {
            SourceKind::Qq => qq::artist::search(&self.qq, keyword, limit).await,
            SourceKind::Netease => {
                netease::artist::search_singers(&self.netease, keyword, limit).await
            }
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    pub async fn artist_albums(
        &self,
        kind: SourceKind,
        id: &str,
        order: AlbumOrder,
    ) -> Result<Vec<ArtistAlbum>> {
        match kind {
            SourceKind::Qq => qq::artist::albums(&self.qq, id, order).await,
            SourceKind::Netease => netease::artist::artist_albums(&self.netease, id, order)
                .await
                .context("获取网易云歌手专辑失败"),
            SourceKind::Migu => Err(only_search(kind)),
        }
    }
    /// 歌手热门歌曲前 `limit` 首（网易云接口最多 50 首）。
    pub async fn artist_top_songs(
        &self,
        kind: SourceKind,
        id: &str,
        limit: usize,
    ) -> Result<Vec<Song>> {
        match kind {
            SourceKind::Qq => qq::artist::top_songs(&self.qq, id, limit).await,
            SourceKind::Netease => {
                let mut songs = netease::artist::artist_top_songs(&self.netease, id).await?;
                songs.truncate(limit);
                Ok(songs)
            }
            SourceKind::Migu => Err(only_search(kind)),
        }
    }

    /// 用户的公开歌单：输入为用户 id 或主页链接。
    pub async fn user_playlists(&self, kind: SourceKind, input: &str) -> Result<UserPlaylists> {
        match kind {
            SourceKind::Qq => {
                let uin = qq::user::resolve_uin(&self.qq, input).await?;
                qq::user::playlists(&self.qq, &uin).await
            }
            SourceKind::Netease => {
                let uid = netease::resolve_id(&self.netease, input, "user").await?;
                netease::user::user_playlists(&self.netease, &uid).await
            }
            SourceKind::Migu => Err(only_search(kind)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_query_list() {
        let song = |title: &str, singers: &[&str], album: &str| Song {
            title: title.into(),
            singers: singers.iter().map(|s| s.to_string()).collect(),
            album: album.into(),
            ..Song::default()
        };
        assert_eq!(
            fallback_queries(&song("田", &["田馥甄"], "无人知晓")),
            [
                ("田 田馥甄".to_string(), 5),
                ("田 田馥甄 无人知晓".to_string(), 15)
            ]
        );
        // 单曲专辑与歌名相同、没有专辑、没有歌手
        assert_eq!(
            fallback_queries(&song("一二三", &["田馥甄"], "一二三")).len(),
            1
        );
        assert_eq!(fallback_queries(&song("x", &["y"], "")).len(), 1);
        assert_eq!(fallback_queries(&song("x", &[], ""))[0].0, "x");
    }

    #[test]
    fn detect_and_parse() {
        assert_eq!(
            detect("https://y.qq.com/n/ryqq/songDetail/x"),
            Some(SourceKind::Qq)
        );
        assert_eq!(
            detect("https://music.163.com/#/song?id=1"),
            Some(SourceKind::Netease)
        );
        assert_eq!(detect("https://163cn.tv/x"), Some(SourceKind::Netease));
        assert_eq!(detect("1481929839"), None);
        assert_eq!(detect("https://example.com/"), None);
        assert_eq!(
            parse_album(
                SourceKind::Netease,
                "https://music.163.com/#/album?id=95902047"
            ),
            Some(AlbumKey::Netease("95902047".into()))
        );
        assert_eq!(
            parse_album(SourceKind::Netease, "95902047"),
            Some(AlbumKey::Netease("95902047".into()))
        );
        assert_eq!(parse_album(SourceKind::Netease, "无人知晓"), None);
        assert!(matches!(
            parse_album(SourceKind::Qq, "0024bjiL2aocxT"),
            Some(AlbumKey::Qq(_))
        ));
        assert_eq!(
            parse_singer(SourceKind::Netease, "9548").as_deref(),
            Some("9548")
        );
        assert_eq!(
            parse_singer(SourceKind::Qq, "0025NhlN2yWrP4").as_deref(),
            Some("0025NhlN2yWrP4")
        );
        assert_eq!(parse_singer(SourceKind::Qq, "9548"), None);
        assert_eq!(
            AlbumKey::from_id(SourceKind::Netease, "1"),
            AlbumKey::Netease("1".into())
        );
    }
}
