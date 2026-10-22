//! `uta album`：搜索或指定专辑后下载。

use std::path::Path;

use anyhow::{Context, Result};

use super::collection::{Pick, download_collection, download_collection_in};
use crate::cli::Settings;
use crate::model::{self, AlbumHit, SourceKind};
use crate::retag;
use crate::source::{self, Sources};
use crate::ui::{self, interactive, source_flag};

fn print_album_table(hits: &[AlbumHit]) {
    ui::print_rows(
        &["专辑", "歌手", "曲目数", "发行日期", "id"],
        0,
        hits.iter().map(|h| {
            [
                h.name.clone(),
                h.singer.clone(),
                h.song_num.to_string(),
                h.publish_date.clone(),
                h.id.clone(),
            ]
        }),
    );
}

/// 单选一张专辑；取消返回 None。
fn choose_album(hits: &[AlbumHit]) -> Result<Option<usize>> {
    let labels: Vec<String> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            format!(
                "{:>2}. {} - {}（{} 首，{}）",
                i + 1,
                h.name,
                h.singer,
                h.song_num,
                h.publish_date
            )
        })
        .collect();
    ui::select_one("选择专辑：", labels)
}

pub struct AlbumArgs<'a> {
    pub query: Option<&'a str>,
    pub mid: Option<&'a str>,
    pub num: Option<u32>,
    pub json: bool,
    pub yes: bool,
    /// 补全到本地目录：按标签 / 文件名匹配已有文件，只下载缺的曲目（忽略 `settings.output`）
    pub fill: Option<&'a Path>,
}

pub async fn album(sources: &Sources, a: AlbumArgs<'_>, settings: &Settings) -> Result<bool> {
    let AlbumArgs {
        query,
        mid,
        num,
        json,
        yes,
        fill,
    } = a;
    let kind = query.map_or(settings.source(), |q| settings.source_for(q));
    source::ensure_full_featured(kind)?;
    let key = match (mid, query) {
        (Some(m), _) => source::parse_album(kind, m).with_context(|| match kind {
            SourceKind::Qq => format!("--mid 需要 14 位 albummid 或数字 albumID，收到：{m}"),
            SourceKind::Netease => format!("--mid 需要网易云数字专辑 id，收到：{m}"),
            SourceKind::Migu => unreachable!("已由 ensure_full_featured 拦下"),
        })?,
        (None, Some(q)) => match source::parse_album(kind, q).filter(|_| q.contains("://")) {
            Some(k) => k,
            None => {
                let hits = sources.search_albums(kind, q, 10).await?;
                if hits.is_empty() {
                    anyhow::bail!("没有搜索到“{q}”相关的专辑");
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&hits)?);
                    return Ok(true);
                }
                print_album_table(&hits);
                let idx = if yes {
                    eprintln!("-y：选择第 1 个结果《{}》", hits[0].name);
                    0
                } else if !interactive() {
                    eprintln!(
                        "非交互环境，无法选择专辑。可用 `uta album{} --mid <id>`、专辑链接，或加 -y 选第 1 个结果。",
                        source_flag(kind)
                    );
                    return Ok(true);
                } else {
                    match choose_album(&hits)? {
                        Some(i) => i,
                        None => {
                            eprintln!("未选择专辑");
                            return Ok(true);
                        }
                    }
                };
                source::AlbumKey::from_id(kind, &hits[idx].id)
            }
        },
        (None, None) => unreachable!("clap 保证至少有一个"),
    };
    let mut album = sources.album(&key).await?;
    print_album_header(&album);
    if let Some(n) = num {
        album.songs.truncate(n as usize);
    }
    if let Some(dir) = fill {
        return fill_missing(sources, album.songs, dir, json, yes, settings).await;
    }
    let subdir = album.dir_name();
    let pick = Pick {
        num: None,
        json,
        yes,
    };
    download_collection(sources, album.songs, &subdir, pick, true, settings).await
}

/// `--fill <DIR>`：按标签 / 文件名匹配 `dir` 里已有的文件，只下载专辑里缺的曲目，直接下载到 `dir`。
async fn fill_missing(
    sources: &Sources,
    songs: Vec<model::Song>,
    dir: &Path,
    json: bool,
    yes: bool,
    settings: &Settings,
) -> Result<bool> {
    if !json {
        eprintln!("扫描本地目录 {}…", dir.display());
    }
    let existing = retag::scan_existing(dir).await?;
    let total = songs.len();
    let missing: Vec<model::Song> = songs
        .into_iter()
        .filter(|s| !retag::is_present(s, &existing))
        .collect();
    if !json {
        eprintln!(
            "本地已有 {} 首，缺 {} 首",
            total - missing.len(),
            missing.len()
        );
    }
    if missing.is_empty() {
        if !json {
            eprintln!("专辑已完整，无需下载");
        }
        return Ok(true);
    }
    let settings = &Settings {
        output: dir.to_path_buf(),
        ..settings.clone()
    };
    let pick = Pick {
        num: None,
        json,
        yes,
    };
    download_collection_in(sources, missing, pick, true, settings).await
}

pub fn print_album_header(album: &model::Album) {
    let date = if album.publish_date.is_empty() {
        String::new()
    } else {
        format!("，{}", album.publish_date)
    };
    eprintln!(
        "专辑《{}》 - {}（{}{date}）共 {} 首",
        album.name,
        album.singers.join(", "),
        album.id,
        album.songs.len()
    );
}
