//! 命令行定义，以及命令行、配置文件 `[defaults]`、内置默认值合并后的最终设置。

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use crate::archive;
use crate::config::{Defaults, expand_home};
use crate::model::{AlbumKind, AlbumOrder, Level, ResolveOptions, Song, SourceKind};
use crate::naming;
use crate::report;

#[derive(Parser)]
#[command(
    name = "uta",
    version,
    about = "音乐搜索 / 下载，支持 QQ 音乐、网易云音乐、咪咕音乐（仅供学习研究，禁止商业用途）"
)]
pub struct Cli {
    /// 配置文件路径（默认 ~/.config/uta/config.toml）
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// 输出调试日志（-vv 更详细）
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
    /// 代理：http:// https:// socks5:// socks5h://，none 表示不用代理（包括环境变量）
    /// [默认: 配置 [network] proxy，未配置则读 HTTPS_PROXY 等环境变量]
    #[arg(long, global = true, value_name = "URL")]
    pub proxy: Option<String>,
    /// 清空接口熔断缓存（~/.cache/uta/breakers.json）后再运行
    #[arg(long, global = true)]
    pub reset_breakers: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args, Clone, Default)]
pub struct CommonArgs {
    /// 音源：qq | netease（或 163）[默认: qq]；粘贴的链接会自动识别音源。
    /// search 可同时搜多个：-s qq,163
    #[arg(
        short = 's',
        long,
        value_enum,
        value_delimiter = ',',
        value_name = "SOURCE"
    )]
    pub source: Vec<SourceKind>,
    /// 只保留无损结果（第三方接口拿不到无损即丢弃）
    #[arg(long)]
    pub lossless: bool,
    /// 不从其他音源补链接（默认本音源拿不到时，到其他音源找同一首歌）
    #[arg(long)]
    pub no_fallback: bool,
    /// 最高音质档位 [默认: master，即臻品母带，单首常达 150–200MB]
    #[arg(short = 'q', long, value_enum)]
    pub max_quality: Option<Level>,
    /// 输出目录 [默认: 当前目录]
    #[arg(short = 'o', long, value_name = "DIR")]
    pub output: Option<PathBuf>,
    /// 解析并发数 [默认: 8]
    #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
    pub jobs: Option<u16>,
    /// 下载并发数 [默认: 4]
    #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
    pub download_jobs: Option<u16>,
    /// 文件名模板，`/` 表示子目录；字段：{title} {artist} {album} {track} {track:02} {disc} {id} {source}
    /// [默认: "{title} - {artist}"，专辑 / 歌手下载为 "{track:02}. {title} - {artist}"]
    #[arg(long, value_name = "TEMPLATE")]
    pub name: Option<String>,
    /// 下载存档：记录下载过的歌，下次直接跳过 [默认: 配置 [defaults] archive，未配置则不用]
    #[arg(long, value_name = "FILE", conflicts_with = "no_archive")]
    pub archive: Option<PathBuf>,
    /// 本次不使用下载存档（不跳过、也不记录）
    #[arg(long)]
    pub no_archive: bool,
    /// 运行结束时把下载汇总写成 JSON（- 为标准输出）[默认: 配置 [defaults] report，未配置则不写]
    #[arg(long, value_name = "FILE")]
    pub report: Option<PathBuf>,
    /// 下载后用外部 ffmpeg 转换格式，转换成功后不保留原文件；预设同 uta convert -t：
    /// flac, alac, mp3-320, mp3-256, mp3-192, mp3-128, mp3-v0, mp3-v2, aac-256, aac-192, aac-128
    /// [默认: 配置 [defaults] convert，未配置则不转换]
    #[arg(long, value_name = "PRESET", conflicts_with = "no_convert")]
    pub convert: Option<crate::convert::Target>,
    /// 本次不转换（忽略配置里的 convert）
    #[arg(long)]
    pub no_convert: bool,
    /// --convert 用的 ffmpeg（文件或所在目录）[默认: 配置 [defaults] ffmpeg，否则依次找当前目录、uta 所在目录、PATH]
    #[arg(long, value_name = "PATH")]
    pub ffmpeg: Option<PathBuf>,
    /// --convert 为 flac / alac 时：采样率高于此值就降到此值（Hz，如 44100；不会升采样）[默认: 配置 [defaults] convert_sample_rate]
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(8000..=384000))]
    pub sample_rate: Option<u32>,
    /// --convert 为 flac / alac 时：位深高于此值就降到此值（16 或 24；不会升位深）[默认: 配置 [defaults] convert_bit_depth]
    #[arg(long, value_name = "BITS", value_parser = clap::builder::PossibleValuesParser::new(["16", "24"]))]
    pub bit_depth: Option<String>,
}

/// 合并命令行、配置文件 `[defaults]`、内置默认值后的最终设置。
#[derive(Debug, Clone)]
pub struct Settings {
    /// 去重后的音源列表（至少一个）；除 search 外只用第一个
    pub sources: Vec<SourceKind>,
    /// 本音源拿不到链接时到其他音源补
    pub fallback: bool,
    pub opts: ResolveOptions,
    pub output: PathBuf,
    pub jobs: usize,
    pub download_jobs: usize,
    pub naming: naming::Naming,
    pub archive: Option<std::sync::Arc<archive::Archive>>,
    /// 集合下载后写 `.m3u8`
    pub m3u: bool,
    /// 只统计要下载的新歌，不解析、不下载（`uta sync --dry-run`）
    pub dry_run: bool,
    /// 下载后转换格式（`--convert`）
    pub convert: Option<crate::convert::OnDownload>,
}

#[derive(Subcommand)]
pub enum Command {
    /// 搜索歌曲 → 表格 → 交互多选 → 下载
    Search {
        /// 搜索关键词
        keyword: String,
        /// 取多少条搜索结果（多音源时为每个音源各取 N 条）
        #[arg(short = 'n', long, default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=200))]
        num: u16,
        /// 从第几页开始（每页 N 条，多音源时每个音源各取一页）；交互多选里还可继续加载下一页
        #[arg(short = 'p', long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        page: u32,
        /// 只输出 JSON，不交互、不下载
        #[arg(long)]
        json: bool,
        /// 多音源时不合并重复歌曲（默认同一首歌只保留音质更好的一份）
        #[arg(long)]
        no_merge: bool,
        /// 只保留现场版（歌名或专辑名含 Live / 现场 / 演唱会 / 巡回）
        #[arg(long, conflicts_with = "no_live")]
        live: bool,
        /// 排除现场版
        #[arg(long)]
        no_live: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 下载歌单（歌单链接、数字 ID，或关键词搜索歌单）
    Playlist {
        /// 歌单链接、ID 或关键词，如 https://y.qq.com/n/ryqq/playlist/7039749142、https://music.163.com/#/playlist?id=3778678、"周杰伦"
        playlist: String,
        /// 只取前 N 首
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 只输出 JSON，不交互、不下载（关键词时输出歌单搜索结果）
        #[arg(long)]
        json: bool,
        /// 不弹出选择：关键词时取第 1 个歌单，并下载全部曲目
        #[arg(short = 'y', long)]
        yes: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 下载专辑（关键词、专辑链接，或 --mid）
    Album {
        /// 专辑关键词或专辑链接（如 https://y.qq.com/n/ryqq/albumDetail/0024bjiL2aocxT）
        #[arg(required_unless_present = "mid", conflicts_with = "mid")]
        query: Option<String>,
        /// 直接指定专辑：QQ 为 14 位 albummid 或数字 albumID，网易为数字 id
        #[arg(long, value_name = "MID")]
        mid: Option<String>,
        /// 只取前 N 首
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 只输出 JSON，不交互、不下载（关键词时输出专辑搜索结果）
        #[arg(long)]
        json: bool,
        /// 不弹出选择：关键词时取第 1 个专辑，并下载全部曲目
        #[arg(short = 'y', long)]
        yes: bool,
        /// 补全到本地目录：按标签 / 文件名匹配目录里已有的文件，只下载缺的曲目（忽略 -o，直接下载到该目录）
        #[arg(long, value_name = "DIR")]
        fill: Option<PathBuf>,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 按歌手下载专辑：歌手名 / 歌手链接 / --mid → 专辑列表多选 → 逐张下载；--top 改为下载热门歌曲
    Artist {
        /// 歌手名或歌手链接（如 https://y.qq.com/n/ryqq/singer/0025NhlN2yWrP4）
        #[arg(required_unless_present = "mid", conflicts_with = "mid")]
        query: Option<String>,
        /// 直接指定歌手：QQ 为 14 位 singermid，网易为数字 id
        #[arg(long, value_name = "MID")]
        mid: Option<String>,
        /// 只列出这些类型的专辑（可多个，逗号分隔）
        #[arg(
            short = 't',
            long = "type",
            value_enum,
            value_delimiter = ',',
            value_name = "TYPE"
        )]
        kinds: Vec<AlbumKind>,
        /// 专辑排序
        #[arg(long, value_enum, default_value_t = AlbumOrder::New)]
        order: AlbumOrder,
        /// 只取前 N 张专辑（在类型过滤之后）
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 不按专辑，改为下载热门歌曲前 N 首（不写 N 为 50；网易云最多 50）→ <输出目录>/<歌手 - 热门歌曲>/
        #[arg(
            long,
            value_name = "N",
            num_args = 0..=1,
            default_missing_value = "50",
            value_parser = clap::value_parser!(u32).range(1..=1000),
            conflicts_with_all = ["kinds", "num"]
        )]
        top: Option<u32>,
        /// 只输出专辑列表（--top 时为歌曲）JSON，不交互、不下载
        #[arg(long)]
        json: bool,
        /// 不弹出选择，下载列表中的全部专辑（--top 时为全部歌曲）
        #[arg(short = 'y', long)]
        yes: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 排行榜：不带参数时列出榜单供选择；榜单名（可只写一部分）或 id → 下载到 <输出目录>/<音源 - 榜单名>/
    Chart {
        /// 榜单名或 id，如「热歌榜」「飙升」「26」
        chart: Option<String>,
        /// 只取前 N 首
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 只输出 JSON，不交互、不下载（不指定榜单时输出榜单列表）
        #[arg(long)]
        json: bool,
        /// 不弹出选择，直接下载全部
        #[arg(short = 'y', long)]
        yes: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 用户的公开歌单：QQ 号 / 用户主页链接（网易云为用户 id）→ 歌单列表多选 → 逐个下载到 <输出目录>/<歌单名>/
    User {
        /// 用户 id 或主页链接，如 https://music.163.com/#/user/home?id=32953014、
        /// https://y.qq.com/n/ryqq/profile/create?uin=owEz7enz7eolov**（QQ 只能取到用户创建的歌单）
        user: String,
        /// 只列出用户自己创建的歌单（网易云默认还列出收藏的歌单）
        #[arg(long)]
        created: bool,
        /// 只取前 N 个歌单
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 只输出歌单列表 JSON，不交互、不下载
        #[arg(long)]
        json: bool,
        /// 不弹出选择，下载列表中的全部歌单
        #[arg(short = 'y', long)]
        yes: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 给已有的音频文件补标签、曲序、封面、内嵌歌词与 .lrc（按标签或文件名「歌名 - 歌手」搜索匹配；已有字段不覆盖）
    Tag {
        /// 音频文件或目录（目录递归查找 flac / mp3 / m4a / ogg）
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// 到哪些音源匹配，按顺序尝试（逗号分隔，如 -s qq,163）[默认: [defaults] source，未配置为 qq]
        #[arg(
            short = 's',
            long,
            value_enum,
            value_delimiter = ',',
            value_name = "SOURCE"
        )]
        source: Vec<SourceKind>,
        /// 只显示每个文件匹配到哪首歌，不写入
        #[arg(long)]
        dry_run: bool,
        /// 并发数 [默认: 4]
        #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=16))]
        jobs: Option<u16>,
    },
    /// 把已有的有损文件（mp3 / m4a / ogg）升级为无损：匹配 → 下载到原位置（换扩展名）→ 原文件移到 .uta-replaced/
    Upgrade {
        /// 文件或目录（目录递归）
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// 到哪些音源匹配（逗号分隔，按顺序尝试）[默认: [defaults] source，未配置为 qq]
        #[arg(
            short = 's',
            long,
            value_enum,
            value_delimiter = ',',
            value_name = "SOURCE"
        )]
        source: Vec<SourceKind>,
        /// 最高音质档位（至少 sq）[默认: master，单首常达 150–200MB]
        #[arg(short = 'q', long, value_enum)]
        max_quality: Option<Level>,
        /// 匹配与解析并发数 [默认: 8]
        #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
        jobs: Option<u16>,
        /// 下载并发数 [默认: 4]
        #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
        download_jobs: Option<u16>,
        /// 不从其他音源补链接
        #[arg(long)]
        no_fallback: bool,
        /// 只列出每个文件能升级到什么，不下载
        #[arg(long)]
        dry_run: bool,
        /// 运行结束时把汇总写成 JSON（- 为标准输出）[默认: 配置 [defaults] report]
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
    },
    /// 同步配置文件里的订阅（[[sync]]：歌单 / 榜单 / 专辑 / 歌手热门 / 用户歌单），只下载新歌
    Sync {
        /// 只同步这些订阅（名字或序号）；不写为全部
        #[arg(value_name = "NAME")]
        only: Vec<String>,
        /// 列出全部订阅
        #[arg(long, conflicts_with = "dry_run")]
        list: bool,
        /// 只显示每条订阅有几首新歌，不下载
        #[arg(long)]
        dry_run: bool,
        /// 只保留无损结果
        #[arg(long)]
        lossless: bool,
        /// 不从其他音源补链接
        #[arg(long)]
        no_fallback: bool,
        /// 最高音质档位 [默认: master]
        #[arg(short = 'q', long, value_enum)]
        max_quality: Option<Level>,
        /// 解析并发数 [默认: 8]
        #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
        jobs: Option<u16>,
        /// 下载并发数 [默认: 4]
        #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
        download_jobs: Option<u16>,
        /// 运行结束时把汇总写成 JSON（- 为标准输出）[默认: 配置 [defaults] report]
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
    },
    /// 离线查找重复歌曲（同歌名、同歌手、同专辑、同版本、时长相近），列出各版本并标出建议保留的；默认不改动文件
    Dupes {
        /// 文件或目录（目录递归）
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// 只输出 JSON
        #[arg(long, conflicts_with_all = ["clean", "delete"])]
        json: bool,
        /// 快捷清理：把每组里非建议保留的版本（连同同名 .lrc）移到各扫描根目录下的 .uta-duplicates/；被清理的在专辑文件夹里时，保留版本会搬进该专辑文件夹
        #[arg(long, conflicts_with = "delete")]
        clean: bool,
        /// 快捷清理：直接永久删除非建议保留的版本（交互环境下要输入 yes 确认）
        #[arg(long)]
        delete: bool,
        /// 与 --clean / --delete 合用：只显示会清理多少，不真的动文件
        #[arg(long)]
        dry_run: bool,
        /// 与 --delete 合用：跳过确认
        #[arg(short = 'y', long, requires = "delete")]
        yes: bool,
    },
    /// 离线按专辑标签把音频文件归类到子文件夹（目录本身为归类根，单个文件以所在目录为根）；
    /// 没有专辑标签的、目标已存在的跳过，不覆盖、不改标签
    Organize {
        /// 文件或目录（目录递归）
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// 只显示会移动到哪里，不真的移动
        #[arg(long)]
        dry_run: bool,
        /// 只输出 JSON
        #[arg(long)]
        json: bool,
        /// 目录结构：album（`歌手 - 专辑/`，默认）或 apple（`专辑艺人/专辑/01 歌名.ext`，会重命名文件）
        #[arg(long, value_enum, default_value_t)]
        layout: crate::organize::Layout,
    },
    /// 离线转换音频格式（需要外部 ffmpeg）：默认原文件移到各扫描根目录下的 .uta-converted/，新文件放在原位置（换扩展名）；
    /// 指定 --output 时原文件不动，结果按相对路径输出到该目录
    Convert {
        /// 文件或目录（目录递归）
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// 目标格式：flac, alac, mp3-320, mp3-256, mp3-192, mp3-128, mp3-v0, mp3-v2, aac-256, aac-192, aac-128
        #[arg(short = 't', long = "to", required = true, value_name = "PRESET")]
        to: crate::convert::Target,
        /// ffmpeg 的路径（文件或所在目录）[默认: 依次找当前目录、uta 所在目录、PATH]
        #[arg(long, value_name = "PATH")]
        ffmpeg: Option<PathBuf>,
        /// 输出目录：指定后不移动原文件，转换结果按相对扫描根的路径放到这里（目标已存在则跳过）
        #[arg(short = 'o', long, value_name = "DIR")]
        output: Option<PathBuf>,
        /// flac / alac 目标：采样率高于此值时降到此值（Hz，如 44100、48000；不会升采样）
        #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(8000..=384000))]
        sample_rate: Option<u32>,
        /// flac / alac 目标：位深高于此值时降到此值（16 或 24；不会升位深）
        #[arg(long, value_name = "BITS", value_parser = clap::builder::PossibleValuesParser::new(["16", "24"]))]
        bit_depth: Option<String>,
        /// 跳过有损转有损（不同编码的二次有损压缩，如 ogg → mp3、aac → mp3）；同编码降码率仍执行。
        /// 配合 -o 时，原文件会按原扩展名放进输出目录，并删掉该位置以前转出来的旧文件
        #[arg(long)]
        skip_lossy: bool,
        /// 只列出会转换哪些文件，不真的转换（仍要求能找到 ffmpeg）
        #[arg(long)]
        dry_run: bool,
        /// 并发数 [默认: CPU 核数，最多 8]
        #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=32))]
        jobs: Option<u16>,
    },
    /// 检查各音源的搜索、歌词与每个取链接口是否可用
    Doctor {
        /// 要检查的音源（逗号分隔，如 -s qq,163）[默认: 与其他命令相同，即 [defaults] source，未配置为 qq]
        #[arg(
            short = 's',
            long,
            value_enum,
            value_delimiter = ',',
            value_name = "SOURCE"
        )]
        source: Vec<SourceKind>,
    },
    /// 输出 shell 补全脚本，如 `uta completions zsh > ~/.zfunc/_uta`
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// 配置文件相关
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// 按歌曲 id / 歌曲链接直接下载（非交互）
    Get {
        /// 一个或多个歌曲 id 或链接：QQ 为 songmid / 数字 songid，网易为数字 id（需 -s netease）；
        /// QQ / 网易链接（含分享短链）自动识别音源；也可以写「歌名 - 歌手」，按关键词搜索并要求歌名、歌手一致
        #[arg(required_unless_present = "input", value_name = "SONG")]
        mids: Vec<String>,
        /// 从文件读取（`-` 为标准输入），每行一项，格式同 SONG；空行和 # 开头的行忽略
        #[arg(short = 'i', long, value_name = "FILE")]
        input: Option<String>,
        #[command(flatten)]
        common: CommonArgs,
    },
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// 显示配置文件路径
    Path,
    /// 用示例内容生成配置文件
    Init {
        /// 已存在时覆盖
        #[arg(long)]
        force: bool,
    },
    /// 把新版本新增的第三方接口段追加到已有配置文件末尾（不改动已有内容）
    Update {
        /// 只打印要追加的内容，不写入
        #[arg(long)]
        dry_run: bool,
    },
}

impl CommonArgs {
    /// 优先级：命令行 > 配置文件 `[defaults]` > 内置默认。
    pub fn settings(&self, d: &Defaults) -> Result<Settings> {
        let max_level = self.max_quality.or(d.max_quality).unwrap_or(Level::Master);
        if self.lossless && max_level < Level::Sq {
            anyhow::bail!(
                "--lossless 与最高音质 {max_level} 冲突：无损至少需要 sq（可用 -q sq 覆盖配置）"
            );
        }
        let output = match (&self.output, &d.output) {
            (Some(p), _) => p.clone(),
            (None, Some(p)) => expand_home(p),
            (None, None) => PathBuf::from("."),
        };
        Ok(Settings {
            sources: source_list(&self.source, d),
            fallback: !self.no_fallback,
            opts: ResolveOptions {
                lossless_only: self.lossless,
                max_level,
            },
            output,
            jobs: self.jobs.or(d.jobs).unwrap_or(8) as usize,
            download_jobs: self.download_jobs.or(d.download_jobs).unwrap_or(4) as usize,
            naming: self.naming(d)?,
            archive: match (&self.archive, &d.archive) {
                _ if self.no_archive => None,
                (Some(p), _) => Some(p.clone()),
                (None, Some(p)) => Some(expand_home(p)),
                (None, None) => None,
            }
            .map(|p| archive::Archive::load(&p).map(std::sync::Arc::new))
            .transpose()?,
            m3u: d.m3u.unwrap_or(false),
            dry_run: false,
            convert: self.on_download(d)?,
        })
    }

    /// 下载后转换：命令行 `--convert` > 配置 `convert`；启用时立即确认 ffmpeg 可用。
    fn on_download(&self, d: &Defaults) -> Result<Option<crate::convert::OnDownload>> {
        let explicit_opts = self.sample_rate.is_some() || self.bit_depth.is_some();
        if explicit_opts && (self.no_convert || (self.convert.is_none() && d.convert.is_none())) {
            anyhow::bail!("--sample-rate / --bit-depth 需要与 --convert（或配置 convert）一起用");
        }
        let target = match (&self.convert, &d.convert) {
            _ if self.no_convert => return Ok(None),
            (Some(t), _) => *t,
            (None, Some(t)) => t
                .parse()
                .map_err(|e: String| anyhow::anyhow!("配置 [defaults] convert：{e}"))?,
            (None, None) => return Ok(None),
        };
        let ffmpeg = self
            .ffmpeg
            .clone()
            .or_else(|| d.ffmpeg.as_deref().map(expand_home));
        let bit_depth = match &self.bit_depth {
            Some(b) => Some(b.parse().expect("已由 clap 限定为 16 / 24")),
            None => match d.convert_bit_depth {
                None | Some(16 | 24) => d.convert_bit_depth,
                Some(b) => {
                    anyhow::bail!("配置 [defaults] convert_bit_depth 只能是 16 或 24，现在是 {b}")
                }
            },
        };
        let sample_rate = self.sample_rate.or(d.convert_sample_rate);
        if let Some(r) = sample_rate
            && !(8000..=384000).contains(&r)
        {
            anyhow::bail!("配置 [defaults] convert_sample_rate 超出范围（8000–384000）：{r}");
        }
        // 配置里的降采样只对无损目标生效；命令行显式给了才在有损目标上报错
        let opts = crate::convert::Options {
            sample_rate,
            bit_depth,
        };
        let opts = if target.lossless() || explicit_opts {
            opts
        } else {
            crate::convert::Options::default()
        };
        crate::convert::OnDownload::new(target, opts, ffmpeg.as_deref())
            .map(Some)
            .context("--convert")
    }

    /// 命令行 `--name` 同时用于单曲与带曲序的歌；配置文件可分别指定。
    pub fn naming(&self, d: &Defaults) -> Result<naming::Naming> {
        if let Some(t) = &self.name {
            naming::validate(t).context("--name")?;
            return Ok(naming::Naming {
                single: t.clone(),
                album: t.clone(),
            });
        }
        let def = naming::Naming::default();
        Ok(naming::Naming {
            single: d.name.clone().unwrap_or(def.single),
            album: d.album_name.clone().unwrap_or(def.album),
        })
    }
}

impl Settings {
    /// 去掉下载存档里已有的歌（未启用存档时原样返回）。
    pub fn skip_archived(&self, songs: Vec<Song>) -> Vec<Song> {
        let Some(a) = &self.archive else {
            return songs;
        };
        let (kept, skipped) = a.filter(songs);
        if !skipped.is_empty() {
            eprintln!(
                "{} 首已在下载存档中，跳过（--no-archive 可忽略存档）",
                skipped.len()
            );
        }
        for s in &skipped {
            report::record_song(report::Status::Archived, s, None);
        }
        kept
    }

    /// `--json` 只输出结果：不按存档过滤。
    pub fn without_archive(&self) -> Settings {
        Settings {
            archive: None,
            ..self.clone()
        }
    }

    /// 主音源（非 search 命令只用它）。
    pub fn source(&self) -> SourceKind {
        self.sources[0]
    }

    /// 输入是 QQ / 网易链接时用链接的音源，否则用主音源。
    pub fn source_for(&self, input: &str) -> SourceKind {
        crate::source::detect(input).unwrap_or(self.source())
    }

    /// 只有 search 支持多个音源。
    pub fn single(self, command: &str) -> Result<Settings> {
        if self.sources.len() > 1 {
            anyhow::bail!("{command} 只支持一个音源，-s 只能给一个值（多音源仅用于 search）");
        }
        Ok(self)
    }
}

/// 本次运行要写的汇总文件：下载类命令的 `--report` / `[defaults] report`；
/// `--json`、`--dry-run`、`--list` 这类不下载的运行不写。
pub fn report_path_for(cmd: &Command, d: &Defaults) -> Option<PathBuf> {
    let (report, skip) = match cmd {
        Command::Search { common, json, .. }
        | Command::Playlist { common, json, .. }
        | Command::Album { common, json, .. }
        | Command::Artist { common, json, .. }
        | Command::Chart { common, json, .. }
        | Command::User { common, json, .. } => (&common.report, *json),
        Command::Get { common, .. } => (&common.report, false),
        Command::Upgrade {
            report, dry_run, ..
        } => (report, *dry_run),
        Command::Sync {
            report,
            dry_run,
            list,
            ..
        } => (report, *dry_run || *list),
        _ => return None,
    };
    if skip {
        return None;
    }
    report
        .clone()
        .or_else(|| d.report.as_deref().map(expand_home))
}

/// 音源列表：命令行没给时用配置的默认音源，都没有则为 QQ；去重保序，至少一个。
pub fn source_list(cli: &[SourceKind], defaults: &Defaults) -> Vec<SourceKind> {
    let list = if cli.is_empty() {
        defaults.source.as_deref().unwrap_or_default()
    } else {
        cli
    };
    let mut seen = std::collections::HashSet::new();
    let mut kinds: Vec<SourceKind> = list.iter().copied().filter(|k| seen.insert(*k)).collect();
    if kinds.is_empty() {
        kinds.push(SourceKind::default());
    }
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Defaults;

    fn get_args(args: &[&str]) -> CommonArgs {
        let mut v = vec!["uta", "get", "m"];
        v.extend(args);
        match Cli::parse_from(v).command {
            Command::Get { common, .. } => common,
            _ => unreachable!(),
        }
    }

    #[test]
    fn report_flag_parses() {
        let c = get_args(&["--report", "-"]);
        assert_eq!(c.report.as_deref(), Some(std::path::Path::new("-")));
        let cmd = |args: &[&str]| {
            let mut v = vec!["uta", "get", "m"];
            v.extend(args);
            Cli::parse_from(v).command
        };
        let d = Defaults {
            report: Some("/r.json".into()),
            ..Defaults::default()
        };
        assert_eq!(
            report_path_for(&cmd(&[]), &d),
            Some(PathBuf::from("/r.json"))
        );
        assert_eq!(
            report_path_for(&cmd(&["--report", "-"]), &d),
            Some(PathBuf::from("-"))
        );
        assert_eq!(report_path_for(&cmd(&[]), &Defaults::default()), None);
    }

    #[test]
    fn report_not_installed_for_json() {
        let d = Defaults::default();
        let cli = Cli::parse_from(["uta", "search", "x", "--json", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), None);
        let cli = Cli::parse_from(["uta", "search", "x", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), Some(PathBuf::from("-")));
        let cli = Cli::parse_from(["uta", "upgrade", ".", "--dry-run", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), None);
        let cli = Cli::parse_from(["uta", "upgrade", ".", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), Some(PathBuf::from("-")));
        let cli = Cli::parse_from(["uta", "sync", "--dry-run", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), None);
        let cli = Cli::parse_from(["uta", "sync", "--list", "--report", "-"]);
        assert_eq!(report_path_for(&cli.command, &d), None);
        let cli = Cli::parse_from(["uta", "get", "m", "--report", "r.json"]);
        assert_eq!(
            report_path_for(&cli.command, &d),
            Some(PathBuf::from("r.json"))
        );
    }

    #[test]
    fn artist_cli() {
        let cli = Cli::parse_from([
            "uta",
            "artist",
            "周杰伦",
            "-t",
            "studio,ep",
            "--order",
            "hot",
            "-n",
            "3",
            "-y",
        ]);
        let Command::Artist {
            query,
            kinds,
            order,
            num,
            yes,
            json,
            ..
        } = cli.command
        else {
            panic!("应为 artist");
        };
        assert_eq!(query.as_deref(), Some("周杰伦"));
        assert_eq!(kinds, [AlbumKind::Studio, AlbumKind::Ep]);
        assert_eq!(
            (order, num, yes, json),
            (AlbumOrder::Hot, Some(3), true, false)
        );
        let Command::Artist { kinds, order, .. } =
            Cli::parse_from(["uta", "artist", "--mid", "0025NhlN2yWrP4"]).command
        else {
            panic!("应为 artist");
        };
        assert!(kinds.is_empty());
        assert_eq!(order, AlbumOrder::New);
        assert!(Cli::try_parse_from(["uta", "artist"]).is_err());
        assert!(Cli::try_parse_from(["uta", "artist", "x", "--mid", "y"]).is_err());
        assert!(Cli::try_parse_from(["uta", "artist", "x", "-t", "nope"]).is_err());
    }

    #[test]
    fn completions_for_every_shell() {
        use clap::{CommandFactory, ValueEnum};
        for &shell in clap_complete::Shell::value_variants() {
            let mut out = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), "uta", &mut out);
            let text = String::from_utf8(out).unwrap();
            // 子命令与音源取值都应出现在补全脚本里
            assert!(
                text.contains("playlist") && text.contains("netease"),
                "{shell:?}"
            );
        }
        assert!(Cli::try_parse_from(["uta", "completions", "zsh"]).is_ok());
        assert!(Cli::try_parse_from(["uta", "completions", "tcsh"]).is_err());
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let cli = Cli::parse_from(["uta", "search", "夜曲", "-n", "20", "--lossless", "--json"]);
        let Command::Search {
            num, json, common, ..
        } = cli.command
        else {
            panic!("应为 search");
        };
        assert_eq!((num, json, common.lossless), (20, true, true));

        let cli = Cli::parse_from(["uta", "search", "夜曲"]);
        let Command::Search { page, .. } = cli.command else {
            panic!("应为 search");
        };
        assert_eq!(page, 1);
        let cli = Cli::parse_from(["uta", "search", "夜曲", "-n", "20", "--page", "3"]);
        let Command::Search { num, page, .. } = cli.command else {
            panic!("应为 search");
        };
        assert_eq!((num, page), (20, 3));
        assert!(Cli::try_parse_from(["uta", "search", "夜曲", "-p", "0"]).is_err());
        assert_eq!(
            (common.jobs, common.download_jobs, common.output),
            (None, None, None)
        );

        let cli = Cli::parse_from(["uta", "get", "a", "b", "-o", "/tmp/x", "-J", "2"]);
        let Command::Get { mids, common, .. } = cli.command else {
            panic!("应为 get");
        };
        assert_eq!(mids, ["a", "b"]);
        assert_eq!(common.output, Some(PathBuf::from("/tmp/x")));
        assert_eq!(common.download_jobs, Some(2));
        assert!(Cli::try_parse_from(["uta", "get"]).is_err());
        assert!(Cli::try_parse_from(["uta", "get", "m", "-q", "ultra"]).is_err());

        let cli = Cli::parse_from([
            "uta",
            "playlist",
            "https://y.qq.com/n/ryqq/playlist/1",
            "-n",
            "5",
            "-y",
        ]);
        let Command::Playlist {
            playlist,
            num,
            yes,
            json,
            ..
        } = cli.command
        else {
            panic!("应为 playlist");
        };
        assert_eq!(
            (playlist.as_str(), num, yes, json),
            ("https://y.qq.com/n/ryqq/playlist/1", Some(5), true, false)
        );
        assert!(Cli::try_parse_from(["uta", "playlist", "1", "-n", "0"]).is_err());

        let cli = Cli::parse_from(["uta", "album", "十一月的萧邦", "-y", "-n", "3"]);
        let Command::Album {
            query,
            mid,
            num,
            yes,
            ..
        } = cli.command
        else {
            panic!("应为 album");
        };
        assert_eq!(
            (query.as_deref(), mid, num, yes),
            (Some("十一月的萧邦"), None, Some(3), true)
        );
        assert!(matches!(
            Cli::parse_from(["uta", "album", "--mid", "0024bjiL2aocxT"]).command,
            Command::Album {
                query: None,
                mid: Some(_),
                ..
            }
        ));
        // 关键词与 --mid 二选一，且至少一个
        assert!(Cli::try_parse_from(["uta", "album"]).is_err());
        assert!(Cli::try_parse_from(["uta", "album", "x", "--mid", "y"]).is_err());

        assert!(matches!(
            Cli::parse_from(["uta", "config", "init", "--force"]).command,
            Command::Config {
                action: ConfigAction::Init { force: true }
            }
        ));
        assert!(matches!(
            Cli::parse_from(["uta", "config", "update", "--dry-run"]).command,
            Command::Config {
                action: ConfigAction::Update { dry_run: true }
            }
        ));
    }

    #[test]
    pub fn settings_builtin_defaults() {
        let s = get_args(&[]).settings(&Defaults::default()).unwrap();
        assert_eq!(s.sources, [SourceKind::Qq]);
        assert_eq!(s.opts.max_level, Level::Master);
        assert!(!s.opts.lossless_only);
        assert_eq!(s.output, PathBuf::from("."));
        assert_eq!((s.jobs, s.download_jobs), (8, 4));
        assert_eq!(s.naming, naming::Naming::default());
        assert!(s.archive.is_none());
    }

    #[test]
    fn archive_settings() {
        let tmp = std::env::temp_dir().join(format!("uta-arch-set-{}", std::process::id()));
        let d = Defaults {
            archive: Some(tmp.join("a.txt").display().to_string()),
            ..Defaults::default()
        };
        assert!(get_args(&[]).settings(&d).unwrap().archive.is_some());
        assert!(
            get_args(&["--no-archive"])
                .settings(&d)
                .unwrap()
                .archive
                .is_none()
        );
        let b = tmp.join("b.txt").display().to_string();
        let s = get_args(&["--archive", &b])
            .settings(&Defaults::default())
            .unwrap();
        assert!(s.archive.is_some());
        assert!(s.without_archive().archive.is_none());
        assert!(Cli::try_parse_from(["uta", "get", "m", "--archive", &b, "--no-archive"]).is_err());
    }

    #[test]
    pub fn settings_priority_cli_over_config() {
        let d = Defaults {
            source: Some(vec![SourceKind::Netease]),
            output: Some("~/Music".into()),
            max_quality: Some(Level::Sq),
            jobs: Some(4),
            download_jobs: Some(2),
            name: Some("{artist} - {title}".into()),
            album_name: None,
            archive: None,
            m3u: Some(true),
            report: None,
            convert: None,
            ffmpeg: None,
            convert_sample_rate: None,
            convert_bit_depth: None,
        };
        let s = get_args(&[]).settings(&d).unwrap();
        assert!(s.m3u);
        assert!(!get_args(&[]).settings(&Defaults::default()).unwrap().m3u);
        assert_eq!(s.naming.single, "{artist} - {title}");
        assert_eq!(s.naming.album, naming::DEFAULT_ALBUM);
        let n = get_args(&["--name", "{title}"])
            .settings(&d)
            .unwrap()
            .naming;
        assert_eq!(
            (n.single.as_str(), n.album.as_str()),
            ("{title}", "{title}")
        );
        assert!(get_args(&["--name", "{x}"]).settings(&d).is_err());
        assert_eq!(s.source(), SourceKind::Netease);
        assert_eq!(
            get_args(&["-s", "qq"]).settings(&d).unwrap().source(),
            SourceKind::Qq
        );
        // 多音源：逗号或重复 -s，去重保序；非 search 命令拒绝多个
        let m = get_args(&["-s", "163,qq", "-s", "netease"])
            .settings(&d)
            .unwrap();
        assert_eq!(m.sources, [SourceKind::Netease, SourceKind::Qq]);
        assert!(m.clone().single("get").is_err());
        assert!(s.clone().single("get").is_ok());
        assert_eq!(s.opts.max_level, Level::Sq);
        assert_eq!(s.output, dirs::home_dir().unwrap().join("Music"));
        assert_eq!((s.jobs, s.download_jobs), (4, 2));

        let s = get_args(&["-q", "hires", "-o", "out", "-j", "16", "-J", "1"])
            .settings(&d)
            .unwrap();
        assert_eq!(s.opts.max_level, Level::Hires);
        assert_eq!(s.output, PathBuf::from("out"));
        assert_eq!((s.jobs, s.download_jobs), (16, 1));
    }

    #[test]
    fn source_for_links() {
        let s = get_args(&[]).settings(&Defaults::default()).unwrap();
        assert_eq!(
            s.source_for("https://music.163.com/#/song?id=1"),
            SourceKind::Netease
        );
        assert_eq!(s.source_for("1481929839"), SourceKind::Qq);
        let d = Defaults {
            source: Some(vec![SourceKind::Netease, SourceKind::Netease]),
            ..Defaults::default()
        };
        assert_eq!(source_list(&[], &d), [SourceKind::Netease]);
        assert_eq!(source_list(&[], &Defaults::default()), [SourceKind::Qq]);
    }

    #[test]
    fn lossless_conflict() {
        let none = Defaults::default();
        let s = get_args(&["-q", "sq", "--lossless"])
            .settings(&none)
            .unwrap();
        assert!(s.opts.lossless_only);
        let err = get_args(&["-q", "hq", "--lossless"])
            .settings(&none)
            .unwrap_err();
        assert!(err.to_string().contains("最高音质 hq"));
        // 配置里的 hq 也会冲突，可用 -q 覆盖
        let d = Defaults {
            max_quality: Some(Level::Hq),
            ..Defaults::default()
        };
        assert!(get_args(&["--lossless"]).settings(&d).is_err());
        assert!(get_args(&["--lossless", "-q", "sq"]).settings(&d).is_ok());
    }

    #[test]
    fn convert_settings() {
        let d = Defaults::default();
        assert!(get_args(&[]).settings(&d).unwrap().convert.is_none());
        assert_eq!(
            get_args(&["--convert", "ALAC"]).convert,
            Some(crate::convert::Target::Alac)
        );
        assert!(Cli::try_parse_from(["uta", "get", "m", "--convert", "wav"]).is_err());
        assert!(
            Cli::try_parse_from(["uta", "get", "m", "--convert", "flac", "--no-convert"]).is_err()
        );
        // 指定的 ffmpeg 不存在：在下载前就报错
        let missing = std::env::temp_dir().join("uta-no-such-ffmpeg-dir");
        let m = missing.display().to_string();
        assert!(
            get_args(&["--convert", "flac", "--ffmpeg", &m])
                .settings(&d)
                .is_err()
        );
        // 配置里的预设写错会报错；--no-convert 时不看配置
        let bad = Defaults {
            convert: Some("wav".into()),
            ..Defaults::default()
        };
        let err = get_args(&[]).settings(&bad).unwrap_err();
        assert!(format!("{err:#}").contains("[defaults] convert"));
        assert!(
            get_args(&["--no-convert"])
                .settings(&bad)
                .unwrap()
                .convert
                .is_none()
        );
        // 降采样参数离开 --convert 没有意义
        assert!(get_args(&["--bit-depth", "16"]).settings(&d).is_err());
        assert!(
            get_args(&["--sample-rate", "44100", "--no-convert"])
                .settings(&d)
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["uta", "get", "m", "--convert", "flac", "--bit-depth", "20"])
                .is_err()
        );
        let bad_bits = Defaults {
            convert: Some("flac".into()),
            ffmpeg: Some(m.clone()),
            convert_bit_depth: Some(20),
            ..Defaults::default()
        };
        let err = get_args(&[]).settings(&bad_bits).unwrap_err();
        assert!(format!("{err:#}").contains("convert_bit_depth"));
    }
}
