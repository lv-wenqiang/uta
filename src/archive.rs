//! 下载存档：记录下载过的 `音源 id`，下次直接跳过（类似 yt-dlp 的 `--download-archive`）。
//!
//! 文件每行一条，如 `qq 0039MnYb0qxYhV`、`netease 1481929839`；空行与 `#` 开头的行忽略。
//! 每下完一首立即追加一行，中途中断也不会丢已有记录。

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};

use crate::model::{Song, SourceKind};

type Key = (SourceKind, String);

#[derive(Debug)]
pub struct Archive {
    path: PathBuf,
    seen: Mutex<HashSet<Key>>,
}

/// 解析一行；无法识别的行返回 None。
pub fn parse_line(line: &str) -> Option<Key> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (kind, id) = line.split_once(char::is_whitespace)?;
    let kind = match kind {
        "qq" => SourceKind::Qq,
        "netease" | "163" => SourceKind::Netease,
        "migu" => SourceKind::Migu,
        _ => return None,
    };
    let id = id.trim();
    (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| (kind, id.to_string()))
}

fn key(song: &Song) -> Key {
    (song.source, song.id.clone())
}

impl Archive {
    /// 读取存档；文件不存在视为空存档（第一次写入时创建）。
    pub fn load(path: &Path) -> Result<Archive> {
        let seen = match std::fs::read_to_string(path) {
            Ok(text) => text.lines().filter_map(parse_line).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
            Err(e) => {
                return Err(e).with_context(|| format!("无法读取下载存档 {}", path.display()));
            }
        };
        Ok(Archive {
            path: path.to_path_buf(),
            seen: Mutex::new(seen),
        })
    }

    pub fn contains(&self, song: &Song) -> bool {
        self.seen.lock().expect("存档锁").contains(&key(song))
    }

    /// 记录一首（已有则不重复写）。
    pub fn record(&self, song: &Song) -> Result<()> {
        let mut seen = self.seen.lock().expect("存档锁");
        if seen.contains(&key(song)) {
            return Ok(());
        }
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("无法写入下载存档 {}", self.path.display()))?;
        writeln!(f, "{} {}", song.source, song.id)?;
        seen.insert(key(song));
        Ok(())
    }

    /// 去掉存档里已有的歌，返回 (剩下的, 跳过的)。
    pub fn filter(&self, songs: Vec<Song>) -> (Vec<Song>, Vec<Song>) {
        songs.into_iter().partition(|s| !self.contains(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(source: SourceKind, id: &str) -> Song {
        Song {
            source,
            id: id.into(),
            ..Song::default()
        }
    }

    #[test]
    fn lines() {
        assert_eq!(
            parse_line("qq 0039MnYb0qxYhV"),
            Some((SourceKind::Qq, "0039MnYb0qxYhV".into()))
        );
        assert_eq!(
            parse_line("  netease\t1481929839 "),
            Some((SourceKind::Netease, "1481929839".into()))
        );
        assert_eq!(parse_line("163 1"), Some((SourceKind::Netease, "1".into())));
        assert_eq!(
            parse_line("migu 600902000006889222_60054701958"),
            Some((SourceKind::Migu, "600902000006889222_60054701958".into()))
        );
        for bad in ["", "# qq x", "qq", "kugou 1", "qq a b"] {
            assert_eq!(parse_line(bad), None, "{bad}");
        }
    }

    #[test]
    fn record_and_reload() {
        let dir = std::env::temp_dir().join(format!("uta-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("archive.txt");
        let a = Archive::load(&path).unwrap();
        let s1 = song(SourceKind::Qq, "m1");
        let s2 = song(SourceKind::Netease, "m1");
        assert!(!a.contains(&s1));
        a.record(&s1).unwrap();
        a.record(&s1).unwrap();
        a.record(&s2).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "qq m1\nnetease m1\n"
        );
        let b = Archive::load(&path).unwrap();
        let (kept, skipped) = b.filter(vec![s1, song(SourceKind::Qq, "m2"), s2]);
        assert_eq!(skipped.len(), 2);
        assert_eq!(skipped[1].source, SourceKind::Netease);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "m2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
