//! 取下载直链：第三方接口（vkeys → haitang → tang）优先，官方 GetVkey 兜底。

use std::time::Duration;

use serde_json::{Value, json};
use tracing::{debug, warn};

use super::api::random_guid;
use super::{HAITANG_KEY, Session, TANG_KEY};
use crate::model::{Level, ProviderCheck, ResolveOptions, Resolved, Song, check_provider};
use crate::probe::{ProbeResult, accept};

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

const STREAM_DOMAIN: &str = "https://isure.stream.qqmusic.qq.com/";
/// L1 拿到这些格式时视为足够，不再走官方接口（与 Python 版一致）。
const SUFFICIENT_EXTS: &[&str] = &["flac", "ogg"];

/// QQ 的取链接口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Vkeys,
    Haitang,
    Tang,
    Official,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Vkeys => "vkeys",
            Source::Haitang => "haitang",
            Source::Tang => "tang",
            Source::Official => "官方",
        }
    }
}

/// QQ 流媒体下载要带的 Referer。
const REFERER: &str = "http://y.qq.com";

fn resolved(source: Source, quality: &str, level: Level, probe: ProbeResult) -> Resolved {
    Resolved {
        via: source.name(),
        quality: quality.to_string(),
        level,
        probe,
        referer: Some(REFERER),
        fallback: None,
    }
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

async fn via_vkeys(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let base = session.config.vkeys.url.trim();
    for &(q, label, level) in VKEYS_QUALITIES.iter().filter(|q| q.2 <= max_level) {
        let qs = q.to_string();
        let Some(v) = get_json(session, base, &[("mid", &song.id), ("quality", &qs)]).await else {
            continue;
        };
        // 有意差异：某档无 url 时降档继续（Python 版直接放弃该接口）
        let Some(url) = v.pointer("/data/url").and_then(Value::as_str) else {
            debug!(mid = %song.id, q, "vkeys 该档无 url");
            continue;
        };
        if let Some(p) = accept(&session.client, song, url, true).await {
            return Some(resolved(Source::Vkeys, label, level, p));
        }
        debug!(mid = %song.id, q, "vkeys 链接无效");
    }
    None
}

/// haitang 请求的 level（从高到低）。jymaster 没有母带时服务端自动降为 F000 无损；
/// 其余 level 不用：hires 给的 RS01 链接 CDN 404，master / atmos 被降成 C400 m4a。
const HAITANG_LEVELS: &[(&str, Level)] = &[("jymaster", Level::Master), ("lossless", Level::Sq)];

/// 按链接的文件名前缀（AI00 / F000 / M800…）在官方品质表里查 (说明, 档位)。
pub fn official_quality_of(url: &str) -> Option<(&'static str, Level)> {
    let path = url.split('?').next()?;
    let name = path.rsplit('/').next()?;
    OFFICIAL_QUALITIES
        .iter()
        .find(|(prefix, ext, ..)| name.starts_with(prefix) && name.ends_with(ext))
        .map(|&(_, _, label, level)| (label, level))
}

/// 从 haitang 响应取链接：`{"code": 0, "data": {"url": "https://isure.stream.qqmusic.qq.com/..."}}`。
///
/// 只收 QQ 官方 CDN 的链接：偶尔（约 1/6）会回落成酷我 CDN、media mid 不同的链接，
/// 实测晴天那次与原曲是同一文件，但无法逐首核对，宁可当作该档没拿到。
pub fn haitang_url(v: &Value) -> Option<&str> {
    if v.get("code").and_then(Value::as_i64) != Some(0) {
        return None;
    }
    v.pointer("/data/url")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http") && crate::net::host_in(u, &["qqmusic.qq.com"]))
}

/// haitang：先要 jymaster，拿不到无损再要 lossless。档位按返回链接的文件名判断（服务端会自动降档）。
/// `floor` 为前面接口已拿到的档位：只要比它高的（vkeys 给了 SQ 时只问母带）。
async fn via_haitang(
    session: &Session,
    song: &Song,
    max_level: Level,
    floor: Option<Level>,
) -> Option<Resolved> {
    let url = session.config.haitang.url.trim();
    let above_floor = |l: Level| floor.is_none_or(|f| l > f);
    let levels: Vec<_> = HAITANG_LEVELS
        .iter()
        .filter(|l| l.1 <= max_level && above_floor(l.1))
        .collect();
    for (i, &&(param, _)) in levels.iter().enumerate() {
        if session.breakers.reason(HAITANG_KEY).is_some() {
            return None;
        }
        let body = json!({"source": "tx", "rid": song.id, "level": param});
        let v: Value = match crate::net::send(session.client.post(url).json(&body)).await {
            Ok(r) => match r.json().await {
                Ok(v) => v,
                Err(e) => {
                    debug!(mid = %song.id, param, "haitang 响应不是 JSON: {e}");
                    continue;
                }
            },
            Err(e) => {
                debug!(mid = %song.id, param, "haitang 请求失败: {e}");
                // 重试后仍超时 / 连不上：多半整体不可用，别让后面每首歌再等一轮
                if (e.is_timeout() || e.is_connect())
                    && session.breakers.trip(
                        HAITANG_KEY,
                        "重试后仍超时或连不上",
                        crate::breaker::TTL_UNREACHABLE,
                    )
                {
                    warn!("haitang 重试后仍超时或连不上，10 分钟内不再使用");
                }
                return None;
            }
        };
        let Some(link) = haitang_url(&v) else {
            debug!(mid = %song.id, param, "haitang 该档无 url");
            continue;
        };
        let Some((label, level)) = official_quality_of(link) else {
            debug!(mid = %song.id, param, link, "haitang 返回了未知的文件格式");
            continue;
        };
        // 还有下一档可要时，有损结果先不收
        let last = i + 1 == levels.len();
        if level > max_level || !above_floor(level) || (level < Level::Sq && !last) {
            debug!(mid = %song.id, param, label, "haitang 档位不符，换下一档");
            continue;
        }
        if let Some(p) = accept(&session.client, song, link, true).await {
            return Some(resolved(Source::Haitang, label, level, p));
        }
        debug!(mid = %song.id, param, "haitang 链接无效");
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
    const ATTEMPTS: u64 = 3;
    let url = session.config.tang.url.trim();
    for attempt in 1..=ATTEMPTS {
        if session.breakers.reason(TANG_KEY).is_some() {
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
    if session
        .breakers
        .trip(TANG_KEY, "请求过于频繁", crate::breaker::TTL_QUOTA)
    {
        warn!("tang 请求过于频繁，2 分钟内不再使用 tang（实测约 1 分钟后恢复）");
    }
    None
}

async fn via_tang(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let v = tang_json(session, &song.id).await?;
    for (label, level, url) in tang_urls(&v, max_level) {
        if let Some(p) = accept(&session.client, song, &url, true).await {
            return Some(resolved(Source::Tang, label, level, p));
        }
    }
    debug!(mid = %song.id, "tang 无可用链接");
    None
}

/// 已拿到 `best` 档位时还要不要问 `next`：haitang 能给母带，没到最高档位就继续问；
/// 其余接口拿到 SQ 及以上即停。
fn satisfied(next: Source, best: Level, max_level: Level) -> bool {
    match next {
        Source::Haitang => best >= max_level,
        _ => best >= Level::Sq.min(max_level),
    }
}

/// 第三方接口：vkeys → haitang → tang，按 `satisfied` 决定是否继续问下一个，取档位最高的。
async fn via_l1(session: &Session, song: &Song, max_level: Level) -> Option<Resolved> {
    let cfg = &session.config;
    let mut best: Option<Resolved> = None;
    for source in [Source::Vkeys, Source::Haitang, Source::Tang] {
        let floor = best.as_ref().map(|b| b.level);
        if floor.is_some_and(|f| satisfied(source, f, max_level)) {
            continue;
        }
        let r = match source {
            Source::Vkeys if cfg.vkeys.enabled() => via_vkeys(session, song, max_level).await,
            Source::Haitang if cfg.haitang.enabled() => {
                via_haitang(session, song, max_level, floor).await
            }
            Source::Tang if cfg.tang.enabled() => via_tang(session, song, max_level).await,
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
            official_param(&song.id, &random_guid()),
        )
        .await
    {
        Ok(n) => n,
        Err(e) => {
            debug!(mid = %song.id, "GetVkey 失败: {e:#}");
            return None;
        }
    };
    for (label, level, url) in official_urls(&node)
        .into_iter()
        .filter(|u| u.1 <= max_level)
    {
        if let Some(p) = accept(&session.client, song, &url, false).await {
            return Some(resolved(Source::Official, label, level, p));
        }
    }
    debug!(mid = %song.id, "官方接口无可用链接");
    None
}

/// 逐个检查取链接口（`uta doctor`）：第三方用付费歌 `paid`，官方用免费歌 `free`（免登录拿不到付费歌）。
pub async fn check(session: &Session, paid: &Song, free: &Song) -> Vec<ProviderCheck> {
    let max = Level::Master;
    let cfg = &session.config;
    let (vkeys, haitang, tang, official) = tokio::join!(
        check_provider("vkeys", cfg.vkeys.enabled(), via_vkeys(session, paid, max)),
        check_provider(
            "haitang",
            cfg.haitang.enabled(),
            via_haitang(session, paid, max, None)
        ),
        check_provider("tang", cfg.tang.enabled(), via_tang(session, paid, max)),
        check_provider("官方", true, via_official(session, free, max)),
    );
    if haitang.result.is_some() {
        session.breakers.clear(HAITANG_KEY);
    }
    let mut tang = tang;
    if tang.result.is_some() {
        session.breakers.clear(TANG_KEY);
    } else if session.breakers.reason(TANG_KEY).is_some() {
        tang.note = Some("请求过于频繁（约 1 分钟后恢复）".into());
    }
    vec![vkeys, haitang, tang, official]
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
    fn level_tables_sorted() {
        // 各表必须按档位从高到低排列，否则"首个可用即停"会选错
        let sorted = |v: Vec<Level>| v.windows(2).all(|w| w[0] >= w[1]);
        assert!(sorted(VKEYS_QUALITIES.iter().map(|q| q.2).collect()));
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
    fn third_party_stop_rule() {
        use Level::*;
        // vkeys 只给 SQ：默认（母带）还要问 haitang，但不再问 tang
        assert!(!satisfied(Source::Haitang, Sq, Master));
        assert!(satisfied(Source::Tang, Sq, Master));
        // 已是母带，或最高档位就是 SQ：都不再问
        assert!(satisfied(Source::Haitang, Master, Master));
        assert!(satisfied(Source::Haitang, Sq, Sq));
        // 有损时两者都要问
        assert!(!satisfied(Source::Haitang, Hq, Master));
        assert!(!satisfied(Source::Tang, Hq, Master));
        assert!(satisfied(Source::Tang, Hq, Hq));
    }

    #[test]
    fn haitang_reply() {
        // 实测响应（2026-10-19，晴天 jymaster）
        let v = json!({"code": 0, "message": "ok", "data": {"url":
            "https://isure.stream.qqmusic.qq.com/AI00001diEF43yBtZk.flac?guid=cenguigui&vkey=1&uin=2"}});
        let url = haitang_url(&v).unwrap();
        assert_eq!(official_quality_of(url), Some(("臻品母带", Level::Master)));
        assert!(haitang_url(&json!({"code": 0, "data": {"url": ""}})).is_none());
        assert!(
            haitang_url(&json!({"code": 500, "data": {"url": "https://x/F000a.flac"}})).is_none()
        );
        assert!(haitang_url(&json!({"code": 0, "data": null})).is_none());
        // 回落到酷我 CDN 的链接不收（实测 2026-10-19）
        let kuwo = json!({"code": 0, "data": {"url": "https://car-er.kuwo.cn/x/6ad5b465/resource/30106/trackmedia/F000000bYDlc2XxKLs.flac?bitrate$2000"}});
        assert!(haitang_url(&kuwo).is_none());
        // 服务端降档后的文件名
        let q = |u| official_quality_of(u).map(|q| q.1);
        assert_eq!(
            q("https://h/F000003Qui1q2u1Zho.flac?vkey=1"),
            Some(Level::Sq)
        );
        assert_eq!(
            q("https://h/M800003Qui1q2u1Zho.mp3?vkey=1"),
            Some(Level::Hq)
        );
        assert_eq!(q("https://h/C400003Qui1q2u1Zho.m4a"), Some(Level::Std));
        // 不在品质表里的格式（如 RS01）
        assert_eq!(q("https://h/RS01003Qui1q2u1Zho.flac?vkey=1"), None);
        // 目录名里的前缀不能误判
        assert_eq!(q("https://h/AI00/x.mp3"), None);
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
    use crate::config::QqConfig;
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "需要网络"]
    async fn official_batch_free_song() {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let session = Session::new(client, QqConfig::default());
        // 免费歌曲"小星星"：无凭据也能拿到低品质
        let song = Song {
            id: "002MicCm2pZIuc".into(),
            title: "小星星".into(),
            ..Song::default()
        };
        let opts = ResolveOptions {
            lossless_only: false,
            max_level: Level::Master,
        };
        let r = resolve(&session, &song, opts).await.expect("应能解析");
        assert_eq!(r.via, "官方");
        assert_eq!(r.referer, Some(REFERER));
        assert!(r.probe.size > 0);
    }
}
