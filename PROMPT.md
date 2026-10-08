# 启动提示词

在 `/home/mofeng/play/music-rs` 目录下新开 Claude Code 会话，把下面这段粘贴进去即可开工（`CLAUDE.md` 会自动加载）：

---

请阅读 `CLAUDE.md`、`README.md` 和 `docs/qq-protocol.md`，然后开始实现 music-rs。

1. 先 `git init`，用 `cargo init --name qqdl` 初始化项目，按 CLAUDE.md 的技术约定配置依赖，并加好 `.gitignore` 和 `config.example.toml`。
2. 按里程碑顺序推进，先完成 **M1（搜索 + `--json`）** 和 **M2（解析直链 + probe + `--lossless`）**。
3. 实现每个接口前，先对照 `/home/mofeng/play/musicdl` 里对应的 Python 代码，再用 curl 或 ignored 测试发一次真实请求核对响应结构。
4. 每个里程碑结束时跑 fmt / clippy / test，并用 `qqdl search "十一月的萧邦" --lossless --json` 实际验证，再向我汇报结果，等我确认后继续下一个里程碑。

---

## 后续会话的常用提示

- 继续开发：`继续下一个里程碑，先看一下 git log 了解进度。`
- 接口失效排查：`qqdl 的 <接口名> 解析失败了，对照 docs/qq-protocol.md 和 musicdl 最新代码排查，修复后更新协议文档。`
- 发布构建：`做一次 musl 静态 release 构建，告诉我产物路径、体积，并验证 ldd 显示 not a dynamic executable。`
