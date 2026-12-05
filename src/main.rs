mod archive;
mod batch;
mod breaker;
mod cli;
mod cmd;
mod config;
mod convert;
mod doctor;
mod download;
mod dupes;
mod lrc;
mod m3u;
mod merge;
mod migu;
mod model;
mod naming;
mod net;
mod netease;
mod organize;
mod probe;
mod qq;
mod report;
mod retag;
mod source;
mod tags;
mod ui;
mod upgrade;

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use cli::{Cli, Command, source_list};
use cmd::{ArtistArgs, Pick};
use config::Config;
use source::Sources;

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

/// 网络类错误附加一句可操作的提示。
fn error_hint(e: &anyhow::Error) -> Option<&'static str> {
    e.chain().find_map(|c| {
        let re = c.downcast_ref::<reqwest::Error>()?;
        if re.is_timeout() {
            Some("网络请求超时，请检查网络或代理设置（--proxy、[network] proxy 或 HTTPS_PROXY 等环境变量）")
        } else if re.is_connect() {
            Some("无法连接服务器，请检查网络或代理设置（--proxy、[network] proxy 或 HTTPS_PROXY 等环境变量）")
        } else {
            None
        }
    })
}

async fn run(cli: Cli) -> Result<bool> {
    if let Command::Config { action } = &cli.command {
        return cmd::config(action, cli.config.as_deref());
    }
    if let Command::Completions { shell } = &cli.command {
        use clap::CommandFactory;
        clap_complete::generate(*shell, &mut Cli::command(), "uta", &mut std::io::stdout());
        return Ok(true);
    }
    // 查重、按专辑归类都是纯本地操作：不需要配置与网络
    if let Command::Dupes {
        paths,
        json,
        clean,
        delete,
        dry_run,
        yes,
    } = &cli.command
    {
        return cmd::dupes(cmd::DupesArgs {
            paths,
            json: *json,
            clean: *clean,
            delete: *delete,
            dry_run: *dry_run,
            yes: *yes,
        })
        .await;
    }
    if let Command::Organize {
        paths,
        dry_run,
        json,
        layout,
    } = &cli.command
    {
        return cmd::organize(paths, *dry_run, *json, *layout).await;
    }
    if let Command::Convert {
        paths,
        to,
        ffmpeg,
        output,
        sample_rate,
        bit_depth,
        skip_lossy,
        dry_run,
        jobs,
    } = &cli.command
    {
        let jobs = jobs
            .map(usize::from)
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get().min(8)));
        return cmd::convert(cmd::ConvertArgs {
            paths,
            target: *to,
            ffmpeg: ffmpeg.as_deref(),
            opts: convert::Options {
                sample_rate: *sample_rate,
                bit_depth: bit_depth
                    .as_deref()
                    .map(|b| b.parse().expect("已由 clap 限定为 16 / 24")),
            },
            output: output.as_deref(),
            skip_lossy: *skip_lossy,
            dry_run: *dry_run,
            jobs,
        })
        .await;
    }
    let config = Config::load(cli.config.as_deref())?;
    let resolves = !matches!(cli.command, Command::Tag { .. });
    // 只搜咪咕时不提示：咪咕不接第三方，本来就只有 320k
    let cmd_sources = match &cli.command {
        Command::Search { common, .. } => Some(&common.source),
        Command::Doctor { source } => Some(source),
        _ => None,
    };
    let migu_only = cmd_sources.is_some_and(|s| {
        cli::source_list(s, &config.defaults)
            .iter()
            .all(|&k| k == model::SourceKind::Migu)
    });
    if resolves && !migu_only && !config.any_third_party() {
        eprintln!(
            "提示：未配置第三方接口（见 config.example.toml），只能使用官方接口，通常拿不到无损。"
        );
    } else if resolves && !migu_only && !config.missing_endpoints.is_empty() {
        eprintln!(
            "提示：配置文件缺少新增的第三方接口 {}，运行 uta config update 补上（不想用可在配置里写 url = \"\" 关闭）。",
            config
                .missing_endpoints
                .iter()
                .map(|n| format!("[{n}]"))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    let proxy = match cli.proxy.as_deref().or(config.network.proxy.as_deref()) {
        Some(p) => net::parse_proxy(p)?,
        None => net::ProxySetting::Env,
    };
    let breaker_path = breaker::default_path();
    if cli.reset_breakers
        && let Some(p) = &breaker_path
    {
        let _ = std::fs::remove_file(p);
    }
    // doctor 要实测每个接口：不读缓存，但结果写回
    let breakers = std::sync::Arc::new(if matches!(cli.command, Command::Doctor { .. }) {
        breaker::Breakers::fresh(breaker_path)
    } else {
        breaker::Breakers::load(breaker_path)
    });
    let sources = Sources::new(net::api_client(&proxy)?, &config, proxy, breakers);
    let sync_entries = config.sync;
    let defaults = config.defaults;
    if let Some(p) = cli::report_path_for(&cli.command, &defaults) {
        report::install(p);
    }
    let result = match &cli.command {
        Command::Search {
            keyword,
            num,
            page,
            json,
            no_merge,
            live,
            no_live,
            common,
        } => {
            let settings = common.settings(&defaults)?;
            let live_filter = match (*live, *no_live) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            };
            cmd::search(
                &sources,
                keyword,
                *num as usize,
                *page as usize,
                cmd::SearchFlags {
                    json: *json,
                    no_merge: *no_merge,
                    live: live_filter,
                },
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
            cmd::get(&sources, mids, input.as_deref(), &settings).await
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
            cmd::playlist(&sources, playlist, pick, &settings).await
        }
        Command::Album {
            query,
            mid,
            num,
            json,
            yes,
            fill,
            common,
        } => {
            let settings = common.settings(&defaults)?.single("album")?;
            cmd::album(
                &sources,
                cmd::AlbumArgs {
                    query: query.as_deref(),
                    mid: mid.as_deref(),
                    num: *num,
                    json: *json,
                    yes: *yes,
                    fill: fill.as_deref(),
                },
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
            cmd::artist(&sources, args, &settings).await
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
            cmd::chart(&sources, chart.as_deref(), pick, &settings).await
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
            cmd::user(&sources, user, *created, pick, &settings).await
        }
        Command::Tag {
            paths,
            source,
            dry_run,
            jobs,
        } => {
            let kinds = source_list(source, &defaults);
            let jobs = jobs.unwrap_or(4) as usize;
            cmd::tag(&sources, paths, &kinds, *dry_run, jobs).await
        }
        Command::Upgrade {
            paths,
            source,
            max_quality,
            jobs,
            download_jobs,
            no_fallback,
            dry_run,
            report,
        } => {
            // 升级只要无损；不用命名模板，存档照常记录；不做下载后转换（目标路径由原文件决定）
            let common = cli::CommonArgs {
                source: source.clone(),
                lossless: true,
                no_fallback: *no_fallback,
                max_quality: *max_quality,
                jobs: *jobs,
                download_jobs: *download_jobs,
                report: report.clone(),
                no_convert: true,
                ..Default::default()
            };
            let settings = common.settings(&defaults)?;
            cmd::upgrade(&sources, paths, *dry_run, &settings).await
        }
        Command::Sync {
            only,
            list,
            dry_run,
            lossless,
            no_fallback,
            max_quality,
            jobs,
            download_jobs,
            report,
        } => {
            let common = cli::CommonArgs {
                lossless: *lossless,
                no_fallback: *no_fallback,
                max_quality: *max_quality,
                jobs: *jobs,
                download_jobs: *download_jobs,
                report: report.clone(),
                ..Default::default()
            };
            let mut settings = common.settings(&defaults)?;
            settings.dry_run = *dry_run;
            cmd::sync(&sources, &sync_entries, only, *list, settings, &defaults).await
        }
        Command::Doctor { source } => {
            let kinds = source_list(source, &defaults);
            Ok(doctor::run(&sources, &kinds).await)
        }
        Command::Config { .. }
        | Command::Completions { .. }
        | Command::Dupes { .. }
        | Command::Organize { .. }
        | Command::Convert { .. } => {
            unreachable!("已在前面处理")
        }
    };
    // 有失败、Ctrl-C 时也写出已完成的部分
    if let Err(e) = report::finish() {
        eprintln!("✘ {e:#}");
    }
    result
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    // 统一处理 Ctrl-C：tokio 一旦监听过 SIGINT 就不再默认退出，必须在这里兜住。
    // biased：先让 run 自己处理（下载中会提示保留的 .part 并返回 Cancelled）。
    let result = tokio::select! {
        biased;
        r = run(cli) => r,
        _ = tokio::signal::ctrl_c() => {
            eprintln!("\n已取消");
            Err(cmd::Cancelled.into())
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) if e.is::<cmd::Cancelled>() => ExitCode::from(130),
        Err(e) => {
            eprintln!("错误：{e:#}");
            if let Some(hint) = error_hint(&e) {
                eprintln!("提示：{hint}");
            }
            ExitCode::FAILURE
        }
    }
}
