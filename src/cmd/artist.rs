//! `uta artist`：歌手的专辑或热门歌曲。

use anyhow::{Context, Result};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use inquire::{InquireError, MultiSelect, Select};

use super::album::print_album_header;
use super::collection::{Pick, download_collection};
use super::download_each;
use crate::cli::Settings;
use crate::model::{self, AlbumKind, AlbumOrder, ArtistAlbum, SingerHit, SourceKind};
use crate::netease;
use crate::source::{self, Sources};
use crate::ui::{interactive, source_flag};

/// 关键词搜索歌手：名字完全一致则直接用；否则交互单选，-y / --json / 非交互时取第 1 个。
pub async fn pick_singer(
    sources: &Sources,
    kind: SourceKind,
    keyword: &str,
    auto: bool,
) -> Result<Option<SingerHit>> {
    let hits = sources.search_singers(kind, keyword, 10).await?;
    if hits.is_empty() {
        anyhow::bail!("没有搜索到“{keyword}”相关的歌手");
    }
    if let Some(h) = model::exact_match(&hits, keyword) {
        return Ok(Some(h.clone()));
    }
    if auto || !interactive() {
        eprintln!("没有同名歌手，选择第 1 个结果：{}", hits[0].name);
        return Ok(Some(hits[0].clone()));
    }
    let labels: Vec<String> = hits
        .iter()
        .map(|h| format!("{}（专辑 {}，歌曲 {}）", h.name, h.album_num, h.song_num))
        .collect();
    match Select::new("选择歌手：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(o) => Ok(Some(hits[o.index].clone())),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(None),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

pub fn print_artist_albums(albums: &[ArtistAlbum]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "发行日期", "类型", "专辑", "歌手", "曲目数", "id"]);
    for (i, a) in albums.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            a.publish_date.clone(),
            a.album_type.clone(),
            a.name.clone(),
            a.singer.clone(),
            a.song_num.to_string(),
            a.id.clone(),
        ]);
    }
    println!("{table}");
}

/// 多选专辑（默认不选，避免误下整个歌手）；取消返回空。
pub fn choose_albums(albums: &[ArtistAlbum]) -> Result<Vec<usize>> {
    let labels: Vec<String> = albums
        .iter()
        .enumerate()
        .map(|(i, a)| {
            format!(
                "{:>3}. {} 《{}》 [{}，{} 首]",
                i + 1,
                a.year(),
                a.name,
                a.album_type,
                a.song_num
            )
        })
        .collect();
    match MultiSelect::new("选择要下载的专辑：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(opts) => Ok(opts.into_iter().map(|o| o.index).collect()),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

/// 按类型过滤（空表示不过滤）后截取前 N 张。
pub fn filter_albums(
    mut albums: Vec<ArtistAlbum>,
    kinds: &[AlbumKind],
    num: Option<u32>,
) -> Vec<ArtistAlbum> {
    if !kinds.is_empty() {
        albums.retain(|a| kinds.contains(&a.kind));
    }
    if let Some(n) = num {
        albums.truncate(n as usize);
    }
    albums
}

pub struct ArtistArgs<'a> {
    pub query: Option<&'a str>,
    pub mid: Option<&'a str>,
    pub kinds: &'a [AlbumKind],
    pub order: AlbumOrder,
    pub num: Option<u32>,
    pub top: Option<u32>,
    pub json: bool,
    pub yes: bool,
}

pub async fn artist(sources: &Sources, a: ArtistArgs<'_>, settings: &Settings) -> Result<bool> {
    let kind = a
        .query
        .and_then(source::detect)
        .unwrap_or(settings.source());
    let (singer_mid, singer_name) = match (a.mid, a.query) {
        (Some(m), _) => (
            source::parse_singer(kind, m).with_context(|| match kind {
                SourceKind::Qq => format!("--mid 需要 14 位 singermid，收到：{m}"),
                SourceKind::Netease => format!("--mid 需要网易云数字歌手 id，收到：{m}"),
            })?,
            None,
        ),
        (None, Some(q)) => match source::parse_singer(kind, q).filter(|_| q.contains("://")) {
            Some(m) => (m, None),
            None => match pick_singer(sources, kind, q, a.yes || a.json).await? {
                Some(h) => {
                    eprintln!(
                        "歌手：{}（{}，专辑 {}，歌曲 {}）",
                        h.name, h.id, h.album_num, h.song_num
                    );
                    (h.id, Some(h.name))
                }
                None => {
                    eprintln!("未选择歌手");
                    return Ok(true);
                }
            },
        },
        (None, None) => unreachable!("clap 保证至少有一个"),
    };
    if let Some(n) = a.top {
        let pick = Pick {
            num: None,
            json: a.json,
            yes: a.yes,
        };
        return artist_top(sources, kind, &singer_mid, singer_name, n, pick, settings).await;
    }
    let all = sources.artist_albums(kind, &singer_mid, a.order).await?;
    let total = all.len();
    let singer_name = singer_name.or_else(|| model::main_singer(&all));
    let albums = filter_albums(all, a.kinds, a.num);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&albums)?);
        return Ok(true);
    }
    let who = singer_name.unwrap_or(singer_mid);
    if albums.is_empty() {
        anyhow::bail!("{who} 共 {total} 张专辑，没有符合 --type 的");
    }
    eprintln!("{who} 共 {total} 张专辑，列出 {} 张", albums.len());
    print_artist_albums(&albums);
    let picked: Vec<usize> = if a.yes {
        (0..albums.len()).collect()
    } else if !interactive() {
        eprintln!(
            "非交互环境，无法选择专辑。可加 -y 下载全部（建议配合 --type / -n 缩小范围），或用 `uta album{} --mid <id>` 下载单张。",
            source_flag(kind)
        );
        return Ok(true);
    } else {
        choose_albums(&albums)?
    };
    if picked.is_empty() {
        eprintln!("未选择任何专辑");
        return Ok(true);
    }
    let picked: Vec<&ArtistAlbum> = picked.into_iter().map(|i| &albums[i]).collect();
    let names: Vec<String> = picked.iter().map(|h| h.name.clone()).collect();
    Ok(download_each(&names, ("张", "专辑"), |k| {
        let hit = picked[k];
        async move {
            let album = sources
                .album(&source::AlbumKey::from_id(kind, &hit.id))
                .await?;
            print_album_header(&album);
            let subdir = album.dir_name();
            let pick = Pick {
                num: None,
                json: false,
                yes: true,
            };
            download_collection(sources, album.songs, &subdir, pick, true, settings).await
        }
    })
    .await)
}

/// 歌手热门歌曲 → `<歌手> - 热门歌曲/`。
pub async fn artist_top(
    sources: &Sources,
    kind: SourceKind,
    singer_id: &str,
    singer_name: Option<String>,
    n: u32,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let max = netease::music::TOP_SONGS_MAX;
    if kind == SourceKind::Netease && n as usize > max {
        eprintln!("提示：网易云的歌手热门歌曲最多 {max} 首");
    }
    let songs = sources
        .artist_top_songs(kind, singer_id, n as usize)
        .await?;
    if songs.is_empty() {
        anyhow::bail!("歌手 {singer_id} 没有歌曲");
    }
    let who = singer_name
        .or_else(|| model::main_artist(&songs))
        .unwrap_or_else(|| singer_id.to_string());
    eprintln!("{who} 热门歌曲 {} 首", songs.len());
    let subdir = format!("{who} - 热门歌曲");
    download_collection(sources, songs, &subdir, pick, false, settings).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn album_filter() {
        let a = |kind: AlbumKind| ArtistAlbum {
            id: String::new(),
            name: String::new(),
            singer: String::new(),
            album_type: String::new(),
            kind,
            publish_date: String::new(),
            song_num: 0,
        };
        let list = vec![
            a(AlbumKind::Single),
            a(AlbumKind::Studio),
            a(AlbumKind::Ep),
            a(AlbumKind::Studio),
        ];
        assert_eq!(filter_albums(list.clone(), &[], None).len(), 4);
        let f = filter_albums(list.clone(), &[AlbumKind::Studio, AlbumKind::Ep], Some(2));
        assert_eq!(
            f.iter().map(|x| x.kind).collect::<Vec<_>>(),
            [AlbumKind::Studio, AlbumKind::Ep]
        );
        assert!(filter_albums(list, &[AlbumKind::Live], None).is_empty());
    }
}
