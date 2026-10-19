//! 咪咕音乐协议实现（移植自 musicdl `migu.py`），只做搜索与下载（含歌词）。
//!
//! 搜索是明文接口；取链接口 `listen-url` 的响应用固定 key 做了字节偏移混淆（见 `decrypt`）。
//! 免登录最高拿到 MP3 320k：取链接口只给 128k 链接，把路径里的 `MP3_128_16_Stero` 换成
//! `MP3_320_16_Stero` 即是同一首的 320k 文件（实测大小与搜索结果的 HQ 一致）。不接第三方，
//! 也不参与跨音源补链。

pub mod lyric;
pub mod resolve;
pub mod search;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::model::{Song, SourceKind};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";

/// 一次运行共享的咪咕上下文。
pub struct Session {
    pub client: reqwest::Client,
}

impl Session {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// 带 H5 客户端请求头的 GET。
    fn get(&self, url: &str) -> reqwest::RequestBuilder {
        self.client
            .get(url)
            .header("User-Agent", UA)
            .header("Origin", "https://h5.nf.migu.cn")
            .header("Referer", "https://h5.nf.migu.cn/")
            .header("ua", "Android_migu")
            .header("version", "6.8.8")
            .header("channel", "014021I")
            .header("subchannel", "014021I")
    }
}

/// 咪咕接口的 `code` 为 `"000000"` 表示成功。
fn check_code(v: Value) -> Result<Value> {
    match v.get("code").and_then(Value::as_str) {
        Some("000000") => Ok(v),
        code => bail!(
            "咪咕接口返回 code={}（{}）",
            code.unwrap_or("无"),
            v.get("info").and_then(Value::as_str).unwrap_or_default()
        ),
    }
}

const MAGIC: &[u8] = b"\xab\xcd\x01";
const KEY: &[u8] = b"Jk8qzuePiJ1qE3mDYhLQ3T73DtDoAhLP";

/// 解混淆：以 `ab cd 01` 开头时，第 4 字节是 seed，其后每字节 `b + seed - key[i]`（mod 256）；
/// 否则原样返回。
fn decrypt(raw: &[u8]) -> Vec<u8> {
    match raw.strip_prefix(MAGIC).and_then(|r| r.split_first()) {
        Some((&seed, body)) => body
            .iter()
            .zip(KEY.iter().cycle())
            .map(|(&b, &k)| b.wrapping_add(seed).wrapping_sub(k))
            .collect(),
        None => raw.to_vec(),
    }
}

/// 解析接口响应（可能是混淆过的）为 JSON 并检查 `code`。
fn parse_body(raw: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(&decrypt(raw)).context("咪咕响应不是 JSON")?;
    check_code(v)
}

/// 歌曲 id：取链需要 contentId 与 copyrightId 两个值，合成 `contentId_copyrightId`。
pub fn make_id(content_id: &str, copyright_id: &str) -> String {
    format!("{content_id}_{copyright_id}")
}

/// 拆开 `make_id` 生成的 id。
pub fn split_id(id: &str) -> Option<(&str, &str)> {
    id.split_once('_')
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
}

/// 封面：CDN 上同一路径换成 `.jpg` 即是 800×800 JPEG（标签只支持 JPEG / PNG，不支持 webp）。
fn cover_url(img: &str) -> Option<String> {
    let img = img.trim();
    if img.is_empty() {
        return None;
    }
    let img = if img.starts_with("http") {
        img.to_string()
    } else {
        format!("https://d.musicapp.migu.cn{img}")
    };
    Some(match img.strip_suffix(".webp") {
        Some(base) => format!("{base}.jpg"),
        None => img,
    })
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default().trim()
}

/// 各品质的文件大小（字节）：`rateFormats` / `newRateFormats` 中 `formatType` 对应的 `size`
/// （无损档只有 `androidSize`）。
fn format_size(v: &Value, tone: &str) -> u64 {
    ["newRateFormats", "rateFormats"]
        .iter()
        .filter_map(|k| v.get(*k).and_then(Value::as_array))
        .flatten()
        .filter(|f| str_of(f, "formatType") == tone)
        .find_map(|f| {
            ["size", "androidSize"]
                .iter()
                .find_map(|k| str_of(f, k).parse::<u64>().ok())
        })
        .unwrap_or(0)
}

/// 解析取链接口 `data.song`（单曲 `uta get <id>` 用；没有各品质大小）。
pub fn song_from_listen(v: &Value) -> Option<Song> {
    let (content, copyright) = (str_of(v, "contentId"), str_of(v, "copyrightId"));
    if content.is_empty() || copyright.is_empty() {
        return None;
    }
    let singers = v
        .get("singerList")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|s| str_of(s, "name").to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let cover = ["img3", "img2", "img1"]
        .iter()
        .map(|k| str_of(v, k))
        .find(|i| !i.is_empty())
        .and_then(cover_url);
    Some(Song {
        source: SourceKind::Migu,
        id: make_id(content, copyright),
        title: str_of(v, "songName").to_string(),
        singers,
        album: str_of(v, "album").to_string(),
        album_id: str_of(v, "albumId").to_string(),
        interval: v.get("duration").and_then(Value::as_u64).unwrap_or(0),
        cover_url: cover,
        ..Song::default()
    })
}

/// 解析一首搜索结果。搜索结果没有时长：用 HQ（恒定 320kbps）或 PQ（128kbps）的大小估算，
/// 实测与取链接口给出的 `duration` 一致。
pub fn song_from_json(v: &Value) -> Option<Song> {
    let (content, copyright) = (str_of(v, "contentId"), str_of(v, "copyrightId"));
    if content.is_empty() || copyright.is_empty() {
        return None;
    }
    let names = |k: &str| -> Vec<Value> {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let singers: Vec<String> = names("singers")
        .iter()
        .map(|s| str_of(s, "name").to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let albums = names("albums");
    let album = albums.first();
    let (hq, pq) = (format_size(v, "HQ"), format_size(v, "PQ"));
    let interval = if hq > 0 {
        (hq + 20_000) / 40_000
    } else {
        (pq + 8_000) / 16_000
    };
    let cover = v
        .get("imgItems")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .map(|i| str_of(i, "img"))
        .and_then(cover_url);
    Some(Song {
        source: SourceKind::Migu,
        id: make_id(content, copyright),
        title: str_of(v, "name").to_string(),
        singers,
        album: album.map(|a| str_of(a, "name")).unwrap_or_default().into(),
        album_id: album.map(|a| str_of(a, "id")).unwrap_or_default().into(),
        interval,
        size_flac: format_size(v, "SQ"),
        size_320mp3: hq,
        size_hires: 0,
        cover_url: cover,
        track: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decrypt_roundtrip() {
        let plain = br#"{"code":"000000","data":{"url":"x"}}"#;
        let seed = 0x6b;
        let mut raw = MAGIC.to_vec();
        raw.push(seed);
        raw.extend(
            plain
                .iter()
                .zip(KEY.iter().cycle())
                .map(|(&b, &k)| b.wrapping_add(k).wrapping_sub(seed)),
        );
        assert_eq!(decrypt(&raw), plain);
        assert_eq!(parse_body(&raw).unwrap()["data"]["url"], "x");
        // 未混淆的原样解析
        assert_eq!(decrypt(plain), plain);
        assert!(parse_body(r#"{"code":"200000","info":"歌曲下线"}"#.as_bytes()).is_err());
    }

    #[test]
    fn ids() {
        let id = make_id("600902000006889222", "60054701958");
        assert_eq!(id, "600902000006889222_60054701958");
        assert_eq!(split_id(&id), Some(("600902000006889222", "60054701958")));
        assert_eq!(split_id("600902000006889222"), None);
        assert_eq!(split_id("_1"), None);
    }

    #[test]
    fn covers() {
        assert_eq!(
            cover_url("https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/a.webp").as_deref(),
            Some("https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/a.jpg")
        );
        assert_eq!(
            cover_url("/data/a.jpg").as_deref(),
            Some("https://d.musicapp.migu.cn/data/a.jpg")
        );
        assert_eq!(cover_url(""), None);
    }

    #[test]
    fn parse_song() {
        // 实测字段（2026-10-19，search_all "十一月的萧邦" 第 1 条，节选）
        let v = json!({"id": "3215", "resourceType": "2", "contentId": "600902000006889222",
            "copyrightId": "60054701958", "name": "一路向北 (电影《头文字Ｄ》插曲)",
            "singers": [{"id": "112", "name": "周杰伦"}],
            "albums": [{"id": "8591", "name": "十一月的萧邦", "type": "1"}],
            "imgItems": [{"imgSizeType": "01", "img": "https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/5.webp"},
                {"imgSizeType": "03", "img": "https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/7.webp"}],
            "rateFormats": [
                {"resourceType": "3", "formatType": "LQ", "size": "2366567", "fileType": "mp3"},
                {"resourceType": "2", "formatType": "PQ", "size": "4732762", "fileType": "mp3"},
                {"resourceType": "2", "formatType": "HQ", "size": "11831590", "fileType": "mp3"},
                {"resourceType": "E", "formatType": "SQ", "androidSize": "35204176", "iosSize": "36063003"}]});
        let s = song_from_json(&v).unwrap();
        assert_eq!(
            (s.source, s.id.as_str()),
            (SourceKind::Migu, "600902000006889222_60054701958")
        );
        assert_eq!(s.singers, ["周杰伦"]);
        assert_eq!(
            (s.album.as_str(), s.album_id.as_str()),
            ("十一月的萧邦", "8591")
        );
        // 取链接口给出的 duration 为 296
        assert_eq!(s.interval, 296);
        assert_eq!((s.size_320mp3, s.size_flac), (11831590, 35204176));
        assert_eq!(
            s.cover_url.as_deref(),
            Some("https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/7.jpg")
        );
        // 没有 HQ 时用 PQ 估算
        let pq = json!({"contentId": "1", "copyrightId": "2",
            "newRateFormats": [{"formatType": "PQ", "size": "4732762"}]});
        assert_eq!(song_from_json(&pq).unwrap().interval, 296);
        assert!(song_from_json(&json!({"contentId": "1"})).is_none());
    }

    #[test]
    fn parse_listen_song() {
        // 实测 listen-url 的 data.song（2026-10-19，节选）
        let v = json!({"resourceType": "2", "contentId": "600902000006889222", "songId": "3215",
            "songName": "一路向北 (电影《头文字Ｄ》插曲)", "duration": 296,
            "copyrightId": "60054701958", "albumId": "8591", "album": "十一月的萧邦",
            "img1": "https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/5.webp",
            "img3": "https://d.musicapp.migu.cn/data/oss/resource/00/41/zg/7.webp",
            "singerList": [{"id": "112", "name": "周杰伦"}]});
        let s = song_from_listen(&v).unwrap();
        assert_eq!(s.id, "600902000006889222_60054701958");
        assert_eq!(
            (s.title.as_str(), s.album.as_str(), s.interval),
            ("一路向北 (电影《头文字Ｄ》插曲)", "十一月的萧邦", 296)
        );
        assert_eq!(s.singers, ["周杰伦"]);
        assert!(s.cover_url.unwrap().ends_with("/7.jpg"));
        assert!(song_from_listen(&json!({"songName": "x"})).is_none());
    }
}
