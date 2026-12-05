//! `uta convert`：调用外部 ffmpeg 转换本地音频格式。离线，不联网、不下载。

use std::path::{Path, PathBuf};

use anyhow::Result;
use futures::{StreamExt, stream};

use crate::convert::{self, Entry, Options, Replace, Target};
use crate::retag;
use crate::ui;

pub struct ConvertArgs<'a> {
    pub paths: &'a [PathBuf],
    pub target: Target,
    pub ffmpeg: Option<&'a std::path::Path>,
    pub opts: Options,
    /// 输出目录；指定后不移动原文件
    pub output: Option<&'a std::path::Path>,
    /// 跳过有损转有损（不同编码）；输出目录模式下改放原文件并删掉旧转码文件
    pub skip_lossy: bool,
    pub dry_run: bool,
    pub jobs: usize,
}

/// 一项待执行的工作：真正的转换，或者输出目录模式下的“原文件替换”。
enum Job {
    Convert {
        backup_root: Option<PathBuf>,
        from: PathBuf,
        to: PathBuf,
        opts: Options,
    },
    Replace(Replace),
}

async fn run_job(ffmpeg: &Path, target: Target, job: Job) -> bool {
    match job {
        Job::Convert {
            backup_root,
            from,
            to,
            opts,
        } => {
            let backup_root = backup_root.as_deref();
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
        }
        Job::Replace(r) => {
            match convert::replace_lossy(&r.from, &r.to, r.remove.as_deref()).await {
                Ok(d) => {
                    let removed = d
                        .removed
                        .as_ref()
                        .map(|p| format!("，已删除旧的 {}", ui::display_dir(p)))
                        .unwrap_or_default();
                    eprintln!(
                        "✔ {} → {}（原文件，{}）{removed}",
                        ui::display_dir(&r.from),
                        ui::display_dir(&d.to),
                        ui::fmt_size(d.size),
                    );
                    true
                }
                Err(e) => {
                    eprintln!("✘ {}：{e:#}", ui::display_dir(&r.from));
                    false
                }
            }
        }
    }
}

pub async fn convert(args: ConvertArgs<'_>) -> Result<bool> {
    let ConvertArgs {
        paths,
        target,
        ffmpeg,
        opts,
        output,
        skip_lossy,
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
        convert::plan(&pairs, target, opts, out_dir.as_deref(), skip_lossy)
    })
    .await?;

    let mut jobs_list = Vec::new();
    let (mut same, mut need_lossless, mut lossy_skip, mut lossy_replace) = (0, 0, 0, 0);
    let (mut conflict, mut broken) = (0, 0);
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
                jobs_list.push(Job::Convert {
                    backup_root: output.is_none().then(|| root.clone()),
                    from: from.clone(),
                    to: to.clone(),
                    opts: *opts,
                });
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
            Entry::LossyToLossy {
                path,
                codec,
                replace,
            } => match replace {
                Some(r) => {
                    lossy_replace += 1;
                    jobs_list.push(Job::Replace(r.clone()));
                    if dry_run {
                        let removed = r
                            .remove
                            .as_ref()
                            .map(|p| format!("，删除旧的 {}", ui::display_dir(p)))
                            .unwrap_or_default();
                        eprintln!(
                            "{}（{}）→ 有损转有损，跳过；放入原文件到 {}{removed}",
                            ui::display_dir(path),
                            codec.name(),
                            ui::display_dir(&r.to),
                        );
                    }
                }
                None => {
                    lossy_skip += 1;
                    eprintln!(
                        "· {}：{} 转有损目标会有二次损失，跳过",
                        ui::display_dir(path),
                        codec.name()
                    );
                }
            },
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
    let mut tail = format!("已是目标格式 {same}，有损不转无损 {need_lossless}");
    if lossy_skip > 0 {
        tail.push_str(&format!("，有损转有损跳过 {lossy_skip}"));
    }
    if lossy_replace > 0 {
        tail.push_str(&format!("，原文件替换 {lossy_replace}"));
    }
    tail.push_str(&format!("，冲突 {conflict}，无法解析 {broken}"));
    if jobs_list.is_empty() {
        eprintln!("没有需要处理的文件（{tail}）");
        return Ok(conflict == 0 && broken == 0);
    }
    if dry_run {
        eprintln!(
            "共 {} 个文件待处理为 {target}（--dry-run，未执行；{tail}）",
            jobs_list.len()
        );
        return Ok(true);
    }

    let keep = match &output {
        Some(out) => {
            let copied = if skip_lossy {
                "，有损原文件会被复制过去"
            } else {
                ""
            };
            format!("原文件不动，结果输出到 {}{copied}", ui::display_dir(out))
        }
        None => format!("原文件移到各扫描根目录下的 {}/", convert::CONVERTED_DIR),
    };
    eprintln!(
        "处理 {} 个文件 → {target}（ffmpeg: {}，并发 {jobs}）；{keep}",
        jobs_list.len(),
        ui::display_dir(&ffmpeg),
    );
    // 先做“原文件替换”（复制并删掉旧转码文件），再做转换：
    // 同一目录里同时有 flac 和 ogg 时，转换的目标位置可能正是要删掉的旧文件。
    let (replaces, converts): (Vec<Job>, Vec<Job>) = jobs_list
        .into_iter()
        .partition(|j| matches!(j, Job::Replace(_)));
    let mut results: Vec<bool> = Vec::with_capacity(replaces.len() + converts.len());
    for phase in [replaces, converts] {
        let phase_results = stream::iter(phase)
            .map(|job| run_job(&ffmpeg, target, job))
            .buffer_unordered(jobs)
            .collect::<Vec<bool>>()
            .await;
        results.extend(phase_results);
    }
    let ok = results.iter().filter(|&&r| r).count();
    let failed = results.len() - ok;
    eprintln!("完成：成功 {ok}，{tail}，失败 {failed}");
    Ok(failed == 0 && conflict == 0 && broken == 0)
}
