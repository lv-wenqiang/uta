mod config;
mod probe;
mod qq;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use futures::{StreamExt, stream};
use serde::Serialize;
use tracing_subscriber::EnvFilter;

use config::Config;
use qq::Session;
use qq::resolve::{Resolved, resolve};
use qq::search::{Song, search};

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

#[derive(Subcommand)]
enum Command {
    /// 搜索歌曲并解析下载直链
    Search {
        /// 搜索关键词
        keyword: String,
        /// 取多少条搜索结果
        #[arg(short = 'n', long, default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=200))]
        num: u16,
        /// 只保留无损结果（第三方接口拿不到无损即丢弃）
        #[arg(long)]
        lossless: bool,
        /// 输出 JSON 而不是表格
        #[arg(long)]
        json: bool,
        /// 解析并发数
        #[arg(short = 'j', long, default_value_t = 8, value_parser = clap::value_parser!(u16).range(1..=64))]
        jobs: u16,
    },
}

#[derive(Serialize)]
struct Item {
    #[serde(flatten)]
    song: Song,
    cover_url: Option<String>,
    #[serde(flatten)]
    resolved: Resolved,
}

fn build_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .context("初始化 HTTP 客户端失败")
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

async fn cmd_search(
    session: &Session,
    keyword: &str,
    num: usize,
    lossless: bool,
    json: bool,
    jobs: usize,
) -> Result<()> {
    let songs = search(session, keyword, num).await?;
    if songs.is_empty() {
        anyhow::bail!("没有搜索到“{keyword}”相关的歌曲");
    }
    let found = songs.len();
    eprintln!("搜索到 {found} 首，正在解析直链（并发 {jobs}）…");

    let mut resolved: Vec<(usize, Item)> = stream::iter(songs.into_iter().enumerate())
        .map(|(i, song)| async move {
            let r = resolve(session, &song, lossless).await;
            r.map(|resolved| {
                let cover_url = song.cover_url();
                (
                    i,
                    Item {
                        song,
                        cover_url,
                        resolved,
                    },
                )
            })
        })
        .buffer_unordered(jobs)
        .filter_map(|x| async move { x })
        .collect()
        .await;
    resolved.sort_by_key(|(i, _)| *i);
    let items: Vec<Item> = resolved.into_iter().map(|(_, it)| it).collect();
    let dropped = found - items.len();
    if dropped > 0 {
        let why = if lossless {
            "拿不到无损"
        } else {
            "无可用直链"
        };
        eprintln!("{dropped} 首{why}，已忽略");
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else if items.is_empty() {
        eprintln!(
            "没有可用的结果{}",
            if lossless { "（--lossless）" } else { "" }
        );
    } else {
        print_table(&items);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    let config = Config::load(cli.config.as_deref())?;
    if !config.vkeys.enabled() && !config.xcvts.enabled() {
        eprintln!(
            "提示：未配置第三方接口（见 config.example.toml），只能使用官方接口，通常拿不到无损。"
        );
    }
    let session = Session::new(build_client()?, config);
    match cli.command {
        Command::Search {
            keyword,
            num,
            lossless,
            json,
            jobs,
        } => {
            cmd_search(
                &session,
                &keyword,
                num as usize,
                lossless,
                json,
                jobs as usize,
            )
            .await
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
            num,
            lossless,
            json,
            jobs,
            ..
        } = cli.command;
        assert_eq!((num, lossless, json, jobs), (20, true, true, 8));
    }
}
