# uta — 给 Claude 的项目说明

用 Rust 把 musicdl 的 QQ 音乐 / 网易云音乐搜索下载链路移植成单个静态可执行文件 `uta`。
多音源结构：与音源无关的类型在 `model.rs`，`source.rs` 按 `SourceKind` 分发；各音源协议在自己的模块（`src/qq/`、`src/netease/`、`src/migu/`）。
新音源：加一个模块 + `SourceKind` 变体 + `Sources` 各方法的分支，下载 / 标签 / 表格 / 交互全部复用。
用户界面语言：中文（命令行输出、文档、回复都用中文）。

## 必读

- `README.md` — 目标功能与范围
- `docs/qq-protocol.md`、`docs/netease-protocol.md`、`docs/migu-protocol.md` — 完整协议（接口、参数、响应路径、品质表）。**实现任何网络请求前先读这里。**
- Python 参考实现：`/home/mofeng/play/musicdl`（只读，不要改那个仓库）。协议文档与 Python 源码冲突时，以真实请求结果为准，并更新协议文档。

## 技术约定

- edition 2024，`tokio` 多线程运行时；HTTP 用 `reqwest`（`default-features = false`，启用 `rustls-tls`、`json`、`stream`、`gzip`），**禁止引入 OpenSSL**，保证 `x86_64-unknown-linux-musl` 可全静态构建。
- CLI `clap`（derive）；交互多选 `inquire`；进度 `indicatif`；表格 `comfy-table`；标签 `lofty`；错误 `anyhow` + `thiserror`；日志 `tracing`。
- 加密：`sha1`、`md-5`、`base64`、`rsa`、`aes` + `cbc`（qimei，放在 `qimei` feature 后）；`aes` + `ecb` + `md-5`（网易 eapi，常驻）。
- 模块划分建议：
  - `qq/api.rs`（comm 构造、musicu 请求）
  - `qq/search.rs`
  - `qq/resolve.rs`（vkeys / haitang / tang / GetVkey）
  - `probe.rs`（HEAD/GET 嗅探）
  - `lyric.rs`
  - `download.rs`
  - `tags.rs`
  - `config.rs`
  - `cli.rs`（clap 定义、命令行 / 配置合并成 `Settings`）
  - `ui.rs`（表格、交互选择、格式化）
  - `cmd/`（每个子命令一个文件；`cmd/mod.rs` 放解析、下载汇总等共用流程）
  - `main.rs`（只做分发）
- 所有对外请求设超时（连接 5s、总计 15s），**不允许出现无超时请求**（Python 版卡顿的教训）。
- 接口请求统一走 `net::send`：传输层错误与 5xx/429 最多共 3 次尝试；业务层空结果不重试。qimei（失败有回落）与下载（自带重试）除外。
- 解析各首歌之间完全并发（`buffer_unordered`，默认并发 8）。
- 第三方接口地址与 apiKey 只从 `~/.config/uta/config.toml`（或 `--config`）读取；源码和测试里不得出现真实 key。仓库提供 `config.example.toml`，key 留空。

## 与 Python 版的有意差异

1. vkeys 某档无 url 时降档继续（Python 是直接放弃该接口）。
2. 只保留 L1 的 vkeys + 官方 GetVkey；不移植 L2~L4（例外：tang、haitang，见第 9 条）。xcvts 已下架，已移除。
3. `--lossless`：L1 拿不到无损就直接丢弃该结果，不走兜底。
4. ~~MVP 阶段 QIMEI36 用回落常量~~ —— 实测回落常量被按 QIMEI36 限流（搜索周期性返回空），改为默认请求真实 qimei（`qimei` feature），失败用随机 36 位 hex，**不用回落常量**；搜索空结果时换 QIMEI36 重试。详见 `docs/qq-protocol.md`。
5. 官方 GetVkey 一次请求带全部品质文件名（批量），不逐档串行。
6. vkeys 在 14→9 之后追加 8 档（MP3 320k）：实测 9 档 O800 链接常 404。官方品质表 M800 提前到 O800 之后。
7. `--max-quality` 限制最高档位（默认 master，与 Python 行为一致）。
8. 下载请求用"连接 5s + 读取空闲 15s"代替 15s 总超时（单首可达 200MB）；目标文件已存在则跳过（Python 是另存为 `(1)`）。
9. 例外接入 L2 的 tang 作为无损备用源（L1 中 xcvts、317ak、xingmian 均已失效，只剩 vkeys）；tang 有并发与配额限流，见协议文档。
   另接入 MusicFree 社区插件里的 haitang（无 key，顺序 vkeys → haitang → tang；先 jymaster 再 lossless；只收 QQ 官方 CDN 链接；vkeys 只给到 SQ 时也问它要母带）。
10. 断点续传：`.part` + `.part.etag`，`Range` + `If-Range`；下载失败与 Ctrl-C 保留 `.part`。
11. 网易云：不用 musicdl 自带的默认 `MUSIC_U` Cookie（不做登录）；第三方只接无 key 的 tmetu / chksz / jfjt / yutangxiaowu / cocodownloader / bugpk（被风控或重试后仍连不上时熔断；接口定义集中在 `netease/third_party.rs`），
    不接需要 key 或动态密钥的；拿到无损及以上即停。
12. 咪咕：只做搜索 / 单曲 id / 取链 / 歌词（歌单、专辑、歌手、排行榜等入口直接报错）；只用官方 H5 接口，最高 MP3 320k，
    不接第三方，不参与跨音源补链（`SourceKind::fallback_enabled`）。

## 里程碑

1. **M1**：搜索 + `--json` 输出（不下载），能打印 mid / 歌名 / 歌手 / 专辑 / 时长。
2. **M2**：resolve + probe，表格里显示格式与大小；`--lossless` 过滤。
3. **M3**：交互多选 + 并发下载 + 进度条 + `.lrc`。
4. **M4**：lofty 写标签 + 内嵌封面/歌词。
5. **M5**：musl 静态构建、`config.toml`、错误信息打磨。
6. 之后可选：QMCv2 解密、其他音源（酷狗：免登录取链被风控，待验证）。（qimei、歌单 / 专辑 / 歌手专辑、网易云、排行榜、文件名模板、下载存档、批量输入、`uta tag`、歌手热门歌曲、`.m3u8` 播放列表、用户公开歌单、`uta upgrade`、`uta sync`、`uta dupes`（含 `--clean` / `--delete` 快捷清理）、`uta album --fill`（补全本地专辑）、`uta organize`（离线按专辑归类子文件夹）、`uta convert`（离线调用外部 ffmpeg 转 flac / alac / mp3 / aac，原文件移到 `.uta-converted/`）、下载时转换（`--convert`，转换成功后不保留下载的原文件）、代理、熔断缓存、`--report` 已做；登录 Cookie 暂不做）

每完成一个里程碑：`cargo fmt`、`cargo clippy -- -D warnings`、`cargo test` 全过，并用真实关键词（如"十一月的萧邦"）实际跑一次再报告结果。

## 测试

- 纯函数（searchid、comm 构造、文件名清理、品质表、文件头嗅探、LRC 解码）写单元测试。
- 网络测试标 `#[ignore]`，用 `cargo test -- --ignored` 手动跑。
- 交互界面需要真实 TTY；验证时用 `--json` 或 `get <mid>` 这类非交互子命令。

## 许可

原项目 PolyForm Noncommercial 1.0.0，本项目为衍生作品，同样仅限非商业用途；README 中保留免责声明。
