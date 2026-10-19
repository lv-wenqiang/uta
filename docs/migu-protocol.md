# 咪咕音乐协议

参考 musicdl `musicdl/modules/sources/migu.py`。下文都是 2026-10-19 的真实请求结果。

范围：只做搜索、单曲 id、取链、歌词；不接歌单 / 专辑 / 歌手 / 排行榜。免登录最高 MP3 320k，
不接第三方，也不参与跨音源补链（既不被补，也不给别的音源补）。

## 总链路

```
search(keyword)
  └─ GET c.musicapp.migu.cn/v1.0/content/search_all.do（明文）→ songResultData.result[]
for each song（并行）:
  ├─ GET c.musicapp.migu.cn/strategy/listen-url/h5/v2.4（响应混淆）→ data.url（128k）
  ├─ 路径 MP3_128_16_Stero → MP3_320_16_Stero，probe；不可用则退回 128k
  └─ lyric：listen-url 的 data.lrcUrl → 纯文本 LRC
download：freetyst.nf.migu.cn，不需要 Referer，支持 Range
```

请求头沿用 Python 版的 H5 客户端头（`Origin/Referer: https://h5.nf.migu.cn/`、`ua: Android_migu`、
`version: 6.8.8`、`channel/subchannel: 014021I`）；实测搜索不带这些头也能用。
JSON 里 `code == "000000"` 表示成功。

## 1. 搜索

`GET https://c.musicapp.migu.cn/v1.0/content/search_all.do`

| 参数 | 值 |
|---|---|
| `text` | 关键词 |
| `pageNo` | 从 1 开始 |
| `pageSize` | **最多 20**，传更大也只返回 20 条 |
| `isCopyright` / `sort` | `1` / `1` |
| `searchSwitch` | `{"song":1,"album":0,"singer":0,"tagSong":1,"mvSong":0,"bestShow":1}` |

`songResultData.totalCount` 为总数（字符串）。毫无意义的关键词也会返回 20 条"兜底推荐"（`isFromCache: "1"`）。

`result[]` 字段：

| 字段 | 含义 |
|---|---|
| `contentId` / `copyrightId` | 取链两者缺一不可；Rust 版歌曲 id 合成为 `contentId_copyrightId` |
| `name` | 歌名（常带后缀，如"一路向北 (电影《头文字Ｄ》插曲)"） |
| `singers[].name` | 歌手 |
| `albums[0].id` / `.name` | 专辑 |
| `imgItems[]` | 封面，最后一个（`imgSizeType: "03"`）最大；都是 `.webp` |
| `lyricUrl` | 歌词地址（取链接口也给） |
| `rateFormats[]` / `newRateFormats[]` | 各档 `formatType`（LQ/PQ/HQ/SQ/ZQ…）与 `size`；无损档只有 `androidSize`/`iosSize` |

- **没有时长字段**：HQ 是恒定 320kbps，`size / 40000` 即秒数（《一路向北》11831590 → 296，与取链接口 `duration` 一致）；没有 HQ 时用 PQ（128k）`size / 16000`。
- **封面**：同一路径把 `.webp` 换成 `.jpg` 返回 800×800 JPEG（标签只支持 JPEG/PNG）。

## 2. 取链 `listen-url`

`GET https://c.musicapp.migu.cn/strategy/listen-url/h5/v2.4`，额外请求头 `birth: h5page`、`signature: 1`。

参数：`contentId`、`copyrightId`、`resourceType=2`、`netType=01`、`toneFlag=HQ`、`scene=`、`lowerQualityContentId=<contentId>`。
只给 contentId 时返回成功但 `data` 为空；只给 copyrightId 或 id 不存在时 `code=200000`"歌曲下线暂不支持播放"。

**响应混淆**：响应头 `signature: 1`，正文以 `ab cd 01` 开头，第 4 字节是 seed，其后每字节
`plain[i] = raw[i] + seed - KEY[i % 32]`（mod 256），`KEY = "Jk8qzuePiJ1qE3mDYhLQ3T73DtDoAhLP"`。

`data` 字段：`url`、`audioFormatType`、`lrcUrl`、`song`（`songName`、`singerList[]`、`album`、`albumId`、
`duration` 秒、`img1~3`、`contentId`、`copyrightId`）。单曲 `uta get <id>` 用 `data.song` 作为歌曲信息。

**品质**：不论 `toneFlag` 传 HQ / SQ / ZQ，免登录都返回 `audioFormatType: "PQ"` 的 128k 链接，路径含
`/MP3_128_16_Stero/`。换成 `/MP3_320_16_Stero/` 后是同一首的 320k 文件，大小与搜索结果的 HQ `size` 完全一致。
无损拿不到，`--lossless` 下直接放弃。

## 3. 歌词

`data.lrcUrl`（`d.musicapp.migu.cn/data/oss/resource/...`）直接 GET，UTF-8 纯文本 LRC，不需要 Referer。
