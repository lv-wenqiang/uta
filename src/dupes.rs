//! `uta dupes`：离线查找曲库里的重复歌曲，给出建议保留的版本。不改动任何文件。
//!
//! 同一首：规范化歌名（忽略大小写、全半角、末尾括号里的版本说明）与第一歌手一致，且时长相差不超过 5 秒。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::retag;
use crate::tags;

/// `uta dupes --clean` 把多余版本移到的目录（各扫描根目录下）。
pub const DUPLICATES_DIR: &str = ".uta-duplicates";

#[derive(Debug, Clone, Serialize)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    /// 专辑标签，没有为空
    pub album: String,
    /// 秒，未知为 0
    pub duration: u64,
    /// 小写扩展名
    pub format: String,
    pub bits: Option<u8>,
    pub sample_rate: Option<u32>,
    /// kbps
    pub bitrate: Option<u32>,
    pub size: u64,
}

impl Track {
    /// FLAC，或带位深的 m4a（ALAC；AAC 没有位深）。
    pub fn lossless(&self) -> bool {
        self.format == "flac" || (self.format == "m4a" && self.bits.is_some())
    }
}

/// 全角转半角（含全角空格）。
fn halfwidth(c: char) -> char {
    match c {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        c => c,
    }
}

const BRACKETS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('【', '】')];

/// 去掉末尾的括号段（可多段，如 `(Live) (Remix)`）；整个歌名都是括号时保留。
fn strip_version(mut s: &str) -> &str {
    loop {
        s = s.trim_end();
        let Some(last) = s.chars().last() else {
            return s;
        };
        let Some(&(open, _)) = BRACKETS.iter().find(|(_, close)| *close == last) else {
            return s;
        };
        let Some(i) = s.rfind(open) else { return s };
        let head = s[..i].trim_end();
        if head.is_empty() {
            return s;
        }
        s = head;
    }
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn norm_title(s: &str) -> String {
    let hw: String = s.chars().map(halfwidth).collect();
    squash(strip_version(&hw))
}

/// 第一位歌手（按 `, ， 、 / &` 拆分）。
pub fn norm_artist(s: &str) -> String {
    let hw: String = s.chars().map(halfwidth).collect();
    let first = hw
        .split([',', '，', '、', '/', '&'])
        .map(str::trim)
        .find(|a| !a.is_empty())
        .unwrap_or("");
    squash(first)
}

/// 越大越好：无损 → 位深 → 采样率 → 码率 → 文件大小。
pub fn rank_key(t: &Track) -> (bool, u8, u32, u32, u64) {
    (
        t.lossless(),
        t.bits.unwrap_or(0),
        t.sample_rate.unwrap_or(0),
        t.bitrate.unwrap_or(0),
        t.size,
    )
}

/// 分组：规范化歌名、第一歌手相同，按时长排序后与上一个已知时长相差不超过 5 秒（未知时长并入相邻组）。
/// 只返回 ≥2 个文件的组；组内按建议保留排序（第一个为建议保留），组按首个文件路径排序。
pub fn groups(tracks: Vec<Track>) -> Vec<Vec<Track>> {
    let mut by_key: BTreeMap<(String, String), Vec<Track>> = BTreeMap::new();
    for t in tracks {
        let key = (norm_title(&t.title), norm_artist(&t.artist));
        if !key.0.is_empty() {
            by_key.entry(key).or_default().push(t);
        }
    }
    let mut out = Vec::new();
    for (_, mut v) in by_key {
        v.sort_by_key(|t| t.duration);
        let mut cur: Vec<Track> = Vec::new();
        let mut last: Option<u64> = None;
        for t in v {
            if let Some(l) = last
                && t.duration != 0
                && t.duration - l > 5
            {
                out.push(std::mem::take(&mut cur));
            }
            if t.duration != 0 {
                last = Some(t.duration);
            }
            cur.push(t);
        }
        out.push(cur);
    }
    out.retain(|g| g.len() >= 2);
    for g in &mut out {
        g.sort_by(|a, b| {
            rank_key(b)
                .cmp(&rank_key(a))
                .then_with(|| a.path.cmp(&b.path))
        });
    }
    out.sort_by(|a, b| a[0].path.cmp(&b[0].path));
    out
}

/// 文件所在的专辑文件夹：有专辑标签，且不直接放在扫描根目录下。
pub fn album_dir_of(t: &Track, root: &Path) -> Option<PathBuf> {
    let parent = t.path.parent()?;
    (!t.album.is_empty() && parent != root).then(|| parent.to_path_buf())
}

/// 清理一组重复时，保留版本该搬去哪：被清理的版本里（按推荐顺序）第一个在专辑文件夹中的，
/// 其文件夹就是去处。保留版本本身已在某个专辑文件夹里、或已经在去处，则不动。
pub fn keeper_destination(group: &[Track], root_of: impl Fn(&Track) -> PathBuf) -> Option<PathBuf> {
    let keep = group.first()?;
    if album_dir_of(keep, &root_of(keep)).is_some() {
        return None;
    }
    let dest = group[1..]
        .iter()
        .find_map(|t| album_dir_of(t, &root_of(t)))?;
    (keep.path.parent() != Some(dest.as_path())).then_some(dest)
}

fn read_track(path: &Path) -> anyhow::Result<Track> {
    let (info, props) = tags::read_audio(path)?;
    let (title, artist) = retag::query_for(path, &info);
    Ok(Track {
        path: path.to_path_buf(),
        title,
        artist: artist.unwrap_or_default(),
        album: info.album.unwrap_or_default().trim().to_string(),
        duration: info.duration,
        format: path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default(),
        bits: props.bits,
        sample_rate: props.sample_rate,
        bitrate: props.bitrate,
        size: std::fs::metadata(path).map_or(0, |m| m.len()),
    })
}

/// 读取全部文件；返回 (能读的, 无法解析的个数)。同步函数。
pub fn scan(files: &[PathBuf]) -> (Vec<Track>, usize) {
    let mut ok = Vec::new();
    let mut broken = 0;
    for f in files {
        match read_track(f) {
            Ok(t) => ok.push(t),
            Err(e) => {
                tracing::debug!("{}: {e:#}", f.display());
                broken += 1;
            }
        }
    }
    (ok, broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn t(
        path: &str,
        title: &str,
        artist: &str,
        dur: u64,
        format: &str,
        bits: Option<u8>,
        br: Option<u32>,
        size: u64,
    ) -> Track {
        Track {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            duration: dur,
            format: format.into(),
            bits,
            sample_rate: Some(44100),
            bitrate: br,
            size,
        }
    }

    fn paths(g: &[Track]) -> Vec<String> {
        g.iter()
            .map(|t| t.path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn normalization() {
        assert_eq!(norm_title("晴天 (Live)"), norm_title("晴天"));
        assert_eq!(norm_title("晴天（Live版）"), "晴天");
        assert_eq!(
            norm_title("Ｈｅｌｌｏ　World [Remastered 2011]"),
            "helloworld"
        );
        assert_eq!(norm_title("夜曲【伴奏】"), "夜曲");
        assert_eq!(norm_title("A (Live) (Remix)"), "a");
        // 整个歌名都是括号时不去掉
        assert_eq!(norm_title("(Intro)"), "(intro)");
        assert_eq!(norm_artist("周杰伦, 费玉清"), "周杰伦");
        assert_eq!(norm_artist("A & B"), "a");
        assert_eq!(norm_artist("Ｊａｙ"), "jay");
    }

    #[test]
    fn grouping_by_key_and_duration() {
        let files = vec![
            t("a.mp3", "晴天", "周杰伦", 269, "mp3", None, Some(320), 10),
            t(
                "b.flac",
                "晴天 (Live)",
                "周杰伦",
                271,
                "flac",
                Some(16),
                Some(900),
                30,
            ),
            t(
                "c.flac",
                "晴天",
                "周杰伦",
                330,
                "flac",
                Some(24),
                Some(2000),
                60,
            ),
            t("d.mp3", "夜曲", "周杰伦", 226, "mp3", None, Some(128), 4),
            t("e.mp3", "晴天", "陈奕迅", 269, "mp3", None, Some(320), 10),
            t("f.mp3", "", "", 100, "mp3", None, Some(128), 1),
            t("g.mp3", "", "", 100, "mp3", None, Some(128), 1),
        ];
        let g = groups(files);
        assert_eq!(g.len(), 1);
        assert_eq!(paths(&g[0]), ["b.flac", "a.mp3"]);
    }

    #[test]
    fn unknown_duration_joins_group() {
        let g = groups(vec![
            t("a.mp3", "x", "y", 0, "mp3", None, Some(128), 1),
            t("b.mp3", "x", "y", 200, "mp3", None, Some(320), 2),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(paths(&g[0]), ["b.mp3", "a.mp3"]);
    }

    #[test]
    fn ranking_prefers_lossless_then_depth() {
        let mp3 = t("a", "x", "y", 1, "mp3", None, Some(320), 100);
        let f16 = t("b", "x", "y", 1, "flac", Some(16), Some(900), 30);
        let f24 = t("c", "x", "y", 1, "flac", Some(24), Some(1500), 50);
        let mut v = vec![mp3, f16, f24];
        v.sort_by_key(|t| std::cmp::Reverse(rank_key(t)));
        assert_eq!(paths(&v), ["c", "b", "a"]);
        // 无损优先于位深 / 码率（有损文件也可能报告位深）
        let ogg = t("o", "x", "y", 1, "ogg", Some(24), Some(500), 90);
        let alac = t("m", "x", "y", 1, "m4a", Some(16), Some(800), 30);
        let aac = t("n", "x", "y", 1, "m4a", None, Some(256), 9);
        let mut v = vec![ogg, aac, alac];
        v.sort_by_key(|t| std::cmp::Reverse(rank_key(t)));
        assert_eq!(paths(&v), ["m", "o", "n"]);
    }

    #[test]
    fn scan_skips_broken() {
        let dir = std::env::temp_dir().join(format!("uta-dupes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.flac"), b"not audio").unwrap();
        let (tracks, broken) = scan(&[dir.join("bad.flac")]);
        assert!(tracks.is_empty());
        assert_eq!(broken, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeper_goes_to_album_folder() {
        let root = || PathBuf::from("/m");
        let mut keep = t(
            "/m/Song.flac",
            "Song",
            "Me",
            200,
            "flac",
            Some(16),
            None,
            30,
        );
        let mut dup = t(
            "/m/Me - Album/Song.mp3",
            "Song",
            "Me",
            200,
            "mp3",
            None,
            Some(320),
            10,
        );
        dup.album = "Album".into();
        // 被清理的在专辑里 → 保留版本搬过去
        let g = vec![keep.clone(), dup.clone()];
        assert_eq!(
            keeper_destination(&g, |_| root()),
            Some(PathBuf::from("/m/Me - Album"))
        );
        // 被清理的不在专辑里（无专辑标签 / 直接放在根目录）→ 不动
        dup.album.clear();
        assert_eq!(
            keeper_destination(&[keep.clone(), dup.clone()], |_| root()),
            None
        );
        dup.album = "Album".into();
        dup.path = "/m/Song.mp3".into();
        assert_eq!(
            keeper_destination(&[keep.clone(), dup.clone()], |_| root()),
            None
        );
        // 保留版本自己已在专辑文件夹里 → 不动
        dup.path = "/m/Me - Album/Song.mp3".into();
        keep.path = "/m/Other/Song.flac".into();
        keep.album = "Other".into();
        assert_eq!(
            keeper_destination(&[keep.clone(), dup.clone()], |_| root()),
            None
        );
        // 已在同一文件夹 → 不动
        keep.path = "/m/Me - Album/Song.flac".into();
        assert_eq!(keeper_destination(&[keep, dup], |_| root()), None);
    }
}
