//! `uta user`：用户的公开歌单。

use anyhow::Result;

use super::collection::{Pick, download_playlist};
use super::download_each;
use crate::cli::Settings;
use crate::model::{UserPlaylist, UserPlaylists};
use crate::source::Sources;
use crate::ui;

fn print_user_playlists(lists: &[UserPlaylist]) {
    ui::print_rows(
        &["歌单", "曲目数", "类型", "id"],
        0,
        lists.iter().map(|p| {
            [
                p.name.clone(),
                p.count.to_string(),
                if p.subscribed { "收藏" } else { "创建" }.to_string(),
                p.id.clone(),
            ]
        }),
    );
}

fn playlist_labels(lists: &[UserPlaylist]) -> Vec<String> {
    lists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let sub = if p.subscribed { "，收藏" } else { "" };
            format!("{:>3}. {}（{} 首{sub}）", i + 1, p.name, p.count)
        })
        .collect()
}

pub async fn user(
    sources: &Sources,
    input: &str,
    created: bool,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = settings.source_for(input);
    let UserPlaylists {
        uid,
        nick,
        mut lists,
    } = sources.user_playlists(kind, input).await?;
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
    let hint = format!(
        "非交互环境，无法选择歌单。可加 -y 下载全部（可配合 -n / --created 缩小范围），或用 `uta playlist{} <id>` 下载单个。",
        ui::source_flag(kind)
    );
    let Some(picked) = ui::choose_collections(
        pick.yes,
        "选择要下载的歌单：",
        playlist_labels(&lists),
        &hint,
    )?
    else {
        return Ok(true);
    };
    let picked: Vec<&UserPlaylist> = picked.into_iter().map(|i| &lists[i]).collect();
    let names: Vec<String> = picked.iter().map(|p| p.name.clone()).collect();
    Ok(download_each(&names, ("个", "歌单"), |k| {
        let id = picked[k].id.clone();
        async move { download_playlist(sources, kind, &id, Pick::ALL, settings).await }
    })
    .await)
}
