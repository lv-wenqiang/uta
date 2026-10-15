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
            std::fs::write(&path, include_str!("../../config.example.toml"))
                .with_context(|| format!("无法写入 {}", path.display()))?;
            eprintln!("已生成 {}，按需修改 [defaults] 等配置", path.display());
        }
    }
    Ok(true)
}
