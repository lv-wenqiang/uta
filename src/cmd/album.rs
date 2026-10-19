//! `uta album`：搜索或指定专辑后下载。

use anyhow::{Context, Result};

use super::collection::{Pick, download_collection};
use crate::cli::Settings;
use crate::model::{self, AlbumHit, SourceKind};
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

pub async fn album(
    sources: &Sources,
    query: Option<&str>,
    mid: Option<&str>,
    num: Option<u32>,
    json: bool,
    yes: bool,
    settings: &Settings,
) -> Result<bool> {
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
    let album = sources.album(&key).await?;
    print_album_header(&album);
    let subdir = album.dir_name();
    let pick = Pick { num, json, yes };
    download_collection(sources, album.songs, &subdir, pick, true, settings).await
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
