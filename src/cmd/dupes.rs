//! `uta dupes`：列出重复歌曲。

use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;

use crate::dupes::{self, Track};
use crate::retag;
use crate::ui;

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

pub async fn dupes(paths: &[PathBuf], json: bool) -> Result<bool> {
    let files = retag::collect_files(paths)?;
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
        eprintln!(
            "\n{} 组重复，共 {dup} 个文件；删去非建议保留的版本可释放约 {}（本命令不改动任何文件）",
            groups.len(),
            mb(freeable)
        );
    }
    if broken > 0 {
        eprintln!("{broken} 个文件无法解析，已跳过（-v 查看原因）");
    }
    Ok(true)
}
