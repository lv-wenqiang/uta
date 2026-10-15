//! `uta upgrade` 的纯逻辑：哪些文件可升级、新文件放哪、原文件移到哪。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::retag;

/// 原文件的备份目录（位于扫描根目录下）。
pub const REPLACED_DIR: &str = ".uta-replaced";
/// 只升级这些有损格式。
const LOSSY: &[&str] = &["mp3", "m4a", "ogg"];

fn ext_lower(p: &Path) -> Option<String> {
    p.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

pub fn is_lossy(p: &Path) -> bool {
    ext_lower(p).is_some_and(|e| LOSSY.contains(&e.as_str()))
}

/// 同目录同主名换扩展名；与原扩展名相同（不算升级，且会覆盖原文件）时返回 None。
pub fn target_path(path: &Path, ext: &str) -> Option<PathBuf> {
    if ext_lower(path).as_deref() == Some(ext.to_ascii_lowercase().as_str()) {
        return None;
    }
    Some(path.with_extension(ext))
}

/// `<root>/.uta-replaced/<相对路径>`；已存在时在主名后加 ` (1)`、` (2)`…
pub fn backup_path(root: &Path, file: &Path) -> PathBuf {
    let rel = file
        .strip_prefix(root)
        .unwrap_or_else(|_| Path::new(file.file_name().unwrap_or_default()));
    let base = root.join(REPLACED_DIR).join(rel);
    if !base.exists() {
        return base;
    }
    let stem = base
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = base
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| base.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("总能找到不存在的文件名")
}

/// 多个原文件升级到同一目标（如 `a.mp3` 与 `a.m4a` → `a.flac`）时只让第一个下载：
/// 返回每项是否拿到了目标（大小写不敏感，与 `download::plan_paths` 一致）。
pub fn claim_targets(targets: &[PathBuf]) -> Vec<bool> {
    let mut seen = HashSet::new();
    targets
        .iter()
        .map(|t| seen.insert(t.display().to_string().to_lowercase()))
        .collect()
}

/// 展开输入为 (扫描根, 文件)：目录的根是它自己，单个文件的根是所在目录；
/// 只保留有损文件，同一文件只取第一次出现。
pub fn with_roots(inputs: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for input in inputs {
        let root = if input.is_dir() {
            input.clone()
        } else {
            input.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        for f in retag::collect_files(std::slice::from_ref(input))? {
            if is_lossy(&f) && seen.insert(retag::same_file_key(&f)) {
                out.push((root.clone(), f));
            }
        }
    }
    Ok(out)
}

/// 移动文件（自动创建目录）；跨文件系统时复制后删除。
pub fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("无法创建目录 {}", dir.display()))?;
    }
    if std::fs::rename(from, to).is_err() {
        std::fs::copy(from, to)
            .with_context(|| format!("无法复制 {} 到 {}", from.display(), to.display()))?;
        std::fs::remove_file(from).with_context(|| format!("无法删除 {}", from.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("uta-upgrade-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lossy_extensions() {
        assert!(is_lossy(Path::new("a.mp3")));
        assert!(is_lossy(Path::new("a.M4A")));
        assert!(is_lossy(Path::new("a.ogg")));
        assert!(!is_lossy(Path::new("a.flac")));
        assert!(!is_lossy(Path::new("mp3")));
    }

    #[test]
    fn target_path_changes_extension() {
        assert_eq!(
            target_path(Path::new("/m/晴天 - 周杰伦.mp3"), "flac"),
            Some(PathBuf::from("/m/晴天 - 周杰伦.flac"))
        );
        assert_eq!(
            target_path(Path::new("/m/1.0 - x.mp3"), "flac"),
            Some(PathBuf::from("/m/1.0 - x.flac"))
        );
    }

    #[test]
    fn target_path_same_ext() {
        assert_eq!(target_path(Path::new("/m/a.m4a"), "m4a"), None);
        assert_eq!(target_path(Path::new("/m/a.MP3"), "mp3"), None);
    }

    #[test]
    fn backup_keeps_relative_path_and_dedupes() {
        let root = tmpdir("backup");
        let file = root.join("a/b/x.mp3");
        let b1 = backup_path(&root, &file);
        assert_eq!(b1, root.join(".uta-replaced/a/b/x.mp3"));
        std::fs::create_dir_all(b1.parent().unwrap()).unwrap();
        std::fs::write(&b1, b"").unwrap();
        assert_eq!(
            backup_path(&root, &file),
            root.join(".uta-replaced/a/b/x (1).mp3")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn roots_for_dirs_and_files() {
        let root = tmpdir("roots");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join(".uta-replaced")).unwrap();
        for f in ["a.mp3", "sub/b.ogg", "c.flac", ".uta-replaced/old.mp3"] {
            std::fs::write(root.join(f), b"").unwrap();
        }
        let got = with_roots(&[root.clone(), root.join("sub/b.ogg")]).unwrap();
        assert_eq!(
            got,
            vec![
                (root.clone(), root.join("a.mp3")),
                (root.clone(), root.join("sub/b.ogg"))
            ]
        );
        let single = with_roots(&[root.join("sub/b.ogg")]).unwrap();
        assert_eq!(single, vec![(root.join("sub"), root.join("sub/b.ogg"))]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn colliding_targets_only_first_wins() {
        let t = |s: &str| PathBuf::from(s);
        assert_eq!(
            claim_targets(&[
                t("/m/a.flac"),
                t("/m/A.FLAC"),
                t("/m/b.flac"),
                t("/m/a.flac")
            ]),
            [true, false, true, false]
        );
    }

    #[test]
    fn same_file_two_spellings_once() {
        let root = tmpdir("spell");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.mp3"), b"").unwrap();
        let got = with_roots(&[root.clone(), root.join("sub/../sub/a.mp3")]).unwrap();
        assert_eq!(got.len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn move_file_creates_dirs() {
        let root = tmpdir("move");
        std::fs::write(root.join("x.mp3"), b"1").unwrap();
        move_file(&root.join("x.mp3"), &root.join(".uta-replaced/d/x.mp3")).unwrap();
        assert!(!root.join("x.mp3").exists());
        assert_eq!(
            std::fs::read(root.join(".uta-replaced/d/x.mp3")).unwrap(),
            b"1"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
