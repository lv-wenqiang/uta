//! `uta dupes`：离线查找曲库里的重复歌曲，给出建议保留的版本。不改动任何文件。
//!
//! 同一首：规范化歌名（忽略大小写、全半角、末尾括号）、第一歌手、专辑一致，
//! 版本标记（Live / 伴奏 / 解说 / 粤语…，取自歌名标签与文件名）也一致，
//! 且时长相差不超过 5 秒。不同专辑、专辑版与 Live 版不会算作重复。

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

/// 专辑规范化：全角转半角、去空白、小写。没有专辑标签时为空串（只与空串相同）。
pub fn norm_album(s: &str) -> String {
    let hw: String = s.chars().map(halfwidth).collect();
    squash(&hw)
}

/// 版本标记关键词（已去空白、小写）。括号段里出现这些词，或含「版」字，就算版本说明。
const VERSION_WORDS: &[&str] = &[
    "live",
    "现场",
    "演唱会",
    "音乐会",
    "口白",
    "解说",
    "伴奏",
    "instrumental",
    "纯音乐",
    "karaoke",
    "remix",
    "混音",
    "慢板",
    "快板",
    "加长",
    "交响乐",
    "8bit",
    "8-bit",
    "粤语",
    "国语",
    "英文",
    "日语",
    "韩语",
    "闽南语",
    "demo",
    "小样",
    "cover",
    "翻唱",
    "acoustic",
    "不插电",
    "version",
    "ver.",
];

/// 取出字符串里所有括号段的内容（`(...)`、`[...]`、`【...】`）。
fn bracket_segments(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for (i, c) in s.char_indices() {
        let close = match c {
            '(' => ')',
            '[' => ']',
            '【' => '】',
            _ => continue,
        };
        let start = i + c.len_utf8();
        if let Some(end) = s[start..].find(close) {
            out.push(&s[start..start + end]);
        }
    }
    out
}

/// 版本标记：从歌名标签和文件名里收集版本说明，按字典序拼成一个可比较的字符串。
///
/// 只认版本词（Live / 伴奏 / 解说 / 粤语…）和含「版」字的括号段；
/// `[www.slider.kz]`、QQ 歌曲 mid、`(feat. 杨瑞代)`、`(电视剧…)` 这类不参与。
fn version_markers(title: &str, path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let mut marks = Vec::new();
    for src in [title, stem.as_ref()] {
        let hw: String = src.chars().map(halfwidth).collect();
        for seg in bracket_segments(&hw) {
            let m = squash(seg);
            if m.is_empty() {
                continue;
            }
            if m.contains('版') || VERSION_WORDS.iter().any(|w| m.contains(w)) {
                marks.push(m);
            }
        }
    }
    marks.sort();
    marks.dedup();
    marks.join("|")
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

/// 分组：规范化歌名、第一歌手、专辑与版本标记都相同，按时长排序后与上一个已知时长相差
/// 不超过 5 秒（未知时长并入相邻组）。
/// 只返回 ≥2 个文件的组；组内按建议保留排序（第一个为建议保留），组按首个文件路径排序。
pub fn groups(tracks: Vec<Track>) -> Vec<Vec<Track>> {
    type Key = (String, String, String, String);
    let mut by_key: BTreeMap<Key, Vec<Track>> = BTreeMap::new();
    for t in tracks {
        let key = (
            norm_title(&t.title),
            norm_artist(&t.artist),
            norm_album(&t.album),
            version_markers(&t.title, &t.path),
        );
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
        assert_eq!(norm_album("Ｈｅｌｌｏ　World"), "helloworld");
    }

    #[test]
    fn grouping_by_key_and_duration() {
        let mut a = t("a.mp3", "晴天", "周杰伦", 269, "mp3", None, Some(320), 10);
        a.album = "叶惠美".into();
        let mut a2 = t(
            "a2.flac",
            "晴天",
            "周杰伦",
            271,
            "flac",
            Some(16),
            Some(900),
            30,
        );
        a2.album = "叶惠美".into();
        // Live 版即使同名、同专辑、时长接近，也不算重复
        let mut live = t(
            "b.flac",
            "晴天 (Live)",
            "周杰伦",
            271,
            "flac",
            Some(16),
            Some(900),
            30,
        );
        live.album = "叶惠美".into();
        // 同专辑但时长差超过 5 秒：不同组
        let mut long = t(
            "c.flac",
            "晴天",
            "周杰伦",
            330,
            "flac",
            Some(24),
            Some(2000),
            60,
        );
        long.album = "叶惠美".into();
        // 不同专辑：不重复
        let mut other_album = t("d.mp3", "晴天", "周杰伦", 269, "mp3", None, Some(320), 10);
        other_album.album = "别的专辑".into();
        // 不同歌手：不重复
        let mut other_artist = t("e.mp3", "晴天", "陈奕迅", 269, "mp3", None, Some(320), 10);
        other_artist.album = "叶惠美".into();
        let f = t("f.mp3", "", "", 100, "mp3", None, Some(128), 1);
        let g = t("g.mp3", "", "", 100, "mp3", None, Some(128), 1);
        let g = groups(vec![a, a2, live, long, other_album, other_artist, f, g]);
        assert_eq!(g.len(), 1);
        assert_eq!(paths(&g[0]), ["a2.flac", "a.mp3"]);
    }

    #[test]
    fn live_and_instrumental_are_not_duplicates() {
        let mut studio = t(
            "a.flac",
            "终身大事",
            "田馥甄",
            241,
            "flac",
            Some(16),
            None,
            30,
        );
        studio.album = "渺小".into();
        let mut live = t(
            "b/17. 终身大事 (Live) - 田馥甄.flac",
            "终身大事",
            "田馥甄",
            241,
            "flac",
            Some(16),
            None,
            30,
        );
        live.album = "渺小".into();
        assert!(groups(vec![studio, live]).is_empty());

        let mut orig = t("c.flac", "轨迹", "周杰伦", 327, "flac", Some(16), None, 30);
        orig.album = "寻找周杰伦".into();
        let mut inst = t(
            "d/03. 轨迹 (伴奏) - 周杰伦.flac",
            "轨迹",
            "周杰伦",
            327,
            "flac",
            Some(16),
            None,
            30,
        );
        inst.album = "寻找周杰伦".into();
        assert!(groups(vec![orig, inst]).is_empty());
    }

    #[test]
    fn different_albums_are_not_duplicates() {
        let mut a = t(
            "a.flac",
            "小酒窝",
            "林俊杰",
            218,
            "flac",
            Some(16),
            None,
            30,
        );
        a.album = "JJ陆".into();
        let mut b = t(
            "b.flac",
            "小酒窝",
            "林俊杰",
            218,
            "flac",
            Some(16),
            None,
            30,
        );
        b.album = "70th Anniversary Collection".into();
        assert!(groups(vec![a, b]).is_empty());
    }

    #[test]
    fn version_markers_from_title_and_file_name() {
        let p = Path::new("/m/11. 人间烟火 (田馥甄解说版) - 田馥甄.flac");
        assert_eq!(version_markers("人间烟火", p), "田馥甄解说版");
        assert_eq!(
            version_markers("人间烟火", Path::new("/m/人间烟火 - 田馥甄.flac")),
            ""
        );
        // 噪声括号不参与
        assert_eq!(
            version_markers(
                "罗刹海市",
                Path::new("/m/刀郎 - 罗刹海市 [www.slider.kz].flac")
            ),
            ""
        );
        assert_eq!(
            version_markers(
                "不爱我就拉倒",
                Path::new("/m/不爱我就拉倒 - 周杰伦 [001QeDJq1n9cCk].flac")
            ),
            ""
        );
        // feat. / with 这类合作说明不参与
        assert_eq!(
            version_markers(
                "等你下课",
                Path::new("/m/等你下课 (with 杨瑞代) - 周杰伦.flac")
            ),
            ""
        );
        // 标签里有 Live、文件名没有也算
        assert_eq!(
            version_markers("晴天 (Live)", Path::new("/m/晴天.flac")),
            "live"
        );
        // 不同写法的版本说明会分别保留
        assert_eq!(
            version_markers(
                "小酒窝 (粤语)",
                Path::new("/m/林俊杰、蔡卓妍-小酒窝 (粤语).flac")
            ),
            "粤语"
        );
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
