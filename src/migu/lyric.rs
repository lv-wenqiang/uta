//! 咪咕歌词：`listen-url` 返回的 `lrcUrl` 是 CDN 上的纯文本 LRC（UTF-8）。

use anyhow::{Context, Result};
use serde_json::Value;

use super::Session;
use super::resolve::listen;

/// 歌词（已清理的 LRC）；没有 `lrcUrl` 返回 `Ok(None)`。
pub async fn lyric(session: &Session, id: &str) -> Result<Option<String>> {
    let data = listen(session, id).await?;
    let Some(url) = data
        .get("lrcUrl")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http"))
    else {
        return Ok(None);
    };
    let bytes = crate::net::send(session.client.get(url))
        .await
        .context("请求咪咕歌词失败")?
        .error_for_status()?
        .bytes()
        .await
        .context("读取咪咕歌词失败")?;
    let cleaned = crate::lrc::clean(&String::from_utf8_lossy(&bytes));
    Ok((!cleaned.is_empty()).then_some(cleaned))
}
