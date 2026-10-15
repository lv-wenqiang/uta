mod archive;
mod batch;
mod config;
mod doctor;
mod download;
mod lrc;
mod m3u;
mod merge;
mod model;
mod naming;
mod net;
mod netease;
mod probe;
mod qq;
mod retag;
mod source;
mod tags;

use std::collections::HashSet;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use futures::{StreamExt, stream};
use inquire::{InquireError, MultiSelect, Select};
use tracing_subscriber::EnvFilter;

use config::{Config, Defaults, expand_home};
use download::{Item, Outcome, download_all, part_path, plan_paths};
use model::{Level, ResolveOptions, Song, SourceKind};
use tags::CoverCache;

use model::{AlbumHit, AlbumKind, AlbumOrder, ArtistAlbum, Chart, SingerHit};
use source::Sources;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";

#[derive(Parser)]
#[command(
    name = "uta",
    version,
    about = "音乐搜索 / 下载，支持 QQ 音乐、网易云音乐（仅供学习研究，禁止商业用途）"
)]
struct Cli {
    /// 配置文件路径（默认 ~/.config/uta/config.toml）
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// 输出调试日志（-vv 更详细）
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Clone)]
struct CommonArgs {
    /// 音源：qq | netease（或 163）[默认: qq]；粘贴的链接会自动识别音源。
    /// search 可同时搜多个：-s qq,163
    #[arg(
        short = 's',
        long,
        value_enum,
        value_delimiter = ',',
        value_name = "SOURCE"
    )]
    source: Vec<SourceKind>,
    /// 只保留无损结果（第三方接口拿不到无损即丢弃）
    #[arg(long)]
    lossless: bool,
    /// 不从其他音源补链接（默认本音源拿不到时，到其他音源找同一首歌）
    #[arg(long)]
    no_fallback: bool,
    /// 最高音质档位 [默认: master，即臻品母带，单首常达 150–200MB]
    #[arg(short = 'q', long, value_enum)]
    max_quality: Option<Level>,
    /// 输出目录 [默认: 当前目录]
    #[arg(short = 'o', long, value_name = "DIR")]
    output: Option<PathBuf>,
    /// 解析并发数 [默认: 8]
    #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
    jobs: Option<u16>,
    /// 下载并发数 [默认: 4]
    #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
    download_jobs: Option<u16>,
    /// 文件名模板，`/` 表示子目录；字段：{title} {artist} {album} {track} {track:02} {disc} {id} {source}
    /// [默认: "{title} - {artist}"，专辑 / 歌手下载为 "{track:02}. {title} - {artist}"]
    #[arg(long, value_name = "TEMPLATE")]
    name: Option<String>,
    /// 下载存档：记录下载过的歌，下次直接跳过 [默认: 配置 [defaults] archive，未配置则不用]
    #[arg(long, value_name = "FILE", conflicts_with = "no_archive")]
    archive: Option<PathBuf>,
    /// 本次不使用下载存档（不跳过、也不记录）
    #[arg(long)]
    no_archive: bool,
}

/// 合并命令行、配置文件 `[defaults]`、内置默认值后的最终设置。
#[derive(Debug, Clone)]
struct Settings {
    /// 去重后的音源列表（至少一个）；除 search 外只用第一个
    sources: Vec<SourceKind>,
    /// 本音源拿不到链接时到其他音源补
    fallback: bool,
    opts: ResolveOptions,
    output: PathBuf,
    jobs: usize,
    download_jobs: usize,
    naming: naming::Naming,
    archive: Option<std::sync::Arc<archive::Archive>>,
    /// 集合下载后写 `.m3u8`
    m3u: bool,
}

#[derive(Subcommand)]
enum Command {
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
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 下载歌单（歌单链接或数字 ID）
    Playlist {
        /// 歌单链接或 ID，如 https://y.qq.com/n/ryqq/playlist/7039749142、https://music.163.com/#/playlist?id=3778678
        playlist: String,
        /// 只取前 N 首
        #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
        num: Option<u32>,
        /// 只输出 JSON，不交互、不下载
        #[arg(long)]
        json: bool,
        /// 不弹出选择，直接下载全部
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
    /// 给已有的音频文件补标签、封面、内嵌歌词与 .lrc（按标签或文件名「歌名 - 歌手」搜索匹配；已有字段不覆盖）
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
enum ConfigAction {
    /// 显示配置文件路径
    Path,
    /// 用示例内容生成配置文件
    Init {
        /// 已存在时覆盖
        #[arg(long)]
        force: bool,
    },
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(5))
}

/// 接口请求：连接 5s、总计 15s。
fn build_api_client() -> Result<reqwest::Client> {
    client_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .context("初始化 HTTP 客户端失败")
}

/// 下载：单首可达 200MB，总时长无法设上限；改为连接 5s + 读取空闲 15s，仍不会无限挂起。
fn build_download_client() -> Result<reqwest::Client> {
    client_builder()
        .read_timeout(Duration::from_secs(15))
        .build()
        .context("初始化下载客户端失败")
}

fn init_logging(verbose: u8) {
    let default = match verbose {
        // lofty 对部分 MP3 会打出无害的 "ID3v2 tag preceded by junk data" 警告
        0 => "warn,lofty=error",
        1 => "uta=debug",
        _ => "uta=trace,reqwest=debug",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

fn fmt_duration(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn fmt_size(bytes: u64) -> String {
    if bytes == 0 {
        "未知".into()
    } else {
        format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// 打印结果表格；`start` 是第一行之前已列出的条数（加载下一页时编号接着往下）。
fn print_table(items: &[Item], start: usize) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header([
            "#", "歌名", "歌手", "专辑", "时长", "格式", "大小", "品质", "来源",
        ]);
    for (i, it) in items.iter().enumerate() {
        table.add_row([
            (start + i + 1).to_string(),
            it.song.title.clone(),
            it.song.singer_text(),
            it.song.album.clone(),
            fmt_duration(it.song.interval),
            it.resolved.probe.ext.clone(),
            fmt_size(it.resolved.probe.size),
            it.resolved.quality.clone(),
            source_text(it),
        ]);
    }
    println!("{table}");
}

impl CommonArgs {
    /// 优先级：命令行 > 配置文件 `[defaults]` > 内置默认。
    fn settings(&self, d: &Defaults) -> Result<Settings> {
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
            sources: {
                let list = if self.source.is_empty() {
                    d.source.clone().unwrap_or_default()
                } else {
                    self.source.clone()
                };
                let mut seen = std::collections::HashSet::new();
                let list: Vec<SourceKind> = list.into_iter().filter(|k| seen.insert(*k)).collect();
                if list.is_empty() {
                    vec![SourceKind::default()]
                } else {
                    list
                }
            },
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
            m3u: d.m3u.unwrap_or(true),
        })
    }

    /// 命令行 `--name` 同时用于单曲与带曲序的歌；配置文件可分别指定。
    fn naming(&self, d: &Defaults) -> Result<naming::Naming> {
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
    fn skip_archived(&self, songs: Vec<Song>) -> Vec<Song> {
        let Some(a) = &self.archive else {
            return songs;
        };
        let (kept, skipped) = a.filter(songs);
        if skipped > 0 {
            eprintln!("{skipped} 首已在下载存档中，跳过（--no-archive 可忽略存档）");
        }
        kept
    }

    /// `--json` 只输出结果：不按存档过滤。
    fn without_archive(&self) -> Settings {
        Settings {
            archive: None,
            ..self.clone()
        }
    }

    /// 主音源（非 search 命令只用它）。
    fn source(&self) -> SourceKind {
        self.sources[0]
    }

    /// 只有 search 支持多个音源。
    fn single(self, command: &str) -> Result<Settings> {
        if self.sources.len() > 1 {
            anyhow::bail!("{command} 只支持一个音源，-s 只能给一个值（多音源仅用于 search）");
        }
        Ok(self)
    }
}

/// 并发解析，保持输入顺序；返回解析成功的条目。
async fn resolve_all(
    sources: &Sources,
    songs: Vec<Song>,
    opts: ResolveOptions,
    jobs: usize,
    fallback: bool,
) -> Vec<Item> {
    let found = songs.len();
    eprintln!("正在解析 {found} 首的直链（并发 {jobs}）…");
    let mut resolved: Vec<(usize, Item)> = stream::iter(songs.into_iter().enumerate())
        .map(|(i, song)| async move {
            let r = match sources.resolve(&song, opts).await {
                None if fallback => sources.resolve_fallback(&song, opts).await,
                r => r,
            };
            r.map(|r| (i, Item::new(song, r)))
        })
        .buffer_unordered(jobs)
        .filter_map(|x| async move { x })
        .collect()
        .await;
    resolved.sort_by_key(|(i, _)| *i);
    let filled = resolved
        .iter()
        .filter(|(_, it)| it.resolved.fallback.is_some())
        .count();
    if filled > 0 {
        eprintln!(
            "{filled} 首在本音源拿不到，已从其他音源补上链接（来源列标「补」；--no-fallback 可关闭）"
        );
    }
    let dropped = found - resolved.len();
    if dropped > 0 {
        let why = if opts.lossless_only {
            "拿不到无损"
        } else {
            "无可用直链"
        };
        eprintln!("{dropped} 首{why}，已忽略");
    }
    resolved.into_iter().map(|(_, it)| it).collect()
}

/// 来源列：音源·接口；从其他音源补的链接标「补」。
fn source_text(it: &Item) -> String {
    match it.resolved.fallback {
        Some(k) => format!("{}·{}（补）", k.label(), it.resolved.via),
        None => format!("{}·{}", it.song.source.label(), it.resolved.via),
    }
}

fn select_label(i: usize, it: &Item) -> String {
    format!(
        "{:>2}. {} - {} 《{}》 [{} {} {}]",
        i + 1,
        it.song.title,
        it.song.singer_text(),
        it.song.album,
        it.resolved.probe.ext,
        fmt_size(it.resolved.probe.size),
        it.resolved.quality,
    )
}

/// 交互多选；返回选中的下标。用户取消时返回空。
fn choose(items: &[Item], all_selected: bool) -> Result<Vec<usize>> {
    let defaults: Vec<usize> = if all_selected {
        (0..items.len()).collect()
    } else {
        vec![]
    };
    multi_select(item_labels(items), &defaults)
}

/// 搜索结果的交互多选：`picked` 预先勾选；`more` 为 Some(N) 时末尾加一项「加载下一页」。
/// 返回 (选中的下标, 是否要加载下一页)。用户取消时返回空且不加载。
fn choose_paged(
    items: &[Item],
    picked: &[usize],
    more: Option<usize>,
) -> Result<(Vec<usize>, bool)> {
    let mut labels = item_labels(items);
    if let Some(n) = more {
        labels.push(format!("▶ 加载下一页（每个音源再取 {n} 条）"));
    }
    let mut chosen = multi_select(labels, picked)?;
    let load_more = more.is_some() && chosen.last() == Some(&items.len());
    if load_more {
        chosen.pop();
    }
    Ok((chosen, load_more))
}

fn item_labels(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .map(|(i, it)| select_label(i, it))
        .collect()
}

/// 返回选中的下标（升序）；用户取消时返回空。
fn multi_select(labels: Vec<String>, defaults: &[usize]) -> Result<Vec<usize>> {
    let picked = MultiSelect::new("选择要下载的歌曲：", labels)
        .with_page_size(15)
        .with_default(defaults)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt();
    match picked {
        Ok(opts) => {
            let mut idx: Vec<usize> = opts.into_iter().map(|o| o.index).collect();
            idx.sort_unstable();
            Ok(idx)
        }
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

/// 下载并打印汇总；有失败时返回 false。Ctrl-C 时保留未完成的 `.part`（可续传）并以 130 退出。
/// `folder_cover`：专辑下载时在目录里另存一张 `cover.jpg`。
async fn download_and_report(
    sources: &Sources,
    items: &[Item],
    settings: &Settings,
    folder_cover: bool,
) -> Result<bool> {
    let client = build_download_client()?;
    let covers = CoverCache::default();
    let paths = plan_paths(items, &settings.output, &settings.naming);
    let download = download_all(
        &client,
        sources,
        &covers,
        settings.archive.as_deref(),
        items,
        &paths,
        settings.download_jobs,
    );
    let outcomes = tokio::select! {
        r = download => r?,
        _ = tokio::signal::ctrl_c() => {
            // select 结束时下载 future 已被丢弃，文件句柄随之关闭；.part 保留用于续传
            let kept = paths
                .iter()
                .filter(|p| part_path(p).exists())
                .count();
            if kept > 0 {
                eprintln!("\n已取消。{kept} 个未完成的文件已保留（.part），重新运行同一命令会自动续传");
            } else {
                eprintln!("\n已取消");
            }
            std::process::exit(130);
        }
    };
    if folder_cover {
        let written =
            download::write_folder_covers(&sources.client, &covers, items, &paths, &outcomes).await;
        for p in written {
            eprintln!(
                "✔ 专辑封面 {}",
                p.file_name().unwrap_or_default().to_string_lossy()
            );
        }
    }
    let (mut ok, mut skipped, mut failed) = (0, 0, 0);
    for o in &outcomes {
        match o {
            Outcome::Downloaded { .. } => ok += 1,
            Outcome::Skipped => skipped += 1,
            Outcome::Failed(_) => failed += 1,
        }
    }
    eprintln!(
        "完成：成功 {ok}，跳过 {skipped}，失败 {failed}。保存位置：{}",
        display_dir(&settings.output)
    );
    Ok(failed == 0)
}

fn display_dir(p: &Path) -> String {
    let full = std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .display()
        .to_string();
    // Windows 的 canonicalize 返回 `\\?\C:\...` 形式，展示时去掉前缀
    strip_verbatim(&full).to_string()
}

fn strip_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\UNC\")
        .map_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(s), |_| s)
}

/// 一次搜索的固定参数。
struct SearchQuery<'a> {
    keyword: &'a str,
    /// 每页条数（每个音源各取这么多）
    num: usize,
    /// 多音源时合并同一首歌
    merge: bool,
    settings: &'a Settings,
}

/// 一页搜索结果。
struct SearchPage {
    items: Vec<Item>,
    /// 这一页搜到的新歌数（解析、过滤之前）
    found: usize,
    /// 是否可能还有下一页：有音源这一页搜到了新歌
    more: bool,
}

/// 各音源并发搜索第 `page` 页，去掉之前出现过的歌（`seen` 搜到过的、`kept` 已列出的），
/// 解析直链并跨音源合并。某个音源失败只提示，全部失败才返回错误。
async fn search_page(
    sources: &Sources,
    q: &SearchQuery<'_>,
    page: usize,
    seen: &mut HashSet<(SourceKind, String)>,
    kept: &[Song],
) -> Result<SearchPage> {
    let kinds = &q.settings.sources;
    let multi = kinds.len() > 1;
    let offset = (page - 1) * q.num;
    let results = futures::future::join_all(
        kinds
            .iter()
            .map(|&k| sources.search(k, q.keyword, offset, q.num)),
    )
    .await;
    let mut lists = Vec::new();
    let mut counts = Vec::new();
    let mut last_err = None;
    for (&k, r) in kinds.iter().zip(results) {
        match r {
            Ok(v) => {
                let v = merge::unseen_songs(v, seen, kept, multi && q.merge);
                counts.push(format!("{} {}", k.label(), v.len()));
                lists.push(v);
            }
            Err(e) if multi => {
                eprintln!("✘ {}搜索失败：{e:#}", k.label());
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    if let (true, Some(e)) = (lists.is_empty(), last_err) {
        return Err(e);
    }
    let more = lists.iter().any(|v| !v.is_empty());
    let songs = merge::interleave(lists);
    seen.extend(songs.iter().map(|s| (s.source, s.id.clone())));
    let found = songs.len();
    if found == 0 {
        return Ok(SearchPage {
            items: vec![],
            found,
            more,
        });
    }
    let what = if page > 1 {
        format!("第 {page} 页搜索到")
    } else {
        "搜索到".to_string()
    };
    if multi {
        eprintln!("{what} {found} 首（{}）", counts.join("，"));
    } else {
        eprintln!("{what} {found} 首");
    }
    let songs = q.settings.skip_archived(songs);
    if songs.is_empty() {
        return Ok(SearchPage {
            items: vec![],
            found,
            more,
        });
    }
    // 多音源搜索已经互补，不再额外补链
    let fallback = q.settings.fallback && !multi;
    let mut items = resolve_all(sources, songs, q.settings.opts, q.settings.jobs, fallback).await;
    if multi && q.merge {
        let (kept, merged) = merge::dedupe_across_sources(items);
        items = kept;
        if merged > 0 {
            eprintln!("{merged} 首在多个音源都有，已保留音质更好的一份（--no-merge 可全部列出）");
        }
    }
    Ok(SearchPage { items, found, more })
}

async fn cmd_search(
    sources: &Sources,
    keyword: &str,
    num: usize,
    mut page: usize,
    json: bool,
    no_merge: bool,
    settings: &Settings,
) -> Result<bool> {
    let no_archive;
    let settings = if json {
        no_archive = settings.without_archive();
        &no_archive
    } else {
        settings
    };
    let q = SearchQuery {
        keyword,
        num,
        merge: !no_merge,
        settings,
    };
    let mut seen = HashSet::new();
    let first = search_page(sources, &q, page, &mut seen, &[]).await?;
    if first.found == 0 {
        if page > 1 {
            anyhow::bail!("“{keyword}”第 {page} 页没有结果");
        }
        anyhow::bail!("没有搜索到“{keyword}”相关的歌曲");
    }
    let SearchPage {
        mut items,
        mut more,
        ..
    } = first;

    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(true);
    }
    let no_usable = |what: &str| {
        eprintln!(
            "{what}没有可用的结果{}",
            if settings.opts.lossless_only {
                "（--lossless）"
            } else {
                ""
            }
        )
    };
    if items.is_empty() {
        no_usable("");
    } else {
        print_table(&items, 0);
    }
    if !interactive() {
        if !items.is_empty() {
            eprintln!("非交互环境，无法多选。可用 --json 输出结果，或用 `uta get <mid>...` 下载。");
        }
        return Ok(true);
    }
    let mut picked = Vec::new();
    loop {
        if items.is_empty() && !more {
            return Ok(true);
        }
        let (chosen, load_more) = choose_paged(&items, &picked, more.then_some(num))?;
        picked = chosen;
        if !load_more {
            break;
        }
        let kept: Vec<Song> = items.iter().map(|it| it.song.clone()).collect();
        match search_page(sources, &q, page + 1, &mut seen, &kept).await {
            Ok(next) => {
                page += 1;
                more = next.more;
                if next.items.is_empty() {
                    if next.found == 0 {
                        eprintln!("没有更多结果了");
                    } else {
                        no_usable(&format!("第 {page} 页"));
                    }
                } else {
                    print_table(&next.items, items.len());
                    items.extend(next.items);
                }
            }
            // 失败时保留「加载下一页」，可以再试
            Err(e) => eprintln!("✘ 加载第 {} 页失败：{e:#}", page + 1),
        }
    }
    if picked.is_empty() {
        eprintln!("未选择任何歌曲");
        return Ok(true);
    }
    let selected: Vec<Item> = picked.into_iter().map(|i| items[i].clone()).collect();
    download_and_report(sources, &selected, settings, false).await
}

fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// 歌单 / 专辑 / 榜单共用的选项。
#[derive(Clone, Copy)]
struct Pick {
    /// 只取前 N 首
    num: Option<u32>,
    /// 只输出 JSON
    json: bool,
    /// 不弹出选择，全部下载
    yes: bool,
}

/// 歌单 / 专辑共用：解析 → JSON 或表格 → 选择（默认全选）→ 下载到 `<输出目录>/<子目录>/`，
/// 然后按原顺序写 `<子目录>.m3u8`。`album`：是专辑（目录里另存封面）。
async fn download_collection(
    sources: &Sources,
    mut songs: Vec<Song>,
    subdir: &str,
    pick: Pick,
    album: bool,
    settings: &Settings,
) -> Result<bool> {
    let Pick { num, json, .. } = pick;
    if let Some(n) = num {
        songs.truncate(n as usize);
    }
    let settings = &Settings {
        output: settings.output.join(download::sanitize_filename(subdir)),
        ..settings.clone()
    };
    let ordered = (settings.m3u && !json).then(|| songs.clone());
    let ok = download_collection_in(sources, songs, pick, album, settings).await?;
    if let Some(ordered) = ordered {
        match m3u::write(&settings.output, subdir, &ordered, &settings.naming) {
            Ok(Some((path, n))) => eprintln!(
                "✔ 播放列表 {}（{n} 首）",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            Ok(None) => {}
            Err(e) => eprintln!("✘ {e:#}"),
        }
    }
    Ok(ok)
}

/// `settings.output` 已是集合自己的目录。
async fn download_collection_in(
    sources: &Sources,
    mut songs: Vec<Song>,
    pick: Pick,
    album: bool,
    settings: &Settings,
) -> Result<bool> {
    let Pick { json, yes, .. } = pick;
    if !json {
        songs = settings.skip_archived(songs);
        if songs.is_empty() {
            eprintln!("没有需要下载的歌曲");
            return Ok(true);
        }
    }
    let items = resolve_all(
        sources,
        songs,
        settings.opts,
        settings.jobs,
        settings.fallback,
    )
    .await;
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(true);
    }
    if items.is_empty() {
        eprintln!("没有可用的结果");
        return Ok(false);
    }
    print_table(&items, 0);
    let selected: Vec<Item> = if yes || !interactive() {
        items
    } else {
        let picked = choose(&items, true)?;
        if picked.is_empty() {
            eprintln!("未选择任何歌曲");
            return Ok(true);
        }
        picked.into_iter().map(|i| items[i].clone()).collect()
    };
    download_and_report(sources, &selected, settings, album).await
}

async fn cmd_playlist(
    sources: &Sources,
    input: &str,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = source::detect(input).unwrap_or(settings.source());
    download_playlist(sources, kind, input, pick, settings).await
}

async fn download_playlist(
    sources: &Sources,
    kind: SourceKind,
    input: &str,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let (id, name, songs) = sources.playlist(kind, input).await?;
    let total = songs.len();
    eprintln!("{}歌单《{name}》（{id}）共 {total} 首", kind.label());
    if total == 0 {
        anyhow::bail!("歌单为空");
    }
    // 与 Python 版一致：歌单下载到以歌单名命名的子目录
    download_collection(sources, songs, &name, pick, false, settings).await
}

fn print_charts(charts: &[Chart]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "分组", "榜单", "更新", "曲目数", "id"]);
    for (i, c) in charts.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            c.group.clone(),
            c.name.clone(),
            c.update.clone(),
            if c.count > 0 {
                c.count.to_string()
            } else {
                String::new()
            },
            c.id.clone(),
        ]);
    }
    println!("{table}");
}

async fn cmd_chart(
    sources: &Sources,
    query: Option<&str>,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = settings.source();
    let charts = sources.charts(kind).await?;
    let chart = match query {
        Some(q) => match model::find_chart(&charts, q) {
            Ok(c) => c,
            Err(cands) if cands.is_empty() => anyhow::bail!(
                "{}没有名为“{q}”的榜单（不带参数运行 `uta chart{}` 可列出全部）",
                kind.label(),
                source_flag(kind)
            ),
            Err(cands) => anyhow::bail!("“{q}”匹配到多个榜单：{}", cands.join("、")),
        },
        None => {
            if pick.json {
                println!("{}", serde_json::to_string_pretty(&charts)?);
                return Ok(true);
            }
            print_charts(&charts);
            if !interactive() {
                eprintln!(
                    "非交互环境，无法选择榜单。可用 `uta chart{} <榜单名或 id>`。",
                    source_flag(kind)
                );
                return Ok(true);
            }
            let labels: Vec<String> = charts
                .iter()
                .map(|c| format!("{}（{}，{}）", c.name, c.group, c.update))
                .collect();
            match Select::new("选择榜单：", labels)
                .with_page_size(15)
                .with_help_message("↑↓ 移动，输入可过滤，回车 确认，Esc 取消")
                .raw_prompt()
            {
                Ok(o) => &charts[o.index],
                Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => {
                    eprintln!("未选择榜单");
                    return Ok(true);
                }
                Err(e) => return Err(e).context("交互选择失败"),
            }
        }
    };
    let (name, songs) = sources.chart_songs(kind, &chart.id).await?;
    let update = if chart.update.is_empty() {
        String::new()
    } else {
        format!("，{}", chart.update)
    };
    eprintln!(
        "{}榜单《{name}》（{}{update}）共 {} 首",
        kind.label(),
        chart.id,
        songs.len()
    );
    if songs.is_empty() {
        anyhow::bail!("榜单为空");
    }
    // 两个音源都有「热歌榜」，目录名带上音源
    let subdir = format!("{} - {name}", kind.label());
    download_collection(sources, songs, &subdir, pick, false, settings).await
}

fn print_album_table(hits: &[AlbumHit]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "专辑", "歌手", "曲目数", "发行日期", "id"]);
    for (i, h) in hits.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            h.name.clone(),
            h.singer.clone(),
            h.song_num.to_string(),
            h.publish_date.clone(),
            h.id.clone(),
        ]);
    }
    println!("{table}");
}

/// 单选一张专辑；取消返回 None。
fn choose_album(hits: &[AlbumHit]) -> Result<Option<usize>> {
    let labels: Vec<String> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            format!(
                "{:>2}. {} - {}（{} 首，{}）",
                i + 1,
                h.name,
                h.singer,
                h.song_num,
                h.publish_date
            )
        })
        .collect();
    match Select::new("选择专辑：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(o) => Ok(Some(o.index)),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(None),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

async fn cmd_album(
    sources: &Sources,
    query: Option<&str>,
    mid: Option<&str>,
    num: Option<u32>,
    json: bool,
    yes: bool,
    settings: &Settings,
) -> Result<bool> {
    let kind = query.and_then(source::detect).unwrap_or(settings.source());
    let key = match (mid, query) {
        (Some(m), _) => source::parse_album(kind, m).with_context(|| match kind {
            SourceKind::Qq => format!("--mid 需要 14 位 albummid 或数字 albumID，收到：{m}"),
            SourceKind::Netease => format!("--mid 需要网易云数字专辑 id，收到：{m}"),
        })?,
        (None, Some(q)) => match source::parse_album(kind, q).filter(|_| q.contains("://")) {
            Some(k) => k,
            None => {
                let hits = sources.search_albums(kind, q, 10).await?;
                if hits.is_empty() {
                    anyhow::bail!("没有搜索到“{q}”相关的专辑");
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                    return Ok(true);
                }
                print_album_table(&hits);
                let idx = if yes {
                    eprintln!("-y：选择第 1 个结果《{}》", hits[0].name);
                    0
                } else if !interactive() {
                    eprintln!(
                        "非交互环境，无法选择专辑。可用 `uta album{} --mid <id>`、专辑链接，或加 -y 选第 1 个结果。",
                        source_flag(kind)
                    );
                    return Ok(true);
                } else {
                    match choose_album(&hits)? {
                        Some(i) => i,
                        None => {
                            eprintln!("未选择专辑");
                            return Ok(true);
                        }
                    }
                };
                source::AlbumKey::from_id(kind, &hits[idx].id)
            }
        },
        (None, None) => unreachable!("clap 保证至少有一个"),
    };
    let album = sources.album(&key).await?;
    print_album_header(&album);
    let subdir = album.dir_name();
    let pick = Pick { num, json, yes };
    download_collection(sources, album.songs, &subdir, pick, true, settings).await
}

/// 提示命令里的音源参数（默认音源 QQ 不需要写）。
fn source_flag(kind: SourceKind) -> String {
    match kind {
        SourceKind::Qq => String::new(),
        k => format!(" -s {k}"),
    }
}

fn print_album_header(album: &model::Album) {
    let date = if album.publish_date.is_empty() {
        String::new()
    } else {
        format!("，{}", album.publish_date)
    };
    eprintln!(
        "专辑《{}》 - {}（{}{date}）共 {} 首",
        album.name,
        album.singers.join(", "),
        album.id,
        album.songs.len()
    );
}

/// 关键词搜索歌手：名字完全一致则直接用；否则交互单选，-y / --json / 非交互时取第 1 个。
async fn pick_singer(
    sources: &Sources,
    kind: SourceKind,
    keyword: &str,
    auto: bool,
) -> Result<Option<SingerHit>> {
    let hits = sources.search_singers(kind, keyword, 10).await?;
    if hits.is_empty() {
        anyhow::bail!("没有搜索到“{keyword}”相关的歌手");
    }
    if let Some(h) = model::exact_match(&hits, keyword) {
        return Ok(Some(h.clone()));
    }
    if auto || !interactive() {
        eprintln!("没有同名歌手，选择第 1 个结果：{}", hits[0].name);
        return Ok(Some(hits[0].clone()));
    }
    let labels: Vec<String> = hits
        .iter()
        .map(|h| format!("{}（专辑 {}，歌曲 {}）", h.name, h.album_num, h.song_num))
        .collect();
    match Select::new("选择歌手：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(o) => Ok(Some(hits[o.index].clone())),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(None),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

fn print_artist_albums(albums: &[ArtistAlbum]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "发行日期", "类型", "专辑", "歌手", "曲目数", "id"]);
    for (i, a) in albums.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            a.publish_date.clone(),
            a.album_type.clone(),
            a.name.clone(),
            a.singer.clone(),
            a.song_num.to_string(),
            a.id.clone(),
        ]);
    }
    println!("{table}");
}

/// 多选专辑（默认不选，避免误下整个歌手）；取消返回空。
fn choose_albums(albums: &[ArtistAlbum]) -> Result<Vec<usize>> {
    let labels: Vec<String> = albums
        .iter()
        .enumerate()
        .map(|(i, a)| {
            format!(
                "{:>3}. {} 《{}》 [{}，{} 首]",
                i + 1,
                a.year(),
                a.name,
                a.album_type,
                a.song_num
            )
        })
        .collect();
    match MultiSelect::new("选择要下载的专辑：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(opts) => Ok(opts.into_iter().map(|o| o.index).collect()),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

/// 按类型过滤（空表示不过滤）后截取前 N 张。
fn filter_albums(
    mut albums: Vec<ArtistAlbum>,
    kinds: &[AlbumKind],
    num: Option<u32>,
) -> Vec<ArtistAlbum> {
    if !kinds.is_empty() {
        albums.retain(|a| kinds.contains(&a.kind));
    }
    if let Some(n) = num {
        albums.truncate(n as usize);
    }
    albums
}

struct ArtistArgs<'a> {
    query: Option<&'a str>,
    mid: Option<&'a str>,
    kinds: &'a [AlbumKind],
    order: AlbumOrder,
    num: Option<u32>,
    top: Option<u32>,
    json: bool,
    yes: bool,
}

async fn cmd_artist(sources: &Sources, a: ArtistArgs<'_>, settings: &Settings) -> Result<bool> {
    let kind = a
        .query
        .and_then(source::detect)
        .unwrap_or(settings.source());
    let (singer_mid, singer_name) = match (a.mid, a.query) {
        (Some(m), _) => (
            source::parse_singer(kind, m).with_context(|| match kind {
                SourceKind::Qq => format!("--mid 需要 14 位 singermid，收到：{m}"),
                SourceKind::Netease => format!("--mid 需要网易云数字歌手 id，收到：{m}"),
            })?,
            None,
        ),
        (None, Some(q)) => match source::parse_singer(kind, q).filter(|_| q.contains("://")) {
            Some(m) => (m, None),
            None => match pick_singer(sources, kind, q, a.yes || a.json).await? {
                Some(h) => {
                    eprintln!(
                        "歌手：{}（{}，专辑 {}，歌曲 {}）",
                        h.name, h.id, h.album_num, h.song_num
                    );
                    (h.id, Some(h.name))
                }
                None => {
                    eprintln!("未选择歌手");
                    return Ok(true);
                }
            },
        },
        (None, None) => unreachable!("clap 保证至少有一个"),
    };
    if let Some(n) = a.top {
        let pick = Pick {
            num: None,
            json: a.json,
            yes: a.yes,
        };
        return artist_top(sources, kind, &singer_mid, singer_name, n, pick, settings).await;
    }
    let all = sources.artist_albums(kind, &singer_mid, a.order).await?;
    let total = all.len();
    let singer_name = singer_name.or_else(|| model::main_singer(&all));
    let albums = filter_albums(all, a.kinds, a.num);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&albums)?);
        return Ok(true);
    }
    let who = singer_name.unwrap_or(singer_mid);
    if albums.is_empty() {
        anyhow::bail!("{who} 共 {total} 张专辑，没有符合 --type 的");
    }
    eprintln!("{who} 共 {total} 张专辑，列出 {} 张", albums.len());
    print_artist_albums(&albums);
    let picked: Vec<usize> = if a.yes {
        (0..albums.len()).collect()
    } else if !interactive() {
        eprintln!(
            "非交互环境，无法选择专辑。可加 -y 下载全部（建议配合 --type / -n 缩小范围），或用 `uta album{} --mid <id>` 下载单张。",
            source_flag(kind)
        );
        return Ok(true);
    } else {
        choose_albums(&albums)?
    };
    if picked.is_empty() {
        eprintln!("未选择任何专辑");
        return Ok(true);
    }
    let picked: Vec<&ArtistAlbum> = picked.into_iter().map(|i| &albums[i]).collect();
    let names: Vec<String> = picked.iter().map(|h| h.name.clone()).collect();
    Ok(download_each(&names, ("张", "专辑"), |k| {
        let hit = picked[k];
        async move {
            let album = sources
                .album(&source::AlbumKey::from_id(kind, &hit.id))
                .await?;
            print_album_header(&album);
            let subdir = album.dir_name();
            let pick = Pick {
                num: None,
                json: false,
                yes: true,
            };
            download_collection(sources, album.songs, &subdir, pick, true, settings).await
        }
    })
    .await)
}

/// 逐个下载多个集合（歌手的专辑、用户的歌单），一个失败不影响后面的；最后汇总。
/// `(量词, 名词)` 如 `("张", "专辑")`。全部成功返回 true。
async fn download_each<F, Fut>(names: &[String], (cl, noun): (&str, &str), mut job: F) -> bool
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    let n = names.len();
    let mut failed = Vec::new();
    for (k, name) in names.iter().enumerate() {
        eprintln!("\n[{}/{n}] 《{name}》", k + 1);
        match job(k).await {
            Ok(true) => {}
            Ok(false) => failed.push(name.clone()),
            Err(e) => {
                eprintln!("✘ 《{name}》：{e:#}");
                failed.push(name.clone());
            }
        }
    }
    if failed.is_empty() {
        eprintln!("\n全部 {n} {cl}{noun}完成");
        true
    } else {
        eprintln!(
            "\n{n} {cl}{noun}中 {} {cl}有失败：{}",
            failed.len(),
            failed
                .iter()
                .map(|f| format!("《{f}》"))
                .collect::<Vec<_>>()
                .join("、")
        );
        false
    }
}

/// 歌手热门歌曲 → `<歌手> - 热门歌曲/`。
async fn artist_top(
    sources: &Sources,
    kind: SourceKind,
    singer_id: &str,
    singer_name: Option<String>,
    n: u32,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let max = netease::music::TOP_SONGS_MAX;
    if kind == SourceKind::Netease && n as usize > max {
        eprintln!("提示：网易云的歌手热门歌曲最多 {max} 首");
    }
    let songs = sources
        .artist_top_songs(kind, singer_id, n as usize)
        .await?;
    if songs.is_empty() {
        anyhow::bail!("歌手 {singer_id} 没有歌曲");
    }
    let who = singer_name
        .or_else(|| model::main_artist(&songs))
        .unwrap_or_else(|| singer_id.to_string());
    eprintln!("{who} 热门歌曲 {} 首", songs.len());
    let subdir = format!("{who} - 热门歌曲");
    download_collection(sources, songs, &subdir, pick, false, settings).await
}

fn print_user_playlists(lists: &[model::UserPlaylist]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "歌单", "曲目数", "类型", "id"]);
    for (i, p) in lists.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            p.name.clone(),
            p.count.to_string(),
            if p.subscribed { "收藏" } else { "创建" }.to_string(),
            p.id.clone(),
        ]);
    }
    println!("{table}");
}

/// 多选歌单（默认不选）；取消返回空。
fn choose_playlists(lists: &[model::UserPlaylist]) -> Result<Vec<usize>> {
    let labels: Vec<String> = lists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let sub = if p.subscribed { "，收藏" } else { "" };
            format!("{:>3}. {}（{} 首{sub}）", i + 1, p.name, p.count)
        })
        .collect();
    match MultiSelect::new("选择要下载的歌单：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(opts) => Ok(opts.into_iter().map(|o| o.index).collect()),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

async fn cmd_user(
    sources: &Sources,
    input: &str,
    created: bool,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = source::detect(input).unwrap_or(settings.source());
    let (uid, nick, mut lists) = sources.user_playlists(kind, input).await?;
    let total = lists.len();
    // 空歌单下载时会报错，直接不列
    lists.retain(|p| p.count > 0 && !(created && p.subscribed));
    if let Some(n) = pick.num {
        lists.truncate(n as usize);
    }
    if pick.json {
        println!("{}", serde_json::to_string_pretty(&lists)?);
        return Ok(true);
    }
    let who = match nick {
        Some(n) => format!("{n}（{uid}）"),
        None => uid,
    };
    if lists.is_empty() {
        anyhow::bail!(
            "{}用户 {who} 没有可下载的公开歌单（共 {total} 个，空歌单{}不列出）",
            kind.label(),
            if created { "与收藏的歌单" } else { "" }
        );
    }
    eprintln!(
        "{}用户 {who} 共 {total} 个公开歌单，列出 {} 个",
        kind.label(),
        lists.len()
    );
    print_user_playlists(&lists);
    let picked: Vec<usize> = if pick.yes {
        (0..lists.len()).collect()
    } else if !interactive() {
        eprintln!(
            "非交互环境，无法选择歌单。可加 -y 下载全部（可配合 -n / --created 缩小范围），或用 `uta playlist{} <id>` 下载单个。",
            source_flag(kind)
        );
        return Ok(true);
    } else {
        choose_playlists(&lists)?
    };
    if picked.is_empty() {
        eprintln!("未选择任何歌单");
        return Ok(true);
    }
    let picked: Vec<&model::UserPlaylist> = picked.into_iter().map(|i| &lists[i]).collect();
    let names: Vec<String> = picked.iter().map(|p| p.name.clone()).collect();
    let each = Pick {
        num: None,
        json: false,
        yes: true,
    };
    Ok(download_each(&names, ("个", "歌单"), |k| {
        let id = picked[k].id.clone();
        async move { download_playlist(sources, kind, &id, each, settings).await }
    })
    .await)
}

/// 按「歌名 - 歌手」搜索当前音源的前 5 条，取第一个歌名、歌手都对得上的。
async fn find_song(
    sources: &Sources,
    kind: SourceKind,
    title: &str,
    artist: Option<&str>,
) -> Result<Song> {
    let query = match artist {
        Some(a) => format!("{title} {a}"),
        None => title.to_string(),
    };
    let hits = sources.search(kind, &query, 0, 5).await?;
    hits.into_iter()
        .find(|s| merge::matches_query(s, title, artist))
        .with_context(|| {
            let what = match artist {
                Some(a) => format!("{title} - {a}"),
                None => title.to_string(),
            };
            format!(
                "{}上未找到：{what}（歌名、歌手需与搜索结果一致）",
                kind.label()
            )
        })
}

async fn cmd_get(
    sources: &Sources,
    mids: &[String],
    input: Option<&str>,
    settings: &Settings,
) -> Result<bool> {
    let opts = settings.opts;
    let mut lines: Vec<String> = mids.to_vec();
    if let Some(path) = input {
        lines.extend(batch::read_input(path)?);
    }
    let mut seen = std::collections::HashSet::new();
    let entries: Vec<batch::Entry> = lines
        .iter()
        .filter_map(|l| batch::parse_entry(l))
        .filter(|e| seen.insert(e.to_string()))
        .collect();
    if entries.is_empty() {
        anyhow::bail!("没有要下载的歌曲（输入为空）");
    }
    let details: Vec<(usize, Result<Song>)> = stream::iter(entries.iter().enumerate())
        .map(|(i, entry)| async move {
            let input = match entry {
                batch::Entry::Ref(r) => r,
                batch::Entry::Query { title, artist } => {
                    let r = find_song(sources, settings.source(), title, artist.as_deref()).await;
                    return (i, r);
                }
            };
            let kind = source::detect(input).unwrap_or(settings.source());
            let r = sources.song(kind, input).await;
            // 纯数字在 QQ 是 songid，用户想要的可能是网易云 id
            let numeric = input.trim().bytes().all(|b| b.is_ascii_digit());
            let r = match r {
                Err(e) if kind == SourceKind::Qq && numeric => {
                    Err(anyhow::anyhow!("{e:#}（网易云的歌曲 id 请加 -s netease）"))
                }
                r => r,
            };
            (i, r)
        })
        .buffer_unordered(settings.jobs)
        .collect()
        .await;
    let mut details = details;
    details.sort_by_key(|(i, _)| *i);
    let mut all_ok = true;
    let mut songs = Vec::new();
    // 同一首歌可能以 mid、songid、链接等不同形式重复给出
    let mut seen = std::collections::HashSet::new();
    for (_, d) in details {
        match d {
            Ok(s) if !seen.insert((s.source, s.id.clone())) => {}
            Ok(s) => songs.push(s),
            Err(e) => {
                all_ok = false;
                eprintln!("✘ {e:#}");
            }
        }
    }
    if songs.is_empty() {
        anyhow::bail!("没有可下载的歌曲");
    }
    let songs = settings.skip_archived(songs);
    if songs.is_empty() {
        return Ok(all_ok);
    }
    let wanted = songs.len();
    let items = resolve_all(sources, songs, opts, settings.jobs, settings.fallback).await;
    if items.len() < wanted {
        all_ok = false;
    }
    if items.is_empty() {
        return Ok(false);
    }
    print_table(&items, 0);
    Ok(download_and_report(sources, &items, settings, false).await? && all_ok)
}

async fn cmd_tag(
    sources: &Sources,
    paths: &[PathBuf],
    kinds: &[SourceKind],
    dry_run: bool,
    jobs: usize,
) -> Result<bool> {
    let files = retag::collect_files(paths)?;
    if files.is_empty() {
        anyhow::bail!("没有找到音频文件（支持 flac / mp3 / m4a / ogg）");
    }
    let names: Vec<&str> = kinds.iter().map(|k| k.label()).collect();
    eprintln!(
        "共 {} 个文件，到 {} 匹配{}…",
        files.len(),
        names.join("、"),
        if dry_run {
            "（--dry-run，不写入）"
        } else {
            ""
        }
    );
    let opts = retag::Options {
        kinds,
        dry_run,
        jobs,
    };
    let base = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    let found = |s: &Song| {
        format!(
            "{} - {}《{}》[{} {}]",
            s.title,
            s.singer_text(),
            s.album,
            s.source.label(),
            s.id
        )
    };
    let outcomes = retag::run(sources, &files, &opts, |path, o| {
        let name = base(path);
        eprintln!(
            "{}",
            match o {
                retag::Outcome::Tagged { song, .. } if dry_run =>
                    format!("→ {name}：{}", found(song)),
                retag::Outcome::Tagged { song, tags, lrc } => {
                    format!("✔ {name}{} ← {}", download::extras(*lrc, tags), found(song))
                }
                retag::Outcome::Complete { song } => {
                    format!("· {name}（已齐全）← {}", found(song))
                }
                retag::Outcome::Unmatched(why) => format!("? {name}：{why}"),
                retag::Outcome::Failed(e) => format!("✘ {name}：{e:#}"),
            }
        );
    })
    .await;
    let (mut tagged, mut complete, mut unmatched, mut failed) = (0, 0, 0, 0);
    for o in &outcomes {
        match o {
            retag::Outcome::Tagged { .. } => tagged += 1,
            retag::Outcome::Complete { .. } => complete += 1,
            retag::Outcome::Unmatched(_) => unmatched += 1,
            retag::Outcome::Failed(_) => failed += 1,
        }
    }
    let first = if dry_run { "匹配" } else { "补全" };
    eprintln!("完成：{first} {tagged}，已齐全 {complete}，未匹配 {unmatched}，失败 {failed}");
    Ok(unmatched == 0 && failed == 0)
}

fn cmd_config(action: &ConfigAction, explicit: Option<&Path>) -> Result<bool> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => config::default_path().context("无法确定配置目录")?,
    };
    match action {
        ConfigAction::Path => {
            let state = if path.exists() {
                "已存在"
            } else {
                "不存在"
            };
            println!("{}", path.display());
            eprintln!("（{state}）");
        }
        ConfigAction::Init { force } => {
            if path.exists() && !force {
                anyhow::bail!("{} 已存在，如需覆盖请加 --force", path.display());
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("无法创建目录 {}", dir.display()))?;
            }
            std::fs::write(&path, include_str!("../config.example.toml"))
                .with_context(|| format!("无法写入 {}", path.display()))?;
            eprintln!("已生成 {}，按需修改 [defaults] 等配置", path.display());
        }
    }
    Ok(true)
}

/// 网络类错误附加一句可操作的提示。
fn error_hint(e: &anyhow::Error) -> Option<&'static str> {
    e.chain().find_map(|c| {
        let re = c.downcast_ref::<reqwest::Error>()?;
        if re.is_timeout() {
            Some("网络请求超时，请检查网络或代理设置（HTTPS_PROXY 等环境变量）")
        } else if re.is_connect() {
            Some("无法连接服务器，请检查网络或代理设置（HTTPS_PROXY 等环境变量）")
        } else {
            None
        }
    })
}

/// doctor / tag 的音源列表：未指定时与其他命令一致，用配置的默认音源，未配置为 QQ；去重保序。
fn source_list(cli: &[SourceKind], defaults: &Defaults) -> Vec<SourceKind> {
    let list = if cli.is_empty() {
        defaults.source.clone().unwrap_or_default()
    } else {
        cli.to_vec()
    };
    let mut seen = std::collections::HashSet::new();
    let mut kinds: Vec<SourceKind> = list.into_iter().filter(|k| seen.insert(*k)).collect();
    if kinds.is_empty() {
        kinds.push(SourceKind::default());
    }
    kinds
}

async fn run(cli: Cli) -> Result<bool> {
    if let Command::Config { action } = &cli.command {
        return cmd_config(action, cli.config.as_deref());
    }
    if let Command::Completions { shell } = &cli.command {
        use clap::CommandFactory;
        clap_complete::generate(*shell, &mut Cli::command(), "uta", &mut std::io::stdout());
        return Ok(true);
    }
    let config = Config::load(cli.config.as_deref())?;
    let resolves = !matches!(cli.command, Command::Tag { .. });
    if resolves
        && !config.vkeys.enabled()
        && !config.tang.enabled()
        && !config.netease.any_enabled()
    {
        eprintln!(
            "提示：未配置第三方接口（见 config.example.toml），只能使用官方接口，通常拿不到无损。"
        );
    }
    let defaults = config.defaults.clone();
    let sources = Sources::new(build_api_client()?, config);
    match &cli.command {
        Command::Search {
            keyword,
            num,
            page,
            json,
            no_merge,
            common,
        } => {
            let settings = common.settings(&defaults)?;
            cmd_search(
                &sources,
                keyword,
                *num as usize,
                *page as usize,
                *json,
                *no_merge,
                &settings,
            )
            .await
        }
        Command::Get {
            mids,
            input,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("get")?;
            cmd_get(&sources, mids, input.as_deref(), &settings).await
        }
        Command::Playlist {
            playlist,
            num,
            json,
            yes,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("playlist")?;
            let pick = Pick {
                num: *num,
                json: *json,
                yes: *yes,
            };
            cmd_playlist(&sources, playlist, pick, &settings).await
        }
        Command::Album {
            query,
            mid,
            num,
            json,
            yes,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("album")?;
            cmd_album(
                &sources,
                query.as_deref(),
                mid.as_deref(),
                *num,
                *json,
                *yes,
                &settings,
            )
            .await
        }
        Command::Artist {
            query,
            mid,
            kinds,
            order,
            num,
            top,
            json,
            yes,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("artist")?;
            let args = ArtistArgs {
                query: query.as_deref(),
                mid: mid.as_deref(),
                kinds,
                order: *order,
                num: *num,
                top: *top,
                json: *json,
                yes: *yes,
            };
            cmd_artist(&sources, args, &settings).await
        }
        Command::Chart {
            chart,
            num,
            json,
            yes,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("chart")?;
            let pick = Pick {
                num: *num,
                json: *json,
                yes: *yes,
            };
            cmd_chart(&sources, chart.as_deref(), pick, &settings).await
        }
        Command::User {
            user,
            created,
            num,
            json,
            yes,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("user")?;
            let pick = Pick {
                num: *num,
                json: *json,
                yes: *yes,
            };
            cmd_user(&sources, user, *created, pick, &settings).await
        }
        Command::Tag {
            paths,
            source,
            dry_run,
            jobs,
        } => {
            let kinds = source_list(source, &defaults);
            let jobs = jobs.unwrap_or(4) as usize;
            cmd_tag(&sources, paths, &kinds, *dry_run, jobs).await
        }
        Command::Doctor { source } => {
            let kinds = source_list(source, &defaults);
            Ok(doctor::run(&sources, &kinds).await)
        }
        Command::Config { .. } | Command::Completions { .. } => unreachable!("已在前面处理"),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match run(cli).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("错误：{e:#}");
            if let Some(hint) = error_hint(&e) {
                eprintln!("提示：{hint}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_sizes() {
        assert_eq!(fmt_duration(226), "3:46");
        assert_eq!(fmt_duration(5), "0:05");
        assert_eq!(fmt_size(0), "未知");
        assert_eq!(fmt_size(26_691_277), "25.45 MB");
    }

    fn get_args(args: &[&str]) -> CommonArgs {
        let mut v = vec!["uta", "get", "m"];
        v.extend(args);
        match Cli::parse_from(v).command {
            Command::Get { common, .. } => common,
            _ => unreachable!(),
        }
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
    fn album_filter() {
        let a = |kind: AlbumKind| ArtistAlbum {
            id: String::new(),
            name: String::new(),
            singer: String::new(),
            album_type: String::new(),
            kind,
            publish_date: String::new(),
            song_num: 0,
        };
        let list = vec![
            a(AlbumKind::Single),
            a(AlbumKind::Studio),
            a(AlbumKind::Ep),
            a(AlbumKind::Studio),
        ];
        assert_eq!(filter_albums(list.clone(), &[], None).len(), 4);
        let f = filter_albums(list.clone(), &[AlbumKind::Studio, AlbumKind::Ep], Some(2));
        assert_eq!(
            f.iter().map(|x| x.kind).collect::<Vec<_>>(),
            [AlbumKind::Studio, AlbumKind::Ep]
        );
        assert!(filter_albums(list, &[AlbumKind::Live], None).is_empty());
    }

    #[test]
    fn verbatim_prefix() {
        assert_eq!(strip_verbatim(r"\\?\C:\Users\a\Music"), r"C:\Users\a\Music");
        // UNC 路径去掉前缀后语义会变，保持原样
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share"), r"\\?\UNC\srv\share");
        assert_eq!(strip_verbatim("/home/a/Music"), "/home/a/Music");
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
    }

    #[test]
    fn settings_builtin_defaults() {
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
    fn settings_priority_cli_over_config() {
        let d = Defaults {
            source: Some(vec![SourceKind::Netease]),
            output: Some("~/Music".into()),
            max_quality: Some(Level::Sq),
            jobs: Some(4),
            download_jobs: Some(2),
            name: Some("{artist} - {title}".into()),
            album_name: None,
            archive: None,
            m3u: Some(false),
        };
        let s = get_args(&[]).settings(&d).unwrap();
        assert!(!s.m3u);
        assert!(get_args(&[]).settings(&Defaults::default()).unwrap().m3u);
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
}
