//! 文件名模板：`{title} - {artist}`、`{track:02}. {title}`、`{artist}/{album}/{title}` 等。
//!
//! 模板中的 `/` 表示子目录；字段值里的 `/` 不会产生目录（先替换成 `_`）。
//! 字段为空时替换为空串，再去掉各级名称首尾多余的分隔符（`. `、` - ` 等）。

use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::download::sanitize_filename;
use crate::model::Song;

/// 单曲默认模板（与旧版文件名一致）。
pub const DEFAULT_SINGLE: &str = "{title} - {artist}";
/// 带曲序（专辑 / 歌手下载）时的默认模板。
pub const DEFAULT_ALBUM: &str = "{track:02}. {title} - {artist}";

const FIELDS: &[&str] = &["title", "artist", "album", "track", "disc", "id", "source"];

/// 命名规则：有曲序的歌用 `album`，否则用 `single`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Naming {
    pub single: String,
    pub album: String,
}

impl Default for Naming {
    fn default() -> Self {
        Self {
            single: DEFAULT_SINGLE.into(),
            album: DEFAULT_ALBUM.into(),
        }
    }
}

impl Naming {
    /// 歌曲相对输出目录的路径（不含扩展名）。
    pub fn relative_stem(&self, song: &Song) -> PathBuf {
        let tpl = if song.track.is_some() {
            &self.album
        } else {
            &self.single
        };
        render(tpl, song)
    }
}

/// 模板中的一个占位符：字段名 + 可选的补零宽度（`{track:02}`）。
#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Field { name: &'a str, width: usize },
}

fn parse(tpl: &str) -> Result<Vec<Piece<'_>>> {
    let mut out = Vec::new();
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            out.push(Piece::Text(&rest[..open]));
        }
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            bail!("文件名模板缺少 `}}`：{tpl}");
        };
        let inner = &after[..close];
        let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
        if !FIELDS.contains(&name) {
            bail!(
                "文件名模板里有未知字段 {{{name}}}，可用：{}",
                FIELDS
                    .iter()
                    .map(|f| format!("{{{f}}}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        let width = if spec.is_empty() {
            0
        } else {
            match spec.parse::<usize>() {
                Ok(w) if spec.starts_with('0') && w <= 9 => w,
                _ => bail!("文件名模板 {{{inner}}} 的格式只支持补零宽度，如 {{{name}:02}}"),
            }
        };
        out.push(Piece::Field { name, width });
        rest = &after[close + 1..];
    }
    if rest.contains('}') {
        bail!("文件名模板多了 `}}`：{tpl}");
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest));
    }
    if !out.iter().any(|p| matches!(p, Piece::Field { .. })) {
        bail!("文件名模板至少要包含一个字段（如 {{title}}）：{tpl}");
    }
    Ok(out)
}

/// 检查模板是否合法（命令行与配置文件读入时调用）。
pub fn validate(tpl: &str) -> Result<()> {
    if tpl.trim().is_empty() {
        bail!("文件名模板不能为空");
    }
    if tpl.starts_with('/') {
        bail!("文件名模板不能以 / 开头（只能是输出目录下的相对路径）：{tpl}");
    }
    parse(tpl).map(|_| ())
}

fn field(song: &Song, name: &str) -> String {
    match name {
        "title" => song.title.clone(),
        "artist" => song.singer_text(),
        "album" => song.album.clone(),
        "track" => song.track.map(|t| t.number.to_string()).unwrap_or_default(),
        "disc" => song
            .track
            .and_then(|t| t.disc)
            .map(|(d, _)| d.to_string())
            .unwrap_or_default(),
        "id" => song.id.clone(),
        "source" => song.source.to_string(),
        _ => String::new(),
    }
}

/// 一级名称中的片段：模板字面文本，或字段值。
enum Seg {
    Lit(String),
    Val(String),
}

/// 拼接一级名称：空字段两侧的字面文本只保留一份，首尾的字面分隔符去掉；字段值本身不动
/// （歌名 `...Ready For It?` 开头的点要保留）。
fn join_component(segs: Vec<Seg>) -> String {
    const SEPS: &[char] = &[' ', '-', '.', '_', '·'];
    let mut segs: Vec<Seg> = segs
        .into_iter()
        .filter(|s| !matches!(s, Seg::Lit(t) | Seg::Val(t) if t.is_empty()))
        .collect();
    // 相邻两段字面文本说明中间的字段为空：只保留前一段
    segs.dedup_by(|b, a| matches!((a, b), (Seg::Lit(_), Seg::Lit(_))));
    if let Some(Seg::Lit(t)) = segs.first_mut() {
        *t = t.trim_start_matches(SEPS).to_string();
    }
    if let Some(Seg::Lit(t)) = segs.last_mut() {
        *t = t.trim_end_matches(SEPS).to_string();
    }
    segs.into_iter()
        .map(|s| match s {
            Seg::Lit(t) | Seg::Val(t) => t,
        })
        .collect()
}

/// 渲染模板（调用方保证已 `validate`；非法模板退回默认单曲模板）。
pub fn render(tpl: &str, song: &Song) -> PathBuf {
    let pieces = parse(tpl).unwrap_or_else(|_| parse(DEFAULT_SINGLE).expect("默认模板"));
    // 按模板字面文本里的 `/` 分成多级
    let mut comps: Vec<Vec<Seg>> = vec![vec![]];
    for p in pieces {
        match p {
            Piece::Text(t) => {
                let mut parts = t.split('/');
                if let Some(first) = parts.next() {
                    comps
                        .last_mut()
                        .expect("至少一级")
                        .push(Seg::Lit(first.into()));
                }
                for part in parts {
                    comps.push(vec![Seg::Lit(part.into())]);
                }
            }
            Piece::Field { name, width } => {
                let v = field(song, name).replace(['/', '\\'], "_");
                let v = if v.is_empty() {
                    v
                } else {
                    format!("{v:0>width$}")
                };
                comps.last_mut().expect("至少一级").push(Seg::Val(v));
            }
        }
    }
    let mut path = PathBuf::new();
    for segs in comps {
        let name = join_component(segs);
        if !name.trim().is_empty() {
            path.push(sanitize_filename(&name));
        }
    }
    if path.as_os_str().is_empty() {
        path.push(sanitize_filename(&song.title));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SourceKind, Track};

    fn song() -> Song {
        Song {
            source: SourceKind::Qq,
            id: "001abc".into(),
            title: "晴天".into(),
            singers: vec!["周杰伦".into()],
            album: "叶惠美".into(),
            ..Song::default()
        }
    }

    fn tracked(n: u32, disc: Option<(u32, u32)>) -> Song {
        Song {
            track: Some(Track {
                number: n,
                total: 10,
                disc,
            }),
            ..song()
        }
    }

    #[test]
    fn default_single_matches_old_stem() {
        assert_eq!(
            render(DEFAULT_SINGLE, &song()),
            PathBuf::from("晴天 - 周杰伦")
        );
    }

    #[test]
    fn album_template_pads_track() {
        assert_eq!(
            render(DEFAULT_ALBUM, &tracked(3, None)),
            PathBuf::from("03. 晴天 - 周杰伦")
        );
        assert_eq!(
            render("{disc}-{track:02} {title}", &tracked(12, Some((2, 2)))),
            PathBuf::from("2-12 晴天")
        );
    }

    #[test]
    fn empty_fields_are_tidied() {
        // 没有曲序：去掉开头的 ". "
        assert_eq!(
            render(DEFAULT_ALBUM, &song()),
            PathBuf::from("晴天 - 周杰伦")
        );
        let no_singer = Song {
            singers: vec![],
            ..song()
        };
        assert_eq!(render(DEFAULT_SINGLE, &no_singer), PathBuf::from("晴天"));
        let no_album = Song {
            album: String::new(),
            ..song()
        };
        assert_eq!(
            render("{artist} - {album} - {title}", &no_album),
            PathBuf::from("周杰伦 - 晴天")
        );
    }

    #[test]
    fn slash_makes_dirs_but_values_do_not() {
        assert_eq!(
            render("{artist}/{album}/{title}", &song()),
            ["周杰伦", "叶惠美", "晴天"].iter().collect::<PathBuf>()
        );
        let acdc = Song {
            singers: vec!["AC/DC".into()],
            ..song()
        };
        assert_eq!(
            render("{artist}/{title}", &acdc),
            ["AC_DC", "晴天"].iter().collect::<PathBuf>()
        );
        // 空的目录层级被跳过
        let no_album = Song {
            album: String::new(),
            ..song()
        };
        assert_eq!(render("{album}/{title}", &no_album), PathBuf::from("晴天"));
    }

    #[test]
    fn leading_dots_in_values_are_kept() {
        let s = Song {
            title: "...Ready For It?".into(),
            singers: vec!["Taylor Swift".into()],
            ..song()
        };
        assert_eq!(
            render(DEFAULT_SINGLE, &s),
            PathBuf::from("...Ready For It_ - Taylor Swift")
        );
    }

    #[test]
    fn other_fields() {
        assert_eq!(
            render("{title} [{source} {id}]", &song()),
            PathBuf::from("晴天 [qq 001abc]")
        );
    }

    #[test]
    fn naming_picks_template_by_track() {
        let n = Naming::default();
        assert_eq!(n.relative_stem(&song()), PathBuf::from("晴天 - 周杰伦"));
        assert_eq!(
            n.relative_stem(&tracked(1, None)),
            PathBuf::from("01. 晴天 - 周杰伦")
        );
    }

    #[test]
    fn validation() {
        assert!(validate("{title} - {artist}").is_ok());
        assert!(validate("{track:02}. {title}").is_ok());
        assert!(validate("{titel}").is_err());
        assert!(validate("{title").is_err());
        assert!(validate("title}").is_err());
        assert!(validate("plain").is_err());
        assert!(validate("").is_err());
        assert!(validate("/abs/{title}").is_err());
        assert!(validate("{track:2x}").is_err());
        assert!(validate("{track:2}").is_err());
    }
}
