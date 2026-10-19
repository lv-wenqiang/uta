//! `uta config`。

use std::path::Path;

use anyhow::{Context, Result};

use crate::cli::ConfigAction;

pub fn config(action: &ConfigAction, explicit: Option<&Path>) -> Result<bool> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => crate::config::default_path().context("无法确定配置目录")?,
    };
    match action {
        ConfigAction::Path => {
            let state = if path.exists() {
                "已存在"
            } else {
                "不存在"
            };
            println!("{}", path.display());
            eprintln!("（{state}）");
        }
        ConfigAction::Init { force } => {
            if path.exists() && !force {
                anyhow::bail!("{} 已存在，如需覆盖请加 --force", path.display());
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("无法创建目录 {}", dir.display()))?;
            }
            std::fs::write(&path, crate::config::EXAMPLE)
                .with_context(|| format!("无法写入 {}", path.display()))?;
            eprintln!("已生成 {}，按需修改 [defaults] 等配置", path.display());
        }
        ConfigAction::Update { dry_run } => {
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    anyhow::bail!("{} 不存在，请先运行 uta config init", path.display())
                }
                Err(e) => {
                    return Err(e).with_context(|| format!("无法读取 {}", path.display()));
                }
            };
            let missing = crate::config::missing_endpoints(&text)
                .with_context(|| format!("配置文件格式错误：{}", path.display()))?;
            if missing.is_empty() {
                eprintln!("{} 已包含全部第三方接口，无需补充", path.display());
                return Ok(true);
            }
            let names = missing
                .iter()
                .map(|s| format!("[{}]", s.name))
                .collect::<Vec<_>>()
                .join(" ");
            let snippet = missing
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            if *dry_run {
                println!("{snippet}");
                eprintln!("（--dry-run：以上 {names} 未写入 {}）", path.display());
                return Ok(true);
            }
            let new = crate::config::append_endpoints(&text, &missing);
            if let Err(e) = crate::config::Config::parse(&new) {
                println!("{snippet}");
                anyhow::bail!(
                    "追加后配置无法解析（{e:#}），未修改文件；请把上面的内容手动粘贴到 {}",
                    path.display()
                );
            }
            // 先写临时文件再改名，中途失败不会留下半个配置
            let tmp = path.with_extension("toml.tmp");
            std::fs::write(&tmp, &new).with_context(|| format!("无法写入 {}", tmp.display()))?;
            std::fs::rename(&tmp, &path).with_context(|| format!("无法写入 {}", path.display()))?;
            eprintln!("已把 {names} 追加到 {}", path.display());
        }
    }
    Ok(true)
}
