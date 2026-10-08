mod config;
mod download;
mod lyric;
mod probe;
mod qq;
mod tags;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use futures::{StreamExt, stream};
use inquire::{InquireError, MultiSelect};
use tracing_subscriber::EnvFilter;

use config::Config;
use download::{Item, Outcome, download_all};
use qq::Session;
use qq::resolve::{Level, ResolveOptions, resolve};
use qq::search::{Song, search, song_detail};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";

#[derive(Parser)]
#[command(
    name = "qqdl",
    version,
    about = "QQ 音乐搜索 / 下载（仅供学习研究，禁止商业用途）"
)]
struct Cli {
    /// 配置文件路径（默认 ~/.config/qqdl/config.toml）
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
    /// 只保留无损结果（第三方接口拿不到无损即丢弃）
    #[arg(long)]
    lossless: bool,
    /// 最高音质档位（默认不限，即臻品母带，单首常达 150–200MB）
    #[arg(short = 'q', long, value_enum, default_value_t = Level::Master)]
    max_quality: Level,
    /// 输出目录
    #[arg(short = 'o', long, value_name = "DIR", default_value = ".")]
    output: PathBuf,
    /// 解析并发数
    #[arg(short = 'j', long, default_value_t = 8, value_parser = clap::value_parser!(u16).range(1..=64))]
    jobs: u16,
    /// 下载并发数
    #[arg(short = 'J', long, default_value_t = 4, value_parser = clap::value_parser!(u16).range(1..=16))]
    download_jobs: u16,
}

#[derive(Subcommand)]
enum Command {
    /// 搜索歌曲 → 表格 → 交互多选 → 下载
    Search {
        /// 搜索关键词
        keyword: String,
        /// 取多少条搜索结果
        #[arg(short = 'n', long, default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=200))]
        num: u16,
        /// 只输出 JSON，不交互、不下载
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// 按 songmid 直接下载（非交互）
    Get {
        /// 一个或多个 songmid
        #[arg(required = true, value_name = "MID")]
        mids: Vec<String>,
        #[command(flatten)]
        common: CommonArgs,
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
        0 => "warn",
        1 => "qqdl=debug",
        _ => "qqdl=trace,reqwest=debug",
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

fn print_table(items: &[Item]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header([
            "#", "歌名", "歌手", "专辑", "时长", "格式", "大小", "品质", "来源",
        ]);
    for (i, it) in items.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            it.song.title.clone(),
            it.song.singer_text(),
            it.song.album.clone(),
            fmt_duration(it.song.interval),
            it.resolved.probe.ext.clone(),
            fmt_size(it.resolved.probe.size),
            it.resolved.quality.clone(),
            it.resolved.source.to_string(),
        ]);
    }
    println!("{table}");
}

impl CommonArgs {
    fn resolve_options(&self) -> Result<ResolveOptions> {
        if self.lossless && self.max_quality < Level::Sq {
            anyhow::bail!(
                "--lossless 与 --max-quality {} 冲突：无损至少需要 sq",
                self.max_quality
            );
        }
        Ok(ResolveOptions {
            lossless_only: self.lossless,
            max_level: self.max_quality,
        })
    }
}

/// 并发解析，保持输入顺序；返回解析成功的条目。
async fn resolve_all(
    session: &Session,
    songs: Vec<Song>,
    opts: ResolveOptions,
    jobs: usize,
) -> Vec<Item> {
    let found = songs.len();
    eprintln!("正在解析 {found} 首的直链（并发 {jobs}）…");
    let mut resolved: Vec<(usize, Item)> = stream::iter(songs.into_iter().enumerate())
        .map(|(i, song)| async move {
            resolve(session, &song, opts)
                .await
                .map(|r| (i, Item::new(song, r)))
        })
        .buffer_unordered(jobs)
        .filter_map(|x| async move { x })
        .collect()
        .await;
    resolved.sort_by_key(|(i, _)| *i);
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
fn choose(items: &[Item]) -> Result<Vec<usize>> {
    let labels: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, it)| select_label(i, it))
        .collect();
    let picked = MultiSelect::new("选择要下载的歌曲：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt();
    match picked {
        Ok(opts) => Ok(opts.into_iter().map(|o| o.index).collect()),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

/// 下载并打印汇总；有失败时返回 false。
async fn download_and_report(items: &[Item], common: &CommonArgs) -> Result<bool> {
    let client = build_download_client()?;
    let api_client = build_api_client()?;
    let outcomes = download_all(
        &client,
        &api_client,
        items,
        &common.output,
        common.download_jobs as usize,
    )
    .await?;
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
        display_dir(&common.output)
    );
    Ok(failed == 0)
}

fn display_dir(p: &Path) -> String {
    std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .display()
        .to_string()
}

async fn cmd_search(
    session: &Session,
    keyword: &str,
    num: usize,
    json: bool,
    common: &CommonArgs,
) -> Result<bool> {
    let opts = common.resolve_options()?;
    let songs = search(session, keyword, num).await?;
    if songs.is_empty() {
        anyhow::bail!("没有搜索到“{keyword}”相关的歌曲");
    }
    eprintln!("搜索到 {} 首", songs.len());
    let items = resolve_all(session, songs, opts, common.jobs as usize).await;

    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(true);
    }
    if items.is_empty() {
        eprintln!(
            "没有可用的结果{}",
            if common.lossless {
                "（--lossless）"
            } else {
                ""
            }
        );
        return Ok(true);
    }
    print_table(&items);
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        eprintln!("非交互环境，无法多选。可用 --json 输出结果，或用 `qqdl get <mid>...` 下载。");
        return Ok(true);
    }
    let picked = choose(&items)?;
    if picked.is_empty() {
        eprintln!("未选择任何歌曲");
        return Ok(true);
    }
    let selected: Vec<Item> = picked.into_iter().map(|i| items[i].clone()).collect();
    download_and_report(&selected, common).await
}

async fn cmd_get(session: &Session, mids: &[String], common: &CommonArgs) -> Result<bool> {
    let opts = common.resolve_options()?;
    let mut seen = std::collections::HashSet::new();
    let mids: Vec<&String> = mids.iter().filter(|m| seen.insert(m.as_str())).collect();
    let details: Vec<(usize, Result<Song>)> = stream::iter(mids.iter().enumerate())
        .map(|(i, mid)| async move { (i, song_detail(session, mid).await) })
        .buffer_unordered(common.jobs as usize)
        .collect()
        .await;
    let mut details = details;
    details.sort_by_key(|(i, _)| *i);
    let mut all_ok = true;
    let mut songs = Vec::new();
    for (_, d) in details {
        match d {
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
    let wanted = songs.len();
    let items = resolve_all(session, songs, opts, common.jobs as usize).await;
    if items.len() < wanted {
        all_ok = false;
    }
    if items.is_empty() {
        return Ok(false);
    }
    print_table(&items);
    Ok(download_and_report(&items, common).await? && all_ok)
}

async fn run(cli: Cli) -> Result<bool> {
    let config = Config::load(cli.config.as_deref())?;
    if !config.vkeys.enabled() && !config.xcvts.enabled() {
        eprintln!(
            "提示：未配置第三方接口（见 config.example.toml），只能使用官方接口，通常拿不到无损。"
        );
    }
    let session = Session::new(build_api_client()?, config);
    match &cli.command {
        Command::Search {
            keyword,
            num,
            json,
            common,
        } => cmd_search(&session, keyword, *num as usize, *json, common).await,
        Command::Get { mids, common } => cmd_get(&session, mids, common).await,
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

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let cli = Cli::parse_from(["qqdl", "search", "夜曲", "-n", "20", "--lossless", "--json"]);
        let Command::Search {
            num, json, common, ..
        } = cli.command
        else {
            panic!("应为 search");
        };
        assert_eq!(
            (num, json, common.lossless, common.jobs),
            (20, true, true, 8)
        );
        assert_eq!(common.download_jobs, 4);
        assert_eq!(common.output, PathBuf::from("."));

        let cli = Cli::parse_from(["qqdl", "get", "a", "b", "-o", "/tmp/x", "-J", "2"]);
        let Command::Get { mids, common } = cli.command else {
            panic!("应为 get");
        };
        assert_eq!(mids, ["a", "b"]);
        assert_eq!(common.output, PathBuf::from("/tmp/x"));
        assert_eq!(common.download_jobs, 2);
        assert!(Cli::try_parse_from(["qqdl", "get"]).is_err());
    }

    #[test]
    fn max_quality_option() {
        let common = |args: &[&str]| {
            let mut v = vec!["qqdl", "get", "m"];
            v.extend(args);
            match Cli::parse_from(v).command {
                Command::Get { common, .. } => common,
                _ => unreachable!(),
            }
        };
        assert_eq!(common(&[]).max_quality, Level::Master);
        let c = common(&["--max-quality", "sq", "--lossless"]);
        let o = c.resolve_options().unwrap();
        assert_eq!((o.max_level, o.lossless_only), (Level::Sq, true));
        assert_eq!(common(&["-q", "hires"]).max_quality, Level::Hires);
        let err = common(&["-q", "hq", "--lossless"])
            .resolve_options()
            .unwrap_err();
        assert!(err.to_string().contains("--max-quality hq"));
        assert!(Cli::try_parse_from(["qqdl", "get", "m", "-q", "ultra"]).is_err());
    }
}
