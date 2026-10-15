//! 歌单 / 专辑 / 榜单共用的下载流程，以及 `uta playlist`。

use anyhow::Result;

use super::{download_and_report, resolve_all};
use crate::cli::Settings;
use crate::download::{self, Item};
use crate::m3u;
use crate::model::{Playlist, Song, SourceKind};
use crate::source::Sources;
use crate::ui::{choose_items, interactive, print_items};

/// 歌单 / 专辑 / 榜单共用的选项。
#[derive(Clone, Copy)]
pub struct Pick {
    /// 只取前 N 首
    pub num: Option<u32>,
    /// 只输出 JSON
    pub json: bool,
    /// 不弹出选择，全部下载
    pub yes: bool,
}

impl Pick {
    /// 不截取、不输出 JSON、不弹出选择（逐个下载多个集合时用）。
    pub const ALL: Pick = Pick {
        num: None,
        json: false,
        yes: true,
    };
}

/// 歌单 / 专辑共用：解析 → JSON 或表格 → 选择（默认全选）→ 下载到 `<输出目录>/<子目录>/`，
/// 然后按原顺序写 `<子目录>.m3u8`。`album`：是专辑（目录里另存封面）。
pub async fn download_collection(
    sources: &Sources,
    mut songs: Vec<Song>,
    subdir: &str,
    pick: Pick,
    album: bool,
    settings: &Settings,
) -> Result<bool> {
    let Pick { num, json, .. } = pick;
    if let Some(n) = num {
        songs.truncate(n as usize);
    }
    let settings = &Settings {
        output: settings.output.join(download::sanitize_filename(subdir)),
        ..settings.clone()
    };
    let ordered = (settings.m3u && !json && !settings.dry_run).then(|| songs.clone());
    let ok = download_collection_in(sources, songs, pick, album, settings).await?;
    if let Some(ordered) = ordered {
        match m3u::write(&settings.output, subdir, &ordered, &settings.naming) {
            Ok(Some((path, n))) => eprintln!(
                "✔ 播放列表 {}（{n} 首）",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            Ok(None) => {}
            Err(e) => eprintln!("✘ {e:#}"),
        }
    }
    Ok(ok)
}

/// `settings.output` 已是集合自己的目录。
pub async fn download_collection_in(
    sources: &Sources,
    mut songs: Vec<Song>,
    pick: Pick,
    album: bool,
    settings: &Settings,
) -> Result<bool> {
    let Pick { json, yes, .. } = pick;
    if !json {
        songs = settings.skip_archived(songs);
        if songs.is_empty() {
            eprintln!("没有需要下载的歌曲");
            return Ok(true);
        }
        if settings.dry_run {
            eprintln!("{} 首新歌（--dry-run，不下载）", songs.len());
            return Ok(true);
        }
    }
    let items = resolve_all(
        sources,
        songs,
        settings.opts,
        settings.jobs,
        settings.fallback,
    )
    .await;
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(true);
    }
    if items.is_empty() {
        eprintln!("没有可用的结果");
        return Ok(false);
    }
    print_items(&items, 0);
    let selected: Vec<Item> = if yes || !interactive() {
        items
    } else {
        let picked = choose_items(&items)?;
        if picked.is_empty() {
            eprintln!("未选择任何歌曲");
            return Ok(true);
        }
        picked.into_iter().map(|i| items[i].clone()).collect()
    };
    download_and_report(sources, &selected, settings, album).await
}

pub async fn playlist(
    sources: &Sources,
    input: &str,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = settings.source_for(input);
    download_playlist(sources, kind, input, pick, settings).await
}

pub async fn download_playlist(
    sources: &Sources,
    kind: SourceKind,
    input: &str,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let Playlist { id, name, songs } = sources.playlist(kind, input).await?;
    let total = songs.len();
    eprintln!("{}歌单《{name}》（{id}）共 {total} 首", kind.label());
    if total == 0 {
        anyhow::bail!("歌单为空");
    }
    // 与 Python 版一致：歌单下载到以歌单名命名的子目录
    download_collection(sources, songs, &name, pick, false, settings).await
}
