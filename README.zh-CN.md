# uta

[English](https://crates.io/crates/uta)

用 Rust 编写的音乐搜索 / 下载命令行工具，支持 **QQ 音乐**、**网易云音乐**。
编译为**单个静态可执行文件**，无需 Python、ffmpeg 或任何运行时，优先下载无损音质。

逻辑移植自 [musicdl](https://github.com/CharlesPikachu/musicdl) 中的 `QQMusicClient` / `NeteaseMusicClient`，只保留"快速无损"路径。

> ⚠️ 仅供学习研究。原项目为 PolyForm Noncommercial 1.0.0 许可，本项目作为衍生作品同样**禁止商业用途**。请通过正规渠道获取付费内容。

## 安装

- **crates.io**：`cargo install uta`
- **预编译二进制**：每次发布还会构建 Linux x86_64（musl 全静态）、macOS（Apple Silicon）、Windows x64 的压缩包，
  附在项目的 GitHub Releases 上（仓库目前为私有）。

然后创建配置文件（见[配置](#配置)）——不配置第三方接口时通常拿不到无损。

命令行补全（bash / zsh / fish / powershell / elvish）：

```bash
uta completions zsh > ~/.zfunc/_uta          # zsh：确保 compinit 之前 ~/.zfunc 已在 $fpath 中
uta completions bash > ~/.local/share/bash-completion/completions/uta
uta completions fish > ~/.config/fish/completions/uta.fish
uta completions powershell >> $PROFILE       # PowerShell
```

## 用法

```bash
uta search "十一月的萧邦"            # 搜索 → 表格 → 方向键/空格多选 → 下载
uta search "晴天" -n 20 --lossless   # 取 20 条，只保留无损
uta search "夜曲" --json             # 只输出搜索结果 JSON，不交互
uta search "晴天" -n 20 --page 3     # 取第 41~60 条（每个音源各一页）；多选列表末尾「▶ 加载下一页」可继续追加
uta search "晴天" -q sq              # 限制最高音质：master|atmos|hires|sq|hq|std（默认 master，单首常达 150–200MB）
uta get <id|链接>...                 # 按歌曲 id 或歌曲链接直接下载（QQ 为 songmid / songid，网易为数字 id）
uta get <id> -o ~/Music -J 2         # 指定输出目录（默认当前目录）与下载并发（默认 4）
uta get "晴天 - 周杰伦" "夜曲"         # 也可以写「歌名 - 歌手」：搜索后歌名、歌手一致才下载
uta get -i list.txt                  # 从文件读取（- 为标准输入），每行一个 id / 链接 /「歌名 - 歌手」，# 开头为注释
uta album "十一月的萧邦"              # 搜索专辑 → 选择 → 下载到 <输出目录>/<歌手> - <专辑名>/（文件名带曲序，另存 cover.jpg）
uta album <专辑链接> | --mid <id>     # 直接指定专辑；-y 跳过选择（关键词时取第 1 个专辑）
uta album --mid <id> --fill ~/Music/"歌手 - 专辑名"   # 补全本地专辑文件夹：只下载本地还没有的曲目
uta artist "周杰伦"                  # 歌手 → 专辑列表（发行日期/类型/曲目数）→ 多选 → 每张下载到各自目录
uta artist "周杰伦" -t studio,ep     # 只列录音室专辑和 EP（studio|ep|single|live|other）；--order hot 按热度
uta artist <歌手链接> | --mid <id>    # 直接指定歌手；--json 只输出专辑列表；-y 下载列表中全部专辑
uta artist "周杰伦" --top 30          # 改为下载热门歌曲前 30 首（不写数字为 50；网易云最多 50）→ <歌手> - 热门歌曲/
uta playlist <歌单链接或ID>           # 下载整张歌单到 <输出目录>/<歌单名>/（终端里默认全选，-y 跳过选择）
uta chart                            # 列出排行榜 → 选择 → 下载到 <输出目录>/<音源> - <榜单名>/
uta chart 热歌榜 -n 50 -y             # 按榜单名（可只写一部分）或 id 指定；-s 163 为网易云榜单
uta user <用户主页链接或 id>          # 用户的公开歌单 → 多选 → 每个歌单下载到各自目录
uta tag ~/Music                      # 给已有文件补标签 / 封面 / 歌词 / .lrc（按标签或文件名匹配，--dry-run 只看匹配结果）
uta upgrade ~/Music                  # 把 mp3 / m4a / ogg 升级为无损：下载到原位置（换扩展名），原文件移到 .uta-replaced/
uta sync                             # 按配置文件里的 [[sync]] 同步订阅的歌单 / 榜单 / 专辑 / 歌手热门 / 用户歌单，只下新歌
uta dupes ~/Music                    # 离线查找重复歌曲，列出各版本并标出建议保留的（不改动文件）
uta organize ~/Music --dry-run       # 离线按 ALBUM 标签把文件归类到 <歌手> - <专辑名>/ 子文件夹；先预览
uta --proxy socks5h://127.0.0.1:1080 search "晴天"   # 指定代理（也可写在配置 [network] proxy）
uta playlist <歌单> --report r.json  # 结束时把下载汇总写成 JSON（- 为标准输出），方便脚本处理
```

### 文件名与下载存档

```bash
uta search "晴天" --name "{artist}/{album}/{title}"   # 文件名模板，/ 表示子目录
uta playlist <歌单> --archive ~/.local/share/uta/archive.txt   # 下载存档：记过的歌下次直接跳过
```

- 文件名模板字段：`{title}` `{artist}` `{album}` `{track}` `{track:02}`（补零）`{disc}` `{id}` `{source}`；
  字段为空时连同两侧的分隔符一起省略。默认单曲为 `{title} - {artist}`，专辑 / 歌手下载为 `{track:02}. {title} - {artist}`。
  `--name` 同时覆盖两者，配置文件里可用 `[defaults] name` / `album_name` 分别设置。
- 下载存档每行一条 `qq <id>` / `netease <id>`，下载成功（或文件已存在）就记一条；之后不管文件是否被改名、移走都不再下载。
  建议在配置里写 `[defaults] archive = "~/..."` 长期启用，`--no-archive` 临时关闭；`--json` 不受存档影响。

### 音源

```bash
uta search "田馥甄" -s netease        # 网易云音乐（-s qq|netease，netease 也可写 163，默认 qq）
uta get 'https://music.163.com/#/song?id=1481929839' <QQ 链接>   # 链接自动识别音源，可混用
uta search "田馥甄" -s qq,163         # 多音源合并搜索：各取 -n 条交错排列，同一首歌只保留音质更好的一份（--no-merge 全部列出）
uta doctor [-s qq,163]               # 检查搜索、歌词和每个取链接口是否可用（下载失败时先跑它）
```

`-s` 适用于 `search`、`get`、`album`、`artist`、`playlist`、`chart`、`user`；只有 `search` 支持多个音源（`tag`、`doctor` 也可写多个，依次尝试）。

**跨音源补链接**：某首歌在本音源拿不到链接时（如 QQ 专辑里灰掉的歌），会到另一个音源找同一首歌
（歌名、第一歌手一致，时长相差不超过 5 秒）下载其音频，标题 / 歌手 / 专辑 / 曲序 / 歌词 / 封面仍用原音源的。
这类结果在表格来源列标「（补）」，JSON 里带 `"fallback"` 字段。`--no-fallback` 可关闭。

下载产物：`<输出目录>/<歌名> - <歌手>.flac` + 同名 `.lrc`，并写入标题/歌手/专辑/歌词/封面标签；
专辑 / 歌手下载的目录里另存一张 `cover.jpg`（已有 `cover.*` / `folder.*` 时不写）。
歌单 / 榜单 / 专辑 / 用户歌单 / `artist --top` 下载后，可以在目录里写一个 `<名称>.m3u8`，按原顺序列出目录里已有的曲目
（包括这次因存档跳过的），播放器打开就是原来的顺序；默认关闭，配置 `[defaults] m3u = true` 开启。

下载支持断点续传：中断（Ctrl-C、断网、失败）后未完成的部分保留为 `.part`，重新运行同一命令会自动从断点继续；
Ctrl-C 的退出码为 130，有歌曲失败时退出码为 1。

## 命令行参数

`uta <子命令> --help` 可随时查看完整说明。

### 全局选项

所有子命令都可用。

| 选项 | 说明 |
|---|---|
| `--config <PATH>` | 配置文件路径（默认 `~/.config/uta/config.toml`） |
| `-v, --verbose` | 输出调试日志；`-vv` 更详细 |
| `--proxy <URL>` | 代理：`http://`、`https://`、`socks5://`、`socks5h://`；`none` 表示不用任何代理（包括环境变量）。默认取配置 `[network] proxy`，再没有就读 `HTTPS_PROXY` 等环境变量 |
| `--reset-breakers` | 清空接口熔断缓存后再运行（见下文「接口熔断」） |
| `-h, --help` / `-V, --version` | 帮助 / 版本 |

### 下载通用选项

`search`、`get`、`playlist`、`album`、`artist`、`chart`、`user` 共用。未在命令行指定时，取配置文件 `[defaults]` 中的值，再没有就用内置默认值。

| 选项 | 默认 | 说明 |
|---|---|---|
| `-s, --source <SOURCE>` | `qq` | 音源：`qq` \| `netease`（或 `163`）。粘贴的链接会自动识别音源；只有 `search` 能写多个（`-s qq,163`） |
| `--lossless` | 关 | 只保留无损结果，拿不到无损的直接丢弃 |
| `--no-fallback` | 关 | 本音源拿不到链接时，不到其他音源找同一首歌 |
| `-q, --max-quality <LEVEL>` | `master` | 最高音质档位，从低到高：`std`（≤192k）、`hq`（320k）、`sq`（16bit FLAC）、`hires`（24bit FLAC）、`atmos`（全景声）、`master`（母带，单首常达 150–200MB） |
| `-o, --output <DIR>` | 当前目录 | 输出目录 |
| `-j, --jobs <N>` | `8` | 解析直链的并发数（1–64） |
| `-J, --download-jobs <N>` | `4` | 下载并发数（1–16） |
| `--name <TEMPLATE>` | 见上文 | 文件名模板，`/` 表示子目录 |
| `--archive <FILE>` | 不用 | 下载存档文件：跳过其中的歌，并记录新下载的 |
| `--no-archive` | 关 | 本次不用下载存档（覆盖配置） |
| `--report <FILE>` | 不写 | 结束时把下载汇总写成 JSON（`-` 为标准输出，此时表格改打到标准错误）；`--json` 时不写。见下文「下载汇总」 |

### `uta search <关键词>`

搜索歌曲 → 表格 → 交互多选 → 下载。

| 选项 | 默认 | 说明 |
|---|---|---|
| `-n, --num <N>` | `10` | 每页取多少条（1–200）；多音源时每个音源各取 N 条 |
| `-p, --page <N>` | `1` | 从第几页开始（第 N 页即第 `(N-1)*num+1` 条起）；交互多选末尾「▶ 加载下一页」可继续追加 |
| `--json` | 关 | 只输出 JSON，不交互、不下载 |
| `--no-merge` | 关 | 多音源时不合并重复歌曲（默认同一首歌只保留音质更好的一份） |

### `uta get <SONG>...`

按歌曲 id 或链接直接下载，不交互。可以一次给多个：QQ 为 songmid 或数字 songid，网易为数字 id（需加 `-s netease`）；
QQ / 网易的链接（含分享短链）会自动识别音源，可混用。

也可以写「歌名 - 歌手」（只写歌名也行）：在当前音源搜索前 5 条，取歌名一致、写了歌手时歌手也一致的第一条；
对不上的会报告「未找到」，退出码为 1。判断规则：纯数字、14 位字母数字（QQ songmid）、链接当作 id，其他都当作歌名。

| 选项 | 说明 |
|---|---|
| `-i, --input <FILE>` | 从文件读取，`-` 为标准输入；每行一项，空行和 `#` 开头的行忽略；可与命令行参数混用 |

### `uta playlist <歌单>`

下载整张歌单到 `<输出目录>/<歌单名>/`。参数为歌单链接或 ID，如 `https://y.qq.com/n/ryqq/playlist/7039749142`、
`https://music.163.com/#/playlist?id=3778678`。终端里多选列表默认全选。

| 选项 | 说明 |
|---|---|
| `-n, --num <N>` | 只取前 N 首 |
| `--json` | 只输出 JSON，不交互、不下载 |
| `-y, --yes` | 不弹出选择，直接下载全部 |

### `uta album [关键词|链接]`

下载专辑到 `<输出目录>/<歌手> - <专辑名>/`，标签写入曲序 / 碟号。参数为专辑关键词或专辑链接；也可用 `--mid` 直接指定。

| 选项 | 说明 |
|---|---|
| `--mid <MID>` | 直接指定专辑：QQ 为 14 位 albummid 或数字 albumID，网易为数字 id |
| `-n, --num <N>` | 只取前 N 首 |
| `--json` | 只输出 JSON，不交互、不下载（关键词时输出专辑搜索结果） |
| `-y, --yes` | 不弹出选择：关键词时取第 1 个专辑，并下载全部曲目 |
| `--fill <DIR>` | 补全到本地目录：按标签（缺失时按文件名）匹配 `DIR` 里已有的文件（歌名、歌手一致，时长相差不超过 5 秒），只下载缺的曲目，直接存到 `DIR`（忽略 `-o`） |

### `uta artist [歌手名|链接]`

列出歌手的专辑（发行日期 / 类型 / 曲目数）→ 多选 → 每张下载到各自目录。参数为歌手名或歌手链接；也可用 `--mid` 直接指定。

| 选项 | 默认 | 说明 |
|---|---|---|
| `--mid <MID>` | | 直接指定歌手：QQ 为 14 位 singermid，网易为数字 id |
| `-t, --type <TYPE>` | 全部 | 只列出这些类型（逗号分隔）：`studio`（录音室）、`ep`、`single`、`live`（现场）、`other`（伴奏版等） |
| `--order <ORDER>` | `new` | 排序：`new` 按发行时间从新到旧，`hot` 按热度 |
| `-n, --num <N>` | | 只取前 N 张专辑（在类型过滤之后） |
| `--top [N]` | `50` | 不按专辑，改为下载热门歌曲前 N 首到 `<输出目录>/<歌手> - 热门歌曲/`（网易云最多 50 首；不能与 `-t` / `-n` 同用） |
| `--json` | | 只输出专辑列表（`--top` 时为歌曲）JSON，不交互、不下载 |
| `-y, --yes` | | 不弹出选择，下载列表中的全部专辑（`--top` 时为全部歌曲） |

### `uta chart [榜单名|id]`

排行榜。不带参数时列出当前音源的全部榜单（分组 / 更新周期 / 曲目数 / id）并交互选择；
给出榜单名（可只写一部分，有多个匹配时会列出来）或 id 则直接取该榜单。下载到 `<输出目录>/<音源> - <榜单名>/`，
目录名不带日期，配合下载存档重复运行即可同步。选项同 `playlist`（`-n`、`--json`、`-y`）；不指定榜单时 `--json` 输出榜单列表。

### `uta user <用户>`

列出用户的公开歌单 → 多选（默认不选）→ 每个歌单下载到 `<输出目录>/<歌单名>/`。空歌单不列出。
参数为用户主页链接或 id：网易云如 `https://music.163.com/#/user/home?id=32953014`，或数字 id（需 `-s 163`）；
QQ 如 `https://y.qq.com/n/ryqq/profile/create?uin=owEz7enz7eolov**`、链接里的加密 uin，或 QQ 号。

网易云列出用户创建的歌单（包括默认公开的「喜欢的音乐」）和收藏的歌单；QQ 只能取到用户创建的歌单，
「我喜欢」和收藏的歌单要登录才能看。

| 选项 | 说明 |
|---|---|
| `--created` | 只列出用户自己创建的歌单（网易云；QQ 本来就只有这些） |
| `-n, --num <N>` | 只取前 N 个歌单 |
| `--json` | 只输出歌单列表 JSON，不交互、不下载 |
| `-y, --yes` | 不弹出选择，下载列表中的全部歌单 |

### `uta tag <文件或目录>...`

给已有的音频文件（目录递归查找 flac / mp3 / m4a / ogg）补标签、曲序（专辑曲号与碟号）、封面、内嵌歌词和同名 `.lrc`。
歌名、歌手取自文件标签，缺失时取自文件名（`[曲序. ]歌名 - 歌手`）；结合专辑标签在音源搜索后要求歌名一致、歌手一致（已知时）、
时长相差不超过 5 秒，否则跳过并报告。缺失曲序（含 `0`）时会查询专辑曲目列表（同专辑带缓存）补齐 `TRACKNUMBER`/`TRACKTOTAL`/`DISCNUMBER`/`DISCTOTAL` 等。
已有的标签字段与 `.lrc` 都不覆盖。有未匹配或失败的文件时退出码为 1。

| 选项 | 默认 | 说明 |
|---|---|---|
| `-s, --source <SOURCE>` | `[defaults] source` | 到哪些音源匹配，可写多个（`-s qq,163`），依次尝试 |
| `--dry-run` | 关 | 只显示匹配结果，不写入 |
| `-j, --jobs <N>` | `4` | 并发数（1–16） |

### `uta upgrade <文件或目录>...`

把已有的有损文件（mp3 / m4a / ogg）升级为无损。匹配规则同 `uta tag`（标签或文件名，歌名、歌手一致，时长相差 ≤5 秒），
只接受无损（至少 sq）链接；新文件放在原位置、沿用原文件名、只换扩展名（`晴天 - 周杰伦.mp3` → `晴天 - 周杰伦.flac`）。
下载成功后原文件移到 `<扫描目录>/.uta-replaced/<相对路径>`（重名时加 ` (1)`），可确认后自行删除；下载失败时原文件不动。
目标位置已有同名无损文件时不重复下载，只移走原文件；多个原文件对应同一个新文件（如 `a.mp3` 与 `a.m4a`）时只升级第一个。不按下载存档跳过（升级的歌通常都在存档里），成功后照常记入存档。
`.uta-replaced/` 目录不会被 `upgrade` / `tag` / `dupes` / `organize` 再扫描。有未匹配或失败的文件时退出码为 1。

| 选项 | 默认 | 说明 |
|---|---|---|
| `-s, --source <SOURCE>` | `[defaults] source` | 到哪些音源匹配，可写多个，依次尝试 |
| `-q, --max-quality <LEVEL>` | `master` | 最高档位（至少 `sq`） |
| `-j` / `-J` | `8` / `4` | 匹配解析并发 / 下载并发 |
| `--no-fallback` | 关 | 不从其他音源补链接 |
| `--dry-run` | 关 | 只列出每个文件能升级到什么档位、多大，不下载 |
| `--report <FILE>` | 不写 | 下载汇总 JSON，每条多 `original`（原文件）与 `replaced`（原文件去向） |

### `uta sync [名字或序号...]`

按配置文件里的 `[[sync]]` 依次同步订阅，每条等同于对应命令加 `-y`，只下载存档里没有的新歌；一条失败不影响后面的。
必须使用下载存档：未配置 `[defaults] archive` 时用 `~/.local/share/uta/archive.txt`（会提示）。适合放进 cron / systemd timer。

```toml
[[sync]]
name = "我喜欢"                 # 可选；uta sync 我喜欢 只同步这一条（也可以写序号）
kind = "playlist"              # playlist | chart | album | artist-top | user
target = "https://y.qq.com/n/ryqq/playlist/7039749142"   # 链接 / id / 榜单名 / 专辑关键词 / 歌手名 / 用户 id
source = "163"                 # 可选；链接会自动识别音源
output = "~/Music/歌单"         # 可选；默认 [defaults] output
num = 50                       # 可选；前 N 首（artist-top 默认 50；user 为前 N 个歌单）
```

`chart` 按名称匹配到多个榜单时取第一个（`uta chart -y` 也是如此）。

| 选项 | 说明 |
|---|---|
| `--list` | 列出全部订阅 |
| `--dry-run` | 只显示每条订阅有几首新歌，不解析、不下载 |
| `--lossless`、`--no-fallback`、`-q`、`-j`、`-J`、`--report` | 同下载通用选项 |

### `uta dupes <文件或目录>...`

离线查找重复歌曲，不访问网络、不改动文件。歌名、歌手取自标签（缺失时取自文件名）；规范化后的歌名（忽略大小写、全半角、空白，
去掉末尾括号里的版本说明，如 `(Live)`、`【伴奏】`）与第一歌手一致，且时长相差不超过 5 秒，即视为同一首。
每组标出建议保留的版本：无损优先 → 位深 → 采样率 → 码率 → 文件大小。`--json` 输出 `[{title, artist, files: [{path, format, bits, sample_rate, bitrate, size, duration, keep}]}]`。

### `uta organize <文件或目录>...`

离线：按 `ALBUM` 标签（连同 `ARTIST`）把音频文件归类到子文件夹，命名与 `uta album` 下载时一致，即 `<歌手> - <专辑名>/`。
命令行给出的目录本身就是归类的根（递归找到的文件都归到它下面）；单个文件以其所在目录为根。没有专辑标签的文件保留原位并报告；
已经在目标子文件夹里的文件不动（可放心重复执行）；目标路径已被占用（本次批量里的另一个文件，或已有的其他文件）时该文件跳过、
不覆盖。文件同名的 `.lrc` 会跟着一起移动。不改标签、不下载。

| 选项 | 说明 |
|---|---|
| `--dry-run` | 只显示每个文件会移到哪里，不真的移动 |
| `--json` | 输出 `[{path, status, to}]`（`status`：`move` / `already_in` / `no_album` / `conflict` / `broken`） |

### `uta convert <文件或目录>... -t <预设>`

离线：用外部 ffmpeg 转换本地音频（`flac`、`alac`、`mp3-320` … `mp3-v0`、`aac-256` …）。新文件放在原位置，
原文件移到扫描根目录下的 `.uta-converted/`；`-o <DIR>` 时原文件不动，结果按相对路径输出到该目录。
有损文件不能转无损（跳过，不算失败）。有损转有损默认允许并提示；`--skip-lossy` 跳过不同编码的二次有损压缩
（ogg → mp3、aac → mp3、mp3 → aac），同编码降码率（mp3-320 → mp3-128）仍执行。

`--skip-lossy` 配合 `-o <DIR>` 时，被跳过的有损文件不会丢：原文件按原扩展名复制到输出目录的对应位置
（如 `out/晴天.ogg`），该位置以前转出来的旧转码文件（`out/晴天.mp3`）会被删掉，输出目录成为
“无损转码 + 有损原样”。替换先执行、转换后执行，所以同一目录里同时有 `晴天.flac` 和 `晴天.ogg` 时，
旧文件删掉后仍会从 flac 生成 `out/晴天.mp3`。

| 选项 | 说明 |
|---|---|
| `--skip-lossy` | 跳过不同编码的有损转有损，避免二次损失；配合 `-o` 时改放原文件并删除旧转码文件 |
| `--dry-run` | 只列出会转换 / 替换哪些文件，不真的执行 |

### 下载汇总（`--report`）

```json
{
  "ok": 12, "skipped": 3, "failed": 1, "unresolved": 2, "archived": 5,
  "items": [
    {"status": "downloaded", "source": "qq", "id": "001zMQr71F1Qo8", "title": "夜曲", "artist": "周杰伦",
     "album": "十一月的萧邦", "path": "/music/夜曲 - 周杰伦.flac", "quality": "SQ无损", "ext": "flac", "size": 30123456}
  ]
}
```

`status`：`downloaded`（已下载）、`skipped`（文件已存在）、`failed`、`unresolved`（拿不到符合要求的链接）、`archived`（在下载存档中）。
没有值的字段省略；另有 `fallback`（跨音源补链时链接所属音源）、`error`，以及 upgrade 的 `original`（原文件）、`replaced`（原文件移到的位置）。upgrade 中未匹配或读取失败的文件也各有一条（只有 `original` 与 `error`）。有失败或 Ctrl-C 时也会写出已完成的部分。

### 接口熔断

第三方接口被风控（30 分钟）、重试后仍连不上（10 分钟）、tang 配额耗尽（2 分钟）时会熔断，状态缓存在
`~/.cache/uta/breakers.json`，期间的运行直接跳过该接口，不再每次等超时。`uta doctor` 总是实测每个接口并更新缓存；
`--reset-breakers` 清空缓存。

### 其他子命令

| 命令 | 说明 |
|---|---|
| `uta doctor [-s qq,163]` | 检查各音源的搜索、歌词与每个取链接口是否可用（下载失败时先跑它）；`-s` 默认同 `[defaults] source` |
| `uta config path` | 显示配置文件路径 |
| `uta config init [--force]` | 用示例内容生成配置文件；`--force` 覆盖已有文件 |
| `uta completions <SHELL>` | 输出补全脚本：`bash`、`zsh`、`fish`、`powershell`、`elvish` |

### 退出码

| 退出码 | 含义 |
|---|---|
| `0` | 成功（包括在多选里取消） |
| `1` | 出错，或有歌曲下载失败 |
| `130` | 被 Ctrl-C 中断（未完成的 `.part` 已保留，可续传） |

## 配置

```bash
uta config init      # 生成配置文件（内容同 config.example.toml）
uta config path      # 查看配置文件路径
```

Linux 上配置文件为 `~/.config/uta/config.toml`（其他系统为对应的配置目录），也可用 `--config <路径>` 指定。
第三方接口地址**只**从配置文件读取，不编译进二进制。

- `[vkeys]` / `[tang]`：QQ 的第三方接口。vkeys 为主；tang 是 vkeys 拿不到无损时的备用源（有限流，适合偶尔补几首）。
  不配置时只走官方接口（通常拿不到无损）。
- `[netease.tmetu]` / `[netease.chksz]` / `[netease.jfjt]` / `[netease.yutangxiaowu]` / `[netease.cocodownloader]` / `[netease.bugpk]`：
  网易云的第三方接口（均无需 key），按这个顺序尝试；连不上或被风控的接口自动熔断一段时间（见「接口熔断」）。
  不配置时只有官方接口（免登录只给免费歌 320k，付费歌拿不到）。
- `[network]`：`proxy` 代理（同 `--proxy`）。
- `[[sync]]`：`uta sync` 的订阅，见上文。
- `[defaults]`：`source`、`output`、`max_quality`、`jobs`、`download_jobs`、`name`、`album_name`、`archive`、`m3u`、`report` 的默认值。
  `source = "163"` 把默认音源改为网易云；`source = ["qq", "163"]` 让 search 默认搜两个音源（其他命令用第一个）。
  优先级：命令行 > 配置文件 > 内置默认。

## 设计要点

| 方面 | 选择 |
|---|---|
| 搜索 | QQ 官方 `musicu.fcg` `DoSearchForQQMusicMobile`；网易 `cloudsearch/pc` |
| 取直链 | QQ：第三方（vkeys → tang）优先，官方 `GetVkey` 兜底；网易：第三方（tmetu → chksz → jfjt → yutangxiaowu → cocodownloader → bugpk）优先，官方 eapi 兜底 |
| 并发 | tokio，所有结果并行解析（Python 版同页串行，慢的根源） |
| TLS | rustls（不依赖 OpenSSL，可 musl 全静态） |
| 标签 | lofty |
| 交互 | inquire |

完整协议见 [`docs/qq-protocol.md`](https://docs.rs/crate/uta/latest/source/docs/qq-protocol.md)、[`docs/netease-protocol.md`](https://docs.rs/crate/uta/latest/source/docs/netease-protocol.md)；
完整配置模板见 [`config.example.toml`](https://docs.rs/crate/uta/latest/source/config.example.toml)。

## 构建

```bash
cargo build --release

# 全静态 Linux 二进制（x86_64-unknown-linux-musl，不依赖任何动态库）
./scripts/build-musl.sh
# 产物：target/x86_64-unknown-linux-musl/release/uta
```

rustls 依赖的 `ring` 含 C 代码，musl 构建需要能产出 musl 目标的 C 编译器。脚本按顺序查找
`CC_x86_64_unknown_linux_musl` 环境变量 → `x86_64-linux-musl-gcc` / `musl-gcc`（Debian/Ubuntu：`apt install musl-tools`）→ `zig`。

### NixOS / Nix

仓库带 `flake.nix`（rust-overlay stable + rust-analyzer + musl target + musl gcc），配合 direnv 进入目录自动加载：

```bash
direnv allow          # 首次；或手动 nix develop
cargo test
scripts/build-musl.sh # devshell 已设置 CC_x86_64_unknown_linux_musl
```

工具链版本由 `flake.lock` 钉住，升级：`nix flake update rust-overlay`。

### CI 与发布

- `.github/workflows/ci.yml`：推送 main / PR 时跑 `fmt --check`、`clippy -D warnings`（含 `--no-default-features`）、`cargo test`、
  `cargo package`，再做 musl 静态构建。网络测试标了 `#[ignore]`，CI 不跑。
- `.github/workflows/release.yml`：推送 `v*` 标签时，在 Linux musl、macOS arm64、Windows x64 上分别构建并冒烟测试（clippy / 测试由 CI 负责），
  把全部压缩包（附 `.sha256`）发布到 GitHub Releases，再发布到 crates.io（token 取自 GitHub 环境 `crate` 的 `CRATE_TOKEN`）。
  手动触发只构建、不发布。⚠️ crates.io 上的源码公开且不可删除（只能 yank）。标签须与 `Cargo.toml` 版本一致：

```bash
# 先把 Cargo.toml 的 version 改为 0.2.0 并提交
git tag v0.2.0 && git push origin v0.2.0
```

## 不在范围内（暂不做）

- 其他平台（如酷狗：免登录取链被风控）
- VIP 加密格式 `.mflac/.mgg` 的 QMCv2 解密
- 登录 Cookie / VIP 凭据
- musicdl 中 L2~L4 那批慢且不稳定的第三方接口

## 许可

[PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0/)——仅限非商业用途。
