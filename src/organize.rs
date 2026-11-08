//! `uta organize` 的纯逻辑：按专辑标签把本地音频文件归类到子文件夹。
//! 离线操作，只读标签，不联网、不改标签、不下载。

use std::path::{Path, PathBuf};

use crate::download::sanitize_filename;
use crate::tags;
use crate::upgrade;

/// 子文件夹名：`歌手 - 专辑`；歌手未知时只用专辑名。
fn album_dir(artist: &str, album: &str) -> String {
    let name = if artist.trim().is_empty() {
        album.to_string()
    } else {
        format!("{artist} - {album}")
    };
    sanitize_filename(&name)
}

/// 归类后的目录结构。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Layout {
    /// `<歌手 - 专辑>/原文件名`
    #[default]
    Album,
    /// 与 Apple Music 一致：`<专辑艺人>/<专辑>/[碟号-]曲号 歌名.ext`，合辑放 `Compilations/`，缺专辑放 `Unknown Album/`
    Apple,
}

/// Apple 风格的相对路径（不含扫描根）。歌手和专辑都没有时返回 `None`。
fn apple_rel(info: &tags::FileInfo, file: &Path) -> Option<PathBuf> {
    let non_empty = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
    let album = non_empty(&info.album);
    let artist = non_empty(&info.album_artist).or_else(|| non_empty(&info.artist));
    if album.is_none() && artist.is_none() {
        return None;
    }
    let artist_dir = if info.compilation {
        "Compilations".to_string()
    } else {
        sanitize_filename(artist.as_deref().unwrap_or("Unknown Artist"))
    };
    let album_dir = sanitize_filename(album.as_deref().unwrap_or("Unknown Album"));
    let stem = info.title.clone().unwrap_or_else(|| {
        file.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let multi_disc = info.discs.is_some_and(|n| n > 1) || info.disc.is_some_and(|n| n > 1);
    let prefix = match (info.track, info.disc) {
        (Some(t), Some(d)) if multi_disc => format!("{d}-{t:02} "),
        (Some(t), _) => format!("{t:02} "),
        _ => String::new(),
    };
    let mut name = sanitize_filename(&format!("{prefix}{stem}"));
    if let Some(ext) = file.extension() {
        name.push('.');
        name.push_str(&ext.to_string_lossy());
    }
    Some(PathBuf::from(artist_dir).join(album_dir).join(name))
}

/// 单个文件归类后的去向。
#[derive(Debug, Clone)]
pub enum Entry {
    /// 要移动到 `to`
    Move { from: PathBuf, to: PathBuf },
    /// 已经在目标子文件夹里，不用动
    AlreadyIn { path: PathBuf },
    /// 没有专辑标签，不知道归到哪
    NoAlbum { path: PathBuf },
    /// 目标路径已被占用（已有其他文件，或本次批量里另一个文件也要去那），不覆盖
    Conflict { from: PathBuf, to: PathBuf },
    /// 无法解析音频文件
    Broken { path: PathBuf },
}

impl Entry {
    pub fn source(&self) -> &Path {
        match self {
            Entry::Move { from, .. } | Entry::Conflict { from, .. } => from,
            Entry::AlreadyIn { path } | Entry::NoAlbum { path } | Entry::Broken { path } => path,
        }
    }
}

fn target_for(root: &Path, file: &Path, layout: Layout) -> Entry {
    let (info, _) = match tags::read_audio(file) {
        Ok(v) => v,
        Err(_) => {
            return Entry::Broken {
                path: file.to_path_buf(),
            };
        }
    };
    let rel = match layout {
        Layout::Apple => apple_rel(&info, file),
        Layout::Album => info
            .album
            .as_ref()
            .filter(|a| !a.trim().is_empty())
            .map(|album| {
                let dir = album_dir(info.artist.as_deref().unwrap_or_default(), album);
                let name = file.file_name().expect("来自文件列表，必有文件名");
                PathBuf::from(dir).join(name)
            }),
    };
    let Some(rel) = rel else {
        return Entry::NoAlbum {
            path: file.to_path_buf(),
        };
    };
    let to = root.join(rel);
    if to == file {
        Entry::AlreadyIn {
            path: file.to_path_buf(),
        }
    } else {
        Entry::Move {
            from: file.to_path_buf(),
            to,
        }
    }
}

/// 批量规划：(扫描根, 文件) → 去向，与输入同序。
/// 同一目标只让先出现的文件拿到，目标已经存在（属于其他文件）的也算冲突，不覆盖。
pub fn plan(pairs: Vec<(PathBuf, PathBuf)>, layout: Layout) -> Vec<Entry> {
    let mut entries: Vec<Entry> = pairs
        .iter()
        .map(|(root, file)| target_for(root, file, layout))
        .collect();
    let targets: Vec<PathBuf> = entries
        .iter()
        .map(|e| match e {
            Entry::Move { to, .. } => to.clone(),
            _ => PathBuf::new(),
        })
        .collect();
    let claimed = upgrade::claim_targets(&targets);
    for (e, first) in entries.iter_mut().zip(claimed) {
        let Entry::Move { to, .. } = e else { continue };
        if first && !to.exists() {
            continue;
        }
        let Entry::Move { from, to } = std::mem::replace(
            e,
            Entry::Broken {
                path: PathBuf::new(),
            },
        ) else {
            unreachable!()
        };
        *e = Entry::Conflict { from, to };
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn dir_name_with_and_without_artist() {
        assert_eq!(album_dir("周杰伦", "十一月的萧邦"), "周杰伦 - 十一月的萧邦");
        assert_eq!(album_dir("", "十一月的萧邦"), "十一月的萧邦");
        assert_eq!(album_dir("A/B", "C?"), "A_B - C_");
    }

    fn info() -> tags::FileInfo {
        tags::FileInfo {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            ..Default::default()
        }
    }

    #[test]
    fn apple_basic_and_disc_prefix() {
        let f = p("/m/x.flac");
        let mut i = info();
        i.track = Some(3);
        assert_eq!(apple_rel(&i, &f), Some(p("周杰伦/叶惠美/03 晴天.flac")));
        i.disc = Some(1);
        i.discs = Some(2);
        assert_eq!(apple_rel(&i, &f), Some(p("周杰伦/叶惠美/1-03 晴天.flac")));
    }

    #[test]
    fn apple_album_artist_compilation_and_unknown() {
        let f = p("/m/原名.mp3");
        let mut i = info();
        i.album_artist = Some("Various".into());
        assert_eq!(apple_rel(&i, &f), Some(p("Various/叶惠美/晴天.mp3")));
        i.compilation = true;
        assert_eq!(apple_rel(&i, &f), Some(p("Compilations/叶惠美/晴天.mp3")));
        i.compilation = false;
        i.album = None;
        i.title = None;
        assert_eq!(apple_rel(&i, &f), Some(p("Various/Unknown Album/原名.mp3")));
        assert_eq!(apple_rel(&tags::FileInfo::default(), &f), None);
    }

    /// 最小合法 FLAC + VORBIS_COMMENT（只带 ALBUM 字段）。
    fn flac_with_album(album: &str) -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x00, 0x00, 0x00, 0x22]); // not-last, type=0 STREAMINFO, len=34
        v.extend([0x10, 0x00, 0x10, 0x00]);
        v.extend([0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        v.extend([0x0A, 0xC4, 0x42, 0xF0, 0x00, 0x00, 0x00, 0x00]);
        v.extend([0u8; 16]); // MD5
        let comment = format!("ALBUM={album}");
        let mut body = Vec::new();
        body.extend(3u32.to_le_bytes());
        body.extend(b"uta");
        body.extend(1u32.to_le_bytes());
        body.extend((comment.len() as u32).to_le_bytes());
        body.extend(comment.as_bytes());
        let len = body.len() as u32;
        v.extend([0x84, (len >> 16) as u8, (len >> 8) as u8, len as u8]); // last, type=4
        v.extend(body);
        v
    }

    #[test]
    fn conflict_when_two_files_target_same_path() {
        let dir = std::env::temp_dir().join(format!("uta-organize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        // 两个不同目录下、同名、同专辑的文件 → 都想去 dir/十一月的萧邦/x.flac
        std::fs::write(dir.join("a/x.flac"), flac_with_album("十一月的萧邦")).unwrap();
        std::fs::write(dir.join("b/x.flac"), flac_with_album("十一月的萧邦")).unwrap();
        let pairs = vec![
            (dir.clone(), dir.join("a/x.flac")),
            (dir.clone(), dir.join("b/x.flac")),
        ];
        let entries = plan(pairs, Layout::Album);
        assert!(matches!(entries[0], Entry::Move { .. }));
        assert!(matches!(entries[1], Entry::Conflict { .. }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn already_in_target_folder_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("uta-organize-in-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("十一月的萧邦")).unwrap();
        let file = dir.join("十一月的萧邦/x.flac");
        std::fs::write(&file, flac_with_album("十一月的萧邦")).unwrap();
        assert!(matches!(
            target_for(&dir, &file, Layout::Album),
            Entry::AlreadyIn { .. }
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_album_tag_is_skipped() {
        assert!(matches!(
            target_for(&p("/m"), &p("/m/nope.flac"), Layout::Album),
            Entry::Broken { .. }
        ));
    }
}
