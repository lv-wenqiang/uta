# 曲库管理与网络改进：设计

日期：2026-10-15。范围：6 个功能，同一分支，按 4 → 3 → 5 → 1 → 2 → 6 的顺序实现，每个功能单独提交。

目标：让 uta 从"下载工具"进一步成为"曲库管理工具"（升级、同步、查重），并改善长期 / 批量使用时的网络体验（代理、熔断缓存、可脚本化的汇总）。

用户已定：upgrade 原文件移到备份目录；只做有损 → 无损；sync 只读配置文件；查重只列出。

---

## 4. 代理

- 全局参数 `--proxy <URL>`；配置 `[network] proxy = "..."`。命令行优先。
- 支持 `http://`、`https://`、`socks5://`、`socks5h://`。reqwest 启用 `socks` feature（纯 Rust，不影响 musl 静态构建）。
- `--proxy none`（或配置 `proxy = "none"`）：`no_proxy()`，连环境变量 `HTTP(S)_PROXY` 也不用。
- 未配置：保持现状（reqwest 默认读环境变量）。
- `net::api_client` / `net::download_client` 接收代理设置；所有客户端（含 qimei、doctor）都从这两个函数构造。
- 非法 URL / 不支持的 scheme：启动时报错并退出，信息中给出示例。

## 3. 熔断状态跨运行缓存

- 新模块 `src/breaker.rs`：
  - 文件 `~/.cache/uta/breakers.json`（`dirs::cache_dir()`），内容 `{ "<key>": { "until": <unix 秒>, "reason": "<文字>" } }`。
  - key：`netease.<接口名>`、`qq.tang`。
  - TTL：被风控 30 分钟；重试后仍连不上 10 分钟；tang 配额耗尽 2 分钟。
  - `Breakers::load()`：读失败 / 损坏 / 过期条目一律忽略（debug 日志）。
  - `Breakers::trip(key, reason, ttl)`：写内存，并立即原子写回文件（写临时文件后 rename），避免 Ctrl-C 丢失。
- 网易 `Session::broken_reason` / `mark_broken` 与 QQ `tang_exhausted` 改为查询 / 写入 `Breakers`（仍保留"只在第一次提示"）。启动时已处于熔断期的接口：只在 `-v` 时提示"缓存中熔断，剩余 N 分钟"。
- `uta doctor`：不读缓存（每个接口都实测），实测结果写回：失败则 trip，成功则清除该 key。
- 全局参数 `--reset-breakers`：启动时删除缓存文件。

## 5. `--report <文件|->` 下载汇总

- 所有下载类命令（search、get、playlist、album、artist、chart、user、upgrade、sync）加 `--report`；配置 `[defaults] report = "..."`（路径，支持 `~/`）。`-` 写到 stdout（提示与进度条都在 stderr）。`--json` 模式下忽略。
- 新模块 `src/report.rs`：

```json
{
  "ok": 12, "skipped": 3, "failed": 1, "unresolved": 2, "archived": 5,
  "items": [{
    "status": "downloaded | skipped | failed | unresolved | archived",
    "source": "qq", "id": "...", "title": "...", "artist": "...", "album": "...",
    "path": "...", "quality": "SQ", "ext": "flac", "size": 123,
    "fallback": "netease", "error": "...", "replaced": "..."
  }]
}
```

  没有值的字段省略。`replaced` 只有 upgrade 用（原文件移到的位置）。
- 实现：`Report` 收集器（`Mutex<Vec<Entry>>`），放在 `Settings` 共享的句柄里；`skip_archived`、`resolve_all`（被丢弃的）、`download_and_report`（每个 Outcome）各自记录。进程结束前（包括有失败时；Ctrl-C 时也写已完成部分）由 `main` 写出一次。
- 多集合命令（artist 多张专辑、user、sync）合并成一份。

## 1. `uta upgrade <路径>...`

- 文件收集：复用 `retag::collect_files`，只保留有损扩展名 `mp3` / `m4a` / `ogg`。`.uta-replaced` 目录不扫描。
- 匹配：复用 `retag` 的 `query_for` + `find`（歌名、歌手一致、时长 ≤5 秒）。`-s` 可多个，按序尝试；默认取 `[defaults] source`。
- 解析：`ResolveOptions` 强制 `lossless_only = true`，上限 `-q`（默认 master）；允许跨音源补链（`--no-fallback` 关闭）。
- 目标路径：原文件同目录、同主名，扩展名换成探测结果（`晴天 - 周杰伦.mp3` → `晴天 - 周杰伦.flac`）。不使用命名模板。
- 目标已存在：不下载，直接把原文件移走（算 upgraded，报告中标 `skipped` + `replaced`）。
- 下载：`download_all` 传自定义路径；不按存档过滤；成功后写入存档（若配置）。
- 原文件处理：下载成功后移到 `<所属扫描根>/.uta-replaced/<相对路径>`（根为命令行给出的目录；给出的是单个文件时，根为其所在目录）。同名已存在时加 ` (1)`、` (2)` 后缀。跨文件系统 rename 失败时退回 copy + remove。下载失败：原文件不动。
- `.lrc`：保留原有的；没有时由下载流程补。
- `--dry-run`：只匹配 + 解析，打印"文件 → 档位 / 格式 / 大小"，不下载。
- 汇总：`升级 N，已是最佳/无无损 N，未匹配 N，失败 N`；有未匹配或失败时退出码 1。
- 选项：`-s`、`-q`、`-j`、`-J`、`--no-fallback`、`--dry-run`、`--report`。

## 2. `uta sync`

- 配置：

```toml
[[sync]]
name = "每日推荐"            # 可选，别名；默认显示 target
kind = "playlist"          # playlist | chart | album | artist-top | user
target = "https://..."     # 链接 / id / 榜单名 / 歌手名 / 用户 id
source = "qq"              # 可选；链接能自动识别时不用写；默认 [defaults] source
output = "~/Music/歌单"     # 可选；默认 [defaults] output
num = 50                   # 可选，前 N 首（artist-top 为 top 数，默认 50）
```

  `deny_unknown_fields`；kind 写错时报错并列出合法值。
- `uta sync`：依次跑全部条目，等价于对应命令加 `-y`（chart 按名称匹配到多个时取第一个并提示）。复用各命令的非交互流程与 `download_each` 汇总；一条失败不影响后续。
- 存档必需：未配置 `archive` 且没有 `--archive` 时，用 `~/.local/share/uta/archive.txt`（`dirs::data_dir()`）并提示一次。`--no-archive` 在 sync 中报错拒绝。
- `uta sync --list`：列出序号、名字、kind、source、target、output。
- `uta sync <名字或序号>...`：只跑指定条目；名字按 `name` 精确匹配。
- `--dry-run`：只取列表 + 按存档过滤，打印每条有几首新歌，不解析、不下载。
- 没有 `[[sync]]`：提示在配置文件中添加，并给出示例，退出码 1。
- 选项：`-q`、`-j`、`-J`、`--lossless`、`--no-fallback`、`--report`、`--dry-run`、`--list`。

## 6. `uta dupes <路径>...`（离线）

- 文件收集：`retag::collect_files`（全部支持的格式），跳过 `.uta-replaced`。
- 每个文件读取：标签歌名 / 歌手（缺失时用文件名，规则同 `tag`）、时长、格式、位深、采样率、码率、文件大小（lofty `properties()`）。
- 规范化键：小写；全角转半角；去掉末尾括号（`()`、`（）`、`[]`、`【】`）中的版本说明；去掉空白；歌手取第一位（按 `, ， 、 / &` 拆分）。歌名为空的文件忽略。
- 分组：键相同，且时长两两相差 ≤5 秒（时长未知的视为相容）；用"按时长排序后相邻差 ≤5 秒"切分。只输出 ≥2 个文件的组。
- 保留建议排序：无损（flac / wav / ape / alac）优先 → 位深 → 采样率 → 码率 → 文件大小。第一名标"保留"。
- 输出：每组一个小表（格式 / 位深·采样率 / 码率 / 大小 / 路径，建议保留的行加标记）；末尾汇总"N 组重复，M 个文件，可释放约 X"。`--json` 输出 `[{ "title", "artist", "files": [{ "path", "format", "bits", "sample_rate", "bitrate", "size", "duration", "keep" }] }]`。
- 不改动任何文件；找到重复不算失败，退出码 0。

---

## 测试

单元测试：
- 代理 URL 解析（合法 scheme、`none`、非法）。
- breaker：trip 后可查询、过期失效、文件损坏视为空、写回 / 读回。
- report：序列化字段省略、计数。
- upgrade：目标路径（换扩展名）、备份路径（相对路径、重名后缀、单文件根）、有损过滤。
- sync：配置解析（各 kind、缺字段、未知字段）、条目选择（名字 / 序号）。
- dupes：规范化（全角、括号、大小写）、按时长分组、保留排序。

联网测试标 `#[ignore]`。完成后用真实数据跑：upgrade（几个 mp3）、sync（一个歌单）、dupes、`--proxy`、`--report -`，并跑 `cargo fmt`、`cargo clippy -- -D warnings`、`cargo test`。

## 文档

README（英文 + 中文）新增 upgrade / sync / dupes 章节与 `--proxy`、`--report`、`--reset-breakers`；`config.example.toml` 增加 `[network]`、`[[sync]]` 示例、`report`。
