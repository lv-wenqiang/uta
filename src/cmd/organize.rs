//! `uta organize`：按专辑标签把本地音频文件归类到子文件夹。离线，不联网、不改标签。

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use crate::organize::{self, Entry, Layout};
use crate::retag;
use crate::ui;
use crate::upgrade;

#[derive(Serialize)]
struct JsonEntry {
    path: String,
    status: &'static str,
    to: Option<String>,
}

/// 音频文件跟着走的 `.lrc`：同目录、同主名。
fn lrc_of(path: &Path) -> PathBuf {
    path.with_extension("lrc")
}

fn status_of(e: &Entry) -> &'static str {
    match e {
        Entry::Move { .. } => "move",
        Entry::AlreadyIn { .. } => "already_in",
        Entry::NoAlbum { .. } => "no_album",
        Entry::Conflict { .. } => "conflict",
        Entry::Broken { .. } => "broken",
    }
}

pub async fn organize(
    paths: &[PathBuf],
    dry_run: bool,
    json: bool,
    layout: Layout,
) -> Result<bool> {
    let pairs = retag::with_roots(paths)?;
    if pairs.is_empty() {
        anyhow::bail!("没有找到音频文件（支持 flac / mp3 / m4a / ogg）");
    }
    let entries = tokio::task::spawn_blocking(move || organize::plan(pairs, layout)).await?;

    if json {
        let out: Vec<JsonEntry> = entries
            .iter()
            .map(|e| JsonEntry {
                path: e.source().display().to_string(),
                status: status_of(e),
                to: match e {
                    Entry::Move { to, .. } | Entry::Conflict { to, .. } => {
                        Some(to.display().to_string())
                    }
                    _ => None,
                },
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(true);
    }

    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    let (mut already, mut no_album, mut conflict, mut broken) = (0, 0, 0, 0);
    for e in &entries {
        match e {
            Entry::Move { from, to } => moves.push((from.clone(), to.clone())),
            Entry::AlreadyIn { .. } => already += 1,
            Entry::NoAlbum { path } => {
                no_album += 1;
                eprintln!("? {}：没有专辑标签", ui::display_dir(path));
            }
            Entry::Conflict { from, to } => {
                conflict += 1;
                eprintln!(
                    "! {} → {}：目标已存在，跳过",
                    ui::display_dir(from),
                    ui::display_dir(to)
                );
            }
            Entry::Broken { path } => {
                broken += 1;
                eprintln!("✘ {}：无法解析音频文件", ui::display_dir(path));
            }
        }
    }

    let tail =
        format!("已归类 {already}，无专辑标签 {no_album}，冲突 {conflict}，无法解析 {broken}");
    if moves.is_empty() {
        eprintln!("没有需要移动的文件（{tail}）");
        return Ok(conflict == 0 && broken == 0);
    }
    if dry_run {
        for (from, to) in &moves {
            eprintln!("{} → {}", ui::display_dir(from), ui::display_dir(to));
            if lrc_of(from).exists() {
                eprintln!(
                    "  连带 {} → {}",
                    ui::display_dir(&lrc_of(from)),
                    ui::display_dir(&lrc_of(to))
                );
            }
        }
        eprintln!(
            "共 {} 个文件待移动（--dry-run，未移动；{tail}）",
            moves.len()
        );
        return Ok(true);
    }

    let mut moved = 0;
    let mut failed = 0;
    for (from, to) in &moves {
        match upgrade::move_file(from, to) {
            Ok(()) => {
                moved += 1;
                eprintln!("✔ {} → {}", ui::display_dir(from), ui::display_dir(to));
                let (lrc_from, lrc_to) = (lrc_of(from), lrc_of(to));
                if lrc_from.exists()
                    && let Err(e) = upgrade::move_file(&lrc_from, &lrc_to)
                {
                    eprintln!("  ✘ 连带的 .lrc 移动失败：{e:#}");
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("✘ {}：{e:#}", ui::display_dir(from));
            }
        }
    }
    eprintln!("完成：移动 {moved}，{tail}，失败 {failed}");
    Ok(failed == 0 && conflict == 0 && broken == 0)
}
