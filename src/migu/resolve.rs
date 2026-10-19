//! 咪咕取下载直链：官方 H5 `listen-url` 接口（实测 2026-10-19）。
//!
//! 不论请求哪一档，免登录都只返回 PQ（MP3 128k）链接；把路径中的 `MP3_128_16_Stero`
//! 换成 `MP3_320_16_Stero` 即是 320k 文件。320k 不存在时退回 128k。拿不到无损，`--lossless` 直接放弃。

use anyhow::{Context, Result};
use serde_json::Value;
use tracing::debug;

use super::{Session, parse_body, split_id};
use crate::model::{Level, ProviderCheck, ResolveOptions, Resolved, Song, check_provider};
use crate::probe::{ProbeResult, accept};

const LISTEN_URL: &str = "https://c.musicapp.migu.cn/strategy/listen-url/h5/v2.4";
const SEG_128: &str = "/MP3_128_16_Stero/";
const SEG_320: &str = "/MP3_320_16_Stero/";

/// 请求 `listen-url`，返回 `data` 节点（含 `url`、`lrcUrl`、`song`）。
/// contentId 与 copyrightId 缺一不可（只给一个时返回"歌曲下线"）。
pub(super) async fn listen(session: &Session, id: &str) -> Result<Value> {
    let (content, copyright) = split_id(id).with_context(|| format!("不是咪咕歌曲 id：{id}"))?;
    let resp = crate::net::send(
        session
            .get(LISTEN_URL)
            .header("birth", "h5page")
            .header("signature", "1")
            .query(&[
                ("contentId", content),
                ("copyrightId", copyright),
                ("resourceType", "2"),
                ("netType", "01"),
                ("toneFlag", "HQ"),
                ("scene", ""),
                ("lowerQualityContentId", content),
            ]),
    )
    .await
    .context("请求咪咕取链接口失败")?
    .error_for_status()?;
    let body = resp.bytes().await.context("读取咪咕响应失败")?;
    let v = parse_body(&body)?;
    v.get("data")
        .filter(|d| d.is_object())
        .cloned()
        .context("咪咕取链接口没有 data")
}

/// 128k 链接对应的 320k 链接；不是 128k 链接返回 None。
fn upgrade_320(url: &str) -> Option<String> {
    url.contains(SEG_128)
        .then(|| url.replacen(SEG_128, SEG_320, 1))
}

fn resolved(label: &str, level: Level, probe: ProbeResult) -> Resolved {
    Resolved {
        via: "官方",
        quality: label.to_string(),
        level,
        probe,
        // 实测咪咕 CDN 不校验 Referer
        referer: None,
        fallback: None,
    }
}

/// 解析一首歌的下载直链（最高 MP3 320k）。
pub async fn resolve(session: &Session, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
    if opts.lossless_only {
        debug!(id = %song.id, "咪咕免登录拿不到无损，--lossless 下跳过");
        return None;
    }
    let data = match listen(session, &song.id).await {
        Ok(d) => d,
        Err(e) => {
            debug!(id = %song.id, "咪咕取链失败: {e:#}");
            return None;
        }
    };
    let url = data
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http"))?;
    if opts.max_level >= Level::Hq
        && let Some(u320) = upgrade_320(url)
    {
        match accept(&session.client, song, &u320, false).await {
            Some(p) => return Some(resolved("HQ 320k", Level::Hq, p)),
            None => debug!(id = %song.id, "咪咕 320k 链接不可用，退回 128k"),
        }
    }
    let p = accept(&session.client, song, url, false).await?;
    let (label, level) = if url.contains(SEG_320) {
        ("HQ 320k", Level::Hq)
    } else {
        ("标准 128k", Level::Std)
    };
    (level <= opts.max_level).then(|| resolved(label, level, p))
}

/// 检查取链接口（`uta doctor`）。
pub async fn check(session: &Session, song: &Song) -> Vec<ProviderCheck> {
    let opts = ResolveOptions {
        lossless_only: false,
        max_level: Level::Master,
    };
    vec![check_provider("官方", true, resolve(session, song, opts)).await]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_320() {
        let u = "https://freetyst.nf.migu.cn/public/x/%E6%A0%87%E6%B8%85%E9%AB%98%E6%B8%85/MP3_128_16_Stero/60054701958155139.mp3?channelid=02";
        assert_eq!(
            upgrade_320(u).unwrap(),
            "https://freetyst.nf.migu.cn/public/x/%E6%A0%87%E6%B8%85%E9%AB%98%E6%B8%85/MP3_320_16_Stero/60054701958155139.mp3?channelid=02"
        );
        assert_eq!(upgrade_320("https://x/MP3_320_16_Stero/1.mp3"), None);
        // 只换路径段，不碰同名的查询参数
        assert_eq!(upgrade_320("https://x/1.mp3?f=MP3_128_16_Stero"), None);
    }
}
