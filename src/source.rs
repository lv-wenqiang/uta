//! 按音源分发：搜索、取直链、歌词。各音源的具体协议在各自模块（`qq/` 等）中。
//!
//! 用枚举分发而不是 trait object：音源数量少且固定，async fn 不需要 `async-trait`。

use anyhow::Result;

use crate::config::Config;
use crate::model::{ResolveOptions, Resolved, Song, SourceKind};
use crate::qq;

/// 一次运行共享的全部音源上下文。
pub struct Sources {
    /// 接口请求用的客户端（连接 5s、总计 15s），封面下载也用它
    pub client: reqwest::Client,
    pub qq: qq::Session,
}

impl Sources {
    pub fn new(client: reqwest::Client, config: Config) -> Self {
        Self {
            qq: qq::Session::new(client.clone(), config),
            client,
        }
    }

    /// 搜索歌曲，最多 `limit` 条。
    pub async fn search(&self, kind: SourceKind, keyword: &str, limit: usize) -> Result<Vec<Song>> {
        match kind {
            SourceKind::Qq => qq::search::search(&self.qq, keyword, limit).await,
            SourceKind::Netease => anyhow::bail!("网易云音乐尚未支持"),
        }
    }

    /// 解析下载直链；拿不到返回 None。
    pub async fn resolve(&self, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
        match song.source {
            SourceKind::Qq => qq::resolve::resolve(&self.qq, song, opts).await,
            SourceKind::Netease => None,
        }
    }

    /// 取歌词（已清理的 LRC）；没有歌词返回 `Ok(None)`。
    pub async fn lyric(&self, song: &Song) -> Result<Option<String>> {
        match song.source {
            SourceKind::Qq => qq::lyric::fetch(&self.client, &song.id).await,
            SourceKind::Netease => Ok(None),
        }
    }
}
