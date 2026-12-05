//! `uta convert`：调用外部 ffmpeg 转换本地音频格式（flac / alac / mp3 / aac）。
//! 离线操作，不联网；ffmpeg 不随程序分发，找不到就报错。

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use crate::retag;
use crate::tags;
use crate::upgrade;

/// 原文件的备份目录（位于扫描根目录下）。
pub const CONVERTED_DIR: &str = ".uta-converted";
/// 转换中的临时文件扩展名（不是音频扩展名，中断残留也不会被其他命令扫到）。
const TMP_EXT: &str = "uta-tmp";

pub const PRESETS: &str =
    "flac, alac, mp3-320, mp3-256, mp3-192, mp3-128, mp3-v0, mp3-v2, aac-256, aac-192, aac-128";

/// 目标格式预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Flac,
    /// Apple Lossless（.m4a）
    Alac,
    /// MP3 恒定码率（kbps）
    Mp3Cbr(u16),
    /// MP3 可变码率（LAME `-V` 等级，0 最好）
    Mp3Vbr(u8),
    /// AAC-LC（.m4a，ffmpeg 自带编码器）
    Aac(u16),
}

impl FromStr for Target {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        let bad = || format!("不支持的目标格式 {s:?}，可选：{PRESETS}");
        match s.as_str() {
            "flac" => return Ok(Target::Flac),
            "alac" => return Ok(Target::Alac),
            _ => {}
        }
        if let Some(v) = s.strip_prefix("mp3-") {
            return match v {
                "v0" => Ok(Target::Mp3Vbr(0)),
                "v2" => Ok(Target::Mp3Vbr(2)),
                "128" | "192" | "256" | "320" => Ok(Target::Mp3Cbr(v.parse().expect("已匹配数字"))),
                _ => Err(bad()),
            };
        }
        if let Some(v) = s.strip_prefix("aac-") {
            return match v {
                "128" | "192" | "256" => Ok(Target::Aac(v.parse().expect("已匹配数字"))),
                _ => Err(bad()),
            };
        }
        Err(bad())
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Flac => write!(f, "flac"),
            Target::Alac => write!(f, "alac"),
            Target::Mp3Cbr(k) => write!(f, "mp3-{k}"),
            Target::Mp3Vbr(q) => write!(f, "mp3-v{q}"),
            Target::Aac(k) => write!(f, "aac-{k}"),
        }
    }
}

impl Target {
    pub fn ext(self) -> &'static str {
        match self {
            Target::Flac => "flac",
            Target::Alac | Target::Aac(_) => "m4a",
            Target::Mp3Cbr(_) | Target::Mp3Vbr(_) => "mp3",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Target::Flac => "flac",
            Target::Alac | Target::Aac(_) => "mp4",
            Target::Mp3Cbr(_) | Target::Mp3Vbr(_) => "mp3",
        }
    }

    /// ffmpeg 编码器名。
    pub fn encoder(self) -> &'static str {
        match self {
            Target::Flac => "flac",
            Target::Alac => "alac",
            Target::Mp3Cbr(_) | Target::Mp3Vbr(_) => "libmp3lame",
            Target::Aac(_) => "aac",
        }
    }

    pub fn lossless(self) -> bool {
        matches!(self, Target::Flac | Target::Alac)
    }

    /// 有损目标的大致码率（kbps）；VBR 取 LAME 的典型平均值。
    fn nominal_kbps(self) -> Option<u32> {
        match self {
            Target::Mp3Cbr(k) | Target::Aac(k) => Some(k as u32),
            Target::Mp3Vbr(0) => Some(245),
            Target::Mp3Vbr(_) => Some(190),
            _ => None,
        }
    }
}

/// 源文件的编码（只区分转换决策需要的几种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Flac,
    Alac,
    Mp3,
    Aac,
    Vorbis,
}

impl Codec {
    pub fn lossless(self) -> bool {
        matches!(self, Codec::Flac | Codec::Alac)
    }

    pub fn name(self) -> &'static str {
        match self {
            Codec::Flac => "flac",
            Codec::Alac => "alac",
            Codec::Mp3 => "mp3",
            Codec::Aac => "aac",
            Codec::Vorbis => "ogg",
        }
    }
}

/// m4a 容器里是不是 ALAC。先问 lofty；它只认 `stsd` 恰好 80 字节的写法，ffmpeg 等工具多写几个
/// 子 box 就认不出（codec 为 None），此时自己读 `moov` 里第一个采样条目的编码。同步函数。
fn is_alac(path: &Path) -> bool {
    use lofty::config::ParseOptions;
    use lofty::file::AudioFile;
    use lofty::mp4::{Mp4Codec, Mp4File};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    match Mp4File::read_from(&mut f, ParseOptions::new())
        .ok()
        .and_then(|m| m.properties().codec())
    {
        Some(codec) => codec == Mp4Codec::ALAC,
        None => read_moov(path).is_some_and(|moov| sample_entry_is_alac(&moov)),
    }
}

/// 读出顶层 `moov` box 的内容（不含 8 字节头）。上限 64MB，防止损坏文件吃光内存。
fn read_moov(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    const MAX_MOOV: u64 = 64 << 20;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 8];
        f.read_exact(&mut head).ok()?;
        let (mut size, mut header) = (u32::from_be_bytes(head[..4].try_into().ok()?) as u64, 8);
        if size == 1 {
            let mut big = [0u8; 8];
            f.read_exact(&mut big).ok()?;
            (size, header) = (u64::from_be_bytes(big), 16);
        } else if size == 0 {
            size = len - pos;
        }
        if size < header {
            return None;
        }
        if &head[4..] == b"moov" {
            let body = size - header;
            if body > MAX_MOOV {
                return None;
            }
            let mut buf = vec![0u8; body as usize];
            f.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        pos += size;
    }
    None
}

/// `stsd` 之后依次是版本 / 标志（4）、条目数（4）、条目大小（4），再是条目的编码四字符码。
fn sample_entry_is_alac(moov: &[u8]) -> bool {
    moov.windows(4)
        .position(|w| w == b"stsd")
        .and_then(|p| moov.get(p + 16..p + 20))
        == Some(b"alac")
}

/// 按扩展名判断编码；`alac` 表示 m4a 容器里的是 ALAC（见 `is_alac`），否则当作 AAC。
pub fn codec_of(path: &Path, alac: bool) -> Option<Codec> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "flac" => Some(Codec::Flac),
        "mp3" => Some(Codec::Mp3),
        "ogg" => Some(Codec::Vorbis),
        "m4a" if alac => Some(Codec::Alac),
        "m4a" => Some(Codec::Aac),
        _ => None,
    }
}

/// 无损目标的降采样 / 降位深选项。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
}

impl Options {
    pub fn is_empty(self) -> bool {
        self.sample_rate.is_none() && self.bit_depth.is_none()
    }

    /// 对某个文件实际生效的选项：只用于无损目标，且只降不升（源已经不高于要求就不动）。
    pub fn effective(self, target: Target, bits: Option<u8>, rate: Option<u32>) -> Options {
        if !target.lossless() {
            return Options::default();
        }
        Options {
            sample_rate: self
                .sample_rate
                .filter(|&want| rate.is_none_or(|have| want < have)),
            bit_depth: self
                .bit_depth
                .filter(|&want| bits.is_none_or(|have| want < have)),
        }
    }
}

/// 一个源文件对目标格式的处理结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Convert {
        lossy_source: bool,
    },
    /// 已经是目标格式（有损同编码时源码率不高于目标）
    Same,
    /// 有损源不能转无损
    NeedLossless,
    /// 有损源转不同编码的有损目标（`--skip-lossy` 时跳过）
    LossyToLossy,
}

/// `opts` 为 `Options::effective` 的结果。
pub fn judge(src: Codec, bitrate: Option<u32>, dst: Target, opts: Options) -> Verdict {
    if dst.lossless() && !src.lossless() {
        return Verdict::NeedLossless;
    }
    let same_codec = matches!(
        (src, dst),
        (Codec::Flac, Target::Flac)
            | (Codec::Alac, Target::Alac)
            | (Codec::Mp3, Target::Mp3Cbr(_) | Target::Mp3Vbr(_))
            | (Codec::Aac, Target::Aac(_))
    );
    if !same_codec {
        return Verdict::Convert {
            lossy_source: !src.lossless(),
        };
    }
    let reencode = if dst.lossless() {
        !opts.is_empty()
    } else {
        // 同为有损：只有源码率明显高于目标才值得重新编码（用于压小体积）
        matches!((bitrate, dst.nominal_kbps()), (Some(have), Some(want)) if have > want)
    };
    if reencode {
        Verdict::Convert {
            lossy_source: !src.lossless(),
        }
    } else {
        Verdict::Same
    }
}

/// 有损源与目标是否同一种编码（mp3 → mp3、aac → aac）。
fn lossy_same_codec(src: Codec, dst: Target) -> bool {
    matches!(
        (src, dst),
        (Codec::Mp3, Target::Mp3Cbr(_) | Target::Mp3Vbr(_)) | (Codec::Aac, Target::Aac(_))
    )
}

/// 在 `judge` 基础上，`skip_lossy` 时把“有损源转不同编码的有损目标”判为跳过；
/// 同编码的降码率（mp3-320 → mp3-128）仍然执行。
pub fn judge_skip_lossy(src: Codec, bitrate: Option<u32>, dst: Target, opts: Options) -> Verdict {
    match judge(src, bitrate, dst, opts) {
        Verdict::Convert { lossy_source: true } if !lossy_same_codec(src, dst) => {
            Verdict::LossyToLossy
        }
        verdict => verdict,
    }
}

/// 输出目录模式下的“原文件替换”：把原文件复制到输出目录，并删掉以前转出来的转码文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replace {
    pub from: PathBuf,
    pub to: PathBuf,
    /// 目标扩展名的旧转码文件（存在才删）
    pub remove: Option<PathBuf>,
}

/// 转换前的规划结果。
#[derive(Debug, Clone)]
pub enum Entry {
    Convert {
        root: PathBuf,
        from: PathBuf,
        to: PathBuf,
        from_codec: Codec,
        lossy_source: bool,
        opts: Options,
    },
    Same {
        path: PathBuf,
        codec: Codec,
    },
    NeedLossless {
        path: PathBuf,
        codec: Codec,
    },
    /// 有损转有损被跳过；输出目录模式下同时把原文件放进去、删掉旧的转码文件
    LossyToLossy {
        path: PathBuf,
        codec: Codec,
        replace: Option<Replace>,
    },
    /// 目标路径已被其他文件占用（磁盘上已有，或本次批量里另一个文件也要去那），不覆盖
    Conflict {
        from: PathBuf,
        to: PathBuf,
    },
    Broken {
        path: PathBuf,
    },
}

/// 文件相对扫描根的路径；不在根下（或就是根本身）时只取文件名。
fn relative<'a>(root: &Path, file: &'a Path) -> &'a Path {
    file.strip_prefix(root)
        .ok()
        .filter(|r| !r.as_os_str().is_empty())
        .or_else(|| file.file_name().map(Path::new))
        .unwrap_or(file)
}

/// 目标路径：指定了输出目录就按相对扫描根的路径放进去，否则放在原位置；扩展名换成目标格式的。
fn target_path(root: &Path, file: &Path, target: Target, output: Option<&Path>) -> PathBuf {
    match output {
        Some(out) => out.join(relative(root, file)).with_extension(target.ext()),
        None => file.with_extension(target.ext()),
    }
}

/// 输出目录模式下被跳过的有损文件：原文件按原扩展名放进去，旧的转码文件若存在就删掉。
fn lossy_replace(root: &Path, file: &Path, target: Target, output: &Path) -> Replace {
    let to = output.join(relative(root, file));
    let converted = target_path(root, file, target, Some(output));
    let remove = (converted.is_file()
        && retag::same_file_key(&converted) != retag::same_file_key(file)
        && retag::same_file_key(&converted) != retag::same_file_key(&to))
    .then_some(converted);
    Replace {
        from: file.to_path_buf(),
        to,
        remove,
    }
}

fn plan_one(
    root: &Path,
    file: &Path,
    target: Target,
    opts: Options,
    output: Option<&Path>,
    skip_lossy: bool,
) -> Entry {
    let Some((codec, verdict, eff)) = inspect_with(file, target, opts, skip_lossy) else {
        return Entry::Broken {
            path: file.to_path_buf(),
        };
    };
    match verdict {
        Verdict::Same => Entry::Same {
            path: file.to_path_buf(),
            codec,
        },
        Verdict::NeedLossless => Entry::NeedLossless {
            path: file.to_path_buf(),
            codec,
        },
        Verdict::LossyToLossy => Entry::LossyToLossy {
            path: file.to_path_buf(),
            codec,
            replace: output.map(|out| lossy_replace(root, file, target, out)),
        },
        Verdict::Convert { lossy_source } => Entry::Convert {
            root: root.to_path_buf(),
            from: file.to_path_buf(),
            to: target_path(root, file, target, output),
            from_codec: codec,
            lossy_source,
            opts: eff,
        },
    }
}

/// 读出文件的编码与音频属性，判断它对目标格式该怎么处理；返回 (编码, 结论, 实际生效的选项)。
/// 无法解析返回 None。
pub fn inspect(file: &Path, target: Target, opts: Options) -> Option<(Codec, Verdict, Options)> {
    inspect_with(file, target, opts, false)
}

fn inspect_with(
    file: &Path,
    target: Target,
    opts: Options,
    skip_lossy: bool,
) -> Option<(Codec, Verdict, Options)> {
    let (_, props) = tags::read_audio(file).ok()?;
    let is_m4a = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("m4a"));
    let codec = codec_of(file, is_m4a && is_alac(file))?;
    let eff = opts.effective(target, props.bits, props.sample_rate);
    let verdict = if skip_lossy {
        judge_skip_lossy(codec, props.bitrate, target, eff)
    } else {
        judge(codec, props.bitrate, target, eff)
    };
    Some((codec, verdict, eff))
}

/// 批量规划：(扫描根, 文件) → 结论，与输入同序。同步函数（读标签），调用方放到 spawn_blocking。
/// 目标已存在（属于其他文件）或被本次批量中更靠前的文件占用的，算冲突。
pub fn plan(
    pairs: &[(PathBuf, PathBuf)],
    target: Target,
    opts: Options,
    output: Option<&Path>,
    skip_lossy: bool,
) -> Vec<Entry> {
    let prelim: Vec<Entry> = pairs
        .iter()
        .filter(|(root, file)| scanned(root, file, output))
        .map(|(root, file)| plan_one(root, file, target, opts, output, skip_lossy))
        .collect();
    // 输出目录模式下会被原文件替换掉的旧转码文件：先删掉再转换，所以不算冲突
    let removing: HashSet<String> = prelim
        .iter()
        .filter_map(|e| match e {
            Entry::LossyToLossy {
                replace: Some(r), ..
            } => r.remove.as_ref().map(|p| path_key(p)),
            _ => None,
        })
        .collect();
    let mut claimed = HashSet::new();
    prelim
        .into_iter()
        .map(|entry| match &entry {
            Entry::Convert { from, to, .. } => {
                // 默认模式下目标就是原文件（同扩展名重编码）是允许的，原文件会先被移走；
                // 输出目录模式不动原文件，目标已存在一律不覆盖（本轮会删掉的旧转码文件除外）
                let same_path =
                    output.is_none() && retag::same_file_key(to) == retag::same_file_key(from);
                let taken = !same_path && to.exists() && !removing.contains(&path_key(to));
                // 大小写不敏感，与 download::plan_paths 一致
                let dup = !claimed.insert(path_key(to));
                if taken || dup {
                    Entry::Conflict {
                        from: from.clone(),
                        to: to.clone(),
                    }
                } else {
                    entry
                }
            }
            // 多个扫描根下有同名的有损文件时，输出目录里只放第一份
            Entry::LossyToLossy {
                replace: Some(r), ..
            } => {
                if claimed.insert(path_key(&r.to)) {
                    entry
                } else {
                    Entry::Conflict {
                        from: r.from.clone(),
                        to: r.to.clone(),
                    }
                }
            }
            _ => entry,
        })
        .collect()
}

/// 路径比较用的键：显示文本 + 小写（与 `claimed` / `removing` 一致）。
fn path_key(p: &Path) -> String {
    p.display().to_string().to_lowercase()
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// 输出目录在扫描根内部时，别再处理上次放进去的结果（否则有损原文件会被一层层复制）。
/// 输出目录等于扫描根（原地镜像）或在其外面时不过滤。
fn scanned(root: &Path, file: &Path, output: Option<&Path>) -> bool {
    let Some(out) = output else {
        return true;
    };
    let (root, out, file) = (absolute(root), absolute(out), absolute(file));
    out == root || !out.starts_with(&root) || !file.starts_with(&out)
}

/// 在若干目录里找可执行文件。
fn search(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// 找 ffmpeg：`--ffmpeg` 指定的路径（文件或所在目录），否则依次找当前目录、uta 所在目录、PATH。
pub fn find_ffmpeg(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        if let Some(found) = search(exe_name(), &[p.to_path_buf()]) {
            return Ok(found);
        }
        bail!("--ffmpeg 指定的路径找不到 ffmpeg：{}", p.display());
    }
    let mut dirs = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        dirs.push(dir);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    search(exe_name(), &dirs).with_context(|| {
        "找不到 ffmpeg（已在当前目录、uta 所在目录和 PATH 中查找）。\
         请先安装 ffmpeg（https://ffmpeg.org），或用 --ffmpeg 指定路径"
            .to_string()
    })
}

/// `ffmpeg -encoders` 的输出里是否有这个音频编码器。
fn has_encoder(listing: &str, name: &str) -> bool {
    listing.lines().any(|l| {
        let mut it = l.split_whitespace();
        it.next().is_some_and(|flags| flags.starts_with('A')) && it.next() == Some(name)
    })
}

/// 确认这个 ffmpeg 能运行，且带有目标格式需要的编码器。
pub fn check_ffmpeg(ffmpeg: &Path, target: Target) -> Result<()> {
    let out = std::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("无法运行 {}", ffmpeg.display()))?;
    if !out.status.success() {
        bail!(
            "{} 运行失败（退出码 {:?}）",
            ffmpeg.display(),
            out.status.code()
        );
    }
    if !has_encoder(&String::from_utf8_lossy(&out.stdout), target.encoder()) {
        bail!(
            "此 ffmpeg（{}）不带 {} 编码器，无法转换为 {target}",
            ffmpeg.display(),
            target.encoder()
        );
    }
    Ok(())
}

/// 组装 ffmpeg 参数。`with_cover` 时把第一个内嵌图片流（封面）原样带过去。
pub fn ffmpeg_args(
    input: &Path,
    output: &Path,
    target: Target,
    opts: Options,
    with_cover: bool,
) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-i"]
        .iter()
        .map(OsString::from)
        .collect();
    a.push(input.into());
    let mut push = |items: &[&str]| a.extend(items.iter().map(OsString::from));
    push(&["-map", "0:a:0"]);
    if with_cover {
        push(&[
            "-map",
            "0:v:0?",
            "-c:v",
            "copy",
            "-disposition:v:0",
            "attached_pic",
        ]);
    }
    push(&["-map_metadata", "0"]);
    push(&["-c:a", target.encoder()]);
    match target {
        Target::Mp3Cbr(k) => push(&["-b:a", &format!("{k}k"), "-id3v2_version", "3"]),
        Target::Mp3Vbr(q) => push(&["-q:a", &q.to_string(), "-id3v2_version", "3"]),
        Target::Aac(k) => push(&["-b:a", &format!("{k}k")]),
        Target::Flac | Target::Alac => {
            // flac 用交错格式（s16 / s32），alac 用平面格式（s16p / s32p）
            let planar = if target == Target::Alac { "p" } else { "" };
            match opts.bit_depth {
                Some(16) => push(&["-sample_fmt", &format!("s16{planar}")]),
                Some(_) => push(&[
                    "-sample_fmt",
                    &format!("s32{planar}"),
                    "-bits_per_raw_sample",
                    "24",
                ]),
                None => {}
            }
        }
    }
    if let Some(rate) = opts.sample_rate {
        push(&["-ar", &rate.to_string()]);
    }
    push(&["-f", target.muxer()]);
    a.push(output.into());
    a
}

/// 一次转换的结果。
#[derive(Debug)]
pub struct Done {
    pub to: PathBuf,
    /// 原文件被移到哪；输出目录模式下原文件不动，为 None
    pub backup: Option<PathBuf>,
    pub size_in: u64,
    pub size_out: u64,
}

/// 临时文件，离开作用域时清理（出错、被取消都会走到）。
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn tmp_path(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(TMP_EXT);
    to.with_file_name(name)
}

async fn run_ffmpeg(ffmpeg: &Path, args: &[OsString]) -> Result<()> {
    let out = tokio::process::Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("无法运行 {}", ffmpeg.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    bail!("ffmpeg 失败：{}", tail.join(" | "))
}

/// 转换一个文件：先转到临时文件，成功后才把原文件移到 `<根>/.uta-converted/`，再把临时文件改成目标名。
/// `backup_root` 为 None（指定了输出目录）时不动原文件，只把结果放到目标位置。
/// 任何一步失败，原文件都留在原处。带封面转换失败时（如封面格式 mp4 容器不认）会去掉封面重试一次。
pub async fn convert_one(
    ffmpeg: &Path,
    target: Target,
    backup_root: Option<&Path>,
    from: &Path,
    to: &Path,
    opts: Options,
) -> Result<Done> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("无法创建输出目录 {}", dir.display()))?;
    }
    let tmp = tmp_path(to);
    let _ = std::fs::remove_file(&tmp);
    let _guard = TempFile(tmp.clone());
    if run_ffmpeg(ffmpeg, &ffmpeg_args(from, &tmp, target, opts, true))
        .await
        .is_err()
    {
        let _ = std::fs::remove_file(&tmp);
        run_ffmpeg(ffmpeg, &ffmpeg_args(from, &tmp, target, opts, false)).await?;
    }
    let size_out = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if size_out == 0 {
        bail!("ffmpeg 没有产出任何数据");
    }
    let size_in = std::fs::metadata(from).map(|m| m.len()).unwrap_or(0);
    let backup = backup_root.map(|root| upgrade::backup_in(root, CONVERTED_DIR, from));
    if let Some(backup) = &backup {
        upgrade::move_file(from, backup).context("无法把原文件移到备份目录")?;
    }
    if let Err(e) = std::fs::rename(&tmp, to) {
        // 放不到目标位置：把原文件放回去
        if let Some(backup) = &backup {
            let _ = upgrade::move_file(backup, from);
        }
        return Err(e).with_context(|| format!("无法写入 {}", to.display()));
    }
    Ok(Done {
        to: to.to_path_buf(),
        backup,
        size_in,
        size_out,
    })
}

/// 输出目录模式下用原文件替换旧转码文件：复制成功后，再删掉以前转出来的目标扩展名文件。
/// 复制失败时不动旧文件。
#[derive(Debug)]
pub struct Replaced {
    pub to: PathBuf,
    pub removed: Option<PathBuf>,
    pub size: u64,
}

pub async fn replace_lossy(from: &Path, to: &Path, remove: Option<&Path>) -> Result<Replaced> {
    if retag::same_file_key(from) != retag::same_file_key(to) {
        if let Some(dir) = to.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .with_context(|| format!("无法创建输出目录 {}", dir.display()))?;
        }
        tokio::fs::copy(from, to)
            .await
            .with_context(|| format!("无法复制 {} → {}", from.display(), to.display()))?;
    }
    let mut removed = None;
    if let Some(p) = remove
        && p.is_file()
        && retag::same_file_key(p) != retag::same_file_key(from)
        && retag::same_file_key(p) != retag::same_file_key(to)
    {
        std::fs::remove_file(p).with_context(|| format!("无法删除旧的转码文件 {}", p.display()))?;
        removed = Some(p.to_path_buf());
    }
    let size = std::fs::metadata(to).map(|m| m.len()).unwrap_or(0);
    Ok(Replaced {
        to: to.to_path_buf(),
        removed,
        size,
    })
}

/// 下载后转换（`--convert`）：创建时已确认 ffmpeg 可用；同时运行的 ffmpeg 不超过 CPU 核数（最多 8）。
#[derive(Debug, Clone)]
pub struct OnDownload {
    pub target: Target,
    pub ffmpeg: PathBuf,
    /// 降采样率 / 位深（只用于 flac / alac，只降不升）
    pub opts: Options,
    slots: Arc<tokio::sync::Semaphore>,
}

/// 一首下载完成后的转换结果。
#[derive(Debug)]
pub enum AfterDownload {
    /// 已转换为这个文件（下载的原文件已删除）
    Converted(PathBuf),
    /// 没有转换（原因），保留下载的原文件
    Kept(String),
}

impl OnDownload {
    /// 找到 ffmpeg 并确认它带目标编码器；找不到就报错（在下载任何东西之前）。
    pub fn new(target: Target, opts: Options, ffmpeg: Option<&Path>) -> Result<Self> {
        if !opts.is_empty() && !target.lossless() {
            bail!("--sample-rate / --bit-depth 只用于 flac / alac 目标");
        }
        let ffmpeg = find_ffmpeg(ffmpeg)?;
        check_ffmpeg(&ffmpeg, target)?;
        let n = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
        Ok(Self {
            target,
            ffmpeg,
            opts,
            slots: Arc::new(tokio::sync::Semaphore::new(n)),
        })
    }

    /// 转换后的文件路径（只换扩展名）。
    pub fn target_path(&self, path: &Path) -> PathBuf {
        path.with_extension(self.target.ext())
    }

    /// 转换刚下载好的文件，成功后删除原文件。已是目标格式、有损不转无损、目标位置已有文件时不转换。
    /// 转换失败时原文件保留不动。
    pub async fn run(&self, from: &Path) -> Result<AfterDownload> {
        let (target, opts) = (self.target, self.opts);
        let file = from.to_path_buf();
        let judged = tokio::task::spawn_blocking(move || inspect(&file, target, opts)).await?;
        let Some((codec, verdict, opts)) = judged else {
            bail!("无法解析下载的音频文件");
        };
        match verdict {
            Verdict::Same => return Ok(AfterDownload::Kept(format!("已是 {}", codec.name()))),
            Verdict::NeedLossless => {
                return Ok(AfterDownload::Kept(format!(
                    "{} 是有损格式，不转无损",
                    codec.name()
                )));
            }
            Verdict::LossyToLossy => {
                return Ok(AfterDownload::Kept("有损转有损已跳过".to_string()));
            }
            Verdict::Convert { .. } => {}
        }
        let to = self.target_path(from);
        if to != from && to.exists() {
            return Ok(AfterDownload::Kept(format!(
                "{} 已存在，不覆盖",
                to.file_name().unwrap_or_default().to_string_lossy()
            )));
        }
        let _slot = self.slots.acquire().await.context("转换已取消")?;
        convert_one(&self.ffmpeg, target, None, from, &to, opts).await?;
        if to != from
            && let Err(e) = std::fs::remove_file(from)
        {
            tracing::warn!("无法删除转换前的文件 {}: {e}", from.display());
        }
        Ok(AfterDownload::Converted(to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("uta-convert-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn strs(a: &[OsString]) -> Vec<String> {
        a.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn parse_presets() {
        assert_eq!("flac".parse(), Ok(Target::Flac));
        assert_eq!("ALAC".parse(), Ok(Target::Alac));
        assert_eq!("mp3-320".parse(), Ok(Target::Mp3Cbr(320)));
        assert_eq!("mp3-v0".parse(), Ok(Target::Mp3Vbr(0)));
        assert_eq!("mp3-V2".parse(), Ok(Target::Mp3Vbr(2)));
        assert_eq!("aac-256".parse(), Ok(Target::Aac(256)));
        for bad in ["mp3", "mp3-64", "aac-320", "wav", "opus", ""] {
            assert!(bad.parse::<Target>().is_err(), "{bad}");
        }
    }

    #[test]
    fn preset_roundtrip() {
        for p in PRESETS.split(", ") {
            assert_eq!(p.parse::<Target>().unwrap().to_string(), p);
        }
    }

    #[test]
    fn target_properties() {
        assert_eq!(Target::Alac.ext(), "m4a");
        assert_eq!(Target::Aac(128).ext(), "m4a");
        assert_eq!(Target::Mp3Vbr(0).ext(), "mp3");
        assert!(Target::Flac.lossless() && Target::Alac.lossless());
        assert!(!Target::Mp3Cbr(320).lossless() && !Target::Aac(256).lossless());
        assert_eq!(Target::Mp3Cbr(192).encoder(), "libmp3lame");
    }

    #[test]
    fn codec_detection() {
        let c = |p: &str, alac: bool| codec_of(Path::new(p), alac);
        assert_eq!(c("a.FLAC", false), Some(Codec::Flac));
        assert_eq!(c("a.m4a", true), Some(Codec::Alac));
        assert_eq!(c("a.m4a", false), Some(Codec::Aac));
        assert_eq!(c("a.mp3", false), Some(Codec::Mp3));
        assert_eq!(c("a.ogg", false), Some(Codec::Vorbis));
        assert_eq!(c("a.wav", false), None);
        assert_eq!(c("flac", false), None);
    }

    #[test]
    fn effective_only_downsamples() {
        let want = Options {
            sample_rate: Some(48000),
            bit_depth: Some(16),
        };
        // 源更高：生效
        assert_eq!(want.effective(Target::Flac, Some(24), Some(96000)), want);
        // 源已不高于要求：不动（不升采样）
        assert_eq!(
            want.effective(Target::Alac, Some(16), Some(44100)),
            Options::default()
        );
        assert_eq!(
            want.effective(Target::Alac, Some(16), Some(48000)),
            Options::default()
        );
        // 未知源参数：按要求处理
        assert_eq!(want.effective(Target::Flac, None, None), want);
        // 有损目标：忽略
        assert_eq!(
            want.effective(Target::Mp3Cbr(320), Some(24), Some(96000)),
            Options::default()
        );
    }

    #[test]
    fn verdicts() {
        let none = Options::default();
        let down = Options {
            sample_rate: Some(44100),
            bit_depth: None,
        };
        let conv = |lossy| Verdict::Convert {
            lossy_source: lossy,
        };
        assert_eq!(judge(Codec::Flac, None, Target::Alac, none), conv(false));
        assert_eq!(judge(Codec::Alac, None, Target::Flac, none), conv(false));
        assert_eq!(
            judge(Codec::Flac, None, Target::Mp3Cbr(320), none),
            conv(false)
        );
        assert_eq!(
            judge(Codec::Alac, None, Target::Aac(256), none),
            conv(false)
        );
        // 同格式
        assert_eq!(judge(Codec::Flac, None, Target::Flac, none), Verdict::Same);
        assert_eq!(judge(Codec::Flac, None, Target::Flac, down), conv(false));
        assert_eq!(judge(Codec::Alac, None, Target::Alac, none), Verdict::Same);
        // 有损不能转无损
        assert_eq!(
            judge(Codec::Mp3, Some(320), Target::Flac, none),
            Verdict::NeedLossless
        );
        assert_eq!(
            judge(Codec::Aac, None, Target::Alac, none),
            Verdict::NeedLossless
        );
        // 有损到有损：不同编码照转（标记有损源）
        assert_eq!(
            judge(Codec::Mp3, Some(320), Target::Aac(256), none),
            conv(true)
        );
        assert_eq!(
            judge(Codec::Vorbis, None, Target::Mp3Cbr(192), none),
            conv(true)
        );
        // 同为 mp3 / aac：源码率更高才压缩
        assert_eq!(
            judge(Codec::Mp3, Some(320), Target::Mp3Cbr(128), none),
            conv(true)
        );
        assert_eq!(
            judge(Codec::Mp3, Some(128), Target::Mp3Cbr(320), none),
            Verdict::Same
        );
        assert_eq!(
            judge(Codec::Mp3, Some(256), Target::Mp3Vbr(0), none),
            conv(true)
        );
        assert_eq!(
            judge(Codec::Mp3, None, Target::Mp3Cbr(128), none),
            Verdict::Same
        );
        assert_eq!(
            judge(Codec::Aac, Some(256), Target::Aac(128), none),
            conv(true)
        );
    }

    #[test]
    fn skip_lossy_verdicts() {
        let none = Options::default();
        let skipped = |src, kbps, dst| judge_skip_lossy(src, kbps, dst, none);
        // 不同编码的有损转有损：跳过
        assert_eq!(
            skipped(Codec::Vorbis, None, Target::Mp3Cbr(320)),
            Verdict::LossyToLossy
        );
        assert_eq!(
            skipped(Codec::Mp3, Some(320), Target::Aac(256)),
            Verdict::LossyToLossy
        );
        assert_eq!(
            skipped(Codec::Aac, Some(256), Target::Mp3Vbr(0)),
            Verdict::LossyToLossy
        );
        // 同编码降码率仍然压缩
        assert_eq!(
            skipped(Codec::Mp3, Some(320), Target::Mp3Cbr(128)),
            Verdict::Convert { lossy_source: true }
        );
        assert_eq!(
            skipped(Codec::Aac, Some(256), Target::Aac(128)),
            Verdict::Convert { lossy_source: true }
        );
        // 无损源、同格式、有损转无损不受影响
        assert_eq!(
            skipped(Codec::Flac, None, Target::Mp3Cbr(320)),
            Verdict::Convert {
                lossy_source: false
            }
        );
        assert_eq!(
            skipped(Codec::Mp3, Some(128), Target::Mp3Cbr(320)),
            Verdict::Same
        );
        assert_eq!(
            skipped(Codec::Mp3, Some(320), Target::Flac),
            Verdict::NeedLossless
        );
    }

    #[test]
    fn lossy_replace_paths() {
        let d = tmpdir("replace-paths");
        let root = d.join("lib");
        let out = d.join("out");
        std::fs::create_dir_all(root.join("周杰伦")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let ogg = root.join("周杰伦/晴天.ogg");
        std::fs::write(&ogg, b"ogg").unwrap();
        // 没有旧转码文件：只放原文件
        let r = lossy_replace(&root, &ogg, Target::Mp3Cbr(320), &out);
        assert_eq!(r.to, out.join("周杰伦/晴天.ogg"));
        assert_eq!(r.remove, None);
        // 有旧转码文件：删掉它
        let stale = out.join("周杰伦/晴天.mp3");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, b"mp3").unwrap();
        let r = lossy_replace(&root, &ogg, Target::Mp3Cbr(320), &out);
        assert_eq!(r.to, out.join("周杰伦/晴天.ogg"));
        assert_eq!(r.remove, Some(stale));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn output_inside_root_is_not_rescanned() {
        let root = Path::new("/m");
        assert!(scanned(root, Path::new("/m/a.flac"), None));
        assert!(scanned(root, Path::new("/m/a.flac"), Some(Path::new("/o"))));
        assert!(scanned(
            root,
            Path::new("/m/a.flac"),
            Some(Path::new("/m/out"))
        ));
        assert!(!scanned(
            root,
            Path::new("/m/out/a.ogg"),
            Some(Path::new("/m/out"))
        ));
        // 输出目录等于扫描根：原地镜像，照常处理
        assert!(scanned(root, Path::new("/m/a.ogg"), Some(Path::new("/m"))));
    }

    #[tokio::test]
    async fn replace_lossy_copies_then_removes_stale() {
        let d = tmpdir("replace-copy");
        let from = d.join("a.ogg");
        let to = d.join("out/a.ogg");
        let stale = d.join("out/a.mp3");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&from, b"original-bytes").unwrap();
        std::fs::write(&stale, b"converted").unwrap();
        let r = replace_lossy(&from, &to, Some(&stale)).await.unwrap();
        assert_eq!(r.to, to);
        assert_eq!(r.removed, Some(stale.clone()));
        assert_eq!(std::fs::read(&to).unwrap(), b"original-bytes");
        assert!(from.exists());
        assert!(!stale.exists());
        // 没有旧文件也能复制（已存在则覆盖）
        let r = replace_lossy(&from, &to, None).await.unwrap();
        assert_eq!(r.removed, None);
        assert_eq!(std::fs::read(&to).unwrap(), b"original-bytes");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn args_mp3_cbr_with_cover() {
        let a = strs(&ffmpeg_args(
            Path::new("in.flac"),
            Path::new("out.mp3.uta-tmp"),
            Target::Mp3Cbr(320),
            Options::default(),
            true,
        ));
        let joined = a.join(" ");
        assert!(joined.contains("-i in.flac -map 0:a:0 -map 0:v:0? -c:v copy"));
        assert!(joined.contains("-map_metadata 0 -c:a libmp3lame -b:a 320k -id3v2_version 3"));
        assert!(joined.ends_with("-f mp3 out.mp3.uta-tmp"));
    }

    #[test]
    fn args_without_cover_has_no_video_mapping() {
        let a = strs(&ffmpeg_args(
            Path::new("in.flac"),
            Path::new("o"),
            Target::Aac(256),
            Options::default(),
            false,
        ))
        .join(" ");
        assert!(!a.contains("0:v"));
        assert!(a.contains("-c:a aac -b:a 256k -f mp4 o"));
    }

    #[test]
    fn args_vbr() {
        let a = strs(&ffmpeg_args(
            Path::new("i"),
            Path::new("o"),
            Target::Mp3Vbr(0),
            Options::default(),
            false,
        ))
        .join(" ");
        assert!(a.contains("-c:a libmp3lame -q:a 0"));
    }

    #[test]
    fn args_lossless_depth_and_rate() {
        let o = |bits, rate| Options {
            sample_rate: rate,
            bit_depth: bits,
        };
        let join =
            |t, opts| strs(&ffmpeg_args(Path::new("i"), Path::new("o"), t, opts, false)).join(" ");
        assert!(
            join(Target::Flac, o(Some(16), Some(44100)))
                .contains("-c:a flac -sample_fmt s16 -ar 44100")
        );
        assert!(
            join(Target::Flac, o(Some(24), None))
                .contains("-sample_fmt s32 -bits_per_raw_sample 24")
        );
        assert!(join(Target::Alac, o(Some(16), None)).contains("-c:a alac -sample_fmt s16p"));
        assert!(
            join(Target::Alac, o(Some(24), None))
                .contains("-sample_fmt s32p -bits_per_raw_sample 24")
        );
        let plain = join(Target::Alac, Options::default());
        assert!(!plain.contains("-sample_fmt") && !plain.contains("-ar"));
    }

    #[test]
    fn encoder_listing() {
        let listing = " Encoders:\n V..... = Video\n ------\n A....D aac                  AAC (Advanced Audio Coding)\n A....D libmp3lame           libmp3lame MP3 (codec mp3)\n V....D mjpeg                MJPEG\n S..... ssa                  ASS\n";
        assert!(has_encoder(listing, "aac"));
        assert!(has_encoder(listing, "libmp3lame"));
        assert!(!has_encoder(listing, "alac"));
        // 视频 / 字幕编码器不算
        assert!(!has_encoder(listing, "mjpeg"));
        assert!(!has_encoder(listing, "ssa"));
    }

    #[test]
    fn search_finds_first_match() {
        let a = tmpdir("search-a");
        let b = tmpdir("search-b");
        assert_eq!(search("ffmpeg-x", &[a.clone(), b.clone()]), None);
        std::fs::write(b.join("ffmpeg-x"), b"").unwrap();
        assert_eq!(
            search("ffmpeg-x", &[a.clone(), b.clone()]),
            Some(b.join("ffmpeg-x"))
        );
        std::fs::write(a.join("ffmpeg-x"), b"").unwrap();
        assert_eq!(
            search("ffmpeg-x", &[a.clone(), b]),
            Some(a.join("ffmpeg-x"))
        );
    }

    #[test]
    fn explicit_ffmpeg_path() {
        let d = tmpdir("explicit");
        let exe = d.join(exe_name());
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(find_ffmpeg(Some(&exe)).unwrap(), exe);
        // 给目录也行
        assert_eq!(find_ffmpeg(Some(&d)).unwrap(), exe);
        assert!(find_ffmpeg(Some(&d.join("nope"))).is_err());
    }

    #[test]
    fn alac_sample_entry() {
        let moov = |fourcc: &[u8; 4]| {
            let mut v = b"....trak..stsd".to_vec();
            v.extend([0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 36]);
            v.extend(fourcc);
            v
        };
        assert!(sample_entry_is_alac(&moov(b"alac")));
        assert!(!sample_entry_is_alac(&moov(b"mp4a")));
        // 标签文字里出现 "alac"（如 Palace）不算
        let tagged = b"..Palace..stsd\0\0\0\0\0\0\0\x01\0\0\0\x24mp4a";
        assert!(!sample_entry_is_alac(tagged));
        assert!(!sample_entry_is_alac(b"no sample table"));
    }

    #[test]
    fn tmp_name_is_not_audio() {
        let t = tmp_path(Path::new("/m/a/晴天.m4a"));
        assert_eq!(t, Path::new("/m/a/晴天.m4a.uta-tmp"));
        assert!(codec_of(&t, false).is_none());
    }

    #[test]
    fn target_in_output_dir() {
        let root = Path::new("/m");
        let f = Path::new("/m/周杰伦/晴天.flac");
        let out = Path::new("/o");
        assert_eq!(
            target_path(root, f, Target::Mp3Vbr(0), Some(out)),
            Path::new("/o/周杰伦/晴天.mp3")
        );
        assert_eq!(
            target_path(root, f, Target::Alac, None),
            Path::new("/m/周杰伦/晴天.m4a")
        );
        // 文件不在根下时只取文件名
        assert_eq!(
            target_path(Path::new("/x"), f, Target::Flac, Some(out)),
            Path::new("/o/晴天.flac")
        );
    }

    #[test]
    fn on_download_target_path_keeps_dots_in_stem() {
        let c = OnDownload {
            target: Target::Alac,
            ffmpeg: PathBuf::from("ffmpeg"),
            opts: Options::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(1)),
        };
        assert_eq!(
            c.target_path(Path::new("/m/Mr. Brightside - The Killers.flac")),
            Path::new("/m/Mr. Brightside - The Killers.m4a")
        );
    }

    /// 需要本机有 ffmpeg（带 alac / libmp3lame）：`cargo test -- --ignored on_download_real`
    #[tokio::test]
    #[ignore]
    async fn on_download_real_ffmpeg() {
        let d = tmpdir("ondl");
        let ffmpeg = find_ffmpeg(None).unwrap();
        let make = |name: &str, extra: &[&str]| {
            let out = d.join(name);
            let st = std::process::Command::new(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
                .arg("sine=frequency=440:duration=1")
                .args(extra)
                .arg(&out)
                .status()
                .unwrap();
            assert!(st.success());
            out
        };
        let flac = make("a - b.flac", &[]);
        let mp3 = make("c.mp3", &["-b:a", "128k"]);

        let alac = OnDownload::new(Target::Alac, Options::default(), Some(&ffmpeg)).unwrap();
        match alac.run(&flac).await.unwrap() {
            AfterDownload::Converted(to) => {
                assert_eq!(to, d.join("a - b.m4a"));
                assert!(to.exists() && !flac.exists());
                assert!(is_alac(&to));
            }
            other => panic!("{other:?}"),
        }
        // 有损不转无损，原文件保留
        assert!(matches!(
            alac.run(&mp3).await.unwrap(),
            AfterDownload::Kept(_)
        ));
        assert!(mp3.exists());
        // 同编码且码率不高于目标：不重新编码
        let mp3_320 =
            OnDownload::new(Target::Mp3Cbr(320), Options::default(), Some(&ffmpeg)).unwrap();
        assert!(matches!(
            mp3_320.run(&mp3).await.unwrap(),
            AfterDownload::Kept(_)
        ));
        // 目标位置已有文件：不覆盖
        let flac2 = make("c.flac", &[]);
        assert!(matches!(
            mp3_320.run(&flac2).await.unwrap(),
            AfterDownload::Kept(_)
        ));
        assert!(flac2.exists());
        // 同为 flac 但要求降到 16bit / 44.1k：原地重新编码
        let hires = make(
            "h.flac",
            &[
                "-ar",
                "96000",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24",
            ],
        );
        let down = Options {
            sample_rate: Some(44100),
            bit_depth: Some(16),
        };
        let flac16 = OnDownload::new(Target::Flac, down, Some(&ffmpeg)).unwrap();
        match flac16.run(&hires).await.unwrap() {
            AfterDownload::Converted(to) => assert_eq!(to, hires),
            other => panic!("{other:?}"),
        }
        let (_, props) = tags::read_audio(&hires).unwrap();
        assert_eq!((props.sample_rate, props.bits), (Some(44100), Some(16)));
        // 已经不高于要求：不动
        assert!(matches!(
            flac16.run(&hires).await.unwrap(),
            AfterDownload::Kept(_)
        ));
        // 有损目标不接受降采样参数
        assert!(OnDownload::new(Target::Aac(256), down, Some(&ffmpeg)).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
