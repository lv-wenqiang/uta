//! `uta convert`：调用外部 ffmpeg 转换本地音频格式。离线，不联网、不下载。

use std::path::PathBuf;

use anyhow::Result;
use futures::{StreamExt, stream};

use crate::convert::{self, Entry, Options, Target};
use crate::retag;
use crate::ui;

pub struct ConvertArgs<'a> {
    pub paths: &'a [PathBuf],
    pub target: Target,
    pub ffmpeg: Option<&'a std::path::Path>,
    pub opts: Options,
    /// 输出目录；指定后不移动原文件
    pub output: Option<&'a std::path::Path>,
    pub dry_run: bool,
    pub jobs: usize,
}

pub async fn convert(args: ConvertArgs<'_>) -> Result<bool> {
    let ConvertArgs {
        paths,
        target,
        ffmpeg,
        opts,
        output,
        dry_run,
        jobs,
    } = args;
    if !opts.is_empty() && !target.lossless() {
        anyhow::bail!("--sample-rate / --bit-depth 只用于 flac / alac 目标");
    }
    // 先确认有 ffmpeg，找不到就在做任何事之前中止
    let ffmpeg = convert::find_ffmpeg(ffmpeg)?;
    convert::check_ffmpeg(&ffmpeg, target)?;

    let output = output.map(std::path::Path::to_path_buf);
    let pairs = retag::with_roots(paths)?;
    if pairs.is_empty() {
        anyhow::bail!("没有找到音频文件（支持 flac / mp3 / m4a / ogg）");
    }
    let out_dir = output.clone();
    let entries = tokio::task::spawn_blocking(move || {
        convert::plan(&pairs, target, opts, out_dir.as_deref())
    })
    .await?;

    let mut jobs_list = Vec::new();
    let (mut same, mut need_lossless, mut conflict, mut broken) = (0, 0, 0, 0);
    let mut lossy_warned = false;
    for e in &entries {
        match e {
            Entry::Convert {
                root,
                from,
                to,
                from_codec,
                lossy_source,
                opts,
            } => {
                if *lossy_source && !lossy_warned {
                    lossy_warned = true;
                    eprintln!(
                        "注意：有损文件再转有损会进一步损失音质，只建议在确有需要（如压小体积）时使用"
                    );
                }
                jobs_list.push((root.clone(), from.clone(), to.clone(), *opts));
                if dry_run {
                    eprintln!(
                        "{}（{}）→ {}",
                        ui::display_dir(from),
                        from_codec.name(),
                        ui::display_dir(to)
                    );
                }
            }
            Entry::Same { path, codec } => {
                same += 1;
                eprintln!("· {}：已是 {}，跳过", ui::display_dir(path), codec.name());
            }
            Entry::NeedLossless { path, codec } => {
                need_lossless += 1;
                eprintln!(
                    "· {}：{} 是有损格式，不能转成无损 {target}，跳过",
                    ui::display_dir(path),
                    codec.name()
                );
            }
            Entry::Conflict { from, to } => {
                conflict += 1;
                eprintln!(
                    "! {} → {}：目标已存在，跳过",
                    ui::display_dir(from),
                    ui::display_dir(to)
                );
            }
            Entry::Broken { path } => {
                broken += 1;
                eprintln!("✘ {}：无法解析音频文件", ui::display_dir(path));
            }
        }
    }
    let tail = format!(
        "已是目标格式 {same}，有损不转无损 {need_lossless}，冲突 {conflict}，无法解析 {broken}"
    );
    if jobs_list.is_empty() {
        eprintln!("没有需要转换的文件（{tail}）");
        return Ok(conflict == 0 && broken == 0);
    }
    if dry_run {
        eprintln!(
            "共 {} 个文件待转换为 {target}（--dry-run，未转换；{tail}）",
            jobs_list.len()
        );
        return Ok(true);
    }

    let keep = match &output {
        Some(out) => format!("原文件不动，结果输出到 {}", ui::display_dir(out)),
        None => format!("原文件移到各扫描根目录下的 {}/", convert::CONVERTED_DIR),
    };
    eprintln!(
        "转换 {} 个文件 → {target}（ffmpeg: {}，并发 {jobs}）；{keep}",
        jobs_list.len(),
        ui::display_dir(&ffmpeg),
    );
    let output = &output;
    let ffmpeg = &ffmpeg;
    let results: Vec<bool> = stream::iter(jobs_list)
        .map(|(root, from, to, opts)| async move {
            let backup_root = output.is_none().then_some(root.as_path());
            match convert::convert_one(ffmpeg, target, backup_root, &from, &to, opts).await {
                Ok(d) => {
                    let moved = d
                        .backup
                        .as_ref()
                        .map(|b| format!(" 原文件 → {}", ui::display_dir(b)))
                        .unwrap_or_default();
                    eprintln!(
                        "✔ {} → {}（{} → {}）{moved}",
                        ui::display_dir(&from),
                        ui::display_dir(&d.to),
                        ui::fmt_size(d.size_in),
                        ui::fmt_size(d.size_out),
                    );
                    true
                }
                Err(e) => {
                    eprintln!("✘ {}：{e:#}", ui::display_dir(&from));
                    false
                }
            }
        })
        .buffer_unordered(jobs)
        .collect()
        .await;
    let ok = results.iter().filter(|&&r| r).count();
    let failed = results.len() - ok;
    eprintln!("完成：转换 {ok}，{tail}，失败 {failed}");
    Ok(failed == 0 && conflict == 0 && broken == 0)
}
