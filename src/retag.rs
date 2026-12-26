//! `uta tag`：给已有的音频文件补标签、曲序（专辑曲号与碟号）、封面、内嵌歌词与 `.lrc`。
//!
//! 从文件标签（缺失时从文件名 `[曲序. ]歌名 - 歌手`）取歌名、歌手，结合专辑标签到音源搜索；
//! 歌名一致、歌手一致（已知时）、时长相差不超过 5 秒（双方都已知时）才算匹配，否则跳过并报告。
//! 缺失曲序时会查询专辑曲目列表（带缓存）以补齐曲号与碟号；
//! 已有的标签字段不覆盖（与下载时一致），`.lrc` 已存在也不覆盖。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use futures::{StreamExt, stream};
use tokio::sync::OnceCell;
use tracing::debug;

use crate::merge;
use crate::model::{AlbumHit, Song, SourceKind, Track};
use crate::source::{self, AlbumKey, Sources};
use crate::tags::{self, CoverCache, FileInfo, TagData, Written};

/// 支持的扩展名（小写）。
const EXTS: &[&str] = &["flac", "mp3", "m4a", "ogg"];
/// 每次搜索取的条数。
const SEARCH_LIMIT: usize = 5;
/// 带专辑名搜索时取的条数（与 QQ 单页条数一致）。
const SEARCH_ALBUM_LIMIT: usize = 10;

/// 展开命令行路径为 (扫描根, 文件) 对：目录本身是根，单个文件以其所在目录为根
/// （`uta upgrade`、`uta organize` 用扫描根来决定新文件 / 子文件夹放在哪）。
/// 同一文件的不同写法只取第一次出现。
pub fn with_roots(inputs: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for input in inputs {
        let root = if input.is_dir() {
            input.clone()
        } else {
            input.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        for f in collect_files(std::slice::from_ref(input))? {
            if seen.insert(same_file_key(&f)) {
                out.push((root.clone(), f));
            }
        }
    }
    Ok(out)
}

/// 展开命令行给出的文件与目录（目录递归），只保留支持的音频文件，按路径排序去重。
/// 同一文件的不同写法（`a/../x.flac`、相对 / 绝对路径）只保留第一个，免得 dupes 把文件当成自己的重复。
pub fn collect_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in inputs {
        let meta = std::fs::metadata(p).with_context(|| format!("无法访问 {}", p.display()))?;
        if meta.is_dir() {
            walk(p, &mut out)?;
        } else {
            out.push(p.clone());
        }
    }
    out.retain(|p| is_audio(p));
    // 按出现顺序去重（保留最先给出的写法），再排序
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(same_file_key(p)));
    out.sort();
    Ok(out)
}

/// 判断是否同一文件用的键：能规范化就用规范路径（解析 `..`、符号链接），否则原样。
pub fn same_file_key(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries =
        std::fs::read_dir(dir).with_context(|| format!("无法读取目录 {}", dir.display()))?;
    for e in entries {
        let e = e?;
        let ty = e.file_type()?;
        if ty.is_dir() {
            // upgrade / convert 移走的原文件不再处理
            let name = e.file_name();
            if name != crate::upgrade::REPLACED_DIR
                && name != crate::convert::CONVERTED_DIR
                && name != crate::dupes::DUPLICATES_DIR
            {
                walk(&e.path(), out)?;
            }
        } else if ty.is_file() {
            out.push(e.path());
        }
    }
    Ok(())
}

fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// 从文件名取 (歌名, 歌手)：去掉 `01. ` / `01 - ` 这类曲序前缀，按最后一个 ` - ` 拆分。
pub fn parse_file_name(path: &Path) -> (String, Option<String>) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rest = strip_track_prefix(stem.trim());
    match rest.rsplit_once(" - ") {
        Some((t, a)) if !t.trim().is_empty() && !a.trim().is_empty() => {
            (t.trim().to_string(), Some(a.trim().to_string()))
        }
        _ => (rest.trim().to_string(), None),
    }
}

/// `01. 歌名`、`1 - 歌名`、`01_歌名` → `歌名`；纯数字开头但后面没有分隔符的（如 `1989`）不动。
fn strip_track_prefix(s: &str) -> &str {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return s;
    }
    let after = &s[digits..];
    let trimmed = after.trim_start_matches(['.', '-', '_', ' ']);
    // 至少要有一个分隔符，且后面还有内容
    if trimmed.len() < after.len() && !trimmed.is_empty() {
        trimmed
    } else {
        s
    }
}

/// 要搜索的歌名与歌手：标签优先，缺失时用文件名。
pub fn query_for(path: &Path, info: &FileInfo) -> (String, Option<String>) {
    let (name_title, name_artist) = parse_file_name(path);
    let title = info.title.clone().unwrap_or(name_title);
    let artist = info.artist.clone().or(name_artist);
    (title, artist)
}

/// 搜索结果是否就是这个文件：歌名、歌手（已知时）一致，时长相差不超过 5 秒（双方都已知时）。
pub fn is_match(song: &Song, title: &str, artist: Option<&str>, duration: u64) -> bool {
    merge::matches_query(song, title, artist)
        && (duration == 0 || song.interval == 0 || song.interval.abs_diff(duration) <= 5)
}

/// 本地已有的一首曲目：(歌名, 歌手, 时长秒)，标签优先、缺失时按文件名猜。
pub type Existing = (String, Option<String>, u64);

/// 扫描本地目录已有哪些曲目（`uta album --fill` 用来判断专辑里哪些曲目已经有本地文件）。
/// 目录不存在视为空目录；读不出标题的文件直接跳过。
pub async fn scan_existing(dir: &Path) -> Result<Vec<Existing>> {
    if !tokio::fs::try_exists(dir).await.unwrap_or(false) {
        return Ok(Vec::new());
    }
    let files = collect_files(std::slice::from_ref(&dir.to_path_buf()))?;
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let p = f.clone();
        let info = match tokio::task::spawn_blocking(move || tags::read_info(&p)).await {
            Ok(Ok(i)) => i,
            _ => continue,
        };
        let (title, artist) = query_for(&f, &info);
        if !title.is_empty() {
            out.push((title, artist, info.duration));
        }
    }
    Ok(out)
}

/// 专辑里哪些曲目在 `existing` 中已经有本地文件。
pub fn is_present(song: &Song, existing: &[Existing]) -> bool {
    existing
        .iter()
        .any(|(t, a, d)| is_match(song, t, a.as_deref(), *d))
}

/// 单个文件的处理结果。
#[derive(Debug)]
pub enum Outcome {
    /// 补了东西（或 dry-run 时找到匹配）
    Tagged {
        song: Song,
        tags: Written,
        lrc: bool,
    },
    /// 匹配上了，但标签与 .lrc 都已齐全
    Complete {
        song: Song,
    },
    /// 没有确定的匹配
    Unmatched(String),
    Failed(anyhow::Error),
}

pub struct Options<'a> {
    pub kinds: &'a [SourceKind],
    pub dry_run: bool,
    pub jobs: usize,
}

const RANK_EXACT_ALBUM: u8 = 3;
const RANK_LOOSE_ALBUM: u8 = 2;
const RANK_ANY: u8 = 1;

/// 从搜索结果里挑出最匹配的一首（按专辑严格一致 > 宽松一致 > 任意匹配）。
fn pick_match(
    hits: &[Song],
    title: &str,
    artist: Option<&str>,
    album: Option<&str>,
    duration: u64,
) -> Option<(u8, Song)> {
    let mut best: Option<(u8, Song)> = None;
    for s in hits {
        if !is_match(s, title, artist, duration) {
            continue;
        }
        let rank = match album {
            Some(al) if merge::same_album(&s.album, al) => RANK_EXACT_ALBUM,
            Some(al) if merge::same_album_loose(&s.album, al) => RANK_LOOSE_ALBUM,
            Some(_) => RANK_ANY,
            None => RANK_EXACT_ALBUM,
        };
        if rank == RANK_EXACT_ALBUM {
            return Some((rank, s.clone()));
        }
        if best.as_ref().is_none_or(|(b, _)| rank > *b) {
            best = Some((rank, s.clone()));
        }
    }
    best
}

fn split_artists(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split([',', '，', '、', '/', '&'])
        .map(merge::norm_album)
        .filter(|a| !a.is_empty())
}

fn artist_overlaps(album_singer: &str, song_artist: &str) -> bool {
    let song_artists: Vec<String> = split_artists(song_artist).collect();
    split_artists(album_singer).any(|a| song_artists.contains(&a))
}

/// 从专辑搜索结果中挑出最匹配的专辑：先要求专辑名宽松一致，再按 (歌手重叠, 严格一致) 排序，同分保持接口顺序。
fn pick_album_hit<'a>(
    hits: &'a [AlbumHit],
    album: &str,
    artist: Option<&str>,
) -> Option<&'a AlbumHit> {
    let mut best: Option<((bool, bool), &'a AlbumHit)> = None;
    for h in hits {
        if !merge::same_album_loose(&h.name, album) {
            continue;
        }
        let score = (
            artist.is_some_and(|a| artist_overlaps(&h.singer, a)),
            merge::same_album(&h.name, album),
        );
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, h));
        }
    }
    best.map(|(_, h)| h)
}

/// 在专辑曲目列表里查找曲序：若给出已匹配歌曲，先按 (音源, id) 精确匹配，否则按歌名/歌手/时长匹配。
fn find_track_in_album(
    album_songs: &[Song],
    matched: Option<&Song>,
    title: &str,
    artist: Option<&str>,
    duration: u64,
) -> Option<Track> {
    if let Some(m) = matched
        && let Some(t) = album_songs
            .iter()
            .find(|s| s.source == m.source && s.id == m.id)
            .and_then(|s| s.track)
    {
        return Some(t);
    }
    album_songs
        .iter()
        .find(|s| is_match(s, title, artist, duration))
        .and_then(|s| s.track)
}

type AlbumSongsCell = Arc<OnceCell<Option<Arc<Vec<Song>>>>>;
type AlbumIdCell = Arc<OnceCell<Option<String>>>;

/// 同一专辑的曲目列表与专辑搜索结果只请求一次（`None` 表示查询失败或未匹配，不重试）。
#[derive(Default)]
struct AlbumCache {
    by_id: Mutex<HashMap<(SourceKind, String), AlbumSongsCell>>,
    by_name: Mutex<HashMap<(SourceKind, String, String), AlbumIdCell>>,
}

impl AlbumCache {
    async fn album_songs(
        &self,
        sources: &Sources,
        kind: SourceKind,
        album_id: &str,
    ) -> Option<Arc<Vec<Song>>> {
        let cell = {
            self.by_id
                .lock()
                .expect("专辑缓存锁")
                .entry((kind, album_id.to_string()))
                .or_default()
                .clone()
        };
        cell.get_or_init(|| async {
            let key = AlbumKey::from_id(kind, album_id);
            match sources.album_songs(&key).await {
                Ok(songs) => Some(Arc::new(songs)),
                Err(e) => {
                    debug!(%kind, album_id, "获取专辑曲目失败: {e:#}");
                    None
                }
            }
        })
        .await
        .clone()
    }

    async fn search_album_id(
        &self,
        sources: &Sources,
        kind: SourceKind,
        album: &str,
        artist: Option<&str>,
    ) -> Option<String> {
        let artist_key = artist.map(merge::norm_album).unwrap_or_default();
        let cell = {
            self.by_name
                .lock()
                .expect("专辑搜索缓存锁")
                .entry((kind, merge::norm_album(album), artist_key))
                .or_default()
                .clone()
        };
        cell.get_or_init(|| async {
            if let Some(a) = artist.map(str::trim).filter(|s| !s.is_empty()) {
                let q = format!("{album} {a}");
                match sources.search_albums(kind, &q, SEARCH_LIMIT).await {
                    Ok(hits) => {
                        if let Some(hit) = pick_album_hit(&hits, album, Some(a)) {
                            return Some(hit.id.clone());
                        }
                    }
                    Err(e) => debug!(%kind, query = %q, "搜索专辑失败: {e:#}"),
                }
            }
            // 原声带 / 群星专辑带歌手搜索可能搜不到，再只用专辑名搜一次
            match sources.search_albums(kind, album, SEARCH_LIMIT).await {
                Ok(hits) => pick_album_hit(&hits, album, artist).map(|h| h.id.clone()),
                Err(e) => {
                    debug!(%kind, query = %album, "搜索专辑失败: {e:#}");
                    None
                }
            }
        })
        .await
        .clone()
    }

    async fn track_for(
        &self,
        sources: &Sources,
        kinds: &[SourceKind],
        song: &Song,
        info: &FileInfo,
        (title, artist): (&str, Option<&str>),
    ) -> Option<Track> {
        let local_album = info
            .album
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut tried: Option<(SourceKind, String)> = None;

        // 1. 直接查匹配歌曲所属的专辑（若本地有专辑标签，须宽松一致，避免写成精选集曲序）
        if source::ensure_full_featured(song.source).is_ok()
            && !song.album_id.is_empty()
            && local_album.is_none_or(|al| merge::same_album_loose(&song.album, al))
        {
            tried = Some((song.source, song.album_id.clone()));
            if let Some(songs) = self.album_songs(sources, song.source, &song.album_id).await
                && let Some(t) =
                    find_track_in_album(&songs, Some(song), title, artist, info.duration)
            {
                return Some(t);
            }
        }

        // 2. 兜底：按本地专辑名搜专辑并查曲目
        if let Some(al) = local_album {
            for &kind in kinds {
                if source::ensure_full_featured(kind).is_err() {
                    continue;
                }
                let Some(album_id) = self.search_album_id(sources, kind, al, artist).await else {
                    continue;
                };
                if tried.as_ref() == Some(&(kind, album_id.clone())) {
                    continue;
                }
                if let Some(songs) = self.album_songs(sources, kind, &album_id).await
                    && let Some(t) = find_track_in_album(&songs, None, title, artist, info.duration)
                {
                    return Some(t);
                }
            }
        }

        None
    }
}

pub async fn find(
    sources: &Sources,
    kinds: &[SourceKind],
    title: &str,
    artist: Option<&str>,
    album: Option<&str>,
    duration: u64,
) -> Result<Option<Song>> {
    let album = album.map(str::trim).filter(|s| !s.is_empty());
    let base = match artist {
        Some(a) => format!("{title} {a}"),
        None => title.to_string(),
    };
    let mut best: Option<(u8, Song)> = None;
    let mut last_err = None;
    let mut got_response = false;
    for &kind in kinds {
        let mut try_search =
            async |query: &str, limit: usize| match sources.search(kind, query, 0, limit).await {
                Ok(hits) => {
                    got_response = true;
                    if let Some((rank, s)) = pick_match(&hits, title, artist, album, duration) {
                        if rank == RANK_EXACT_ALBUM {
                            return Some(s);
                        }
                        if best.as_ref().is_none_or(|(b, _)| rank > *b) {
                            best = Some((rank, s));
                        }
                    }
                    None
                }
                Err(e) => {
                    debug!(%kind, query, "搜索失败: {e:#}");
                    last_err = Some(e);
                    None
                }
            };
        if let Some(s) = try_search(&base, SEARCH_LIMIT).await {
            return Ok(Some(s));
        }
        if let Some(al) = album
            && !merge::same_album(title, al)
        {
            let with_album = format!("{base} {al}");
            if let Some(s) = try_search(&with_album, SEARCH_ALBUM_LIMIT).await {
                return Ok(Some(s));
            }
        }
    }
    if let Some((_, s)) = best {
        return Ok(Some(s));
    }
    match last_err {
        Some(e) if !got_response => Err(e),
        _ => Ok(None),
    }
}

async fn tag_one(
    sources: &Sources,
    covers: &CoverCache,
    albums: &AlbumCache,
    path: &Path,
    opts: &Options<'_>,
) -> Outcome {
    let p = path.to_path_buf();
    let info = match tokio::task::spawn_blocking(move || tags::read_info(&p)).await {
        Ok(Ok(i)) => i,
        Ok(Err(e)) => return Outcome::Failed(e),
        Err(e) => return Outcome::Failed(anyhow::anyhow!("读取任务异常退出：{e}")),
    };
    let (title, artist) = query_for(path, &info);
    if title.is_empty() {
        return Outcome::Unmatched("标签和文件名里都没有歌名".into());
    }
    let mut song = match find(
        sources,
        opts.kinds,
        &title,
        artist.as_deref(),
        info.album.as_deref(),
        info.duration,
    )
    .await
    {
        Ok(Some(s)) => s,
        Ok(None) => {
            let who = artist.map(|a| format!(" - {a}")).unwrap_or_default();
            return Outcome::Unmatched(format!(
                "没有歌名、歌手、时长都对得上的结果（{title}{who}）"
            ));
        }
        Err(e) => return Outcome::Failed(e.context("搜索失败")),
    };
    if opts.dry_run {
        return Outcome::Tagged {
            song,
            tags: Written::default(),
            lrc: false,
        };
    }
    let lrc_path = path.with_extension("lrc");
    let lrc_exists = tokio::fs::try_exists(&lrc_path).await.unwrap_or(false);
    let (lyric, cover, track) = tokio::join!(
        sources.lyric(&song),
        covers.get(&sources.client, &song),
        async {
            if info.track.is_none() {
                albums
                    .track_for(
                        sources,
                        opts.kinds,
                        &song,
                        &info,
                        (&title, artist.as_deref()),
                    )
                    .await
            } else {
                None
            }
        }
    );
    song.track = track;
    let lyric = lyric.unwrap_or_else(|e| {
        debug!(id = %song.id, "获取歌词失败: {e:#}");
        None
    });
    let (p, s, l) = (path.to_path_buf(), song.clone(), lyric.clone());
    let written = tokio::task::spawn_blocking(move || {
        let data = TagData {
            song: &s,
            lyric: l.as_deref(),
            cover: cover.as_deref(),
        };
        tags::write_file(&p, &data)
    })
    .await;
    let tags = match written {
        Ok(Ok(w)) => w,
        Ok(Err(e)) => return Outcome::Failed(e),
        Err(e) => return Outcome::Failed(anyhow::anyhow!("标签任务异常退出：{e}")),
    };
    let lrc = match &lyric {
        Some(text) if !lrc_exists => match tokio::fs::write(&lrc_path, format!("{text}\n")).await {
            Ok(()) => true,
            Err(e) => {
                return Outcome::Failed(anyhow::anyhow!("写入 {} 失败：{e}", lrc_path.display()));
            }
        },
        _ => false,
    };
    if tags == Written::default() && !lrc {
        Outcome::Complete { song }
    } else {
        Outcome::Tagged { song, tags, lrc }
    }
}

/// 并发处理，返回与输入同序的结果；每完成一个调用 `report`。
pub async fn run(
    sources: &Sources,
    files: &[PathBuf],
    opts: &Options<'_>,
    report: impl Fn(&Path, &Outcome),
) -> Vec<Outcome> {
    let covers = CoverCache::default();
    let albums = AlbumCache::default();
    let mut results: Vec<(usize, Outcome)> = stream::iter(files.iter().enumerate())
        .map(|(i, path)| {
            let covers = &covers;
            let albums = &albums;
            let report = &report;
            async move {
                let o = tag_one(sources, covers, albums, path, opts).await;
                report(path, &o);
                (i, o)
            }
        })
        .buffer_unordered(opts.jobs.max(1))
        .collect()
        .await;
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, o)| o).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// 最小合法 FLAC（无 VORBIS_COMMENT）：标签全空，逼 `query_for` 走文件名兜底。
    fn minimal_flac() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x80, 0x00, 0x00, 0x22]); // last=true, type=0 STREAMINFO, len=34
        v.extend([0x10, 0x00, 0x10, 0x00]); // min/max block size 4096
        v.extend([0x00, 0x00, 0x00, 0x00, 0x00, 0x00]); // min/max frame size
        v.extend([0x0A, 0xC4, 0x42, 0xF0, 0x00, 0x00, 0x00, 0x00]);
        v.extend([0u8; 16]); // MD5
        v
    }

    #[test]
    fn file_names() {
        assert_eq!(
            parse_file_name(&p("/m/晴天 - 周杰伦.flac")),
            ("晴天".into(), Some("周杰伦".into()))
        );
        assert_eq!(
            parse_file_name(&p("03. 晴天 - 周杰伦.mp3")),
            ("晴天".into(), Some("周杰伦".into()))
        );
        assert_eq!(
            parse_file_name(&p("1 - 你要的全拿走 - Live - 胡彦斌.mp3")),
            ("你要的全拿走 - Live".into(), Some("胡彦斌".into()))
        );
        assert_eq!(parse_file_name(&p("夜曲.flac")), ("夜曲".into(), None));
        assert_eq!(parse_file_name(&p("1989.flac")), ("1989".into(), None));
        assert_eq!(parse_file_name(&p("01_Intro.flac")), ("Intro".into(), None));
        assert_eq!(
            parse_file_name(&p("2002年的第一场雪.mp3")),
            ("2002年的第一场雪".into(), None)
        );
    }

    #[test]
    fn tags_win_over_file_name() {
        let info = FileInfo {
            title: Some("晴天".into()),
            artist: None,
            album: None,
            duration: 269,
            ..Default::default()
        };
        assert_eq!(
            query_for(&p("x - 周杰伦.flac"), &info),
            ("晴天".into(), Some("周杰伦".into()))
        );
        assert_eq!(
            query_for(&p("夜曲 - 周杰伦.flac"), &FileInfo::default()),
            ("夜曲".into(), Some("周杰伦".into()))
        );
    }

    #[test]
    fn matching_checks_duration() {
        let s = Song {
            title: "晴天".into(),
            singers: vec!["周杰伦".into()],
            interval: 269,
            ..Song::default()
        };
        assert!(is_match(&s, "晴天", Some("周杰伦"), 271));
        assert!(is_match(&s, "晴天", None, 0));
        assert!(!is_match(&s, "晴天", Some("周杰伦"), 300));
        assert!(!is_match(&s, "晴天", Some("陈奕迅"), 269));
    }

    #[test]
    fn pick_match_prefers_matching_album() {
        let song = |id: &str, album: &str| Song {
            id: id.into(),
            title: "晴天".into(),
            singers: vec!["周杰伦".into()],
            album: album.into(),
            interval: 269,
            ..Song::default()
        };
        let hits = [
            song("comp", "精选集"),
            song("loose", "叶惠美 (台湾版)"),
            song("exact", "叶惠美"),
        ];
        assert_eq!(
            pick_match(&hits, "晴天", Some("周杰伦"), Some("叶惠美"), 269).map(|(r, s)| (r, s.id)),
            Some((RANK_EXACT_ALBUM, "exact".into()))
        );
        assert_eq!(
            pick_match(&hits[..2], "晴天", Some("周杰伦"), Some("叶惠美"), 269)
                .map(|(r, s)| (r, s.id)),
            Some((RANK_LOOSE_ALBUM, "loose".into()))
        );
        assert_eq!(
            pick_match(&hits[..1], "晴天", Some("周杰伦"), Some("叶惠美"), 269)
                .map(|(r, s)| (r, s.id)),
            Some((RANK_ANY, "comp".into()))
        );
        assert_eq!(
            pick_match(&hits, "晴天", Some("周杰伦"), None, 269).map(|(_, s)| s.id),
            Some("comp".into())
        );
    }

    #[test]
    fn artist_overlap_and_pick_album_hit() {
        assert!(artist_overlaps("周杰伦 / 蔡依林", "周杰伦"));
        assert!(artist_overlaps("群星", "群星"));
        assert!(!artist_overlaps("陈奕迅", "周杰伦"));

        let hit = |id: &str, name: &str, singer: &str| AlbumHit {
            id: id.into(),
            name: name.into(),
            singer: singer.into(),
            song_num: 10,
            publish_date: String::new(),
        };
        let hits = [
            hit("live", "叶惠美 (Live)", "周杰伦"),
            hit("other_artist", "叶惠美", "翻唱"),
            hit("loose_ok", "叶惠美 (台湾版)", "周杰伦"),
            hit("exact_ok", "叶惠美", "周杰伦"),
            hit("unrelated", "爱的精选", "周杰伦"),
        ];
        assert_eq!(
            pick_album_hit(&hits, "叶惠美", Some("周杰伦")).map(|h| h.id.as_str()),
            Some("exact_ok")
        );
        assert_eq!(
            pick_album_hit(&hits[..3], "叶惠美", Some("周杰伦")).map(|h| h.id.as_str()),
            Some("loose_ok")
        );
        assert!(pick_album_hit(&hits[..1], "叶惠美", Some("周杰伦")).is_none());
    }

    #[test]
    fn find_track_prefers_exact_id() {
        let track = |number: u32, total: u32| Track {
            number,
            total,
            disc: None,
        };
        let album_songs = [
            Song {
                source: SourceKind::Qq,
                id: "first".into(),
                title: "晴天".into(),
                singers: vec!["周杰伦".into()],
                interval: 269,
                track: Some(track(1, 10)),
                ..Song::default()
            },
            Song {
                source: SourceKind::Qq,
                id: "exact".into(),
                title: "晴天".into(),
                singers: vec!["周杰伦".into()],
                interval: 269,
                track: Some(track(3, 10)),
                ..Song::default()
            },
        ];
        let matched = Song {
            source: SourceKind::Qq,
            id: "exact".into(),
            ..Song::default()
        };
        assert_eq!(
            find_track_in_album(&album_songs, Some(&matched), "晴天", Some("周杰伦"), 269),
            Some(track(3, 10))
        );
        assert_eq!(
            find_track_in_album(&album_songs, None, "晴天", Some("周杰伦"), 269),
            Some(track(1, 10))
        );
        assert_eq!(
            find_track_in_album(&album_songs, None, "夜曲", Some("周杰伦"), 226),
            None
        );
    }

    #[tokio::test]
    async fn scan_existing_matches_by_filename() {
        let dir = std::env::temp_dir().join(format!("uta-retag-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("01. 晴天 - 周杰伦.flac"), minimal_flac()).unwrap();

        let existing = scan_existing(&dir).await.unwrap();
        assert_eq!(existing.len(), 1);

        let have = Song {
            title: "晴天".into(),
            singers: vec!["周杰伦".into()],
            interval: 269,
            ..Song::default()
        };
        let missing = Song {
            title: "夜曲".into(),
            singers: vec!["周杰伦".into()],
            interval: 200,
            ..Song::default()
        };
        assert!(is_present(&have, &existing));
        assert!(!is_present(&missing, &existing));

        // 不存在的目录当空目录处理，不报错
        assert!(scan_existing(&dir.join("nope")).await.unwrap().is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn collects_audio_recursively() {
        let dir = std::env::temp_dir().join(format!("uta-retag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::create_dir_all(dir.join(".uta-replaced")).unwrap();
        for f in [
            "x.flac",
            "a/y.MP3",
            "a/b/z.m4a",
            "a/note.lrc",
            "a/b/w.flac.part",
            ".uta-replaced/old.flac",
        ] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        // 同一文件的不同写法只算一次
        let files =
            collect_files(&[dir.clone(), dir.join("x.flac"), dir.join("a/../x.flac")]).unwrap();
        let rel: Vec<_> = files
            .iter()
            .map(|f| {
                // 按组件拼接，Windows 的 `\` 也统一成 `/`
                let parts: Vec<_> = f
                    .strip_prefix(&dir)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                parts.join("/")
            })
            .collect();
        assert_eq!(rel, ["a/b/z.m4a", "a/y.MP3", "x.flac"]);
        assert!(collect_files(&[dir.join("missing")]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
