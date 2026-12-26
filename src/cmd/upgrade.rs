//! `uta upgrade`：把有损文件升级为无损，原文件移到 `.uta-replaced/`。

use std::path::{Path, PathBuf};

use anyhow::Result;
use futures::{StreamExt, stream};

use super::download_to;
use crate::cli::Settings;
use crate::download::{Item, Outcome};
use crate::model::Song;
use crate::report;
use crate::retag;
use crate::source::Sources;
use crate::tags::{self, CoverCache};
use crate::upgrade;

/// 单个文件匹配 + 解析的结果。
enum Found {
    Ready(Item),
    Unmatched(String),
    NoLossless(Song),
    Failed(anyhow::Error),
}

async fn find_one(sources: &Sources, path: &Path, settings: &Settings) -> Found {
    let p = path.to_path_buf();
    let info = match tokio::task::spawn_blocking(move || tags::read_info(&p)).await {
        Ok(Ok(i)) => i,
        Ok(Err(e)) => return Found::Failed(e),
        Err(e) => return Found::Failed(anyhow::anyhow!("读取任务异常退出：{e}")),
    };
    let (title, artist) = retag::query_for(path, &info);
    if title.is_empty() {
        return Found::Unmatched("标签和文件名里都没有歌名".into());
    }
    let song = match retag::find(
        sources,
        &settings.sources,
        &title,
        artist.as_deref(),
        info.album.as_deref(),
        info.duration,
    )
    .await
    {
        Ok(Some(s)) => s,
        Ok(None) => {
            let who = artist.map(|a| format!(" - {a}")).unwrap_or_default();
            return Found::Unmatched(format!(
                "没有歌名、歌手、时长都对得上的结果（{title}{who}）"
            ));
        }
        Err(e) => return Found::Failed(e.context("搜索失败")),
    };
    let r = match sources.resolve(&song, settings.opts).await {
        None if settings.fallback => sources.resolve_fallback(&song, settings.opts).await,
        r => r,
    };
    match r {
        Some(r) => Found::Ready(Item::new(song, r)),
        None => Found::NoLossless(song),
    }
}

fn base(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// 把原文件移到备份目录，并在汇总里记下原文件与去向（失败时记下错误）。
fn replace(root: &Path, original: &Path, new: &Path) -> Result<PathBuf> {
    let to = upgrade::backup_path(root, original);
    let r = upgrade::move_file(original, &to);
    report::annotate(new, |e| {
        e.original = Some(original.display().to_string());
        match &r {
            Ok(()) => e.replaced = Some(to.display().to_string()),
            Err(err) => e.error = Some(format!("原文件移动失败：{err:#}")),
        }
    });
    r.map(|()| to)
}

/// 待升级的一项：(扫描根, 原文件, 解析结果, 新文件路径)。
type Todo<'a> = (&'a Path, &'a Path, Item, PathBuf);

pub async fn upgrade(
    sources: &Sources,
    paths: &[PathBuf],
    dry_run: bool,
    settings: &Settings,
) -> Result<bool> {
    let files = upgrade::with_roots(paths)?;
    if files.is_empty() {
        eprintln!("没有找到有损音频文件（mp3 / m4a / ogg）");
        return Ok(true);
    }
    eprintln!(
        "共 {} 个有损文件，匹配并解析无损链接（并发 {}）…",
        files.len(),
        settings.jobs
    );
    let mut found: Vec<(usize, Found)> = stream::iter(files.iter().enumerate())
        .map(|(i, (_, f))| async move { (i, find_one(sources, f, settings).await) })
        .buffer_unordered(settings.jobs)
        .collect()
        .await;
    found.sort_by_key(|(i, _)| *i);

    let (mut unmatched, mut failed, mut kept) = (0, 0, 0);
    let mut todo: Vec<Todo> = Vec::new();
    for ((root, file), (_, f)) in files.iter().zip(found) {
        let name = base(file);
        match f {
            Found::Unmatched(why) => {
                unmatched += 1;
                eprintln!("? {name}：{why}");
                report::record_file(report::Status::Unresolved, file, Some(why));
            }
            Found::Failed(e) => {
                failed += 1;
                eprintln!("✘ {name}：{e:#}");
                report::record_file(report::Status::Failed, file, Some(format!("{e:#}")));
            }
            Found::NoLossless(song) => {
                kept += 1;
                let mut e = report::Entry::from_song(
                    report::Status::Unresolved,
                    &song,
                    Some("拿不到无损".into()),
                );
                e.original = Some(file.display().to_string());
                report::push(e);
                eprintln!("· {name}：拿不到无损，保持不变");
            }
            Found::Ready(item) => match upgrade::target_path(file, &item.resolved.probe.ext) {
                None => {
                    kept += 1;
                    eprintln!("· {name}：没有更好的格式，保持不变");
                }
                Some(target) => {
                    let r = &item.resolved;
                    eprintln!(
                        "→ {name} ⇒ {}（{}，{:.1} MB）",
                        base(&target),
                        r.quality,
                        r.probe.size as f64 / 1048576.0
                    );
                    todo.push((root, file, item, target));
                }
            },
        }
    }
    // 多个原文件升级到同一目标（a.mp3、a.m4a → a.flac）：只升级第一个，免得并发写同一个文件
    let targets: Vec<PathBuf> = todo.iter().map(|(.., t)| t.clone()).collect();
    let claimed = upgrade::claim_targets(&targets);
    let mut won: Vec<Todo> = Vec::with_capacity(todo.len());
    for ((root, file, item, target), first) in todo.into_iter().zip(claimed) {
        if first {
            won.push((root, file, item, target));
            continue;
        }
        kept += 1;
        let msg = format!("与其他文件升级到同一个 {}，本次跳过", base(&target));
        eprintln!("· {}：{msg}", base(file));
        let mut e = report::Entry::from_song(report::Status::Skipped, &item.song, Some(msg));
        e.original = Some(file.display().to_string());
        report::push(e);
    }
    let todo = won;
    if dry_run || todo.is_empty() {
        eprintln!(
            "完成：可升级 {}，保持不变 {kept}，未匹配 {unmatched}，失败 {failed}",
            todo.len()
        );
        return Ok(unmatched == 0 && failed == 0);
    }

    let mut upgraded = 0;
    let mut finish =
        |root: &Path, file: &Path, target: &Path, note: &str| match replace(root, file, target) {
            Ok(to) => {
                upgraded += 1;
                eprintln!(
                    "✔ {} ⇒ {}{note}，原文件移到 {}",
                    base(file),
                    base(target),
                    to.display()
                );
                true
            }
            Err(e) => {
                eprintln!("✘ {}：{e:#}", base(file));
                false
            }
        };
    // 目标已存在（以前下载过）：不重复下载，直接把原文件移走
    let (exists, fresh): (Vec<Todo>, Vec<Todo>) = todo.into_iter().partition(|(.., t)| t.exists());
    for (root, file, item, target) in &exists {
        report::record_outcome(item, target, &Outcome::Skipped);
        if !finish(root, file, target, "（已存在）") {
            failed += 1;
        }
    }
    let items: Vec<Item> = fresh.iter().map(|(_, _, it, _)| it.clone()).collect();
    let targets: Vec<PathBuf> = fresh.iter().map(|(.., t)| t.clone()).collect();
    let covers = CoverCache::default();
    let outcomes = download_to(sources, &covers, &items, &targets, settings).await?;
    for ((root, file, _, target), o) in fresh.iter().zip(&outcomes) {
        // 下载失败：原文件不动
        let ok = !matches!(o, Outcome::Failed(_)) && finish(root, file, target, "");
        if !ok {
            failed += 1;
        }
    }
    eprintln!("完成：升级 {upgraded}，保持不变 {kept}，未匹配 {unmatched}，失败 {failed}");
    Ok(unmatched == 0 && failed == 0)
}
