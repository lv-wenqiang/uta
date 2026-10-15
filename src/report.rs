//! `--report`：下载汇总 JSON（成功 / 跳过 / 失败 / 解析不到 / 存档跳过），供脚本使用。
//!
//! 进程级收集器：各流程只调用 `record_*`，未安装时为空操作；`main` 结束时 `finish` 写出一次。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::download::{Item, Outcome};
use crate::model::Song;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Downloaded,
    /// 目标文件已存在
    Skipped,
    Failed,
    /// 拿不到（符合要求的）直链
    Unresolved,
    /// 在下载存档中，未处理
    Archived,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub status: Status,
    pub source: String,
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// 跨音源补链时链接所属的音源
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// upgrade：原文件移到的位置
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

impl Entry {
    pub fn from_song(status: Status, song: &Song, error: Option<String>) -> Entry {
        Entry {
            status,
            source: song.source.to_string(),
            id: song.id.clone(),
            title: song.title.clone(),
            artist: song.singer_text(),
            album: song.album.clone(),
            path: None,
            quality: None,
            ext: None,
            size: None,
            fallback: None,
            error,
            replaced: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub ok: usize,
    pub skipped: usize,
    pub failed: usize,
    pub unresolved: usize,
    pub archived: usize,
    pub items: Vec<Entry>,
}

#[derive(Default)]
pub struct Report {
    entries: Mutex<Vec<Entry>>,
}

impl Report {
    pub fn push(&self, e: Entry) {
        self.entries.lock().expect("报告锁").push(e);
    }

    /// 给最近一条路径为 `path` 的记录补上原文件去向。
    pub fn set_replaced(&self, path: &Path, replaced: &Path) {
        let p = path.display().to_string();
        let mut es = self.entries.lock().expect("报告锁");
        if let Some(e) = es
            .iter_mut()
            .rev()
            .find(|e| e.path.as_deref() == Some(p.as_str()))
        {
            e.replaced = Some(replaced.display().to_string());
        }
    }

    pub fn summary(&self) -> Summary {
        let items = self.entries.lock().expect("报告锁").clone();
        let count = |s| items.iter().filter(|e| e.status == s).count();
        Summary {
            ok: count(Status::Downloaded),
            skipped: count(Status::Skipped),
            failed: count(Status::Failed),
            unresolved: count(Status::Unresolved),
            archived: count(Status::Archived),
            items,
        }
    }
}

static GLOBAL: OnceLock<(PathBuf, Report)> = OnceLock::new();

/// 安装报告（一次运行只安装一次）；`-` 写到标准输出。
pub fn install(path: PathBuf) {
    let _ = GLOBAL.set((path, Report::default()));
}

fn is_stdout(path: &Path) -> bool {
    path.as_os_str() == "-"
}

/// 报告写到标准输出：表格等原本打到 stdout 的内容要改打到 stderr，免得混进 JSON。
pub fn to_stdout() -> bool {
    GLOBAL.get().is_some_and(|(p, _)| is_stdout(p))
}

fn current() -> Option<&'static Report> {
    GLOBAL.get().map(|(_, r)| r)
}

pub fn record_song(status: Status, song: &Song, error: Option<String>) {
    if let Some(r) = current() {
        r.push(Entry::from_song(status, song, error));
    }
}

pub fn record_outcome(item: &Item, path: &Path, outcome: &Outcome) {
    let Some(r) = current() else { return };
    let (status, error) = match outcome {
        Outcome::Downloaded { .. } => (Status::Downloaded, None),
        Outcome::Skipped => (Status::Skipped, None),
        Outcome::Failed(e) => (Status::Failed, Some(format!("{e:#}"))),
    };
    let res = &item.resolved;
    let mut e = Entry::from_song(status, &item.song, error);
    e.path = Some(path.display().to_string());
    e.quality = Some(res.quality.clone());
    e.ext = Some(res.probe.ext.clone());
    e.size = (res.probe.size > 0).then_some(res.probe.size);
    e.fallback = res.fallback.map(|k| k.to_string());
    r.push(e);
}

#[allow(dead_code)] // Task 4（upgrade）使用
pub fn set_replaced(path: &Path, replaced: &Path) {
    if let Some(r) = current() {
        r.set_replaced(path, replaced);
    }
}

/// 写出报告；未安装时什么也不做。
pub fn finish() -> Result<()> {
    let Some((path, r)) = GLOBAL.get() else {
        return Ok(());
    };
    let json = serde_json::to_string_pretty(&r.summary())?;
    if is_stdout(path) {
        println!("{json}");
    } else {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("无法创建目录 {}", dir.display()))?;
        }
        std::fs::write(path, json + "\n")
            .with_context(|| format!("无法写入汇总 {}", path.display()))?;
        eprintln!("汇总已写入 {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;

    fn song() -> Song {
        Song {
            source: SourceKind::Qq,
            id: "m1".into(),
            title: "晴天".into(),
            singers: vec!["周杰伦".into()],
            ..Song::default()
        }
    }

    #[test]
    fn dash_means_stdout() {
        assert!(is_stdout(Path::new("-")));
        assert!(!is_stdout(Path::new("./-")));
        assert!(!is_stdout(Path::new("r.json")));
    }

    #[test]
    fn summary_counts_and_omits_empty_fields() {
        let r = Report::default();
        r.push(Entry::from_song(Status::Archived, &song(), None));
        r.push(Entry::from_song(
            Status::Unresolved,
            &song(),
            Some("无可用直链".into()),
        ));
        let mut e = Entry::from_song(Status::Downloaded, &song(), None);
        e.path = Some("/m/晴天 - 周杰伦.flac".into());
        r.push(e);
        r.set_replaced(
            Path::new("/m/晴天 - 周杰伦.flac"),
            Path::new("/m/.uta-replaced/晴天 - 周杰伦.mp3"),
        );
        let v: serde_json::Value = serde_json::to_value(r.summary()).unwrap();
        assert_eq!(
            (
                v["ok"].as_u64(),
                v["archived"].as_u64(),
                v["unresolved"].as_u64()
            ),
            (Some(1), Some(1), Some(1))
        );
        assert_eq!(v["failed"].as_u64(), Some(0));
        let first = &v["items"][0];
        assert_eq!(first["status"], "archived");
        assert_eq!(first["source"], "qq");
        assert!(first.get("error").is_none() && first.get("path").is_none());
        assert!(first.get("album").is_none());
        assert_eq!(v["items"][1]["error"], "无可用直链");
        assert_eq!(
            v["items"][2]["replaced"],
            "/m/.uta-replaced/晴天 - 周杰伦.mp3"
        );
        assert_eq!(v["items"][2]["artist"], "周杰伦");
    }
}
