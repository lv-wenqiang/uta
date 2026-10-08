//! 下载：并发流式下载 + 进度条 + 同名 `.lrc`。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures::{StreamExt, stream};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use serde::Serialize;
use tokio::io::{AsyncWriteExt, BufWriter};
use tracing::{debug, warn};

use crate::lyric;
use crate::qq::resolve::Resolved;
use crate::qq::search::Song;
use crate::tags::{self, CoverCache, TagData, Written};

/// 一首已解析出直链的歌。
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    #[serde(flatten)]
    pub song: Song,
    pub cover_url: Option<String>,
    #[serde(flatten)]
    pub resolved: Resolved,
}

impl Item {
    pub fn new(song: Song, resolved: Resolved) -> Self {
        let cover_url = song.cover_url();
        Self {
            song,
            cover_url,
            resolved,
        }
    }
}

#[derive(Debug)]
pub enum Outcome {
    Downloaded { lrc: bool, tags: Written },
    Skipped,
    Failed(anyhow::Error),
}

/// 单个文件名分量最大字节数（多数文件系统上限 255，留出扩展名与 `.part` 余量）。
const MAX_STEM_BYTES: usize = 200;
const ATTEMPTS: usize = 2;

/// 清理文件名：替换路径分隔符与非法字符、去掉控制字符和首尾空白/点，限制长度。
pub fn sanitize_filename(name: &str) -> String {
    let replaced: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let mut s = replaced.trim().trim_end_matches(['.', ' ']).to_string();
    if s.len() > MAX_STEM_BYTES {
        let mut cut = MAX_STEM_BYTES;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s = s.trim_end_matches(['.', ' ']).to_string();
    }
    if s.is_empty() || s.chars().all(|c| c == '.') {
        return "未知".into();
    }
    // Windows 保留名
    let upper = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }
    s
}

/// 文件名主干：`歌名 - 歌手`。
pub fn file_stem(song: &Song) -> String {
    let singers = song.singer_text();
    let raw = if singers.is_empty() {
        song.title.clone()
    } else {
        format!("{} - {}", song.title, singers)
    };
    sanitize_filename(&raw)
}

/// 为一批歌分配输出路径；同批内重名的追加 ` [mid]` 区分（跨次运行也稳定）。
pub fn plan_paths(items: &[Item], out_dir: &Path) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|it| {
            let ext = &it.resolved.probe.ext;
            let mut stem = file_stem(&it.song);
            if !seen.insert(format!("{stem}.{ext}").to_lowercase()) {
                stem = sanitize_filename(&format!("{stem} [{}]", it.song.mid));
                seen.insert(format!("{stem}.{ext}").to_lowercase());
            }
            out_dir.join(format!("{stem}.{ext}"))
        })
        .collect()
}

pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

fn short_name(song: &Song) -> String {
    let name = format!("{} - {}", song.title, song.singer_text());
    let mut out: String = name.chars().take(18).collect();
    if name.chars().count() > 18 {
        out.push('…');
    }
    out
}

/// 下载到 `part`，校验长度。
async fn fetch_to(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    pb: &ProgressBar,
) -> Result<u64> {
    let resp = client
        .get(url)
        .header("Referer", "http://y.qq.com")
        .send()
        .await
        .context("请求失败")?
        .error_for_status()
        .context("服务器返回错误")?;
    let expected = resp.content_length();
    pb.set_length(expected.unwrap_or(0));
    pb.set_position(0);

    let file = tokio::fs::File::create(part)
        .await
        .with_context(|| format!("无法创建 {}", part.display()))?;
    let mut w = BufWriter::with_capacity(256 * 1024, file);
    let mut written = 0u64;
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.context("下载中断")?;
        w.write_all(&chunk).await.context("写入文件失败")?;
        written += chunk.len() as u64;
        if expected.is_none() {
            pb.set_length(written);
        }
        pb.set_position(written);
    }
    w.flush().await?;
    drop(w);
    if let Some(n) = expected
        && n != written
    {
        bail!("下载不完整：{written}/{n} 字节");
    }
    Ok(written)
}

/// 在 `.part` 上写标签（改名前写，避免最终文件处于半写状态）。
/// 写失败但文件仍可解析时只告警；文件被写坏则返回错误。
async fn tag_part(
    part: &Path,
    song: &Song,
    lyric: Option<&str>,
    cover: Option<&tags::Cover>,
) -> Result<Written> {
    let part = part.to_path_buf();
    let song = song.clone();
    let lyric = lyric.map(str::to_string);
    let cover = cover.map(|c| tags::Cover {
        data: c.data.clone(),
        mime: c.mime.clone(),
    });
    tokio::task::spawn_blocking(move || {
        let data = TagData {
            song: &song,
            lyric: lyric.as_deref(),
            cover: cover.as_ref(),
        };
        match tags::write_file(&part, &data) {
            Ok(w) => Ok(w),
            Err(e) if tags::readable(&part) => {
                warn!(mid = %song.mid, "写标签失败（音频完好，保留无标签文件）: {e:#}");
                Ok(Written::default())
            }
            Err(e) => Err(e.context("写标签后文件损坏")),
        }
    })
    .await
    .context("标签任务异常退出")?
}

/// 写 `.lrc`（调用方保证不覆盖已有文件，与 Python 版一致）。
async fn write_lrc(path: &Path, text: &str) -> bool {
    match tokio::fs::write(path, format!("{text}\n")).await {
        Ok(()) => true,
        Err(e) => {
            warn!("写入歌词 {} 失败: {e}", path.display());
            false
        }
    }
}

async fn download_one(
    client: &reqwest::Client,
    api_client: &reqwest::Client,
    covers: &CoverCache,
    item: &Item,
    path: &Path,
    pb: &ProgressBar,
) -> Outcome {
    let lrc_path = path.with_extension("lrc");
    let lrc_exists = tokio::fs::try_exists(&lrc_path).await.unwrap_or(false);
    let fetch_lyric = || async {
        match lyric::fetch(api_client, &item.song.mid).await {
            Ok(l) => l,
            Err(e) => {
                warn!(mid = %item.song.mid, "获取歌词失败: {e:#}");
                None
            }
        }
    };
    // 已存在的文件不动（包括不补标签），只补 .lrc
    if tokio::fs::try_exists(path).await.unwrap_or(false) {
        if !lrc_exists && let Some(text) = fetch_lyric().await {
            write_lrc(&lrc_path, &text).await;
        }
        return Outcome::Skipped;
    }
    let part = part_path(path);
    let audio = async {
        let mut last = None;
        for attempt in 1..=ATTEMPTS {
            match fetch_to(client, &item.resolved.probe.url, &part, pb).await {
                Ok(_) => return Ok(()),
                Err(e) => {
                    debug!(mid = %item.song.mid, attempt, "下载失败: {e:#}");
                    last = Some(e);
                    if attempt < ATTEMPTS {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        }
        Err(last.expect("至少尝试一次"))
    };
    // 音频、歌词、封面并行获取（歌词即使 .lrc 已存在也要取，用于内嵌）
    let (audio, lyric, cover) =
        tokio::join!(audio, fetch_lyric(), covers.get(api_client, &item.song));
    let result = async {
        audio?;
        pb.set_message(format!("{} 写入标签…", short_name(&item.song)));
        let tags = tag_part(&part, &item.song, lyric.as_deref(), cover.as_deref()).await?;
        tokio::fs::rename(&part, path)
            .await
            .with_context(|| format!("无法重命名为 {}", path.display()))?;
        Ok::<_, anyhow::Error>(tags)
    }
    .await;
    match result {
        Ok(tags) => {
            let lrc = match &lyric {
                Some(text) if !lrc_exists => write_lrc(&lrc_path, text).await,
                _ => false,
            };
            Outcome::Downloaded { lrc, tags }
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            Outcome::Failed(e)
        }
    }
}

/// 汇报行的附加说明，如"（.lrc、内嵌歌词、封面）"。
fn extras(lrc: bool, tags: &Written) -> String {
    let parts: Vec<&str> = [
        (lrc, ".lrc"),
        (tags.lyric, "内嵌歌词"),
        (tags.cover, "封面"),
        (tags.track, "曲序"),
        (tags.basic, "基本标签"),
    ]
    .into_iter()
    .filter_map(|(on, s)| on.then_some(s))
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("（{}）", parts.join("、"))
    }
}

/// 并发下载一批歌，返回与输入同序的结果。
pub async fn download_all(
    client: &reqwest::Client,
    api_client: &reqwest::Client,
    items: &[Item],
    out_dir: &Path,
    jobs: usize,
) -> Result<Vec<Outcome>> {
    tokio::fs::create_dir_all(out_dir)
        .await
        .with_context(|| format!("无法创建输出目录 {}", out_dir.display()))?;
    let paths = plan_paths(items, out_dir);
    let covers = CoverCache::default();

    let mp = MultiProgress::new();
    let total = mp.add(ProgressBar::new(items.len() as u64));
    total.set_style(
        ProgressStyle::with_template(
            "{prefix:.bold} [{bar:30.green/white}] {pos}/{len} 首  {elapsed}",
        )
        .expect("进度条模板")
        .progress_chars("=> "),
    );
    total.set_prefix("总进度");
    let bar_style = ProgressStyle::with_template(
        "  {msg} [{bar:30.cyan/blue}] {bytes}/{total_bytes} {bytes_per_sec} 剩余 {eta}",
    )
    .expect("进度条模板")
    .progress_chars("=> ");
    let report = |line: String| {
        if mp.is_hidden() {
            eprintln!("{line}");
        } else {
            let _ = mp.println(line);
        }
    };

    let mut results: Vec<(usize, Outcome)> = stream::iter(items.iter().zip(&paths).enumerate())
        .map(|(i, (item, path))| {
            let mp = &mp;
            let bar_style = &bar_style;
            let total = &total;
            let report = &report;
            let covers = &covers;
            async move {
                let pb = mp.insert_before(total, ProgressBar::new(0));
                pb.set_style(bar_style.clone());
                pb.set_message(short_name(&item.song));
                let outcome = download_one(client, api_client, covers, item, path, &pb).await;
                pb.finish_and_clear();
                mp.remove(&pb);
                total.inc(1);
                let name = short_name(&item.song);
                report(match &outcome {
                    Outcome::Downloaded { lrc, tags } => format!("✔ {name}{}", extras(*lrc, tags)),
                    Outcome::Skipped => format!("· {name}（已存在，跳过）"),
                    Outcome::Failed(e) => format!("✘ {name}：{e:#}"),
                });
                (i, outcome)
            }
        })
        .buffer_unordered(jobs.max(1))
        .collect()
        .await;
    total.finish_and_clear();
    results.sort_by_key(|(i, _)| *i);
    Ok(results.into_iter().map(|(_, o)| o).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::ProbeResult;
    use crate::qq::resolve::{Level, Source};

    fn song(mid: &str, title: &str, singers: &[&str]) -> Song {
        Song {
            mid: mid.into(),
            title: title.into(),
            singers: singers.iter().map(|s| s.to_string()).collect(),
            album: String::new(),
            album_mid: String::new(),
            interval: 0,
            size_flac: 0,
            size_320mp3: 0,
            size_hires: 0,
            track: None,
        }
    }

    fn item(mid: &str, title: &str, singers: &[&str], ext: &str) -> Item {
        Item::new(
            song(mid, title, singers),
            Resolved {
                source: Source::Vkeys,
                quality: "SQ无损".into(),
                level: Level::Sq,
                probe: ProbeResult {
                    url: "http://x".into(),
                    ext: ext.into(),
                    size: 1,
                },
            },
        )
    }

    #[test]
    fn sanitize_basic() {
        assert_eq!(sanitize_filename("夜曲 - 周杰伦"), "夜曲 - 周杰伦");
        assert_eq!(sanitize_filename("AC/DC: Back?"), "AC_DC_ Back_");
        assert_eq!(sanitize_filename("a\u{0}b\nc"), "abc");
        assert_eq!(sanitize_filename("  name.. "), "name");
        assert_eq!(sanitize_filename(""), "未知");
        assert_eq!(sanitize_filename(".."), "未知");
        assert_eq!(sanitize_filename("con"), "_con");
        assert_eq!(sanitize_filename("COM1.x"), "_COM1.x");
        assert_eq!(sanitize_filename("COMX"), "COMX");
    }

    #[test]
    fn sanitize_length_on_char_boundary() {
        let long = "夜".repeat(100); // 300 字节
        let s = sanitize_filename(&long);
        assert!(s.len() <= MAX_STEM_BYTES);
        assert_eq!(s, "夜".repeat(66));
    }

    #[test]
    fn stems() {
        assert_eq!(
            file_stem(&song("m", "珊瑚海", &["周杰伦", "Lara梁心颐"])),
            "珊瑚海 - 周杰伦, Lara梁心颐"
        );
        assert_eq!(file_stem(&song("m", "无名", &[])), "无名");
    }

    #[test]
    fn plan_paths_dedup() {
        let items = [
            item("a1", "晴天", &["周杰伦"], "flac"),
            item("b2", "晴天", &["周杰伦"], "flac"),
            item("c3", "晴天", &["周杰伦"], "mp3"),
        ];
        let paths = plan_paths(&items, Path::new("/out"));
        assert_eq!(paths[0], Path::new("/out/晴天 - 周杰伦.flac"));
        assert_eq!(paths[1], Path::new("/out/晴天 - 周杰伦 [b2].flac"));
        assert_eq!(paths[2], Path::new("/out/晴天 - 周杰伦.mp3"));
    }

    #[test]
    fn part_and_lrc_paths() {
        let p = Path::new("/out/夜曲 - 周杰伦.flac");
        assert_eq!(part_path(p), Path::new("/out/夜曲 - 周杰伦.flac.part"));
        assert_eq!(p.with_extension("lrc"), Path::new("/out/夜曲 - 周杰伦.lrc"));
    }

    #[test]
    fn extras_text() {
        assert_eq!(extras(false, &Written::default()), "");
        let w = Written {
            basic: false,
            lyric: true,
            cover: true,
            track: true,
        };
        assert_eq!(extras(true, &w), "（.lrc、内嵌歌词、封面、曲序）");
    }

    #[test]
    fn short_names() {
        assert_eq!(short_name(&song("m", "夜曲", &["周杰伦"])), "夜曲 - 周杰伦");
        assert_eq!(
            short_name(&song("m", "一二三四五六七八九十一二三四五六", &["周杰伦"])),
            "一二三四五六七八九十一二三四五六 -…"
        );
    }
}
