//! `uta sync`：按配置文件里的 `[[sync]]` 增量同步歌单、榜单、专辑、歌手热门歌曲、用户歌单。
//!
//! 每条订阅等同于对应命令加 `-y`；必须使用下载存档，下过的歌不再下载。

use std::sync::Arc;

use anyhow::Result;

use super::collection::download_playlist;
use super::{AlbumArgs, ArtistArgs, Pick, album, artist, chart, download_each, user};
use crate::archive::Archive;
use crate::cli::Settings;
use crate::config::{Defaults, SyncEntry, SyncKind, expand_home};
use crate::model::AlbumOrder;
use crate::source::Sources;
use crate::ui;

const EXAMPLE: &str = r#"[[sync]]
name = "我喜欢"        # 可选，uta sync 我喜欢 只同步这一条
kind = "playlist"     # playlist | chart | album | artist-top | user
target = "https://y.qq.com/n/ryqq/playlist/7039749142"
# source = "163"      # 可选；链接能自动识别
# output = "~/Music"  # 可选；默认 [defaults] output
# num = 50            # 可选；前 N 首"#;

/// 按名字或序号（从 1 开始）选择；不写为全部。保序去重。
pub fn select(entries: &[SyncEntry], wanted: &[String]) -> Result<Vec<usize>> {
    if wanted.is_empty() {
        return Ok((0..entries.len()).collect());
    }
    let mut out = Vec::new();
    for w in wanted {
        let i = entries
            .iter()
            .position(|e| e.name.as_deref() == Some(w.as_str()))
            .or_else(|| {
                w.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=entries.len()).contains(n))
                    .map(|n| n - 1)
            })
            .ok_or_else(|| anyhow::anyhow!("没有名为“{w}”的订阅（uta sync --list 查看）"))?;
        if !out.contains(&i) {
            out.push(i);
        }
    }
    Ok(out)
}

fn kind_label(k: SyncKind) -> &'static str {
    match k {
        SyncKind::Playlist => "歌单",
        SyncKind::Chart => "榜单",
        SyncKind::Album => "专辑",
        SyncKind::ArtistTop => "歌手热门",
        SyncKind::User => "用户歌单",
    }
}

fn print_list(entries: &[SyncEntry], defaults: &Defaults) {
    ui::print_rows(
        &["名字", "类型", "音源", "目标", "输出目录"],
        0,
        entries.iter().map(|e| {
            [
                e.name.clone().unwrap_or_default(),
                kind_label(e.kind).to_string(),
                e.source.map(|k| k.label().to_string()).unwrap_or_default(),
                e.target.clone(),
                e.output
                    .clone()
                    .or_else(|| defaults.output.clone())
                    .unwrap_or_else(|| ".".into()),
            ]
        }),
    );
}

/// 一条订阅用的设置：音源、输出目录按条目覆盖。
fn entry_settings(base: &Settings, e: &SyncEntry) -> Settings {
    let mut s = base.clone();
    if let Some(k) = e.source {
        s.sources = vec![k];
    }
    if let Some(o) = &e.output {
        s.output = expand_home(o);
    }
    s
}

async fn run_one(sources: &Sources, e: &SyncEntry, s: &Settings) -> Result<bool> {
    let pick = Pick {
        num: e.num,
        json: false,
        yes: true,
    };
    match e.kind {
        // 订阅只认链接 / ID，不走关键词搜索
        SyncKind::Playlist => {
            download_playlist(sources, s.source_for(&e.target), &e.target, pick, s).await
        }
        SyncKind::Chart => chart(sources, Some(&e.target), pick, s).await,
        SyncKind::Album => {
            album(
                sources,
                AlbumArgs {
                    query: Some(&e.target),
                    mid: None,
                    num: e.num,
                    json: false,
                    yes: true,
                    fill: None,
                },
                s,
            )
            .await
        }
        SyncKind::User => user(sources, &e.target, false, pick, s).await,
        SyncKind::ArtistTop => {
            let args = ArtistArgs {
                query: Some(&e.target),
                mid: None,
                kinds: &[],
                order: AlbumOrder::New,
                num: None,
                top: Some(e.num.unwrap_or(50)),
                json: false,
                yes: true,
            };
            artist(sources, args, s).await
        }
    }
}

pub async fn sync(
    sources: &Sources,
    entries: &[SyncEntry],
    only: &[String],
    list: bool,
    mut base: Settings,
    defaults: &Defaults,
) -> Result<bool> {
    if entries.is_empty() {
        eprintln!("配置文件里没有订阅。在 config.toml 中添加，例如：\n\n{EXAMPLE}\n");
        return Ok(false);
    }
    if list {
        print_list(entries, defaults);
        return Ok(true);
    }
    if base.archive.is_none() {
        let path = dirs::data_dir()
            .map(|d| d.join("uta").join("archive.txt"))
            .ok_or_else(|| anyhow::anyhow!("找不到数据目录，请在配置中设置 [defaults] archive"))?;
        eprintln!(
            "sync 需要下载存档；未配置 [defaults] archive，使用 {}",
            path.display()
        );
        base.archive = Some(Arc::new(Archive::load(&path)?));
    }
    let picked = select(entries, only)?;
    let names: Vec<String> = picked.iter().map(|&i| entries[i].label()).collect();
    download_each(&names, ("条", "订阅"), |k| {
        let e = &entries[picked[k]];
        let s = entry_settings(&base, e);
        async move { run_one(sources, e, &s).await }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SyncKind;

    #[test]
    fn selection() {
        let e = |name: Option<&str>, target: &str| SyncEntry {
            name: name.map(Into::into),
            kind: SyncKind::Playlist,
            target: target.into(),
            source: None,
            output: None,
            num: None,
        };
        let entries = vec![e(Some("日推"), "1"), e(None, "2"), e(Some("榜"), "3")];
        assert_eq!(select(&entries, &[]).unwrap(), vec![0, 1, 2]);
        assert_eq!(
            select(&entries, &["榜".into(), "1".into()]).unwrap(),
            vec![2, 0]
        );
        assert_eq!(
            select(&entries, &["2".into(), "2".into()]).unwrap(),
            vec![1]
        );
        assert!(select(&entries, &["9".into()]).is_err());
        assert!(select(&entries, &["0".into()]).is_err());
        assert!(select(&entries, &["不存在".into()]).is_err());
    }
}
