//! 网易云取下载直链：无 key 的第三方优先（接口见 `third_party.rs`），官方 eapi `player/url/v1` 兜底。
//!
//! 实测 2026-10-09：官方接口免登录时，付费歌（fee=1）返回 code=-110 无链接，
//! 免费歌（fee=0/8）最高给 exhigh（MP3 320k）。第三方对付费歌也能给出无损及以上，
//! 链接都是网易官方 CDN（m*.music.126.net），支持 Range/ETag。
//! 第三方接口上游被风控，或重试后仍超时 / 连不上时熔断，一段时间内不再请求（跨运行缓存，见 `breaker`）。

use rand::RngExt;
use serde_json::{Value, json};
use tracing::debug;

use super::Session;
use super::crypto::eapi_params;
use super::third_party::{PROVIDERS, Provider, Reply, normalize_level};
use crate::breaker;
use crate::model::{Level, ProviderCheck, ResolveOptions, Resolved, Song, check_provider};
use crate::probe::{ProbeResult, accept};

const PLAYER_URL: &str = "https://interface3.music.163.com/eapi/song/enhance/player/url/v1";

/// 网易品质档：(接口 level, 说明, 档位)。
const LEVELS: &[(&str, &str, Level)] = &[
    ("jymaster", "超清母带", Level::Master),
    ("sky", "沉浸环绕声", Level::Atmos),
    ("dolby", "杜比全景声", Level::Atmos),
    ("jyeffect", "高清臻音", Level::Hires),
    ("hires", "Hi-Res", Level::Hires),
    ("lossless", "无损", Level::Sq),
    ("exhigh", "极高 320k", Level::Hq),
    ("higher", "较高 192k", Level::Std),
    ("standard", "标准", Level::Std),
];

/// 第三方依次尝试的档位（从高到低）。不请求 dolby：实测是 mp4 封装的杜比音轨，通用播放器支持差。
const THIRD_PARTY_TRY: &[&str] = &[
    "jymaster", "sky", "jyeffect", "hires", "lossless", "exhigh", "standard",
];

/// 熔断原因。
const BROKEN_VERIFY: &str = "上游需要验证（被风控）";
const BROKEN_UNREACHABLE: &str = "重试后仍超时或连不上";

/// 第三方拿到这些格式时视为足够，不再走官方接口。
const SUFFICIENT_EXTS: &[&str] = &["flac"];

fn level_info(level: &str) -> Option<(&'static str, Level)> {
    LEVELS
        .iter()
        .find(|(l, ..)| *l == level)
        .map(|&(_, label, lv)| (label, lv))
}

fn resolved(via: &'static str, label: &str, level: Level, probe: ProbeResult) -> Resolved {
    Resolved {
        via,
        quality: label.to_string(),
        level,
        probe,
        // 实测网易 CDN 不校验 Referer
        referer: None,
        fallback: None,
    }
}

async fn via_provider(
    session: &Session,
    p: &Provider,
    song: &Song,
    max_level: Level,
) -> Option<Resolved> {
    let base = p.base(&session.config);
    let mut tried_got = std::collections::HashSet::new();
    // 自动降档的接口返回过的最高档：更高的请求档不必再问
    let mut ceiling = max_level;
    for &want in THIRD_PARTY_TRY.iter() {
        if level_info(want).is_none_or(|(_, lv)| lv > ceiling) {
            continue;
        }
        if session.broken_reason(p.name).is_some() {
            return None;
        }
        let req = p.request(&session.client, base, &song.id, want);
        let (status, v) = match crate::net::send(req).await {
            Ok(r) => {
                let status = r.status().as_u16();
                match r.json::<Value>().await {
                    Ok(v) => (status, v),
                    Err(e) => {
                        debug!(id = %song.id, via = p.name, "响应不是 JSON: {e}");
                        return None;
                    }
                }
            }
            Err(e) => {
                debug!(id = %song.id, via = p.name, "请求失败: {e}");
                // 重试后仍超时 / 连不上：接口多半整体不可用，别让后面每首歌再等一轮
                if e.is_timeout() || e.is_connect() {
                    session.mark_broken(p.name, BROKEN_UNREACHABLE, breaker::TTL_UNREACHABLE);
                }
                return None;
            }
        };
        let (url, raw) = match p.parse(status, &v) {
            Reply::Got(u, g) => (u, g),
            Reply::Lower => {
                debug!(id = %song.id, via = p.name, want, "该档无链接，降档");
                continue;
            }
            Reply::Stop => {
                debug!(id = %song.id, via = p.name, %status, "无此歌曲或接口不可用");
                return None;
            }
            Reply::Broken => {
                session.mark_broken(p.name, BROKEN_VERIFY, breaker::TTL_VERIFY);
                return None;
            }
        };
        let got = if raw.is_empty() {
            Some(want)
        } else {
            normalize_level(&raw)
        };
        let Some((got, (label, level))) = got.and_then(|g| Some((g, level_info(g)?))) else {
            debug!(id = %song.id, via = p.name, raw, "返回的档位认不出");
            continue;
        };
        ceiling = ceiling.min(level);
        // 自动降档的接口会对多个请求档返回同一档，不重复验证
        if !tried_got.insert(got) {
            continue;
        }
        if level > max_level {
            debug!(id = %song.id, via = p.name, got, "返回的档位高于上限");
            continue;
        }
        if let Some(pr) = accept(&session.client, song, &url, true).await {
            return Some(resolved(p.name, label, level, pr));
        }
    }
    None
}

/// 第三方：按 [`PROVIDERS`] 的顺序。拿到无损及以上即停；否则继续问下一个，取档位最高的。
async fn via_third_party(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let mut best: Option<Resolved> = None;
    for p in PROVIDERS {
        if best
            .as_ref()
            .is_some_and(|b| b.level >= Level::Sq.min(max_level))
        {
            break;
        }
        if p.base(&session.config).is_empty() {
            continue;
        }
        if let Some(r) = via_provider(session, p, song, max_level).await
            && best.as_ref().is_none_or(|b| r.level > b.level)
        {
            best = Some(r);
        }
    }
    best
}

/// 官方 eapi 请求的 level：免登录最高只给 exhigh，但仍按上限请求，由服务端降档。
fn official_level(max_level: Level) -> &'static str {
    match max_level {
        Level::Master | Level::Atmos | Level::Hires => "hires",
        Level::Sq => "lossless",
        Level::Hq => "exhigh",
        Level::Std => "standard",
    }
}

/// eapi 请求体 JSON（`header` 字段本身是 JSON 字符串，与 Python 版一致）。
pub fn player_payload(id: u64, level: &str, request_id: u32) -> String {
    let header = json!({"os": "pc", "appver": "", "osver": "", "deviceId": "pyncm!", "requestId": request_id.to_string()});
    json!({"ids": [id], "level": level, "encodeType": "flac", "header": header.to_string()})
        .to_string()
}

async fn via_official(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let id: u64 = song.id.parse().ok()?;
    let request_id = rand::rng().random_range(20_000_000..30_000_000);
    let payload = player_payload(id, official_level(max_level), request_id);
    let v: Value = match crate::net::send(
        session
            .client
            .post(PLAYER_URL)
            .header("Cookie", "os=pc; appver=; osver=; deviceId=pyncm!")
            .form(&[("params", eapi_params(PLAYER_URL, &payload))]),
    )
    .await
    {
        Ok(r) => r.json().await.ok()?,
        Err(e) => {
            debug!(id = %song.id, "网易官方取链失败: {e}");
            return None;
        }
    };
    let d = v.pointer("/data/0")?;
    // 付费歌免登录：code=-110、url 为空；有 freeTrialInfo 的是试听片段，不能用
    if !d.get("freeTrialInfo").is_none_or(Value::is_null) {
        debug!(id = %song.id, "官方只给试听片段，丢弃");
        return None;
    }
    let url = d
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())?;
    let got = d.get("level").and_then(Value::as_str).unwrap_or("standard");
    let (label, level) = level_info(got)?;
    if level > max_level {
        return None;
    }
    let p = accept(&session.client, song, url, false).await?;
    Some(resolved("官方", label, level, p))
}

/// 逐个检查取链接口（`uta doctor`）：第三方用付费歌 `paid`，官方用免费歌 `free`（免登录拿不到付费歌）。
pub async fn check(session: &Session, paid: &Song, free: &Song) -> Vec<ProviderCheck> {
    let max = Level::Master;
    let third = futures::future::join_all(PROVIDERS.iter().map(|p| {
        check_provider(
            p.name,
            !p.base(&session.config).is_empty(),
            via_provider(session, p, paid, max),
        )
    }));
    let (third, official) = tokio::join!(
        third,
        check_provider("官方", true, via_official(session, free, max))
    );
    let mut out: Vec<ProviderCheck> = third;
    for (c, p) in out.iter_mut().zip(PROVIDERS) {
        if c.result.is_none() {
            c.note = session.broken_reason(p.name);
        } else {
            session.clear_broken(p.name);
        }
    }
    out.push(official);
    out
}

/// 解析一首歌的下载直链。`lossless_only` 时第三方拿不到无损就直接放弃。
pub async fn resolve(session: &Session, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
    let l1 = via_third_party(session, song, opts.max_level).await;
    if opts.lossless_only {
        return l1.filter(|r| r.probe.is_lossless());
    }
    if let Some(r) = &l1
        && SUFFICIENT_EXTS.contains(&r.probe.ext.as_str())
    {
        return l1;
    }
    let official = via_official(session, song, opts.max_level).await;
    match (l1, official) {
        (Some(a), Some(b)) => Some(if a.probe.size > b.probe.size { a } else { b }),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(level_info("jymaster"), Some(("超清母带", Level::Master)));
        assert_eq!(level_info("exhigh").unwrap().1, Level::Hq);
        assert_eq!(level_info("nope"), None);
        // 尝试顺序必须按档位从高到低
        let lv: Vec<Level> = THIRD_PARTY_TRY
            .iter()
            .map(|l| level_info(l).unwrap().1)
            .collect();
        assert!(lv.windows(2).all(|w| w[0] >= w[1]));
        assert_eq!(official_level(Level::Master), "hires");
        assert_eq!(official_level(Level::Hq), "exhigh");
    }

    /// 接口超时（本地服务器只收连接不回应）：重试后熔断，之后不再请求。
    #[tokio::test]
    async fn unreachable_provider_is_broken() {
        use crate::config::{EndpointConfig, NeteaseConfig};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_millis(300))
            .build()
            .unwrap();
        let session = Session::new(
            client,
            NeteaseConfig {
                jfjt: EndpointConfig {
                    url: format!("http://{addr}/"),
                },
                ..NeteaseConfig::default()
            },
        );
        let song = Song {
            id: "1".into(),
            ..Song::default()
        };
        assert!(
            via_third_party(&session, &song, Level::Master)
                .await
                .is_none()
        );
        assert_eq!(
            session.broken_reason("jfjt").as_deref(),
            Some(BROKEN_UNREACHABLE)
        );
        assert_eq!(session.broken_reason("chksz"), None);
        // 熔断后直接跳过，不再等超时
        let start = std::time::Instant::now();
        assert!(
            via_third_party(&session, &song, Level::Master)
                .await
                .is_none()
        );
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn payload_shape() {
        let p: Value =
            serde_json::from_str(&player_payload(1481929839, "lossless", 23456789)).unwrap();
        assert_eq!(p["ids"], json!([1481929839u64]));
        assert_eq!(p["level"], "lossless");
        let h: Value = serde_json::from_str(p["header"].as_str().unwrap()).unwrap();
        assert_eq!(
            (
                h["os"].as_str(),
                h["deviceId"].as_str(),
                h["requestId"].as_str()
            ),
            (Some("pc"), Some("pyncm!"), Some("23456789"))
        );
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::config::{EndpointConfig, NeteaseConfig};
    use std::time::Duration;

    fn session(tmetu: &str) -> Session {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        Session::new(
            client,
            NeteaseConfig {
                tmetu: EndpointConfig { url: tmetu.into() },
                ..NeteaseConfig::default()
            },
        )
    }

    fn song(id: &str, interval: u64) -> Song {
        Song {
            source: crate::model::SourceKind::Netease,
            id: id.into(),
            interval,
            ..Song::default()
        }
    }

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn official_free_song_320k() {
        // 《刻在我心底的名字 (Live)》fee=0：免登录给 exhigh
        let opts = ResolveOptions {
            lossless_only: false,
            max_level: Level::Master,
        };
        let r = via_official(&session(""), &song("1498983530", 314), opts.max_level)
            .await
            .unwrap();
        assert_eq!(
            (r.via, r.level, r.probe.ext.as_str()),
            ("官方", Level::Hq, "mp3")
        );
        // 付费歌《无人知晓》fee=1：免登录拿不到
        assert!(
            via_official(&session(""), &song("1481929839", 288), opts.max_level)
                .await
                .is_none()
        );
    }
}
