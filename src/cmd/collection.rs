//! 歌单 / 专辑 / 榜单共用的下载流程，以及 `uta playlist`（链接 / ID，或按关键词搜索歌单）。

use anyhow::Result;

use super::{download_and_report, resolve_all};
use crate::cli::Settings;
use crate::download::{self, Item};
use crate::m3u;
use crate::model::{Playlist, PlaylistHit, Song, SourceKind};
use crate::source::Sources;
use crate::ui::{self, choose_items, interactive, print_items, source_flag};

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

/// 不是链接也不是纯数字 ID 的输入按关键词搜索歌单。
fn is_keyword(input: &str) -> bool {
    let input = input.trim();
    !input.contains("://") && !input.bytes().all(|b| b.is_ascii_digit())
}

/// 播放量：过万显示为"x.x万"、过亿显示为"x.x亿"。
fn fmt_count(n: u64) -> String {
    match n {
        100_000_000.. => format!("{:.1}亿", n as f64 / 1e8),
        10_000.. => format!("{:.1}万", n as f64 / 1e4),
        _ => n.to_string(),
    }
}

fn print_playlist_hits(hits: &[PlaylistHit]) {
    ui::print_rows(
        &["歌单", "创建者", "曲目数", "播放量", "id"],
        0,
        hits.iter().map(|h| {
            [
                h.name.clone(),
                h.creator.clone(),
                h.song_num.to_string(),
                fmt_count(h.play_count),
                h.id.clone(),
            ]
        }),
    );
}

/// 单选一个歌单；取消返回 None。
fn choose_playlist(hits: &[PlaylistHit]) -> Result<Option<usize>> {
    let labels: Vec<String> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            format!(
                "{:>2}. {} - {}（{} 首，{} 次播放）",
                i + 1,
                h.name,
                h.creator,
                h.song_num,
                fmt_count(h.play_count)
            )
        })
        .collect();
    ui::select_one("选择歌单：", labels)
}

/// `uta playlist`：链接 / ID 直接下载；关键词先搜索歌单再选一个（`-y` 取第 1 个）。
pub async fn playlist(
    sources: &Sources,
    input: &str,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = settings.source_for(input);
    if !is_keyword(input) {
        return download_playlist(sources, kind, input, pick, settings).await;
    }
    let q = input.trim();
    let mut hits = sources.search_playlists(kind, q, 10).await?;
    // 空歌单下载时会报错，直接不列
    hits.retain(|h| h.song_num > 0);
    if hits.is_empty() {
        anyhow::bail!("没有搜索到“{q}”相关的{}歌单", kind.label());
    }
    if pick.json {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(true);
    }
    print_playlist_hits(&hits);
    let idx = if pick.yes {
        eprintln!("-y：选择第 1 个结果《{}》", hits[0].name);
        0
    } else if !interactive() {
        eprintln!(
            "非交互环境，无法选择歌单。可用 `uta playlist{} <id>`、歌单链接，或加 -y 选第 1 个结果。",
            source_flag(kind)
        );
        return Ok(true);
    } else {
        match choose_playlist(&hits)? {
            Some(i) => i,
            None => {
                eprintln!("未选择歌单");
                return Ok(true);
            }
        }
    };
    download_playlist(sources, kind, &hits[idx].id, pick, settings).await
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_or_id() {
        assert!(is_keyword("周杰伦"));
        assert!(is_keyword("2024 新歌"));
        assert!(!is_keyword(" 7039749142 "));
        assert!(!is_keyword("https://y.qq.com/n/ryqq/playlist/7039749142"));
        assert!(!is_keyword("https://c6.y.qq.com/base/fcgi-bin/u?__=abc"));
    }

    #[test]
    fn count_format() {
        assert_eq!(fmt_count(9999), "9999");
        assert_eq!(fmt_count(51_606_590), "5160.7万");
        assert_eq!(fmt_count(416_768_481), "4.2亿");
    }
}
