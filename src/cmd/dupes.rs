//! `uta dupes`：列出重复歌曲。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use crate::dupes::{self, Track};
use crate::retag;
use crate::ui;
use crate::upgrade;

#[derive(Serialize)]
struct JsonFile<'a> {
    #[serde(flatten)]
    track: &'a Track,
    /// 建议保留
    keep: bool,
}

#[derive(Serialize)]
struct JsonGroup<'a> {
    title: &'a str,
    artist: &'a str,
    files: Vec<JsonFile<'a>>,
}

fn spec(t: &Track) -> String {
    match (t.bits, t.sample_rate) {
        (Some(b), Some(sr)) => format!("{b}bit / {:.1}kHz", sr as f64 / 1000.0),
        (None, Some(sr)) => format!("{:.1}kHz", sr as f64 / 1000.0),
        _ => String::new(),
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1048576.0)
}

pub struct DupesArgs<'a> {
    pub paths: &'a [PathBuf],
    pub json: bool,
    pub clean: bool,
    pub delete: bool,
    pub dry_run: bool,
    pub yes: bool,
}

/// 随音频走的 `.lrc`：同目录、同主名。
fn lrc_of(path: &Path) -> PathBuf {
    path.with_extension("lrc")
}

pub async fn dupes(args: DupesArgs<'_>) -> Result<bool> {
    let DupesArgs {
        paths,
        json,
        clean,
        delete,
        dry_run,
        yes,
    } = args;
    let pairs = retag::with_roots(paths)?;
    let roots: HashMap<PathBuf, PathBuf> =
        pairs.iter().map(|(r, f)| (f.clone(), r.clone())).collect();
    let files: Vec<PathBuf> = pairs.into_iter().map(|(_, f)| f).collect();
    if files.is_empty() {
        anyhow::bail!("没有找到音频文件（支持 flac / mp3 / m4a / ogg）");
    }
    let n = files.len();
    let (tracks, broken) = tokio::task::spawn_blocking(move || dupes::scan(&files)).await?;
    let groups = dupes::groups(tracks);
    if json {
        let out: Vec<JsonGroup> = groups
            .iter()
            .map(|g| JsonGroup {
                title: &g[0].title,
                artist: &g[0].artist,
                files: g
                    .iter()
                    .enumerate()
                    .map(|(i, t)| JsonFile {
                        track: t,
                        keep: i == 0,
                    })
                    .collect(),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(true);
    }
    let mut freeable = 0;
    for g in &groups {
        eprintln!("\n{} - {}", g[0].title, g[0].artist);
        ui::print_rows(
            &["建议", "格式", "规格", "码率", "大小", "路径"],
            0,
            g.iter().enumerate().map(|(i, t)| {
                [
                    if i == 0 { "保留" } else { "" }.to_string(),
                    t.format.clone(),
                    spec(t),
                    t.bitrate.map(|b| format!("{b}k")).unwrap_or_default(),
                    mb(t.size),
                    ui::display_dir(&t.path),
                ]
            }),
        );
        freeable += g[1..].iter().map(|t| t.size).sum::<u64>();
    }
    if groups.is_empty() {
        eprintln!("{n} 个文件中没有重复的歌曲");
    } else {
        let dup: usize = groups.iter().map(Vec::len).sum();
        let note = if clean || delete {
            ""
        } else {
            "（加 --clean 可把它们移到 .uta-duplicates/）"
        };
        eprintln!(
            "\n{} 组重复，共 {dup} 个文件；删去非建议保留的版本可释放约 {}{note}",
            groups.len(),
            mb(freeable)
        );
    }
    if broken > 0 {
        eprintln!("{broken} 个文件无法解析，已跳过（-v 查看原因）");
    }
    if (clean || delete) && !groups.is_empty() {
        return cleanup(&groups, &roots, delete, dry_run, yes);
    }
    Ok(true)
}

/// 清理每组里非建议保留的版本：`--clean` 移到 `<根>/.uta-duplicates/`，`--delete` 直接删除。
/// 与保留版本共用同一个 `.lrc` 时，`.lrc` 不动。
fn cleanup(
    groups: &[Vec<Track>],
    roots: &HashMap<PathBuf, PathBuf>,
    delete: bool,
    dry_run: bool,
    yes: bool,
) -> Result<bool> {
    let extras: Vec<(&Track, &Track)> = groups
        .iter()
        .flat_map(|g| g[1..].iter().map(move |t| (&g[0], t)))
        .collect();
    let total: u64 = extras.iter().map(|(_, t)| t.size).sum();
    // 被清理的是专辑里的歌：保留版本搬进那个专辑文件夹
    let keeper_moves: Vec<(&Track, PathBuf)> = groups
        .iter()
        .filter_map(|g| {
            let dest =
                dupes::keeper_destination(g, |t| roots.get(&t.path).cloned().unwrap_or_default())?;
            Some((&g[0], dest))
        })
        .collect();
    if dry_run {
        let what = if delete { "删除" } else { "移走" };
        eprintln!(
            "（--dry-run）会{what} {} 个文件，约 {}；{} 个保留版本会搬进专辑文件夹",
            extras.len(),
            mb(total),
            keeper_moves.len()
        );
        return Ok(true);
    }
    if delete && !yes {
        if !ui::interactive() {
            anyhow::bail!(
                "--delete 会永久删除 {} 个文件；非交互环境需加 --yes 确认",
                extras.len()
            );
        }
        eprint!(
            "将永久删除 {} 个文件（约 {}），输入 yes 确认：",
            extras.len(),
            mb(total)
        );
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if line.trim() != "yes" {
            eprintln!("已取消，未改动任何文件");
            return Ok(true);
        }
    }
    let (mut ok, mut failed, mut freed) = (0, 0, 0);
    for (keep, t) in extras {
        let lrc = lrc_of(&t.path);
        let move_lrc = lrc.exists() && lrc != lrc_of(&keep.path);
        let res = if delete {
            std::fs::remove_file(&t.path)
                .map_err(anyhow::Error::from)
                .map(|()| {
                    if move_lrc {
                        let _ = std::fs::remove_file(&lrc);
                    }
                    None
                })
        } else {
            let root = roots.get(&t.path).cloned().unwrap_or_default();
            let dest = upgrade::backup_in(&root, dupes::DUPLICATES_DIR, &t.path);
            upgrade::move_file(&t.path, &dest).map(|()| {
                if move_lrc {
                    let to = upgrade::backup_in(&root, dupes::DUPLICATES_DIR, &lrc);
                    let _ = upgrade::move_file(&lrc, &to);
                }
                Some(dest)
            })
        };
        match res {
            Ok(dest) => {
                ok += 1;
                freed += t.size;
                match dest {
                    Some(d) => {
                        eprintln!("✔ {} → {}", ui::display_dir(&t.path), ui::display_dir(&d))
                    }
                    None => eprintln!("✔ 已删除 {}", ui::display_dir(&t.path)),
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("✘ {}：{e:#}", ui::display_dir(&t.path));
            }
        }
    }
    for (keep, dest_dir) in keeper_moves {
        let Some(name) = keep.path.file_name() else {
            continue;
        };
        let to = dest_dir.join(name);
        if to.exists() {
            failed += 1;
            eprintln!(
                "! 保留版本 {} 没有搬进专辑文件夹：{} 已存在",
                ui::display_dir(&keep.path),
                ui::display_dir(&to)
            );
            continue;
        }
        match upgrade::move_file(&keep.path, &to) {
            Ok(()) => {
                let (lrc, lrc_to) = (lrc_of(&keep.path), lrc_of(&to));
                if lrc.exists()
                    && !lrc_to.exists()
                    && let Err(e) = upgrade::move_file(&lrc, &lrc_to)
                {
                    eprintln!("  ✘ 连带的 .lrc 移动失败：{e:#}");
                }
                eprintln!(
                    "✔ 保留版本 {} → {}",
                    ui::display_dir(&keep.path),
                    ui::display_dir(&to)
                );
            }
            Err(e) => {
                failed += 1;
                eprintln!("✘ {}：{e:#}", ui::display_dir(&keep.path));
            }
        }
    }
    eprintln!("完成：清理 {ok} 个文件（约 {}），失败 {failed}", mb(freed));
    Ok(failed == 0)
}
