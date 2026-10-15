//! `uta get`：按 id、链接或「歌名 - 歌手」直接下载。

use anyhow::{Context, Result};
use futures::{StreamExt, stream};

use super::{download_and_report, resolve_all};
use crate::batch;
use crate::cli::Settings;
use crate::merge;
use crate::model::{Song, SourceKind};
use crate::source::{self, Sources};
use crate::ui::print_table;

/// 按「歌名 - 歌手」搜索当前音源的前 5 条，取第一个歌名、歌手都对得上的。
pub async fn find_song(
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

pub async fn get(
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
