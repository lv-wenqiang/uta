//! 与音源无关的数据结构：歌曲、品质档位、解析结果。各音源模块负责把自己的响应转换成这些类型。

use serde::Serialize;

use crate::probe::ProbeResult;

/// 音源。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, serde::Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    /// QQ 音乐
    #[default]
    Qq,
    /// 网易云音乐
    Netease,
}

impl SourceKind {
    /// 表格里显示的简称。
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Qq => "QQ",
            SourceKind::Netease => "网易",
        }
    }
}

impl std::fmt::Display for SourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SourceKind::Qq => "qq",
            SourceKind::Netease => "netease",
        })
    }
}

/// 专辑内的曲序信息（只在专辑下载中填充，写入标签用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Track {
    /// 在专辑曲目列表中的位置（从 1 开始）
    pub number: u32,
    pub total: u32,
    /// (碟号, 总碟数)，只有多碟专辑才有
    pub disc: Option<(u32, u32)>,
}

/// 一首歌（仅保留下游需要的字段）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct Song {
    pub source: SourceKind,
    /// 音源内的歌曲标识：QQ 为 songmid，网易为数字 id
    pub id: String,
    pub title: String,
    pub singers: Vec<String>,
    pub album: String,
    /// 音源内的专辑标识：QQ 为 albummid，网易为数字 id
    pub album_id: String,
    /// 时长（秒）
    pub interval: u64,
    /// 搜索接口给出的各品质文件大小（字节，0 表示无；仅作参考）
    pub size_flac: u64,
    pub size_320mp3: u64,
    pub size_hires: u64,
    pub cover_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
}

impl Song {
    pub fn singer_text(&self) -> String {
        self.singers.join(", ")
    }
}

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
    /// 臻品母带 / 超清母带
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

/// 解析选项。
#[derive(Debug, Clone, Copy)]
pub struct ResolveOptions {
    /// 第三方接口拿不到无损就放弃
    pub lossless_only: bool,
    /// 不取高于此档位的音质
    pub max_level: Level,
}

/// 一首歌解析出的直链。
#[derive(Debug, Clone, Serialize)]
pub struct Resolved {
    /// 取到链接的接口，如 "vkeys"、"官方"
    pub via: &'static str,
    /// 品质说明，如 "SQ无损"
    pub quality: String,
    pub level: Level,
    #[serde(flatten)]
    pub probe: ProbeResult,
    /// 下载时要带的 Referer
    #[serde(skip)]
    pub referer: Option<&'static str>,
}

/// Python 版的低质过滤：`size*8 < 320000*duration` 视为低质（仅用于第三方接口）。
pub fn below_320k(size: u64, duration_s: u64) -> bool {
    (size as u128) * 8 < 320_000u128 * duration_s as u128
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
    fn level_order() {
        assert!(Level::Master > Level::Atmos && Level::Atmos > Level::Hires);
        assert!(Level::Hires > Level::Sq && Level::Sq > Level::Hq && Level::Hq > Level::Std);
    }

    #[test]
    fn source_kind_names() {
        assert_eq!(SourceKind::default(), SourceKind::Qq);
        assert_eq!(SourceKind::Netease.to_string(), "netease");
        assert_eq!(SourceKind::Qq.label(), "QQ");
        assert_eq!(
            serde_json::to_value(SourceKind::Netease).unwrap(),
            "netease"
        );
    }
}
