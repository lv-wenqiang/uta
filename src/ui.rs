//! 终端界面：表格、交互选择、格式化。

use std::io::IsTerminal;
use std::path::Path;

use anyhow::{Context, Result};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use inquire::{InquireError, MultiSelect};

use crate::download::Item;
use crate::model::SourceKind;

pub fn fmt_duration(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub fn fmt_size(bytes: u64) -> String {
    if bytes == 0 {
        "未知".into()
    } else {
        format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// 打印结果表格；`start` 是第一行之前已列出的条数（加载下一页时编号接着往下）。
pub fn print_table(items: &[Item], start: usize) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header([
            "#", "歌名", "歌手", "专辑", "时长", "格式", "大小", "品质", "来源",
        ]);
    for (i, it) in items.iter().enumerate() {
        table.add_row([
            (start + i + 1).to_string(),
            it.song.title.clone(),
            it.song.singer_text(),
            it.song.album.clone(),
            fmt_duration(it.song.interval),
            it.resolved.probe.ext.clone(),
            fmt_size(it.resolved.probe.size),
            it.resolved.quality.clone(),
            source_text(it),
        ]);
    }
    println!("{table}");
}

/// 来源列：音源·接口；从其他音源补的链接标「补」。
pub fn source_text(it: &Item) -> String {
    match it.resolved.fallback {
        Some(k) => format!("{}·{}（补）", k.label(), it.resolved.via),
        None => format!("{}·{}", it.song.source.label(), it.resolved.via),
    }
}

pub fn select_label(i: usize, it: &Item) -> String {
    format!(
        "{:>2}. {} - {} 《{}》 [{} {} {}]",
        i + 1,
        it.song.title,
        it.song.singer_text(),
        it.song.album,
        it.resolved.probe.ext,
        fmt_size(it.resolved.probe.size),
        it.resolved.quality,
    )
}

/// 交互多选；返回选中的下标。用户取消时返回空。
pub fn choose(items: &[Item], all_selected: bool) -> Result<Vec<usize>> {
    let defaults: Vec<usize> = if all_selected {
        (0..items.len()).collect()
    } else {
        vec![]
    };
    multi_select(item_labels(items), &defaults)
}

/// 搜索结果的交互多选：`picked` 预先勾选；`more` 为 Some(N) 时末尾加一项「加载下一页」。
/// 返回 (选中的下标, 是否要加载下一页)。用户取消时返回空且不加载。
pub fn choose_paged(
    items: &[Item],
    picked: &[usize],
    more: Option<usize>,
) -> Result<(Vec<usize>, bool)> {
    let mut labels = item_labels(items);
    if let Some(n) = more {
        labels.push(format!("▶ 加载下一页（每个音源再取 {n} 条）"));
    }
    let mut chosen = multi_select(labels, picked)?;
    let load_more = more.is_some() && chosen.last() == Some(&items.len());
    if load_more {
        chosen.pop();
    }
    Ok((chosen, load_more))
}

pub fn item_labels(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .map(|(i, it)| select_label(i, it))
        .collect()
}

/// 返回选中的下标（升序）；用户取消时返回空。
pub fn multi_select(labels: Vec<String>, defaults: &[usize]) -> Result<Vec<usize>> {
    let picked = MultiSelect::new("选择要下载的歌曲：", labels)
        .with_page_size(15)
        .with_default(defaults)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt();
    match picked {
        Ok(opts) => {
            let mut idx: Vec<usize> = opts.into_iter().map(|o| o.index).collect();
            idx.sort_unstable();
            Ok(idx)
        }
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

pub fn display_dir(p: &Path) -> String {
    let full = std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .display()
        .to_string();
    // Windows 的 canonicalize 返回 `\\?\C:\...` 形式，展示时去掉前缀
    strip_verbatim(&full).to_string()
}

pub fn strip_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\UNC\")
        .map_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(s), |_| s)
}

pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// 提示命令里的音源参数（默认音源 QQ 不需要写）。
pub fn source_flag(kind: SourceKind) -> String {
    match kind {
        SourceKind::Qq => String::new(),
        k => format!(" -s {k}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_sizes() {
        assert_eq!(fmt_duration(226), "3:46");
        assert_eq!(fmt_duration(5), "0:05");
        assert_eq!(fmt_size(0), "未知");
        assert_eq!(fmt_size(26_691_277), "25.45 MB");
    }

    #[test]
    fn verbatim_prefix() {
        assert_eq!(strip_verbatim(r"\\?\C:\Users\a\Music"), r"C:\Users\a\Music");
        // UNC 路径去掉前缀后语义会变，保持原样
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share"), r"\\?\UNC\srv\share");
        assert_eq!(strip_verbatim("/home/a/Music"), "/home/a/Music");
    }
}
