//! `uta tag`：给已有音频文件补标签。

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::download;
use crate::model::{Song, SourceKind};
use crate::retag;
use crate::source::Sources;

pub async fn tag(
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
