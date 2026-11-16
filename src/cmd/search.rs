//! `uta search`：多音源搜索、分页、交互多选。

use std::collections::HashSet;

use anyhow::Result;

use super::{download_and_report, resolve_all};
use crate::cli::Settings;
use crate::download::Item;
use crate::merge;
use crate::model::{Song, SourceKind};
use crate::source::Sources;
use crate::ui::{choose_paged, interactive, print_items};

/// 一次搜索的固定参数。
pub struct SearchQuery<'a> {
    keyword: &'a str,
    /// 每页条数（每个音源各取这么多）
    num: usize,
    /// 多音源时合并同一首歌
    merge: bool,
    /// Some(true) 只要现场版，Some(false) 排除现场版
    live: Option<bool>,
    settings: &'a Settings,
}

/// 一页搜索结果。
pub struct SearchPage {
    items: Vec<Item>,
    /// 这一页搜到的新歌数（解析、过滤之前）
    found: usize,
    /// 是否可能还有下一页：有音源这一页搜到了新歌
    more: bool,
}

/// 各音源并发搜索第 `page` 页，去掉之前出现过的歌（`seen` 搜到过的、`kept` 已列出的），
/// 解析直链并跨音源合并。某个音源失败只提示，全部失败才返回错误。
pub async fn search_page(
    sources: &Sources,
    q: &SearchQuery<'_>,
    page: usize,
    seen: &mut HashSet<(SourceKind, String)>,
    kept: &[Song],
) -> Result<SearchPage> {
    let kinds = &q.settings.sources;
    let multi = kinds.len() > 1;
    let offset = (page - 1) * q.num;
    let results = futures::future::join_all(
        kinds
            .iter()
            .map(|&k| sources.search(k, q.keyword, offset, q.num)),
    )
    .await;
    let mut lists = Vec::new();
    let mut counts = Vec::new();
    let mut last_err = None;
    // 过滤前就记下这一页有没有新歌，否则整页被滤光会误判成「没有下一页」
    let mut more = false;
    for (&k, r) in kinds.iter().zip(results) {
        match r {
            Ok(v) => {
                let mut v = merge::unseen_songs(v, seen, kept, multi && q.merge);
                more |= !v.is_empty();
                if let Some(want) = q.live {
                    // 先记入 seen 再过滤，翻页才不会重复取到被滤掉的歌
                    seen.extend(v.iter().map(|s| (s.source, s.id.clone())));
                    v.retain(|s| s.is_live() == want);
                }
                counts.push(format!("{} {}", k.label(), v.len()));
                lists.push(v);
            }
            Err(e) if multi => {
                eprintln!("✘ {}搜索失败：{e:#}", k.label());
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    if let (true, Some(e)) = (lists.is_empty(), last_err) {
        return Err(e);
    }
    let songs = merge::interleave(lists);
    seen.extend(songs.iter().map(|s| (s.source, s.id.clone())));
    let found = songs.len();
    if found == 0 {
        return Ok(SearchPage {
            items: vec![],
            found,
            more,
        });
    }
    let what = if page > 1 {
        format!("第 {page} 页搜索到")
    } else {
        "搜索到".to_string()
    };
    if multi {
        eprintln!("{what} {found} 首（{}）", counts.join("，"));
    } else {
        eprintln!("{what} {found} 首");
    }
    let songs = q.settings.skip_archived(songs);
    if songs.is_empty() {
        return Ok(SearchPage {
            items: vec![],
            found,
            more,
        });
    }
    // 多音源搜索已经互补，不再额外补链
    let fallback = q.settings.fallback && !multi;
    let mut items = resolve_all(sources, songs, q.settings.opts, q.settings.jobs, fallback).await;
    if multi && q.merge {
        let (kept, merged) = merge::dedupe_across_sources(items);
        items = kept;
        if merged > 0 {
            eprintln!("{merged} 首在多个音源都有，已保留音质更好的一份（--no-merge 可全部列出）");
        }
    }
    Ok(SearchPage { items, found, more })
}

/// `uta search` 的开关。
pub struct SearchFlags {
    pub json: bool,
    pub no_merge: bool,
    /// Some(true) 只要现场版，Some(false) 排除现场版
    pub live: Option<bool>,
}

pub async fn search(
    sources: &Sources,
    keyword: &str,
    num: usize,
    mut page: usize,
    flags: SearchFlags,
    settings: &Settings,
) -> Result<bool> {
    let SearchFlags {
        json,
        no_merge,
        live,
    } = flags;
    let no_archive;
    let settings = if json {
        no_archive = settings.without_archive();
        &no_archive
    } else {
        settings
    };
    let q = SearchQuery {
        keyword,
        num,
        merge: !no_merge,
        live,
        settings,
    };
    let mut seen = HashSet::new();
    let first = search_page(sources, &q, page, &mut seen, &[]).await?;
    if first.found == 0 {
        if page > 1 {
            anyhow::bail!("“{keyword}”第 {page} 页没有结果");
        }
        anyhow::bail!("没有搜索到“{keyword}”相关的歌曲");
    }
    let SearchPage {
        mut items,
        mut more,
        ..
    } = first;

    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(true);
    }
    let no_usable = |what: &str| {
        eprintln!(
            "{what}没有可用的结果{}",
            if settings.opts.lossless_only {
                "（--lossless）"
            } else {
                ""
            }
        )
    };
    if items.is_empty() {
        no_usable("");
    } else {
        print_items(&items, 0);
    }
    if !interactive() {
        if !items.is_empty() {
            eprintln!("非交互环境，无法多选。可用 --json 输出结果，或用 `uta get <mid>...` 下载。");
        }
        return Ok(true);
    }
    let mut picked = Vec::new();
    loop {
        if items.is_empty() && !more {
            return Ok(true);
        }
        let (chosen, load_more) = choose_paged(&items, &picked, more.then_some(num))?;
        picked = chosen;
        if !load_more {
            break;
        }
        let kept: Vec<Song> = items.iter().map(|it| it.song.clone()).collect();
        match search_page(sources, &q, page + 1, &mut seen, &kept).await {
            Ok(next) => {
                page += 1;
                more = next.more;
                if next.items.is_empty() {
                    if next.found == 0 {
                        eprintln!("没有更多结果了");
                    } else {
                        no_usable(&format!("第 {page} 页"));
                    }
                } else {
                    print_items(&next.items, items.len());
                    items.extend(next.items);
                }
            }
            // 失败时保留「加载下一页」，可以再试
            Err(e) => eprintln!("✘ 加载第 {} 页失败：{e:#}", page + 1),
        }
    }
    if picked.is_empty() {
        eprintln!("未选择任何歌曲");
        return Ok(true);
    }
    let selected: Vec<Item> = picked.into_iter().map(|i| items[i].clone()).collect();
    download_and_report(sources, &selected, settings, false).await
}
