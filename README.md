# uta

用 Rust 编写的音乐搜索 / 下载命令行工具（支持 QQ 音乐、网易云音乐），编译为**单个静态可执行文件**，无需 Python、ffmpeg 或任何运行时。

逻辑移植自 [musicdl](https://github.com/CharlesPikachu/musicdl)（本机副本：`/home/mofeng/play/musicdl`）中的 `QQMusicClient` / `NeteaseMusicClient`，只保留"快速无损"路径。

> ⚠️ 仅供学习研究。原项目为 PolyForm Noncommercial 许可，本项目作为衍生作品同样**禁止商业用途**。请通过正规渠道获取付费内容。

## 目标功能

```bash
uta search "十一月的萧邦"            # 搜索 → 表格 → 方向键/空格多选 → 下载
uta search "晴天" -n 20 --lossless   # 取 20 条，只保留无损
uta get <songmid|songid|链接>...    # 按 songmid / songid / 歌曲链接直接下载
uta search "夜曲" --json             # 只输出搜索结果 JSON，不交互
uta get <mid> -o ~/Music -J 2        # 指定输出目录（默认当前目录）与下载并发（默认 4）
uta album "十一月的萧邦"              # 搜索专辑 → 选择 → 下载到 <输出目录>/<歌手> - <专辑名>/（标签写入曲序/碟号）
uta album <专辑链接> | --mid <mid>    # 直接指定专辑；-y 跳过选择（关键词时取第 1 个专辑）
uta artist "周杰伦"                  # 歌手 → 专辑列表（发行日期/类型/曲目数）→ 多选 → 每张下载到各自目录
uta artist "周杰伦" -t studio,ep     # 只列录音室专辑和 EP（studio|ep|single|live|other）；--order hot 按热度
uta artist <歌手链接> | --mid <mid>   # 直接指定歌手；--json 只输出专辑列表；-y 下载列表中全部专辑
uta playlist <歌单链接或ID>           # 下载整张歌单到 <输出目录>/<歌单名>/（终端里默认全选，-y 跳过选择）
uta search "田馥甄" -s netease        # 网易云音乐（-s qq|netease，netease 也可写 163，默认 qq；album / artist / playlist / get 同样适用）
uta get 'https://music.163.com/#/song?id=1481929839' <QQ 链接>   # 链接自动识别音源，可混用
uta search "田馥甄" -s qq,163         # 多音源合并搜索：各取 -n 条交错排列，同一首歌只保留音质更好的一份（--no-merge 全部列出）
uta doctor [-s qq,163]               # 检查搜索、歌词和每个取链接口是否可用（第三方失效时先跑它）
uta search "晴天" -q sq              # 限制最高音质：master|atmos|hires|sq|hq|std（默认 master，单首常达 150–200MB）
```

下载产物：`<输出目录>/<歌名> - <歌手>.flac` + 同名 `.lrc`，并写入标题/歌手/专辑/歌词/封面标签。

## 设计要点

| 方面 | 选择 |
|---|---|
| 搜索 | QQ 官方 `musicu.fcg` `DoSearchForQQMusicMobile`；网易 `cloudsearch/pc` |
| 取直链 | QQ：第三方（vkeys → tang）优先，官方 `GetVkey` 兜底；网易：第三方（tmetu → chksz → jfjt）优先，官方 eapi 兜底 |
| 并发 | tokio，所有结果并行解析（Python 版同页串行，慢的根源） |
| TLS | rustls（不依赖 OpenSSL，可 musl 全静态） |
| 标签 | lofty |
| 交互 | inquire MultiSelect |
| 配置 | 第三方接口地址与 key 放 `~/.config/uta/config.toml`，**不编译进二进制** |

完整协议见 [`docs/qq-protocol.md`](docs/qq-protocol.md)、[`docs/netease-protocol.md`](docs/netease-protocol.md)。

## 构建

```bash
cargo build --release

# 全静态 Linux 二进制（x86_64-unknown-linux-musl，约 6.3MB，不依赖任何动态库）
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

- `.github/workflows/ci.yml`：推送 main / PR 时跑 `fmt --check`、`clippy -D warnings`（含 `--no-default-features`）、`cargo test`，
  再做 musl 静态构建并上传产物（Actions 页面可下载，保留 7 天）。网络测试标了 `#[ignore]`，CI 不跑。
- `.github/workflows/release.yml`：推送 `v*` 标签时构建 musl 二进制，打包 `uta` + `README.md` + `config.example.toml`
  为 `uta-<tag>-x86_64-unknown-linux-musl.tar.gz`（附 `.sha256`）发布到 Releases；
  随后发布到 crates.io（token 取自 GitHub 环境 `crate` 的 `CRATE_TOKEN`，未配置则跳过；该版本已存在时跳过）。
  ⚠️ crates.io 上的源码公开且不可删除（只能 yank）。标签须与 `Cargo.toml` 版本一致：

```bash
# 先把 Cargo.toml 的 version 改为 0.2.0 并提交
git tag v0.2.0 && git push origin v0.2.0
```

## 配置

```bash
uta config init      # 生成 ~/.config/uta/config.toml（内容同 config.example.toml）
uta config path      # 查看配置文件路径
```

- `[vkeys]` / `[tang]`：QQ 的第三方接口地址，程序不内置；不配置时只走官方接口（通常拿不到无损）。
  vkeys 为主；tang 是 vkeys 拿不到无损时的备用源（有限流，适合偶尔补几首）。
- `[netease.tmetu]` / `[netease.chksz]` / `[netease.jfjt]`：网易云的第三方接口（均无需 key）；
  不配置时只有官方接口（免登录只给免费歌 320k，付费歌拿不到）。
- `[defaults] source = "netease"`（或 `"163"`）可把默认音源改为网易云；`source = ["qq", "163"]` 让 search 默认搜两个音源（其他命令用第一个）。
- `[defaults]`：`output`、`max_quality`、`jobs`、`download_jobs` 的默认值。优先级：命令行 > 配置文件 > 内置默认。

下载支持断点续传：中断（Ctrl-C、断网、失败）后未完成的部分保留为 `.part`，重新运行同一命令会自动从断点继续；
Ctrl-C 的退出码为 130，有歌曲失败时退出码为 1。

## 不在范围内（暂不做）

- 其他平台（网易云、酷狗……）
- VIP 加密格式 `.mflac/.mgg` 的 QMCv2 解密（原项目也未实现，仅存了 ekey）
- 登录 Cookie / VIP 凭据
- musicdl 中 L2~L4 那批慢且不稳定的第三方接口
