//! 网易云排行榜（榜单即歌单）。

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::Session;
use crate::model::Chart;

const TOPLIST: &str = "https://music.163.com/api/toplist";

/// 解析榜单列表：`list[]`。实测有 `ToplistType`（S/N/O/H）的是官方榜，其余为特色榜；
/// 榜单 id 就是歌单 id，曲目走 [`super::playlist::playlist`]。
pub fn parse_toplist(v: &Value) -> Vec<Chart> {
    v.get("list")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|t| {
            let id = t.get("id").and_then(Value::as_u64)?;
            let s = |k: &str| {
                t.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string()
            };
            let official = t.get("ToplistType").is_some_and(|x| !x.is_null());
            Some(Chart {
                id: id.to_string(),
                name: s("name"),
                group: if official { "官方榜" } else { "特色榜" }.into(),
                update: s("updateFrequency"),
                count: t.get("trackCount").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect()
}

pub async fn toplist(session: &Session) -> Result<Vec<Chart>> {
    let v = session
        .get_json(TOPLIST)
        .await
        .context("获取网易云榜单列表失败")?;
    let charts = parse_toplist(&v);
    if charts.is_empty() {
        bail!("网易云榜单列表为空");
    }
    Ok(charts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn toplist_groups() {
        let v = json!({"code": 200, "list": [
            {"id": 3778678, "name": "热歌榜", "updateFrequency": "刚刚更新", "trackCount": 200, "ToplistType": "H"},
            {"id": 71384707, "name": "网易云古典榜", "updateFrequency": "每周四更新", "trackCount": 100, "ToplistType": null},
            {"name": "无 id"}
        ]});
        let c = parse_toplist(&v);
        assert_eq!(c.len(), 2);
        assert_eq!(
            (c[0].id.as_str(), c[0].group.as_str(), c[0].count),
            ("3778678", "官方榜", 200)
        );
        assert_eq!(
            (c[1].group.as_str(), c[1].update.as_str()),
            ("特色榜", "每周四更新")
        );
    }
}
