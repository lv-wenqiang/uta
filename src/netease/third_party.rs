//! 网易云的无 key 第三方取链接口。
//!
//! 每个接口一节：配置项、请求构造、响应解析放在一起，最后登记到 [`PROVIDERS`]。
//! 取链流程（按档位依次请求、降档、熔断、验证直链）在 `resolve.rs`，与具体接口无关。
//! 接口地址只来自配置文件 `[netease.<name>]`，这里不内置。

use reqwest::{Client, RequestBuilder};
use serde_json::Value;

use crate::config::{EndpointConfig, NeteaseConfig};

/// 一个第三方接口。
pub struct Provider {
    /// 名称，也是配置文件里的 `[netease.<name>]`
    pub name: &'static str,
    endpoint: fn(&NeteaseConfig) -> &EndpointConfig,
    /// (客户端, 地址, 歌曲 id, 请求档位) → 请求
    request: fn(&Client, &str, &str, &str) -> RequestBuilder,
    /// (HTTP 状态码, 响应 JSON) → 结果
    parse: fn(u16, &Value) -> Reply,
}

impl Provider {
    /// 配置的地址；未配置为空串。
    pub fn base<'a>(&self, config: &'a NeteaseConfig) -> &'a str {
        (self.endpoint)(config).url.trim()
    }

    pub fn request(&self, client: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
        (self.request)(client, base, id, level)
    }

    pub fn parse(&self, status: u16, v: &Value) -> Reply {
        (self.parse)(status, v)
    }
}

/// 第三方单次请求的结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// (直链, 接口给出的实际档位；空串表示没给，按请求档位算)
    Got(String, String),
    /// 这一档没有，可以降档再试
    Lower,
    /// 歌曲不存在或接口不可用，不再请求该接口
    Stop,
    /// 接口上游被风控，本次运行不再使用
    Broken,
}

/// 依次尝试的顺序。前三个能给到母带 / 高清臻音；yutangxiaowu、cocodownloader 快且稳，上限是无损；
/// bugpk 能给母带但很慢、常超时（实测 2026-10-15 付费歌只给外链），放最后。
pub const PROVIDERS: &[Provider] = &[TMETU, CHKSZ, JFJT, YUTANGXIAOWU, COCODOWNLOADER, BUGPK];

/// 取 JSON 里的非空字符串。
fn text<'a>(v: &'a Value, ptr: &str) -> Option<&'a str> {
    v.pointer(ptr)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
}

fn code(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

/// 接口返回的档位统一成接口名：有的给 `jymaster`，有的给中文说明（"无损音质"）。认不出返回 None。
pub fn normalize_level(s: &str) -> Option<&'static str> {
    let s = s.trim();
    let s = s.strip_suffix("音质").unwrap_or(s);
    Some(match s.to_ascii_lowercase().as_str() {
        "jymaster" | "超清母带" => "jymaster",
        "sky" | "沉浸环绕声" => "sky",
        "dolby" | "杜比全景声" => "dolby",
        "jyeffect" | "高清臻音" | "高清环绕声" => "jyeffect",
        "hires" | "hi-res" => "hires",
        "lossless" | "无损" => "lossless",
        "exhigh" | "极高" => "exhigh",
        "higher" | "较高" => "higher",
        "standard" | "标准" => "standard",
        _ => return None,
    })
}

// ---- tmetu：全部档位（含 jymaster）；上游账号被风控时返回 code=500"请完成验证操作" ----

const TMETU: Provider = Provider {
    name: "tmetu",
    endpoint: |c| &c.tmetu,
    request: tmetu_request,
    parse: tmetu_parse,
};

fn tmetu_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.get(base)
        .header("Referer", "https://music.tmetu.cn/")
        .query(&[
            ("miss", "songAll"),
            ("id", id),
            ("level", level),
            ("withLyric", "false"),
        ])
}

fn tmetu_parse(_status: u16, v: &Value) -> Reply {
    if code(v, "code") == Some(200) {
        return match text(v, "/data/audioUrl") {
            Some(u) => Reply::Got(u.into(), text(v, "/data/level").unwrap_or_default().into()),
            None => Reply::Lower,
        };
    }
    // 实测：{"code":500,"message":"获取歌曲详情失败: 请完成验证操作","extra":{"needVerify":true}}
    let verify = v.pointer("/extra/needVerify").and_then(Value::as_bool) == Some(true)
        || text(v, "/message").is_some_and(|m| m.contains("验证"));
    if verify { Reply::Broken } else { Reply::Stop }
}

// ---- chksz：全部档位；该档不可用时 HTTP 404，降档重试 ----

const CHKSZ: Provider = Provider {
    name: "chksz",
    endpoint: |c| &c.chksz,
    request: chksz_request,
    parse: chksz_parse,
};

fn chksz_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.get(base)
        .header("Referer", "https://cp.chksz.top/")
        .header("Origin", "https://cp.chksz.top")
        .query(&[("id", id), ("level", level)])
}

fn chksz_parse(status: u16, v: &Value) -> Reply {
    match (status, text(v, "/data/url")) {
        (200, Some(u)) => Reply::Got(u.into(), text(v, "/data/level").unwrap_or_default().into()),
        // 实测该档不可用：HTTP 404 "song may be unavailable at this quality level"
        (404, _) => Reply::Lower,
        _ => Reply::Stop,
    }
}

// ---- jfjt：最快（~0.4s），自动降到可用档位（实测 jymaster → jyeffect） ----

const JFJT: Provider = Provider {
    name: "jfjt",
    endpoint: |c| &c.jfjt,
    request: jfjt_request,
    parse: jfjt_parse,
};

fn jfjt_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.post(base)
        .header("Referer", "https://dm.jfjt.cc/")
        .form(&[("url", id), ("level", level), ("type", "json")])
}

fn jfjt_parse(_status: u16, v: &Value) -> Reply {
    match (code(v, "status"), text(v, "/data/url")) {
        (Some(200), Some(u)) => {
            Reply::Got(u.into(), text(v, "/data/level").unwrap_or_default().into())
        }
        // 实测不存在的歌：{"status":404,"success":false,"message":"未找到歌曲信息"}
        _ => Reply::Stop,
    }
}

// ---- yutangxiaowu：~0.7s，稳；自动降档，上限无损；level 为中文（"无损音质"） ----

const YUTANGXIAOWU: Provider = Provider {
    name: "yutangxiaowu",
    endpoint: |c| &c.yutangxiaowu,
    request: yutangxiaowu_request,
    parse: flat_parse,
};

fn yutangxiaowu_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.get(base)
        .query(&[("url", id), ("level", level), ("type", "json")])
}

/// yutangxiaowu / bugpk 的响应：顶层 `status`、`url`、`level`（中文）、`size`。
/// bugpk 拿不到时会给 `music.163.com/song/media/outer/url` 外链（"标准音质"），付费歌只是试听或 404，视为没有。
fn flat_parse(_status: u16, v: &Value) -> Reply {
    match (code(v, "status"), text(v, "/url")) {
        (Some(200), Some(u)) if !u.contains("/song/media/outer/") => {
            Reply::Got(u.into(), text(v, "/level").unwrap_or_default().into())
        }
        _ => Reply::Stop,
    }
}

// ---- cocodownloader：~1.1s，稳；忽略档位参数，总是给无损 FLAC（只有 `type`，没有档位） ----

const COCODOWNLOADER: Provider = Provider {
    name: "cocodownloader",
    endpoint: |c| &c.cocodownloader,
    request: cocodownloader_request,
    parse: cocodownloader_parse,
};

fn cocodownloader_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.get(base)
        .query(&[("id", id), ("provider", "netease"), ("quality", level)])
}

fn cocodownloader_parse(_status: u16, v: &Value) -> Reply {
    let Some(u) = text(v, "/url") else {
        return Reply::Stop;
    };
    // 没有档位字段：flac 按无损算（实测 16bit），mp3 按 320k 算，其他交给验证
    let level = match text(v, "/type") {
        Some("flac") => "lossless",
        Some("mp3") => "exhigh",
        _ => "",
    };
    Reply::Got(u.into(), level.into())
}

// ---- bugpk：各档按请求返回、能给母带，但 1–25s 且常超时；结构同 yutangxiaowu ----

const BUGPK: Provider = Provider {
    name: "bugpk",
    endpoint: |c| &c.bugpk,
    request: bugpk_request,
    parse: flat_parse,
};

fn bugpk_request(c: &Client, base: &str, id: &str, level: &str) -> RequestBuilder {
    c.get(base)
        .query(&[("ids", id), ("level", level), ("type", "json")])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(name: &str, status: u16, v: Value) -> Reply {
        let p = PROVIDERS.iter().find(|p| p.name == name).unwrap();
        p.parse(status, &v)
    }

    fn got(u: &str, l: &str) -> Reply {
        Reply::Got(u.into(), l.into())
    }

    #[test]
    fn names_unique_and_configurable() {
        let c = NeteaseConfig::default();
        let mut names: Vec<&str> = PROVIDERS.iter().map(|p| p.name).collect();
        assert!(PROVIDERS.iter().all(|p| p.base(&c).is_empty()));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PROVIDERS.len());
    }

    #[test]
    fn levels() {
        assert_eq!(normalize_level("jymaster"), Some("jymaster"));
        assert_eq!(normalize_level("无损音质"), Some("lossless"));
        assert_eq!(normalize_level("极高音质"), Some("exhigh"));
        assert_eq!(normalize_level("Hi-Res音质"), Some("hires"));
        assert_eq!(normalize_level("超清母带"), Some("jymaster"));
        assert_eq!(normalize_level("标准音质"), Some("standard"));
        assert_eq!(normalize_level("320"), None);
    }

    /// 均为实测响应（节选）。
    #[test]
    fn replies() {
        // tmetu（2026-10-09）
        let ok = json!({"code": 200, "data": {"audioUrl": "https://m8.music.126.net/a.flac", "level": "jymaster"}});
        assert_eq!(
            parse("tmetu", 200, ok),
            got("https://m8.music.126.net/a.flac", "jymaster")
        );
        let missing =
            json!({"status": "error", "code": 404, "message": "未找到歌曲信息", "data": null});
        assert_eq!(parse("tmetu", 200, missing), Reply::Stop);
        let verify = json!({"status": "error", "code": 500, "message": "获取歌曲详情失败: 请完成验证操作",
            "data": null, "extra": {"source": "netease", "needVerify": true}});
        assert_eq!(parse("tmetu", 200, verify), Reply::Broken);

        // chksz（2026-10-09）
        let ok = json!({"code": 200, "msg": "success", "data": {"url": "https://m7.music.126.net/b", "level": "jymaster", "size": "170686944"}});
        assert_eq!(
            parse("chksz", 200, ok),
            got("https://m7.music.126.net/b", "jymaster")
        );
        let lower = json!({"code": 404, "msg": "Music URL not found, song may be unavailable at this quality level"});
        assert_eq!(parse("chksz", 404, lower), Reply::Lower);
        assert_eq!(parse("chksz", 500, json!({})), Reply::Stop);

        // jfjt（2026-10-09）
        let ok = json!({"status": 200, "success": true, "data": {"url": "http://m7.music.126.net/c", "level": "jyeffect", "size": "95.25MB"}});
        assert_eq!(
            parse("jfjt", 200, ok),
            got("http://m7.music.126.net/c", "jyeffect")
        );
        let missing = json!({"status": 404, "success": false, "message": "未找到歌曲信息"});
        assert_eq!(parse("jfjt", 200, missing), Reply::Stop);

        // yutangxiaowu（2026-10-15，请求 jymaster 自动降到无损）
        let ok = json!({"status": 200, "name": "无人知晓", "level": "无损音质", "size": "54.39MB",
            "url": "https://m801.music.126.net/d.flac?vuutv=x"});
        assert_eq!(
            parse("yutangxiaowu", 200, ok),
            got("https://m801.music.126.net/d.flac?vuutv=x", "无损音质")
        );
        assert_eq!(
            parse("yutangxiaowu", 200, json!({"status": 404})),
            Reply::Stop
        );

        // cocodownloader（2026-10-15）
        let ok =
            json!({"url": "https://m701.music.126.net/e.flac", "type": "flac", "bitrate": "2000"});
        assert_eq!(
            parse("cocodownloader", 200, ok),
            got("https://m701.music.126.net/e.flac", "lossless")
        );
        assert_eq!(
            parse("cocodownloader", 200, json!({"url": null})),
            Reply::Stop
        );

        // bugpk（2026-10-15：付费歌只给外链，视为没有）
        let outer = json!({"status": 200, "url": "https://music.163.com/song/media/outer/url?id=1481929839.mp3",
            "size": "0B", "level": "标准音质"});
        assert_eq!(parse("bugpk", 200, outer), Reply::Stop);
        let ok =
            json!({"status": 200, "url": "https://m7.music.126.net/f.flac", "level": "超清母带"});
        assert_eq!(
            parse("bugpk", 200, ok),
            got("https://m7.music.126.net/f.flac", "超清母带")
        );
    }
}
