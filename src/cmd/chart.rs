//! `uta chart`：排行榜。

use anyhow::{Context, Result};
use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use inquire::{InquireError, Select};

use super::collection::{Pick, download_collection};
use crate::cli::Settings;
use crate::model::{self, Chart};
use crate::source::Sources;
use crate::ui::{interactive, source_flag};

pub fn print_charts(charts: &[Chart]) {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(["#", "分组", "榜单", "更新", "曲目数", "id"]);
    for (i, c) in charts.iter().enumerate() {
        table.add_row([
            (i + 1).to_string(),
            c.group.clone(),
            c.name.clone(),
            c.update.clone(),
            if c.count > 0 {
                c.count.to_string()
            } else {
                String::new()
            },
            c.id.clone(),
        ]);
    }
    println!("{table}");
}

pub async fn chart(
    sources: &Sources,
    query: Option<&str>,
    pick: Pick,
    settings: &Settings,
) -> Result<bool> {
    let kind = settings.source();
    let charts = sources.charts(kind).await?;
    let chart = match query {
        Some(q) => match model::find_chart(&charts, q) {
            Ok(c) => c,
            Err(cands) if cands.is_empty() => anyhow::bail!(
                "{}没有名为“{q}”的榜单（不带参数运行 `uta chart{}` 可列出全部）",
                kind.label(),
                source_flag(kind)
            ),
            Err(cands) => anyhow::bail!("“{q}”匹配到多个榜单：{}", cands.join("、")),
        },
        None => {
            if pick.json {
                println!("{}", serde_json::to_string_pretty(&charts)?);
                return Ok(true);
            }
            print_charts(&charts);
            if !interactive() {
                eprintln!(
                    "非交互环境，无法选择榜单。可用 `uta chart{} <榜单名或 id>`。",
                    source_flag(kind)
                );
                return Ok(true);
            }
            let labels: Vec<String> = charts
                .iter()
                .map(|c| format!("{}（{}，{}）", c.name, c.group, c.update))
                .collect();
            match Select::new("选择榜单：", labels)
                .with_page_size(15)
                .with_help_message("↑↓ 移动，输入可过滤，回车 确认，Esc 取消")
                .raw_prompt()
            {
                Ok(o) => &charts[o.index],
                Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => {
                    eprintln!("未选择榜单");
                    return Ok(true);
                }
                Err(e) => return Err(e).context("交互选择失败"),
            }
        }
    };
    let (name, songs) = sources.chart_songs(kind, &chart.id).await?;
    let update = if chart.update.is_empty() {
        String::new()
    } else {
        format!("，{}", chart.update)
    };
    eprintln!(
        "{}榜单《{name}》（{}{update}）共 {} 首",
        kind.label(),
        chart.id,
        songs.len()
    );
    if songs.is_empty() {
        anyhow::bail!("榜单为空");
    }
    // 两个音源都有「热歌榜」，目录名带上音源
    let subdir = format!("{} - {name}", kind.label());
    download_collection(sources, songs, &subdir, pick, false, settings).await
}
