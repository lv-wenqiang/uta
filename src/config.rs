//! 配置文件：`~/.config/uta/config.toml` 或 `--config <path>`。
//!
//! 第三方接口地址与 apiKey 只从这里读取，源码中不内置。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use tracing::{debug, warn};

use crate::model::{Level, SourceKind};

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// QQ 第三方取链，例：`https://api.vkeys.cn/music/tencent/song/link`
    pub vkeys: EndpointConfig,
    /// QQ 无损 / 母带备用源（MusicFree 社区插件里的海棠接口），
    /// 例：`https://musicserver.haitangw.cc/v1/music/resolve-url`
    pub haitang: EndpointConfig,
    /// QQ 无损备用源（Python 版 L2 接口），例：`https://tang.api.s01s.cn/music_open_api.php`
    pub tang: EndpointConfig,
    pub netease: NeteaseConfig,
    pub defaults: Defaults,
    pub network: NetworkConfig,
    /// `uta sync` 的订阅
    pub sync: Vec<SyncEntry>,
    /// 已移除的 xcvts 接口（已下架）：旧配置里的这一段只提示、不报错。
    #[serde(rename = "xcvts")]
    legacy_xcvts: Option<toml::Value>,
    /// 配置文件里缺少、示例配置里有的第三方接口段（如 `haitang`），由 `load` 填写
    #[serde(skip)]
    pub missing_endpoints: Vec<String>,
}

/// 内置的示例配置（`uta config init` 写出的内容）。
pub const EXAMPLE: &str = include_str!("../config.example.toml");

/// 示例配置里的一个第三方接口段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleSection {
    /// 表名，如 `haitang`、`netease.bugpk`
    pub name: String,
    /// 原文：表头、注释与 `url` 行
    pub text: String,
}

/// 示例配置里的第三方接口段（含 `url` 的表，到空行为止），按出现顺序。
pub fn example_endpoints() -> Vec<ExampleSection> {
    let mut out = Vec::new();
    let mut cur: Option<ExampleSection> = None;
    for line in EXAMPLE.lines().chain([""]) {
        let t = line.trim();
        if t.is_empty() {
            if let Some(s) = cur.take()
                && s.text.lines().any(|l| l.trim_start().starts_with("url ="))
            {
                out.push(s);
            }
        } else if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            cur = Some(ExampleSection {
                name: name.to_string(),
                text: line.to_string(),
            });
        } else if let Some(s) = cur.as_mut() {
            s.text.push('\n');
            s.text.push_str(line);
        }
    }
    out
}

/// 用户配置原文里缺少的第三方接口段（写了 `url = ""` 的算已有）。
pub fn missing_endpoints(user_text: &str) -> Result<Vec<ExampleSection>> {
    let table: toml::Table = toml::from_str(user_text)?;
    let has = |name: &str| {
        let mut node = Some(&table);
        for key in name.split('.') {
            node = node
                .and_then(|t| t.get(key))
                .and_then(toml::Value::as_table);
        }
        node.is_some()
    };
    Ok(example_endpoints()
        .into_iter()
        .filter(|s| !has(&s.name))
        .collect())
}

/// 把缺少的接口段追加到用户配置原文末尾（不改动已有内容）。
pub fn append_endpoints(user_text: &str, sections: &[ExampleSection]) -> String {
    let mut out = user_text.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "# 以下由 uta config update 补充（uta {}）\n",
        env!("CARGO_PKG_VERSION")
    ));
    let body: Vec<&str> = sections.iter().map(|s| s.text.as_str()).collect();
    out.push_str(&body.join("\n\n"));
    out.push('\n');
    out
}

/// `[[sync]]` 的订阅类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncKind {
    Playlist,
    Chart,
    Album,
    ArtistTop,
    User,
}

/// `uta sync` 的一条订阅。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncEntry {
    /// 别名（`uta sync <名字>` 用）；不写时显示 target
    #[serde(default)]
    pub name: Option<String>,
    pub kind: SyncKind,
    /// 链接 / id / 榜单名 / 专辑名 / 歌手名 / 用户 id
    pub target: String,
    #[serde(default)]
    pub source: Option<SourceKind>,
    /// 输出目录，支持 `~/` 开头；默认 [defaults] output
    #[serde(default)]
    pub output: Option<String>,
    /// 前 N 首（artist-top 为热门歌曲数，默认 50；user 为前 N 个歌单）
    #[serde(default)]
    pub num: Option<u32>,
}

impl SyncEntry {
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.target.clone())
    }
}

/// 网络设置。
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// 代理，如 `socks5h://127.0.0.1:1080`；`"none"` 不用任何代理；不配置时读环境变量
    pub proxy: Option<String>,
}

/// 命令行未指定时使用的默认值。
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Defaults {
    /// 默认音源：`"qq"`、`"163"`，或列表 `["qq", "163"]`（多个只用于 search）；未指定为 qq
    #[serde(deserialize_with = "one_or_many")]
    pub source: Option<Vec<SourceKind>>,
    /// 输出目录，支持 `~/` 开头
    pub output: Option<String>,
    pub max_quality: Option<Level>,
    pub jobs: Option<u16>,
    pub download_jobs: Option<u16>,
    /// 文件名模板（单曲），见 `naming`
    pub name: Option<String>,
    /// 文件名模板（专辑 / 歌手下载等带曲序的歌）
    pub album_name: Option<String>,
    /// 下载存档文件，支持 `~/` 开头；不配置则不用存档
    pub archive: Option<String>,
    /// 歌单 / 榜单 / 专辑下载后写 `.m3u8` 播放列表，未配置为 false
    pub m3u: Option<bool>,
    /// 每次下载后把汇总写成 JSON 的文件（支持 `~/` 开头，`-` 为标准输出）；不配置则不写
    pub report: Option<String>,
    /// 下载后转换格式的预设（同 `uta convert -t`）；不配置则不转换
    pub convert: Option<String>,
    /// `convert` 用的 ffmpeg 路径（文件或所在目录，支持 `~/` 开头）
    pub ffmpeg: Option<String>,
    /// `convert` 为 flac / alac 时降到的采样率（Hz），只降不升
    pub convert_sample_rate: Option<u32>,
    /// `convert` 为 flac / alac 时降到的位深（16 / 24），只降不升
    pub convert_bit_depth: Option<u8>,
}

fn one_or_many<'de, D>(d: D) -> std::result::Result<Option<Vec<SourceKind>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(SourceKind),
        Many(Vec<SourceKind>),
    }
    Ok(Some(match OneOrMany::deserialize(d)? {
        OneOrMany::One(k) => vec![k],
        OneOrMany::Many(v) => v,
    }))
}

/// 把 `~/` 开头的路径展开到家目录。
pub fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map_or_else(|| PathBuf::from(p), |h| h.join(rest)),
        None if p == "~" => dirs::home_dir().unwrap_or_else(|| PathBuf::from(p)),
        None => PathBuf::from(p),
    }
}

/// 只有地址的第三方接口。
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EndpointConfig {
    /// 留空则不使用
    pub url: String,
}

impl EndpointConfig {
    pub fn enabled(&self) -> bool {
        !self.url.trim().is_empty()
    }
}

/// 网易云音乐的第三方接口。
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NeteaseConfig {
    /// 例：`https://music.tmetu.cn/api/`
    pub tmetu: EndpointConfig,
    /// 例：`https://api.chksz.com/api/163_music`
    pub chksz: EndpointConfig,
    /// 例：`https://dm.jfjt.cc/Song_V1`
    pub jfjt: EndpointConfig,
    /// 例：`https://api.yutangxiaowu.cn/api/music/Song_V1`
    pub yutangxiaowu: EndpointConfig,
    /// 例：`https://cocodownloader.markqq.com/api/url`
    pub cocodownloader: EndpointConfig,
    /// 例：`https://api.bugpk.com/api/163_music`
    pub bugpk: EndpointConfig,
}

impl NeteaseConfig {
    pub fn any_enabled(&self) -> bool {
        [
            &self.tmetu,
            &self.chksz,
            &self.jfjt,
            &self.yutangxiaowu,
            &self.cocodownloader,
            &self.bugpk,
        ]
        .iter()
        .any(|e| e.enabled())
    }
}

/// QQ 音乐用到的配置（配置文件里是顶层的 `[vkeys]`、`[haitang]`、`[tang]`）。
#[derive(Debug, Default, Clone)]
pub struct QqConfig {
    pub vkeys: EndpointConfig,
    pub haitang: EndpointConfig,
    pub tang: EndpointConfig,
}

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("uta").join("config.toml"))
}

impl Config {
    pub fn qq(&self) -> QqConfig {
        QqConfig {
            vkeys: self.vkeys.clone(),
            haitang: self.haitang.clone(),
            tang: self.tang.clone(),
        }
    }

    /// 是否配置了任何第三方取链接口。
    pub fn any_third_party(&self) -> bool {
        self.vkeys.enabled()
            || self.haitang.enabled()
            || self.tang.enabled()
            || self.netease.any_enabled()
    }

    pub fn parse(text: &str) -> Result<Config> {
        let c: Config = toml::from_str(text)?;
        if c.legacy_xcvts.is_some() {
            warn!("配置中的 [xcvts] 已不再支持（接口已下架），可以删除这一段");
        }
        let d = &c.defaults;
        if d.jobs.is_some_and(|j| !(1..=64).contains(&j)) {
            anyhow::bail!("defaults.jobs 须在 1..=64 之间");
        }
        if d.download_jobs.is_some_and(|j| !(1..=16).contains(&j)) {
            anyhow::bail!("defaults.download_jobs 须在 1..=16 之间");
        }
        for (key, tpl) in [("name", &d.name), ("album_name", &d.album_name)] {
            if let Some(t) = tpl {
                crate::naming::validate(t).with_context(|| format!("defaults.{key}"))?;
            }
        }
        Ok(c)
    }

    /// 读取配置：显式指定的路径必须存在；默认路径不存在时返回空配置。
    pub fn load(explicit: Option<&Path>) -> Result<Config> {
        let (path, required) = match explicit {
            Some(p) => (p.to_path_buf(), true),
            None => match default_path() {
                Some(p) => (p, false),
                None => return Ok(Config::default()),
            },
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                debug!(path = %path.display(), "读取配置");
                let mut c = Config::parse(&text)
                    .with_context(|| format!("配置文件格式错误：{}", path.display()))?;
                c.missing_endpoints = missing_endpoints(&text)
                    .map(|v| v.into_iter().map(|s| s.name).collect())
                    .unwrap_or_default();
                Ok(c)
            }
            Err(e) if !required && e.kind() == std::io::ErrorKind::NotFound => {
                debug!(path = %path.display(), "配置文件不存在，使用空配置");
                Ok(Config::default())
            }
            Err(e) => Err(e).with_context(|| format!("无法读取配置文件：{}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_entries_parse() {
        let c: Config = toml::from_str(
            r#"
            [[sync]]
            kind = "playlist"
            target = "https://y.qq.com/n/ryqq/playlist/7039749142"
            [[sync]]
            name = "热歌"
            kind = "chart"
            target = "热歌榜"
            source = "163"
            output = "~/Music/榜单"
            num = 50
            [[sync]]
            kind = "artist-top"
            target = "周杰伦"
        "#,
        )
        .unwrap();
        assert_eq!(c.sync.len(), 3);
        assert_eq!(c.sync[1].kind, SyncKind::Chart);
        assert_eq!(c.sync[1].source, Some(SourceKind::Netease));
        assert_eq!(c.sync[1].num, Some(50));
        assert_eq!(c.sync[1].label(), "热歌");
        assert_eq!(c.sync[2].label(), "周杰伦");
        assert_eq!(c.sync[2].kind, SyncKind::ArtistTop);
        assert!(Config::default().sync.is_empty());
    }

    #[test]
    fn sync_entry_errors() {
        let bad_kind = toml::from_str::<Config>("[[sync]]\nkind = \"song\"\ntarget = \"x\"");
        assert!(bad_kind.unwrap_err().to_string().contains("playlist"));
        assert!(toml::from_str::<Config>("[[sync]]\nkind = \"album\"").is_err());
        assert!(
            toml::from_str::<Config>("[[sync]]\nkind = \"album\"\ntarget = \"x\"\nfoo = 1")
                .is_err()
        );
    }

    #[test]
    fn parse_full() {
        let c = Config::parse(
            r#"
            [vkeys]
            url = "https://example.com/link"
            [haitang]
            url = "https://example.com/resolve-url"
            [tang]
            url = "https://example.com/tang"
            "#,
        )
        .unwrap();
        assert!(c.vkeys.enabled());
        assert!(c.haitang.enabled());
        assert!(c.tang.enabled());
        assert!(c.qq().haitang.enabled());
    }

    #[test]
    fn netease_and_source() {
        let c = Config::parse(
            "[netease.tmetu]\nurl = \"https://example.com/api/\"\n[defaults]\nsource = \"netease\"",
        )
        .unwrap();
        assert!(c.netease.tmetu.enabled());
        assert_eq!(c.defaults.source, Some(vec![SourceKind::Netease]));
        assert!(Config::parse("[defaults]\nsource = \"kugou\"").is_err());
        let c = Config::parse("[defaults]\nsource = \"163\"").unwrap();
        assert_eq!(c.defaults.source, Some(vec![SourceKind::Netease]));
        let c = Config::parse("[defaults]\nsource = [\"qq\", \"163\"]").unwrap();
        assert_eq!(
            c.defaults.source,
            Some(vec![SourceKind::Qq, SourceKind::Netease])
        );
        assert_eq!(Config::parse("").unwrap().defaults.source, None);
        assert!(Config::parse("[netease]\nfoo = 1").is_err());
    }

    #[test]
    fn legacy_xcvts_section_is_ignored() {
        let c = Config::parse("[xcvts]\nurl = \"https://x\"\napi_key = \"k\"").unwrap();
        assert!(c.legacy_xcvts.is_some());
        assert!(!c.vkeys.enabled() && !c.tang.enabled());
    }

    #[test]
    fn empty_and_partial() {
        let c = Config::parse("").unwrap();
        assert!(!c.vkeys.enabled());
        assert!(!c.tang.enabled());
        assert!(
            Config::parse("[tang]\nurl = \"https://x\"")
                .unwrap()
                .tang
                .enabled()
        );
    }

    #[test]
    fn parse_defaults() {
        let c = Config::parse(
            "[defaults]\noutput = \"~/Music\"\nmax_quality = \"sq\"\njobs = 4\ndownload_jobs = 2",
        )
        .unwrap();
        assert_eq!(c.defaults.max_quality, Some(Level::Sq));
        assert_eq!(
            (c.defaults.jobs, c.defaults.download_jobs),
            (Some(4), Some(2))
        );
        assert!(Config::parse("[defaults]\nmax_quality = \"ultra\"").is_err());
        assert!(Config::parse("[defaults]\njobs = 0").is_err());
        assert!(Config::parse("[defaults]\ndownload_jobs = 17").is_err());
    }

    #[test]
    fn name_templates() {
        let c = Config::parse(
            "[defaults]\nname = \"{artist} - {title}\"\nalbum_name = \"{album}/{track:02} {title}\"",
        )
        .unwrap();
        assert_eq!(c.defaults.name.as_deref(), Some("{artist} - {title}"));
        assert!(Config::parse("[defaults]\nname = \"{nope}\"").is_err());
    }

    #[test]
    fn home_expansion() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home("~/Music"), home.join("Music"));
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("/abs/~x"), PathBuf::from("/abs/~x"));
        assert_eq!(expand_home("rel"), PathBuf::from("rel"));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::parse("[vkeys]\nurll = \"x\"").is_err());
    }

    #[test]
    fn example_file_parses() {
        let c = Config::parse(EXAMPLE).unwrap();
        assert!(c.vkeys.enabled() && c.haitang.enabled() && c.tang.enabled());
        let n = &c.netease;
        // 示例里每个网易云第三方接口都要有地址
        for p in crate::netease::third_party::PROVIDERS {
            assert!(
                !p.base(n).is_empty(),
                "config.example.toml 缺少 [netease.{}]",
                p.name
            );
        }
        assert!(c.legacy_xcvts.is_none());
    }

    #[test]
    fn example_endpoint_sections() {
        let names: Vec<String> = example_endpoints().into_iter().map(|s| s.name).collect();
        assert_eq!(&names[..3], ["vkeys", "haitang", "tang"]);
        // 每个网易云第三方接口都在，且 [network] / [defaults] 不算接口段
        for p in crate::netease::third_party::PROVIDERS {
            assert!(names.contains(&format!("netease.{}", p.name)));
        }
        assert_eq!(
            names.len(),
            3 + crate::netease::third_party::PROVIDERS.len()
        );
        let haitang = &example_endpoints()[1];
        assert!(haitang.text.starts_with("[haitang]\n# "));
        assert!(haitang.text.ends_with("resolve-url\""));
    }

    #[test]
    fn missing_and_append() {
        // 0.3.0 时代的配置：没有 haitang；tang 写了空地址（主动关闭）也算已有
        let old = "[vkeys]\nurl = \"https://v\"\n\n[tang]\nurl = \"\"\n\n[netease]\ntmetu = { url = \"https://t\" }\n\n[[sync]]\nkind = \"chart\"\ntarget = \"热歌榜\"\n";
        let missing: Vec<String> = missing_endpoints(old)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(missing.contains(&"haitang".to_string()));
        assert!(missing.contains(&"netease.bugpk".to_string()));
        assert!(
            !missing
                .iter()
                .any(|n| n == "vkeys" || n == "tang" || n == "netease.tmetu")
        );
        // 追加后：原内容不变、能解析、不再缺少；[[sync]] 后面接新表也不会并进去
        let sections = missing_endpoints(old).unwrap();
        let new = append_endpoints(old, &sections);
        assert!(new.starts_with(old.trim_end()));
        let c = Config::parse(&new).unwrap();
        assert!(c.haitang.enabled() && c.netease.bugpk.enabled() && !c.tang.enabled());
        assert_eq!(c.sync.len(), 1);
        assert!(missing_endpoints(&new).unwrap().is_empty());
        // 示例配置自身什么都不缺
        assert!(missing_endpoints(EXAMPLE).unwrap().is_empty());
    }

    #[test]
    fn missing_explicit_path_errors() {
        assert!(Config::load(Some(Path::new("/nonexistent/uta.toml"))).is_err());
    }
}
