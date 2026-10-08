//! 取下载直链：L1（vkeys → xcvts）优先，官方 GetVkey 兜底。

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tracing::{debug, warn};

use super::Session;
use super::api::random_guid;
use super::search::Song;
use crate::probe::{ProbeResult, probe};

/// 品质档位（`--max-quality`），按从低到高声明以便比较。
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    serde::Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// 标准：≤192k 的 ogg/mp3/m4a
    Std,
    /// HQ：320k 级别（OGG 320/640、MP3 320）
    Hq,
    /// SQ 无损（16bit FLAC）
    Sq,
    /// Hi-Res（24bit FLAC）
    Hires,
    /// 全景声 / 杜比全景声
    Atmos,
    /// 臻品母带
    Master,
}

impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Level::Std => "std",
            Level::Hq => "hq",
            Level::Sq => "sq",
            Level::Hires => "hires",
            Level::Atmos => "atmos",
            Level::Master => "master",
        })
    }
}

/// vkeys 品质档（从高到低）。
const VKEYS_QUALITIES: &[(u32, &str, Level)] = &[
    (14, "臻品母带2.0", Level::Master),
    (13, "臻品全景声", Level::Atmos),
    (12, "杜比全景声", Level::Atmos),
    (11, "Hi-Res", Level::Hires),
    (10, "SQ无损", Level::Sq),
    (9, "HQ增强", Level::Hq),
    // 有意差异：Python 只用 14→9。实测 9 档的 O800 链接常 404，8 档 M800 稳定可用，
    // 否则 --max-quality hq 时付费歌几乎拿不到链接
    (8, "MP3 320k", Level::Hq),
];

/// xcvts 品质档（从高到低）。
const XCVTS_QUALITIES: &[(&str, Level)] = &[
    ("臻品母带", Level::Master),
    ("臻品全景声", Level::Atmos),
    ("臻品2.0", Level::Hires),
    ("SQ无损", Level::Sq),
];

/// 官方品质表（按档位从高到低）：(前缀, 扩展名, 说明, 档位)。
pub const OFFICIAL_QUALITIES: &[(&str, &str, &str, Level)] = &[
    ("AI00", ".flac", "臻品母带", Level::Master),
    ("Q000", ".flac", "全景声2.0", Level::Atmos),
    ("Q001", ".flac", "全景声5.1", Level::Atmos),
    ("F000", ".flac", "无损", Level::Sq),
    ("O801", ".ogg", "OGG 640k", Level::Hq),
    ("O800", ".ogg", "OGG 320k", Level::Hq),
    // 有意差异：Python 版 M800 排在 O600/O400 之后，会在两者都可用时选到 192k
    ("M800", ".mp3", "MP3 320k", Level::Hq),
    ("O600", ".ogg", "OGG 192k", Level::Std),
    ("O400", ".ogg", "OGG 96k", Level::Std),
    ("M500", ".mp3", "MP3 128k", Level::Std),
    ("C600", ".m4a", "AAC 192k", Level::Std),
    ("C400", ".m4a", "AAC 96k", Level::Std),
    ("C200", ".m4a", "AAC 48k", Level::Std),
];

/// 解析选项。
#[derive(Debug, Clone, Copy)]
pub struct ResolveOptions {
    /// L1 拿不到无损就放弃
    pub lossless_only: bool,
    /// 不取高于此档位的音质
    pub max_level: Level,
}

const STREAM_DOMAIN: &str = "https://isure.stream.qqmusic.qq.com/";
/// L1 拿到这些格式时视为足够，不再走官方接口（与 Python 版一致）。
const SUFFICIENT_EXTS: &[&str] = &["flac", "ogg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Vkeys,
    Tang,
    Xcvts,
    Official,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Source::Vkeys => "vkeys",
            Source::Tang => "tang",
            Source::Xcvts => "xcvts",
            Source::Official => "官方",
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolved {
    pub source: Source,
    /// 品质说明，如 "SQ无损"
    pub quality: String,
    pub level: Level,
    #[serde(flatten)]
    pub probe: ProbeResult,
}

/// Python 版的低质过滤：`size*8 < 320000*duration` 视为低质（仅用于第三方接口）。
pub fn below_320k(size: u64, duration_s: u64) -> bool {
    (size as u128) * 8 < 320_000u128 * duration_s as u128
}

async fn get_json(session: &Session, url: &str, query: &[(&str, &str)]) -> Option<Value> {
    let resp = match crate::net::send(session.client.get(url).query(query)).await {
        Ok(r) => r,
        Err(e) => {
            debug!(url, "请求失败: {e}");
            return None;
        }
    };
    let status = resp.status();
    let text = resp.text().await.ok()?;
    match serde_json::from_str(&text) {
        Ok(v) if status.is_success() => Some(v),
        _ => {
            let head: String = text.chars().take(80).collect();
            debug!(url, %status, "响应不是有效 JSON: {head}");
            None
        }
    }
}

/// 取一个候选 URL 并验证，第三方结果额外做低质过滤。
async fn accept(
    session: &Session,
    song: &Song,
    url: &str,
    third_party: bool,
) -> Option<ProbeResult> {
    if !url.starts_with("http") {
        return None;
    }
    let p = probe(&session.client, url).await?;
    if third_party && below_320k(p.size, song.interval) {
        debug!(mid = %song.mid, size = p.size, "低于 320kbps，丢弃");
        return None;
    }
    Some(p)
}

async fn via_vkeys(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let base = session.config.vkeys.url.trim();
    for &(q, label, level) in VKEYS_QUALITIES.iter().filter(|q| q.2 <= max_level) {
        let qs = q.to_string();
        let Some(v) = get_json(session, base, &[("mid", &song.mid), ("quality", &qs)]).await else {
            continue;
        };
        // 有意差异：某档无 url 时降档继续（Python 版直接放弃该接口）
        let Some(url) = v.pointer("/data/url").and_then(Value::as_str) else {
            debug!(mid = %song.mid, q, "vkeys 该档无 url");
            continue;
        };
        if let Some(p) = accept(session, song, url, true).await {
            return Some(Resolved {
                source: Source::Vkeys,
                quality: label.to_string(),
                level,
                probe: p,
            });
        }
        debug!(mid = %song.mid, q, "vkeys 链接无效");
    }
    None
}

async fn via_xcvts(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let cfg = &session.config.xcvts;
    for &(q, level) in XCVTS_QUALITIES.iter().filter(|q| q.1 <= max_level) {
        let query = [
            ("apiKey", cfg.api_key.trim()),
            ("mid", &song.mid),
            ("type", q),
        ];
        let Some(v) = get_json(session, cfg.url.trim(), &query).await else {
            // 非 JSON（如"接口已下架"）或网络错误：整个接口不可用，不再试其他档
            return None;
        };
        let Some(url) = v.pointer("/data/music").and_then(Value::as_str) else {
            continue;
        };
        if let Some(p) = accept(session, song, url, true).await {
            return Some(Resolved {
                source: Source::Xcvts,
                quality: q.to_string(),
                level,
                probe: p,
            });
        }
    }
    None
}

/// tang 响应里可用的字段（从高到低）。实测还有 `song_play_url_accom`，
/// 但它的 media mid 与原曲不同，是**伴奏**，不能用；hq/standard/fq 都是 ≤192k 的 m4a，会被低质过滤丢弃。
const TANG_FIELDS: &[(&str, &str, Level)] = &[
    ("song_play_url_pq", "全景声", Level::Atmos),
    ("song_play_url_sq", "SQ无损", Level::Sq),
];

/// 从 tang 响应中按档位从高到低取出 (说明, 档位, URL)。
pub fn tang_urls(v: &Value, max_level: Level) -> Vec<(&'static str, Level, String)> {
    TANG_FIELDS
        .iter()
        .filter(|f| f.2 <= max_level)
        .filter_map(|&(field, label, level)| {
            let url = v.get(field)?.as_str()?;
            url.starts_with("http")
                .then(|| (label, level, url.to_string()))
        })
        .collect()
}

/// tang 被限流时返回 HTTP 200 + 纯文本"请求过于频繁"。
pub fn tang_rate_limited(body: &str) -> bool {
    let b = body.trim_start();
    !b.starts_with('{') && b.contains("频繁")
}

/// 请求 tang：全局并发受限；被限流时退避重试，重试耗尽则熔断（本次运行不再请求）。
async fn tang_json(session: &Session, mid: &str) -> Option<Value> {
    use std::sync::atomic::Ordering;
    const ATTEMPTS: u64 = 3;
    let url = session.config.tang.url.trim();
    for attempt in 1..=ATTEMPTS {
        if session.tang_exhausted.load(Ordering::Relaxed) {
            return None;
        }
        let text = {
            let _permit = session.tang_permits.acquire().await.ok()?;
            let resp = match crate::net::send(session.client.get(url).query(&[("mid", mid)])).await
            {
                Ok(r) => r,
                Err(e) => {
                    debug!(mid, "tang 请求失败: {e}");
                    return None;
                }
            };
            resp.text().await.ok()?
        };
        if tang_rate_limited(&text) {
            debug!(mid, attempt, "tang 限流，稍后重试");
            if attempt < ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(1500 * attempt)).await;
            }
            continue;
        }
        return match serde_json::from_str(&text) {
            Ok(v) => Some(v),
            Err(_) => {
                let head: String = text.chars().take(80).collect();
                debug!(mid, "tang 响应不是有效 JSON: {head}");
                None
            }
        };
    }
    // 只在第一次熔断时提示
    if !session.tang_exhausted.swap(true, Ordering::Relaxed) {
        warn!("tang 请求过于频繁，本次运行不再使用 tang（实测约 1 分钟后恢复）");
    }
    None
}

async fn via_tang(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let v = tang_json(session, &song.mid).await?;
    for (label, level, url) in tang_urls(&v, max_level) {
        if let Some(p) = accept(session, song, &url, true).await {
            return Some(Resolved {
                source: Source::Tang,
                quality: label.to_string(),
                level,
                probe: p,
            });
        }
    }
    debug!(mid = %song.mid, "tang 无可用链接");
    None
}

/// L1：vkeys → tang → xcvts。拿到 SQ 及以上即停；否则继续问下一个，取档位最高的。
async fn via_l1(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let cfg = &session.config;
    let mut best: Option<Resolved> = None;
    for source in [Source::Vkeys, Source::Tang, Source::Xcvts] {
        if best
            .as_ref()
            .is_some_and(|b| b.level >= Level::Sq.min(max_level))
        {
            break;
        }
        let r = match source {
            Source::Vkeys if cfg.vkeys.enabled() => via_vkeys(session, song, max_level).await,
            Source::Tang if cfg.tang.enabled() => via_tang(session, song, max_level).await,
            Source::Xcvts if cfg.xcvts.enabled() => via_xcvts(session, song, max_level).await,
            _ => None,
        };
        if let Some(r) = r
            && best.as_ref().is_none_or(|b| r.level > b.level)
        {
            best = Some(r);
        }
    }
    best
}

/// 官方 GetVkey 的请求参数：一次请求带上全部品质的文件名。
pub fn official_param(mid: &str, guid: &str) -> Value {
    let n = OFFICIAL_QUALITIES.len();
    json!({
        "filename": OFFICIAL_QUALITIES
            .iter()
            .map(|(p, e, ..)| format!("{p}{mid}{mid}{e}"))
            .collect::<Vec<_>>(),
        "guid": guid,
        "songmid": vec![mid; n],
        "songtype": vec![0; n],
    })
}

/// 从 GetVkey 响应中取出可用的 (品质说明, 档位, 完整 URL)，按品质从高到低。
pub fn official_urls(node: &Value) -> Vec<(&'static str, Level, String)> {
    let Some(infos) = node.pointer("/data/midurlinfo").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(prefix, ext, label, level) in OFFICIAL_QUALITIES {
        let hit = infos.iter().find(|m| {
            m.get("filename")
                .and_then(Value::as_str)
                .is_some_and(|f| f.starts_with(prefix) && f.ends_with(ext))
        });
        let purl = hit.and_then(|m| {
            [m.get("purl"), m.get("wifiurl")]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .find(|s| !s.is_empty())
        });
        if let Some(purl) = purl {
            out.push((label, level, format!("{STREAM_DOMAIN}{purl}")));
        }
    }
    out
}

async fn via_official(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let qimei36 = session.qimei36().await;
    let node = match session
        .call(
            &qimei36,
            "19",
            "music.vkey.GetVkey",
            "UrlGetVkey",
            official_param(&song.mid, &random_guid()),
        )
        .await
    {
        Ok(n) => n,
        Err(e) => {
            debug!(mid = %song.mid, "GetVkey 失败: {e:#}");
            return None;
        }
    };
    for (label, level, url) in official_urls(&node)
        .into_iter()
        .filter(|u| u.1 <= max_level)
    {
        if let Some(p) = accept(session, song, &url, false).await {
            return Some(Resolved {
                source: Source::Official,
                quality: label.to_string(),
                level,
                probe: p,
            });
        }
    }
    debug!(mid = %song.mid, "官方接口无可用链接");
    None
}

/// 解析一首歌的下载直链。`lossless_only` 时 L1 拿不到无损就直接放弃。
pub async fn resolve(session: &Session, song: &Song, opts: ResolveOptions) -> Option<Resolved> {
    let l1 = via_l1(session, song, opts.max_level).await;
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
        // 与 Python 一致：两边都有时取文件更大的
        (Some(a), Some(b)) => Some(if a.probe.size > b.probe.size { a } else { b }),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_320k() {
        // 夜曲 226s：SQ 无损 26.7MB 通过；128k mp3 3.6MB 不通过
        assert!(!below_320k(26_691_277, 226));
        assert!(below_320k(3_630_591, 226));
        // 320k mp3 正好在阈值附近：9075745*8 = 72.6M >= 72.32M
        assert!(!below_320k(9_075_745, 226));
        // 时长未知时不过滤
        assert!(!below_320k(1, 0));
    }

    #[test]
    fn level_order_and_tables() {
        assert!(Level::Master > Level::Atmos && Level::Atmos > Level::Hires);
        assert!(Level::Hires > Level::Sq && Level::Sq > Level::Hq && Level::Hq > Level::Std);
        // 各表必须按档位从高到低排列，否则"首个可用即停"会选错
        let sorted = |v: Vec<Level>| v.windows(2).all(|w| w[0] >= w[1]);
        assert!(sorted(VKEYS_QUALITIES.iter().map(|q| q.2).collect()));
        assert!(sorted(XCVTS_QUALITIES.iter().map(|q| q.1).collect()));
        assert!(sorted(OFFICIAL_QUALITIES.iter().map(|q| q.3).collect()));
        // --max-quality sq 时 vkeys 只试 10、9、8 档
        let sq: Vec<u32> = VKEYS_QUALITIES
            .iter()
            .filter(|q| q.2 <= Level::Sq)
            .map(|q| q.0)
            .collect();
        assert_eq!(sq, [10, 9, 8]);
    }

    #[test]
    fn tang_rate_limit_detection() {
        assert!(tang_rate_limited("请求过于频繁"));
        assert!(tang_rate_limited("  请求过于频繁，请稍后再试"));
        assert!(!tang_rate_limited(r#"{"song_name": "夜曲"}"#));
        // 正常 JSON 里歌名恰好含"频繁"不能误判
        assert!(!tang_rate_limited(r#"{"song_name": "频繁"}"#));
    }

    #[test]
    fn tang_fields() {
        // 实测字段（2026-10-08，夜曲）
        let v = json!({
            "song_play_url_sq": "http://isure6.stream.qqmusic.qq.com/F0000024jrso28p8VA.flac?vkey=1",
            "song_play_url_pq": "http://isure6.stream.qqmusic.qq.com/Q000003nAlv92U3mOy.flac?vkey=2",
            "song_play_url_accom": "http://isure6.stream.qqmusic.qq.com/O801003KMMlh4Cgwwk.ogg?vkey=3",
            "song_play_url_hq": "http://isure6.stream.qqmusic.qq.com/C6000024jrso28p8VA.m4a?vkey=4"
        });
        let got = tang_urls(&v, Level::Master);
        assert_eq!(
            got.iter().map(|g| (g.0, g.1)).collect::<Vec<_>>(),
            [("全景声", Level::Atmos), ("SQ无损", Level::Sq)]
        );
        assert!(got.iter().all(|g| !g.2.contains("O801")), "伴奏不能用");
        assert_eq!(tang_urls(&v, Level::Sq).len(), 1);
        assert!(tang_urls(&v, Level::Hq).is_empty());
        // 免费歌 / 不存在的 mid：字段为空串或 null
        assert!(
            tang_urls(
                &json!({"song_play_url_sq": "", "song_play_url_pq": null}),
                Level::Master
            )
            .is_empty()
        );
    }

    #[test]
    fn official_param_shape() {
        let p = official_param("001zMQr71F1Qo8", "g");
        let names = p["filename"].as_array().unwrap();
        assert_eq!(names.len(), OFFICIAL_QUALITIES.len());
        assert_eq!(names[0], "AI00001zMQr71F1Qo8001zMQr71F1Qo8.flac");
        assert_eq!(names[3], "F000001zMQr71F1Qo8001zMQr71F1Qo8.flac");
        assert_eq!(
            p["songmid"].as_array().unwrap().len(),
            OFFICIAL_QUALITIES.len()
        );
        assert_eq!(p["songtype"][0], 0);
        assert_eq!(p["guid"], "g");
    }

    #[test]
    fn official_urls_ordered_by_quality() {
        let node = json!({"data": {"midurlinfo": [
            {"filename": "C400xx.m4a", "purl": "C400xx.m4a?vkey=1"},
            {"filename": "F000xx.flac", "purl": ""},
            {"filename": "M500xx.mp3", "purl": "", "wifiurl": "M500xx.mp3?vkey=2"},
        ]}});
        let urls = official_urls(&node);
        assert_eq!(
            urls,
            vec![
                (
                    "MP3 128k",
                    Level::Std,
                    format!("{STREAM_DOMAIN}M500xx.mp3?vkey=2")
                ),
                (
                    "AAC 96k",
                    Level::Std,
                    format!("{STREAM_DOMAIN}C400xx.m4a?vkey=1")
                ),
            ]
        );
        assert!(official_urls(&json!({})).is_empty());
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::config::Config;
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn official_batch_free_song() {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let session = Session::new(client, Config::default());
        // 免费歌曲"小星星"：无凭据也能拿到低品质
        let song = Song {
            mid: "002MicCm2pZIuc".into(),
            title: "小星星".into(),
            singers: vec![],
            album: String::new(),
            album_mid: String::new(),
            interval: 0,
            size_flac: 0,
            size_320mp3: 0,
            size_hires: 0,
            track: None,
        };
        let opts = ResolveOptions {
            lossless_only: false,
            max_level: Level::Master,
        };
        let r = resolve(&session, &song, opts).await.expect("应能解析");
        assert_eq!(r.source, Source::Official);
        assert!(r.probe.size > 0);
    }
}
