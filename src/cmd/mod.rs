//! 各子命令的流程。

mod album;
mod artist;
mod chart;
mod collection;
mod config;
mod convert;
mod dupes;
mod get;
mod organize;
mod search;
mod sync;
mod tag;
mod upgrade;
mod user;

pub use album::{AlbumArgs, album};
pub use artist::{ArtistArgs, artist};
pub use chart::chart;
pub use collection::{Pick, playlist};
pub use config::config;
pub use convert::{ConvertArgs, convert};
pub use dupes::{DupesArgs, dupes};
pub use get::get;
pub use organize::organize;
pub use search::{SearchFlags, search};
pub use sync::sync;
pub use tag::tag;
pub use upgrade::upgrade;
pub use user::user;

use std::path::PathBuf;

use anyhow::Result;
use futures::{StreamExt, stream};

use crate::cli::Settings;
use crate::download::{self, Item, Outcome, download_all, part_path, plan_paths};
use crate::model::{ResolveOptions, Song};
use crate::report;
use crate::source::Sources;
use crate::tags::CoverCache;
use crate::ui;

/// 并发解析，保持输入顺序；返回解析成功的条目。
pub async fn resolve_all(
    sources: &Sources,
    songs: Vec<Song>,
    opts: ResolveOptions,
    jobs: usize,
    fallback: bool,
) -> Vec<Item> {
    let found = songs.len();
    eprintln!("正在解析 {found} 首的直链（并发 {jobs}）…");
    let why = if opts.lossless_only {
        "拿不到无损"
    } else {
        "无可用直链"
    };
    let mut resolved: Vec<(usize, Item)> = stream::iter(songs.into_iter().enumerate())
        .map(|(i, song)| async move {
            let r = match sources.resolve(&song, opts).await {
                None if fallback => sources.resolve_fallback(&song, opts).await,
                r => r,
            };
            if r.is_none() {
                report::record_song(report::Status::Unresolved, &song, Some(why.into()));
            }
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
        eprintln!("{dropped} 首{why}，已忽略");
    }
    resolved.into_iter().map(|(_, it)| it).collect()
}

/// 用户按了 Ctrl-C：一路向上传到 `main`，以 130 退出（提示已在取消处打印）。
#[derive(Debug, thiserror::Error)]
#[error("已取消")]
pub struct Cancelled;

/// 下载到给定路径；Ctrl-C 时保留未完成的 `.part`（可续传）并返回 [`Cancelled`]。
pub async fn download_to(
    sources: &Sources,
    covers: &CoverCache,
    items: &[Item],
    paths: &[PathBuf],
    settings: &Settings,
) -> Result<Vec<Outcome>> {
    let client = crate::net::download_client(&sources.proxy)?;
    let download = download_all(&client, sources, covers, settings, items, paths);
    tokio::select! {
        r = download => r,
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
            Err(Cancelled.into())
        }
    }
}

/// 下载并打印汇总；有失败时返回 false。Ctrl-C 时保留未完成的 `.part`（可续传）并返回 [`Cancelled`]。
/// `folder_cover`：专辑下载时在目录里另存一张 `cover.jpg`。
pub async fn download_and_report(
    sources: &Sources,
    items: &[Item],
    settings: &Settings,
    folder_cover: bool,
) -> Result<bool> {
    let covers = CoverCache::default();
    let paths = plan_paths(items, &settings.output, &settings.naming);
    if let Some(c) = &settings.convert {
        let limit: Vec<String> = [
            c.opts.bit_depth.map(|b| format!("{b}bit")),
            c.opts.sample_rate.map(|r| format!("{r}Hz")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let limit = if limit.is_empty() {
            String::new()
        } else {
            format!("，最高 {}", limit.join(" / "))
        };
        eprintln!(
            "下载后转换为 {}{limit}（ffmpeg: {}），转换成功后不保留原文件",
            c.target,
            ui::display_dir(&c.ffmpeg)
        );
    }
    let outcomes = download_to(sources, &covers, items, &paths, settings).await?;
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
        ui::display_dir(&settings.output)
    );
    Ok(failed == 0)
}

/// 逐个下载多个集合（歌手的专辑、用户的歌单），一个失败不影响后面的；最后汇总。没有选中任何一个时只提示；Ctrl-C 时立即停止。
/// `(量词, 名词)` 如 `("张", "专辑")`。全部成功返回 true。
pub async fn download_each<F, Fut>(
    names: &[String],
    (cl, noun): (&str, &str),
    mut job: F,
) -> Result<bool>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    let n = names.len();
    if n == 0 {
        eprintln!("未选择任何{noun}");
        return Ok(true);
    }
    let mut failed = Vec::new();
    for (k, name) in names.iter().enumerate() {
        eprintln!("\n[{}/{n}] 《{name}》", k + 1);
        match job(k).await {
            Ok(true) => {}
            Ok(false) => failed.push(name.clone()),
            Err(e) if e.is::<Cancelled>() => return Err(e),
            Err(e) => {
                eprintln!("✘ 《{name}》：{e:#}");
                failed.push(name.clone());
            }
        }
    }
    if failed.is_empty() {
        eprintln!("\n全部 {n} {cl}{noun}完成");
        Ok(true)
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
        Ok(false)
    }
}
