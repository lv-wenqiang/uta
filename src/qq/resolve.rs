//! 取下载直链：L1（vkeys → xcvts）优先，官方 GetVkey 兜底。

use serde::Serialize;
use serde_json::{Value, json};
use tracing::debug;

use super::Session;
use super::api::random_guid;
use super::search::Song;
use crate::probe::{ProbeResult, probe};

/// vkeys 品质档（从高到低）。
const VKEYS_QUALITIES: &[(u32, &str)] = &[
    (14, "臻品母带2.0"),
    (13, "臻品全景声"),
    (12, "杜比全景声"),
    (11, "Hi-Res"),
    (10, "SQ无损"),
    (9, "HQ增强"),
];

/// xcvts 品质档（从高到低）。
const XCVTS_QUALITIES: &[&str] = &["臻品母带", "臻品全景声", "臻品2.0", "SQ无损"];

/// 官方品质表（从高到低）：(前缀, 扩展名, 说明)。
pub const OFFICIAL_QUALITIES: &[(&str, &str, &str)] = &[
    ("AI00", ".flac", "臻品母带"),
    ("Q000", ".flac", "全景声2.0"),
    ("Q001", ".flac", "全景声5.1"),
    ("F000", ".flac", "无损"),
    ("O801", ".ogg", "OGG 640k"),
    ("O800", ".ogg", "OGG 320k"),
    ("O600", ".ogg", "OGG 192k"),
    ("O400", ".ogg", "OGG 96k"),
    ("M800", ".mp3", "MP3 320k"),
    ("M500", ".mp3", "MP3 128k"),
    ("C600", ".m4a", "AAC 192k"),
    ("C400", ".m4a", "AAC 96k"),
    ("C200", ".m4a", "AAC 48k"),
];

const STREAM_DOMAIN: &str = "https://isure.stream.qqmusic.qq.com/";
/// L1 拿到这些格式时视为足够，不再走官方接口（与 Python 版一致）。
const SUFFICIENT_EXTS: &[&str] = &["flac", "ogg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Vkeys,
    Xcvts,
    Official,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Source::Vkeys => "vkeys",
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
    #[serde(flatten)]
    pub probe: ProbeResult,
}

/// Python 版的低质过滤：`size*8 < 320000*duration` 视为低质（仅用于第三方接口）。
pub fn below_320k(size: u64, duration_s: u64) -> bool {
    (size as u128) * 8 < 320_000u128 * duration_s as u128
}

async fn get_json(session: &Session, url: &str, query: &[(&str, &str)]) -> Option<Value> {
    let resp = match session.client.get(url).query(query).send().await {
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

async fn via_vkeys(session: &Session, song: &Song) -> Option<Resolved> {
    let base = session.config.vkeys.url.trim();
    for &(q, label) in VKEYS_QUALITIES {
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
                probe: p,
            });
        }
        debug!(mid = %song.mid, q, "vkeys 链接无效");
    }
    None
}

async fn via_xcvts(session: &Session, song: &Song) -> Option<Resolved> {
    let cfg = &session.config.xcvts;
    for &q in XCVTS_QUALITIES {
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
                probe: p,
            });
        }
    }
    None
}

/// L1：vkeys → xcvts。
async fn via_l1(session: &Session, song: &Song) -> Option<Resolved> {
    if session.config.vkeys.enabled()
        && let Some(r) = via_vkeys(session, song).await
    {
        return Some(r);
    }
    if session.config.xcvts.enabled() {
        return via_xcvts(session, song).await;
    }
    None
}

/// 官方 GetVkey 的请求参数：一次请求带上全部品质的文件名。
pub fn official_param(mid: &str, guid: &str) -> Value {
    let n = OFFICIAL_QUALITIES.len();
    json!({
        "filename": OFFICIAL_QUALITIES
            .iter()
            .map(|(p, e, _)| format!("{p}{mid}{mid}{e}"))
            .collect::<Vec<_>>(),
        "guid": guid,
        "songmid": vec![mid; n],
        "songtype": vec![0; n],
    })
}

/// 从 GetVkey 响应中取出可用的 (品质说明, 完整 URL)，按品质从高到低。
pub fn official_urls(node: &Value) -> Vec<(&'static str, String)> {
    let Some(infos) = node.pointer("/data/midurlinfo").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(prefix, ext, label) in OFFICIAL_QUALITIES {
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
            out.push((label, format!("{STREAM_DOMAIN}{purl}")));
        }
    }
    out
}

async fn via_official(session: &Session, song: &Song) -> Option<Resolved> {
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
    for (label, url) in official_urls(&node) {
        if let Some(p) = accept(session, song, &url, false).await {
            return Some(Resolved {
                source: Source::Official,
                quality: label.to_string(),
                probe: p,
            });
        }
    }
    debug!(mid = %song.mid, "官方接口无可用链接");
    None
}

/// 解析一首歌的下载直链。`lossless_only` 时 L1 拿不到无损就直接放弃。
pub async fn resolve(session: &Session, song: &Song, lossless_only: bool) -> Option<Resolved> {
    let l1 = via_l1(session, song).await;
    if lossless_only {
        return l1.filter(|r| r.probe.is_lossless());
    }
    if let Some(r) = &l1
        && SUFFICIENT_EXTS.contains(&r.probe.ext.as_str())
    {
        return l1;
    }
    let official = via_official(session, song).await;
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
                ("MP3 128k", format!("{STREAM_DOMAIN}M500xx.mp3?vkey=2")),
                ("AAC 96k", format!("{STREAM_DOMAIN}C400xx.m4a?vkey=1")),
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
        };
        let r = resolve(&session, &song, false).await.expect("应能解析");
        assert_eq!(r.source, Source::Official);
        assert!(r.probe.size > 0);
    }
}
