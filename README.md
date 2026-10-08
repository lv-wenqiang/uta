# music-rs

用 Rust 重写的 QQ 音乐搜索 / 下载命令行工具，编译为**单个静态可执行文件**，无需 Python、ffmpeg 或任何运行时。

逻辑移植自 [musicdl](https://github.com/CharlesPikachu/musicdl)（本机副本：`/home/mofeng/play/musicdl`）中的 `QQMusicClient`，只保留"快速无损"路径。

> ⚠️ 仅供学习研究。原项目为 PolyForm Noncommercial 许可，本项目作为衍生作品同样**禁止商业用途**。请通过正规渠道获取付费内容。

## 目标功能

```bash
qqdl search "十一月的萧邦"            # 搜索 → 表格 → 方向键/空格多选 → 下载
qqdl search "晴天" -n 20 --lossless   # 取 20 条，只保留无损
qqdl get <songmid>...                 # 按 songmid 直接下载
qqdl search "夜曲" --json             # 只输出搜索结果 JSON，不交互
qqdl get <mid> -o ~/Music -J 2        # 指定输出目录（默认当前目录）与下载并发（默认 4）
qqdl search "晴天" -q sq              # 限制最高音质：master|atmos|hires|sq|hq|std（默认 master，单首常达 150–200MB）
```

下载产物：`<输出目录>/<歌名> - <歌手>.flac` + 同名 `.lrc`，并写入标题/歌手/专辑/歌词/封面标签。

## 设计要点

| 方面 | 选择 |
|---|---|
| 搜索 | QQ 官方 `musicu.fcg` `DoSearchForQQMusicMobile` |
| 取直链 | L1 第三方接口（vkeys → xcvts）优先，官方 `GetVkey` 兜底 |
| 并发 | tokio，所有结果并行解析（Python 版同页串行，慢的根源） |
| TLS | rustls（不依赖 OpenSSL，可 musl 全静态） |
| 标签 | lofty |
| 交互 | inquire MultiSelect |
| 配置 | 第三方接口地址与 key 放 `~/.config/qqdl/config.toml`，**不编译进二进制** |

完整协议见 [`docs/qq-protocol.md`](docs/qq-protocol.md)。

## 构建

```bash
cargo build --release
# 全静态 Linux 二进制
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

## 不在范围内（暂不做）

- 其他平台（网易云、酷狗……）
- VIP 加密格式 `.mflac/.mgg` 的 QMCv2 解密（原项目也未实现，仅存了 ekey）
- 专辑 / 歌单整张下载（后续里程碑）
- musicdl 中 L2~L4 那批慢且不稳定的第三方接口
