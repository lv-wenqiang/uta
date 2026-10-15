//! `uta chart`：排行榜。

use anyhow::Result;

use super::collection::{Pick, download_collection};
use crate::cli::Settings;
use crate::model::{self, Chart, Playlist};
use crate::source::Sources;
use crate::ui::{self, interactive, source_flag};

fn print_charts(charts: &[Chart]) {
    ui::print_rows(
        &["分组", "榜单", "更新", "曲目数", "id"],
        0,
        charts.iter().map(|c| {
            let count = if c.count > 0 {
                c.count.to_string()
            } else {
                String::new()
            };
            [
                c.group.clone(),
                c.name.clone(),
                c.update.clone(),
                count,
                c.id.clone(),
            ]
        }),
    );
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
            // -y（以及 sync）：取第一个
            Err(cands) if pick.yes => {
                let first = charts
                    .iter()
                    .find(|c| c.name == cands[0])
                    .expect("候选来自榜单列表");
                eprintln!(
                    "“{q}”匹配到多个榜单（{}），使用第一个：{}",
                    cands.join("、"),
                    first.name
                );
                first
            }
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
            match ui::select_one("选择榜单：", labels)? {
                Some(i) => &charts[i],
                None => {
                    eprintln!("未选择榜单");
                    return Ok(true);
                }
            }
        }
    };
    let Playlist { name, songs, .. } = sources.chart_songs(kind, &chart.id).await?;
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
