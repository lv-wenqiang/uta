//! 配置文件：`~/.config/qqdl/config.toml` 或 `--config <path>`。
//!
//! 第三方接口地址与 apiKey 只从这里读取，源码中不内置。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use tracing::debug;

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub vkeys: VkeysConfig,
    pub xcvts: XcvtsConfig,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VkeysConfig {
    /// 例：`https://api.vkeys.cn/music/tencent/song/link`；留空则不使用 vkeys。
    pub url: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct XcvtsConfig {
    /// 例：`https://api.xcvts.cn/api/music/qq`；url 或 api_key 留空则不使用 xcvts。
    pub url: String,
    pub api_key: String,
}

impl VkeysConfig {
    pub fn enabled(&self) -> bool {
        !self.url.trim().is_empty()
    }
}

impl XcvtsConfig {
    pub fn enabled(&self) -> bool {
        !self.url.trim().is_empty() && !self.api_key.trim().is_empty()
    }
}

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("qqdl").join("config.toml"))
}

impl Config {
    pub fn parse(text: &str) -> Result<Config> {
        Ok(toml::from_str(text)?)
    }

    /// 读取配置：显式指定的路径必须存在；默认路径不存在时返回空配置。
    pub fn load(explicit: Option<&Path>) -> Result<Config> {
        let (path, required) = match explicit {
            Some(p) => (p.to_path_buf(), true),
            None => match default_path() {
                Some(p) => (p, false),
                None => return Ok(Config::default()),
            },
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                debug!(path = %path.display(), "读取配置");
                Config::parse(&text)
                    .with_context(|| format!("配置文件格式错误：{}", path.display()))
            }
            Err(e) if !required && e.kind() == std::io::ErrorKind::NotFound => {
                debug!(path = %path.display(), "配置文件不存在，使用空配置");
                Ok(Config::default())
            }
            Err(e) => Err(e).with_context(|| format!("无法读取配置文件：{}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full() {
        let c = Config::parse(
            r#"
            [vkeys]
            url = "https://example.com/link"
            [xcvts]
            url = "https://example.com/qq"
            api_key = "k"
            "#,
        )
        .unwrap();
        assert!(c.vkeys.enabled());
        assert!(c.xcvts.enabled());
    }

    #[test]
    fn empty_and_partial() {
        let c = Config::parse("").unwrap();
        assert!(!c.vkeys.enabled());
        assert!(!c.xcvts.enabled());
        let c = Config::parse("[xcvts]\nurl = \"https://x\"\napi_key = \"\"").unwrap();
        assert!(!c.xcvts.enabled());
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::parse("[vkeys]\nurll = \"x\"").is_err());
    }

    #[test]
    fn example_file_parses_and_has_no_key() {
        let c = Config::parse(include_str!("../config.example.toml")).unwrap();
        assert!(c.xcvts.api_key.is_empty());
    }

    #[test]
    fn missing_explicit_path_errors() {
        assert!(Config::load(Some(Path::new("/nonexistent/qqdl.toml"))).is_err());
    }
}
