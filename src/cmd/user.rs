//! `uta user`：用户的公开歌单。

use anyhow::{Context, Result};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use inquire::{InquireError, MultiSelect};

use super::collection::{Pick, download_playlist};
use super::download_each;
use crate::cli::Settings;
use crate::model;
use crate::source::{self, Sources};
use crate::ui::{interactive, source_flag};

pub fn print_user_playlists(lists: &[model::UserPlaylist]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "歌单", "曲目数", "类型", "id"]);
    for (i, p) in lists.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            p.name.clone(),
            p.count.to_string(),
            if p.subscribed { "收藏" } else { "创建" }.to_string(),
            p.id.clone(),
        ]);
    }
    println!("{table}");
}

/// 多选歌单（默认不选）；取消返回空。
pub fn choose_playlists(lists: &[model::UserPlaylist]) -> Result<Vec<usize>> {
    let labels: Vec<String> = lists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let sub = if p.subscribed { "，收藏" } else { "" };
            format!("{:>3}. {}（{} 首{sub}）", i + 1, p.name, p.count)
        })
        .collect();
    match MultiSelect::new("选择要下载的歌单：", labels)
        .with_page_size(15)
        .with_help_message("↑↓ 移动，空格 选择，→ 全选，← 全不选，输入可过滤，回车 确认，Esc 取消")
        .raw_prompt()
    {
        Ok(opts) => Ok(opts.into_iter().map(|o| o.index).collect()),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(vec![]),
        Err(e) => Err(e).context("交互选择失败"),
    }
}

pub async fn user(
    sources: &Sources,
    input: &str,
    created: bool,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = source::detect(input).unwrap_or(settings.source());
    let (uid, nick, mut lists) = sources.user_playlists(kind, input).await?;
    let total = lists.len();
    // 空歌单下载时会报错，直接不列
    lists.retain(|p| p.count > 0 && !(created && p.subscribed));
    if let Some(n) = pick.num {
        lists.truncate(n as usize);
    }
    if pick.json {
        println!("{}", serde_json::to_string_pretty(&lists)?);
        return Ok(true);
    }
    let who = match nick {
        Some(n) => format!("{n}（{uid}）"),
        None => uid,
    };
    if lists.is_empty() {
        anyhow::bail!(
            "{}用户 {who} 没有可下载的公开歌单（共 {total} 个，空歌单{}不列出）",
            kind.label(),
            if created { "与收藏的歌单" } else { "" }
        );
    }
    eprintln!(
        "{}用户 {who} 共 {total} 个公开歌单，列出 {} 个",
        kind.label(),
        lists.len()
    );
    print_user_playlists(&lists);
    let picked: Vec<usize> = if pick.yes {
        (0..lists.len()).collect()
    } else if !interactive() {
        eprintln!(
            "非交互环境，无法选择歌单。可加 -y 下载全部（可配合 -n / --created 缩小范围），或用 `uta playlist{} <id>` 下载单个。",
            source_flag(kind)
        );
        return Ok(true);
    } else {
        choose_playlists(&lists)?
    };
    if picked.is_empty() {
        eprintln!("未选择任何歌单");
        return Ok(true);
    }
    let picked: Vec<&model::UserPlaylist> = picked.into_iter().map(|i| &lists[i]).collect();
    let names: Vec<String> = picked.iter().map(|p| p.name.clone()).collect();
    let each = Pick {
        num: None,
        json: false,
        yes: true,
    };
    Ok(download_each(&names, ("个", "歌单"), |k| {
        let id = picked[k].id.clone();
        async move { download_playlist(sources, kind, &id, each, settings).await }
    })
    .await)
}
