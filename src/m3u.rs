//! 歌单 / 榜单 / 专辑下载后，在目录里按原顺序写一个 `.m3u8` 播放列表。
//!
//! 列表按集合本身的顺序，收录目录里已有对应文件的歌（包括之前下载、这次因存档或已存在而跳过的），
//! 找不到文件的歌不写。路径相对于播放列表所在目录，分隔符统一用 `/`。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::download::sanitize_filename;
use crate::model::Song;
use crate::naming::Naming;
use crate::probe::is_valid_audio_ext;

/// 一个目录下的音频文件：文件名去掉扩展名 → 完整文件名。
type Listing = HashMap<String, String>;

fn list_audio(dir: &Path) -> Listing {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Listing::new();
    };
    rd.filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (stem, ext) = name.rsplit_once('.')?;
            let ext = ext.to_ascii_lowercase();
            (ext != "m3u8" && is_valid_audio_ext(&ext)).then(|| (stem.to_string(), name.clone()))
        })
        .collect()
}

/// 找到这首歌在 `dir` 下的文件，返回相对路径。
/// 与 `download::plan_paths` 一致：同批重名的文件名后带 ` [id]`，先找带 id 的。
fn find(
    dir: &Path,
    song: &Song,
    naming: &Naming,
    cache: &mut HashMap<PathBuf, Listing>,
) -> Option<PathBuf> {
    let rel = naming.relative_stem(song);
    let name = rel.file_name()?.to_string_lossy().into_owned();
    let parent = rel.parent().map(Path::to_path_buf).unwrap_or_default();
    let listing = cache
        .entry(parent.clone())
        .or_insert_with(|| list_audio(&dir.join(&parent)));
    [sanitize_filename(&format!("{name} [{}]", song.id)), name]
        .into_iter()
        .find_map(|stem| listing.get(&stem))
        .map(|file| parent.join(file))
}

fn rel_text(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// 生成播放列表内容；返回 (内容, 收录的歌数)。
pub fn render(dir: &Path, songs: &[Song], naming: &Naming) -> (String, usize) {
    let mut cache = HashMap::new();
    let mut out = String::from("#EXTM3U\n");
    let mut n = 0;
    let mut seen = std::collections::HashSet::new();
    for song in songs {
        let Some(rel) = find(dir, song, naming, &mut cache) else {
            continue;
        };
        if !seen.insert(rel.clone()) {
            continue;
        }
        let secs = if song.interval > 0 {
            song.interval as i64
        } else {
            -1
        };
        let who = song.singer_text();
        let title = if who.is_empty() {
            song.title.clone()
        } else {
            format!("{who} - {}", song.title)
        };
        let _ = writeln!(out, "#EXTINF:{secs},{title}\n{}", rel_text(&rel));
        n += 1;
    }
    (out, n)
}

/// 在 `dir` 写 `<name>.m3u8`；目录里一首都没有时不写，返回 None。
pub fn write(
    dir: &Path,
    name: &str,
    songs: &[Song],
    naming: &Naming,
) -> Result<Option<(PathBuf, usize)>> {
    let (text, n) = render(dir, songs, naming);
    if n == 0 {
        return Ok(None);
    }
    let path = dir.join(format!("{}.m3u8", sanitize_filename(name)));
    std::fs::write(&path, text).with_context(|| format!("无法写入播放列表 {}", path.display()))?;
    Ok(Some((path, n)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;

    fn song(id: &str, title: &str, interval: u64) -> Song {
        Song {
            source: SourceKind::Qq,
            id: id.into(),
            title: title.into(),
            singers: vec!["周杰伦".into()],
            interval,
            ..Song::default()
        }
    }

    #[test]
    fn order_dupes_and_missing() {
        let dir = std::env::temp_dir().join(format!("uta-m3u-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("周杰伦")).unwrap();
        for f in [
            "晴天 - 周杰伦.flac",
            "晴天 - 周杰伦.lrc",
            "晴天 - 周杰伦 [b].mp3",
            "夜曲 - 周杰伦.flac.part",
            "稻香 - 周杰伦.m4a",
            "list.m3u8",
        ] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        std::fs::write(dir.join("周杰伦").join("枫.ogg"), b"").unwrap();
        let songs = [
            song("c", "稻香", 223),
            song("a", "晴天", 269),
            song("b", "晴天", 0),
            song("d", "夜曲", 226),
            song("a", "晴天", 269),
        ];
        let (text, n) = render(&dir, &songs, &Naming::default());
        assert_eq!(n, 3);
        assert_eq!(
            text,
            "#EXTM3U\n\
             #EXTINF:223,周杰伦 - 稻香\n稻香 - 周杰伦.m4a\n\
             #EXTINF:269,周杰伦 - 晴天\n晴天 - 周杰伦.flac\n\
             #EXTINF:-1,周杰伦 - 晴天\n晴天 - 周杰伦 [b].mp3\n"
        );
        // 模板带子目录
        let naming = Naming {
            single: "{artist}/{title}".into(),
            album: "{artist}/{title}".into(),
        };
        let (text, n) = render(&dir, &[song("e", "枫", 0)], &naming);
        assert_eq!(n, 1);
        assert!(text.ends_with("\n周杰伦/枫.ogg\n"));

        assert_eq!(
            write(&dir, "我的/歌单", &songs, &Naming::default()).unwrap(),
            Some((dir.join("我的_歌单.m3u8"), 3))
        );
        assert_eq!(
            write(&dir, "空", &[song("x", "无", 0)], &Naming::default()).unwrap(),
            None
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
