# 曲库管理与网络改进 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 uta 增加代理、熔断缓存、`--report` 汇总、`uta upgrade`、`uta sync`、`uta dupes` 六个功能。

**Architecture:** 网络层（`net.rs` 代理）与熔断（新 `breaker.rs`）是基础设施，先做；`report.rs` 用进程级全局收集器，各流程只调用 `report::record*`，`main` 结束时写出；upgrade / sync / dupes 各自一个纯逻辑模块（可单测）加一个 `cmd/` 文件，下载复用 `download_all`，集合下载复用 `download_collection_in`。

**Tech Stack:** Rust 2024、tokio、reqwest 0.12（新增 `socks` feature）、clap derive、lofty、serde / serde_json / toml、dirs。

**Spec:** `docs/superpowers/specs/2026-10-15-library-features-design.md`

## Global Constraints

- 用户界面语言：中文（输出、文档、提示）。
- 禁止引入 OpenSSL；保证 `x86_64-unknown-linux-musl` 全静态构建（reqwest `socks` 为纯 Rust）。
- 所有对外请求设超时（连接 5s、总计 15s；下载为连接 5s + 读取空闲 15s），不允许无超时请求。
- 接口请求统一走 `net::send`。
- 源码和测试里不得出现真实 key。
- 网络测试标 `#[ignore]`。
- 每个 Task 完成：`cargo fmt`、`cargo clippy -- -D warnings`、`cargo test` 全过后提交；提交信息中文，结尾带 `Co-Authored-By: Claude Opus 5.5 (1M context) <noreply@anthropic.com>`。
- 写注释的密度、命名、风格与周边代码一致（模块顶部 `//!` 中文说明）。

## Review Focus

1. 熔断缓存文件被并发运行的两个 uta 同时写 —— 期望：原子 rename，最差丢失对方一条记录，不出现损坏的 JSON 导致启动报错（Task 2 测试"损坏文件视为空"覆盖读取侧）。
2. upgrade 的原文件与目标文件同名（例如 `x.m4a` 解析出的扩展名也是 `m4a`）—— 期望：不得把刚下载的文件移走或覆盖原文件；有损同扩展名时视为"无可升级"跳过（Task 4 测试 `target_path_same_ext`）。
3. `--report -` 与 `--json` 同时使用 —— 期望：`--json` 时不安装报告，stdout 只有 JSON（Task 3 在 main 中处理，测试 `report_not_installed_for_json`）。
4. sync 配置里 `kind` 写错或缺 `target` —— 期望：加载配置时报出清晰错误，不是 panic（Task 5 测试）。
5. dupes 遇到无法解析的文件（损坏 / 0 字节）—— 期望：跳过并在末尾计数提示，不中止（Task 6 测试 `scan_skips_broken`）。

---

## File Structure

- Create `src/breaker.rs` —— 跨运行熔断缓存（读、查询、trip、clear、原子写回）。
- Create `src/report.rs` —— 全局下载汇总收集器与 JSON 写出。
- Create `src/upgrade.rs` —— upgrade 的纯逻辑：有损判断、目标路径、备份路径、文件与根目录配对。
- Create `src/dupes.rs` —— 查重：规范化、分组、保留排序、扫描。
- Create `src/cmd/upgrade.rs`、`src/cmd/sync.rs`、`src/cmd/dupes.rs` —— 子命令流程。
- Modify `src/net.rs` —— `ProxySetting`、`parse_proxy`、客户端构造接收代理。
- Modify `src/config.rs` —— `[network]`、`[[sync]]`、`[defaults] report`。
- Modify `src/cli.rs` —— 全局 `--proxy`、`--reset-breakers`；`CommonArgs --report`；新子命令；`Settings.dry_run`。
- Modify `src/main.rs` —— 分发新子命令、构造代理与熔断、安装 / 写出报告。
- Modify `src/source.rs`、`src/qq/mod.rs`、`src/qq/resolve.rs`、`src/netease/mod.rs`、`src/netease/resolve.rs`、`src/doctor.rs` —— 熔断接入。
- Modify `src/cmd/mod.rs` —— `download_to`（可传自定义路径）、报告记录点。
- Modify `src/cmd/collection.rs` —— `dry_run`。
- Modify `src/cmd/chart.rs` —— `-y` 时多个匹配取第一个。
- Modify `src/download.rs` —— 每首完成时 `report::record_outcome`。
- Modify `src/retag.rs` —— `find` 公开；`walk` 跳过 `.uta-replaced`。
- Modify `src/tags.rs` —— `read_audio` 读取格式参数。
- Modify `Cargo.toml`、`README.md`、`README.zh-CN.md`、`config.example.toml`。

---

### Task 1: 代理（`--proxy` / `[network] proxy`）

**Files:**
- Modify: `Cargo.toml`（reqwest features 加 `"socks"`）
- Modify: `src/net.rs`
- Modify: `src/config.rs`（`NetworkConfig`）
- Modify: `src/cli.rs`（`Cli.proxy`）
- Modify: `src/source.rs`（`Sources.proxy`）
- Modify: `src/main.rs`、`src/cmd/mod.rs`（`download_client` 调用处）

**Interfaces:**
- Produces: `net::ProxySetting { Env, Off, Url(String) }`；`net::parse_proxy(&str) -> Result<ProxySetting>`；`net::api_client(&ProxySetting) -> Result<Client>`；`net::download_client(&ProxySetting) -> Result<Client>`；`Sources.proxy: ProxySetting`。

- [ ] **Step 1: 写失败测试（`src/net.rs` tests）**

```rust
#[test]
fn proxy_parsing() {
    assert_eq!(parse_proxy("none").unwrap(), ProxySetting::Off);
    assert_eq!(parse_proxy(" NONE ").unwrap(), ProxySetting::Off);
    for ok in ["http://127.0.0.1:7890", "https://p.example:443", "socks5://127.0.0.1:1080", "socks5h://u:p@h:1080"] {
        assert_eq!(parse_proxy(ok).unwrap(), ProxySetting::Url(ok.to_string()));
    }
    for bad in ["", "127.0.0.1:1080", "ftp://h:21", "socks4://h:1"] {
        assert!(parse_proxy(bad).is_err(), "{bad}");
    }
}

#[test]
fn clients_build_with_proxy() {
    for p in [ProxySetting::Env, ProxySetting::Off, ProxySetting::Url("socks5h://127.0.0.1:1080".into())] {
        api_client(&p).unwrap();
        download_client(&p).unwrap();
    }
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test net::tests::proxy` → 编译失败（未定义）。

- [ ] **Step 3: 实现**

`Cargo.toml`：`features = ["rustls-tls", "json", "stream", "gzip", "socks"]`。

`src/net.rs`：

```rust
/// 代理设置：未配置时沿用环境变量（HTTP(S)_PROXY），`none` 完全不用代理。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProxySetting {
    #[default]
    Env,
    Off,
    Url(String),
}

const PROXY_SCHEMES: &[&str] = &["http", "https", "socks5", "socks5h"];

/// 解析 `--proxy` / `[network] proxy`：`none` 或 `scheme://host:port`。
pub fn parse_proxy(s: &str) -> Result<ProxySetting> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return Ok(ProxySetting::Off);
    }
    let scheme = s.split_once("://").map(|(sc, _)| sc.to_ascii_lowercase());
    match scheme {
        Some(sc) if PROXY_SCHEMES.contains(&sc.as_str()) && host_of(s).is_some_and(|h| !h.is_empty()) => {
            reqwest::Proxy::all(s).with_context(|| format!("代理地址无效：{s}"))?;
            Ok(ProxySetting::Url(s.to_string()))
        }
        _ => anyhow::bail!(
            "代理地址无效：{s:?}（支持 http / https / socks5 / socks5h，如 socks5h://127.0.0.1:1080；none 表示不用代理）"
        ),
    }
}

fn client_builder(proxy: &ProxySetting) -> Result<reqwest::ClientBuilder> {
    let b = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(5));
    Ok(match proxy {
        ProxySetting::Env => b,
        ProxySetting::Off => b.no_proxy(),
        ProxySetting::Url(u) => b.proxy(reqwest::Proxy::all(u).context("代理地址无效")?),
    })
}
```

`api_client(proxy)` / `download_client(proxy)` 改为 `client_builder(proxy)?...`。

`src/config.rs`：`Config` 加 `pub network: NetworkConfig`；

```rust
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// 代理，如 `socks5h://127.0.0.1:1080`；`"none"` 不用任何代理；不配置时读环境变量
    pub proxy: Option<String>,
}
```

`src/cli.rs` `Cli` 加：

```rust
/// 代理：http:// https:// socks5:// socks5h://，none 表示不用代理（包括环境变量）
/// [默认: 配置 [network] proxy，未配置则读 HTTPS_PROXY 等环境变量]
#[arg(long, global = true, value_name = "URL")]
pub proxy: Option<String>,
```

`src/source.rs`：`Sources` 加 `pub proxy: net::ProxySetting`，`Sources::new(client, config, proxy)`。

`src/main.rs`：

```rust
let proxy = match cli.proxy.as_deref().or(config.network.proxy.as_deref()) {
    Some(p) => net::parse_proxy(p)?,
    None => net::ProxySetting::Env,
};
let sources = Sources::new(net::api_client(&proxy)?, &config, proxy);
```

`error_hint` 文本改为"请检查网络或代理设置（--proxy、[network] proxy 或 HTTPS_PROXY 环境变量）"。

`src/cmd/mod.rs` `download_and_report`：`crate::net::download_client(&sources.proxy)?`。

- [ ] **Step 4: 运行**：`cargo test` 全过；`cargo run -- --proxy none search 晴天 --json -n 1` 正常；`cargo run -- --proxy socks5h://127.0.0.1:1 search 晴天 --json -n 1` 报连接错误并给出代理提示。

- [ ] **Step 5: 提交**：`git commit -am "新增代理设置：--proxy 与 [network] proxy，支持 socks5"`

---

### Task 2: 熔断状态跨运行缓存

**Files:**
- Create: `src/breaker.rs`
- Modify: `src/main.rs`（`mod breaker`、`--reset-breakers`、构造）
- Modify: `src/cli.rs`（`Cli.reset_breakers`）
- Modify: `src/source.rs`（`Sources::new` 接收 `Arc<Breakers>`，传给两个 Session）
- Modify: `src/netease/mod.rs`、`src/netease/resolve.rs`
- Modify: `src/qq/mod.rs`、`src/qq/resolve.rs`
- Modify: `src/doctor.rs`

**Interfaces:**
- Consumes: Task 1 的 `Sources::new(client, config, proxy)`。
- Produces:
  - `breaker::Breakers::load(path: Option<PathBuf>) -> Breakers`（读缓存）
  - `breaker::Breakers::fresh(path: Option<PathBuf>) -> Breakers`（不读缓存、仍写回；doctor 用）
  - `Breakers::reason(&self, key: &str) -> Option<String>`
  - `Breakers::trip(&self, key: &str, reason: &str, ttl: Duration) -> bool`（第一次 trip 返回 true，供调用方只提示一次）
  - `Breakers::clear(&self, key: &str)`
  - `breaker::default_path() -> Option<PathBuf>`；常量 `TTL_VERIFY`（30 分）、`TTL_UNREACHABLE`（10 分）、`TTL_QUOTA`（2 分）
  - `Sources::new(client, config, proxy, breakers: Arc<Breakers>)`

- [ ] **Step 1: 写失败测试（`src/breaker.rs`）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("uta-breaker-{}-{name}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn trip_persists_and_reloads() {
        let p = tmp("persist");
        let b = Breakers::load(Some(p.clone()));
        assert!(b.reason("netease.tmetu").is_none());
        assert!(b.trip("netease.tmetu", "被风控", TTL_VERIFY));
        assert!(!b.trip("netease.tmetu", "被风控", TTL_VERIFY));
        let again = Breakers::load(Some(p.clone()));
        assert_eq!(again.reason("netease.tmetu").as_deref(), Some("被风控"));
        again.clear("netease.tmetu");
        assert!(Breakers::load(Some(p.clone())).reason("netease.tmetu").is_none());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn expired_entries_are_ignored() {
        let p = tmp("expired");
        std::fs::write(&p, r#"{"qq.tang":{"until":1,"reason":"x"}}"#).unwrap();
        assert!(Breakers::load(Some(p.clone())).reason("qq.tang").is_none());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn corrupt_file_is_empty() {
        let p = tmp("corrupt");
        std::fs::write(&p, "{not json").unwrap();
        let b = Breakers::load(Some(p.clone()));
        assert!(b.reason("qq.tang").is_none());
        b.trip("qq.tang", "配额", TTL_QUOTA);
        assert!(Breakers::load(Some(p.clone())).reason("qq.tang").is_some());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn fresh_ignores_cache_but_writes() {
        let p = tmp("fresh");
        Breakers::load(Some(p.clone())).trip("qq.tang", "配额", TTL_QUOTA);
        let f = Breakers::fresh(Some(p.clone()));
        assert!(f.reason("qq.tang").is_none());
        f.clear("qq.tang");
        assert!(Breakers::load(Some(p.clone())).reason("qq.tang").is_none());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn no_path_is_memory_only() {
        let b = Breakers::load(None);
        assert!(b.trip("k", "r", TTL_QUOTA));
        assert_eq!(b.reason("k").as_deref(), Some("r"));
    }
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test breaker` → 编译失败。

- [ ] **Step 3: 实现 `src/breaker.rs`**

```rust
//! 第三方接口的熔断状态，跨运行缓存在 `~/.cache/uta/breakers.json`。
//!
//! 被风控 / 连不上 / 配额耗尽的接口在一段时间内直接跳过，避免每次运行都重新撞一遍超时。
//! 缓存读不到或损坏一律当作空；每次熔断立即原子写回（Ctrl-C 也不丢）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::debug;

/// 上游需要验证（被风控）。
pub const TTL_VERIFY: Duration = Duration::from_secs(30 * 60);
/// 重试后仍超时或连不上。
pub const TTL_UNREACHABLE: Duration = Duration::from_secs(10 * 60);
/// 配额耗尽（tang 实测约 1 分钟恢复）。
pub const TTL_QUOTA: Duration = Duration::from_secs(2 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    /// 熔断到期时间（unix 秒）
    until: u64,
    reason: String,
}

pub struct Breakers {
    path: Option<PathBuf>,
    map: Mutex<HashMap<String, Entry>>,
}

pub fn default_path() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("uta").join("breakers.json"))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read(path: &PathBuf) -> HashMap<String, Entry> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return HashMap::new(),
    };
    match serde_json::from_str::<HashMap<String, Entry>>(&text) {
        Ok(mut m) => {
            let t = now();
            m.retain(|_, e| e.until > t);
            m
        }
        Err(e) => {
            debug!("熔断缓存 {} 无法解析，忽略: {e}", path.display());
            HashMap::new()
        }
    }
}

impl Breakers {
    /// 读取缓存中仍有效的熔断。
    pub fn load(path: Option<PathBuf>) -> Breakers {
        let map = path.as_ref().map(read).unwrap_or_default();
        for (k, e) in &map {
            debug!("{k} 在缓存中处于熔断（{}），剩余 {} 分钟", e.reason, (e.until - now()).div_ceil(60));
        }
        Breakers { path, map: Mutex::new(map) }
    }

    /// 不读缓存（doctor 要实测每个接口），但结果仍写回。
    pub fn fresh(path: Option<PathBuf>) -> Breakers {
        Breakers { path, map: Mutex::new(HashMap::new()) }
    }

    pub fn reason(&self, key: &str) -> Option<String> {
        let m = self.map.lock().expect("熔断锁");
        m.get(key).filter(|e| e.until > now()).map(|e| e.reason.clone())
    }

    /// 熔断 `key`；之前未熔断时返回 true（调用方据此只提示一次）。
    pub fn trip(&self, key: &str, reason: &str, ttl: Duration) -> bool {
        let first = {
            let mut m = self.map.lock().expect("熔断锁");
            let first = m.get(key).is_none_or(|e| e.until <= now());
            m.insert(key.to_string(), Entry { until: now() + ttl.as_secs(), reason: reason.to_string() });
            first
        };
        self.save(|m| { m.insert(key.to_string(), Entry { until: now() + ttl.as_secs(), reason: reason.to_string() }); });
        first
    }

    /// 实测可用：清除 `key` 的熔断。
    pub fn clear(&self, key: &str) {
        self.map.lock().expect("熔断锁").remove(key);
        self.save(|m| { m.remove(key); });
    }

    /// 重新读取文件（合并其他进程的写入）、应用修改、原子写回；失败只记日志。
    fn save(&self, apply: impl FnOnce(&mut HashMap<String, Entry>)) {
        let Some(path) = &self.path else { return };
        let mut on_disk = read(path);
        apply(&mut on_disk);
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
            std::fs::write(&tmp, serde_json::to_vec_pretty(&on_disk)?)?;
            std::fs::rename(&tmp, path)
        })();
        if let Err(e) = result {
            debug!("写入熔断缓存 {} 失败: {e}", path.display());
        }
    }
}
```

（tests 模块放文件末尾。）

- [ ] **Step 4: 接入网易**

`src/netease/mod.rs`：`Session` 去掉 `broken: Mutex<Vec<..>>`，改为 `breakers: std::sync::Arc<crate::breaker::Breakers>`；`Session::new(client, config, breakers)`。

```rust
fn breaker_key(p: &str) -> String {
    format!("netease.{p}")
}

/// 某个第三方接口被熔断的原因（本次运行或缓存中）；没熔断返回 None。
pub fn broken_reason(&self, p: &str) -> Option<String> {
    self.breakers.reason(&breaker_key(p))
}

/// 熔断某个第三方接口；只在第一次时提示。
pub fn mark_broken(&self, p: &str, why: &str, ttl: std::time::Duration) {
    if self.breakers.trip(&breaker_key(p), why, ttl) {
        tracing::warn!("网易云第三方接口 {p}：{why}，{} 分钟内不再使用", ttl.as_secs() / 60);
    }
}

/// doctor 实测可用后清除熔断。
pub fn clear_broken(&self, p: &str) {
    self.breakers.clear(&breaker_key(p));
}
```

`src/netease/resolve.rs`：第 97 行 `mark_broken(p.name, BROKEN_UNREACHABLE, breaker::TTL_UNREACHABLE)`；第 113 行 `mark_broken(p.name, BROKEN_VERIFY, breaker::TTL_VERIFY)`；第 236 行 `c.note = session.broken_reason(p.name);`；`check()` 中某接口 `c.result.is_some()` 时调用 `session.clear_broken(p.name)`。测试（第 315 行附近）改为 `assert_eq!(session.broken_reason("jfjt").as_deref(), Some(BROKEN_UNREACHABLE))`，测试里构造 Session 用 `Arc::new(Breakers::load(None))`。

- [ ] **Step 5: 接入 QQ tang**

`src/qq/mod.rs`：删除 `tang_exhausted: AtomicBool`，加 `pub breakers: Arc<Breakers>`；`Session::new(client, config, breakers)`；常量 `pub const TANG_KEY: &str = "qq.tang";`。

`src/qq/resolve.rs` `tang_json`：

```rust
if session.breakers.reason(TANG_KEY).is_some() {
    return None;
}
...
// 只在第一次熔断时提示
if session.breakers.trip(TANG_KEY, "请求过于频繁", crate::breaker::TTL_QUOTA) {
    warn!("tang 请求过于频繁，2 分钟内不再使用 tang（实测约 1 分钟后恢复）");
}
```

第 308 行（check 中读 `tang_exhausted`）改为 `session.breakers.reason(TANG_KEY)`；check 中 tang 成功时 `session.breakers.clear(TANG_KEY)`。

- [ ] **Step 6: 构造与 `--reset-breakers`**

`src/cli.rs` `Cli`：

```rust
/// 清空接口熔断缓存（~/.cache/uta/breakers.json）后再运行
#[arg(long, global = true)]
pub reset_breakers: bool,
```

`src/main.rs`：

```rust
let breaker_path = breaker::default_path();
if cli.reset_breakers && let Some(p) = &breaker_path {
    let _ = std::fs::remove_file(p);
}
let breakers = std::sync::Arc::new(if matches!(cli.command, Command::Doctor { .. }) {
    breaker::Breakers::fresh(breaker_path)
} else {
    breaker::Breakers::load(breaker_path)
});
let sources = Sources::new(net::api_client(&proxy)?, &config, proxy, breakers);
```

`src/source.rs`：`Sources::new` 把 `breakers.clone()` 传给两个 Session。

- [ ] **Step 7: 运行**：`cargo test` 全过；`cargo run -- doctor -s 163` 后 `cat ~/.cache/uta/breakers.json`（被熔断的接口在内，可用的不在）。

- [ ] **Step 8: 提交**：`git commit -am "熔断状态跨运行缓存：~/.cache/uta/breakers.json，--reset-breakers 清空"`

---

### Task 3: `--report <文件|->` 下载汇总

**Files:**
- Create: `src/report.rs`
- Modify: `src/main.rs`、`src/cli.rs`（`CommonArgs.report`、`Settings::report_path`）、`src/config.rs`（`Defaults.report`）
- Modify: `src/cli.rs` `Settings::skip_archived`、`src/cmd/mod.rs` `resolve_all`、`src/download.rs` `download_all`

**Interfaces:**
- Produces:
  - `report::install(path: PathBuf)`（`-` 表示 stdout）；`report::active() -> bool`
  - `report::record_song(status: Status, song: &Song, error: Option<String>)`
  - `report::record_outcome(item: &Item, path: &Path, outcome: &download::Outcome)`
  - `report::set_replaced(path: &Path, replaced: &Path)`
  - `report::finish() -> Result<()>`（未安装为 no-op）
  - `report::Status { Downloaded, Skipped, Failed, Unresolved, Archived }`（serde `rename_all = "lowercase"`）

- [ ] **Step 1: 写失败测试（`src/report.rs`）**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Song, SourceKind};

    fn song() -> Song {
        Song { source: SourceKind::Qq, id: "m1".into(), title: "晴天".into(), singers: vec!["周杰伦".into()], ..Song::default() }
    }

    #[test]
    fn summary_counts_and_omits_empty_fields() {
        let r = Report::default();
        r.push(Entry::from_song(Status::Archived, &song(), None));
        r.push(Entry::from_song(Status::Unresolved, &song(), Some("无可用直链".into())));
        let mut e = Entry::from_song(Status::Downloaded, &song(), None);
        e.path = Some("/m/晴天 - 周杰伦.flac".into());
        r.push(e);
        r.set_replaced(std::path::Path::new("/m/晴天 - 周杰伦.flac"), std::path::Path::new("/m/.uta-replaced/晴天 - 周杰伦.mp3"));
        let v: serde_json::Value = serde_json::to_value(r.summary()).unwrap();
        assert_eq!((v["ok"].as_u64(), v["archived"].as_u64(), v["unresolved"].as_u64()), (Some(1), Some(1), Some(1)));
        let first = &v["items"][0];
        assert_eq!(first["status"], "archived");
        assert!(first.get("error").is_none() && first.get("path").is_none());
        assert_eq!(v["items"][1]["error"], "无可用直链");
        assert_eq!(v["items"][2]["replaced"], "/m/.uta-replaced/晴天 - 周杰伦.mp3");
        assert_eq!(v["items"][2]["artist"], "周杰伦");
    }
}
```

另在 `src/cli.rs` tests 加：

```rust
#[test]
fn report_flag_parses() {
    let c = get_args(&["--report", "-"]);
    assert_eq!(c.report.as_deref(), Some(std::path::Path::new("-")));
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test report` → 编译失败。

- [ ] **Step 3: 实现 `src/report.rs`**

```rust
//! `--report`：下载汇总 JSON（成功 / 跳过 / 失败 / 解析不到 / 存档跳过），供脚本使用。
//!
//! 进程级收集器：各流程只调用 `record_*`，未安装时为空操作；`main` 结束时 `finish` 写出一次。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::download::{Item, Outcome};
use crate::model::Song;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status { Downloaded, Skipped, Failed, Unresolved, Archived }

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub status: Status,
    pub source: String,
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

impl Entry {
    pub fn from_song(status: Status, song: &Song, error: Option<String>) -> Entry {
        Entry {
            status,
            source: song.source.to_string(),
            id: song.id.clone(),
            title: song.title.clone(),
            artist: song.singer_text(),
            album: song.album.clone(),
            path: None, quality: None, ext: None, size: None, fallback: None,
            error,
            replaced: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub ok: usize,
    pub skipped: usize,
    pub failed: usize,
    pub unresolved: usize,
    pub archived: usize,
    pub items: Vec<Entry>,
}

#[derive(Default)]
pub struct Report {
    entries: Mutex<Vec<Entry>>,
}

impl Report {
    pub fn push(&self, e: Entry) {
        self.entries.lock().expect("报告锁").push(e);
    }

    pub fn set_replaced(&self, path: &Path, replaced: &Path) {
        let p = path.display().to_string();
        let mut es = self.entries.lock().expect("报告锁");
        if let Some(e) = es.iter_mut().rev().find(|e| e.path.as_deref() == Some(p.as_str())) {
            e.replaced = Some(replaced.display().to_string());
        }
    }

    pub fn summary(&self) -> Summary {
        let items = self.entries.lock().expect("报告锁").clone();
        let count = |s| items.iter().filter(|e| e.status == s).count();
        Summary {
            ok: count(Status::Downloaded),
            skipped: count(Status::Skipped),
            failed: count(Status::Failed),
            unresolved: count(Status::Unresolved),
            archived: count(Status::Archived),
            items,
        }
    }
}

static GLOBAL: OnceLock<(PathBuf, Report)> = OnceLock::new();

/// 安装报告（一次运行只安装一次）；`-` 写到标准输出。
pub fn install(path: PathBuf) {
    let _ = GLOBAL.set((path, Report::default()));
}

fn current() -> Option<&'static Report> {
    GLOBAL.get().map(|(_, r)| r)
}

pub fn record_song(status: Status, song: &Song, error: Option<String>) {
    if let Some(r) = current() {
        r.push(Entry::from_song(status, song, error));
    }
}

pub fn record_outcome(item: &Item, path: &Path, outcome: &Outcome) {
    let Some(r) = current() else { return };
    let (status, error) = match outcome {
        Outcome::Downloaded { .. } => (Status::Downloaded, None),
        Outcome::Skipped => (Status::Skipped, None),
        Outcome::Failed(e) => (Status::Failed, Some(format!("{e:#}"))),
    };
    let res = &item.resolved;
    let mut e = Entry::from_song(status, &item.song, error);
    e.path = Some(path.display().to_string());
    e.quality = Some(res.quality.clone());
    e.ext = Some(res.probe.ext.clone());
    e.size = (res.probe.size > 0).then_some(res.probe.size);
    e.fallback = res.fallback.as_ref().map(|f| f.source.to_string());
    r.push(e);
}

pub fn set_replaced(path: &Path, replaced: &Path) {
    if let Some(r) = current() {
        r.set_replaced(path, replaced);
    }
}

/// 写出报告；未安装时什么也不做。
pub fn finish() -> Result<()> {
    let Some((path, r)) = GLOBAL.get() else { return Ok(()) };
    let json = serde_json::to_string_pretty(&r.summary())?;
    if path.as_os_str() == "-" {
        println!("{json}");
    } else {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, json + "\n").with_context(|| format!("无法写入报告 {}", path.display()))?;
        eprintln!("汇总已写入 {}", path.display());
    }
    Ok(())
}
```

（`res.fallback` 的字段名以 `model::Resolved` 实际定义为准；若补链信息是 `Option<SourceKind>` 则直接 `.map(|k| k.to_string())`。）

- [ ] **Step 4: 记录点**

- `src/cli.rs` `Settings::skip_archived`：被过滤掉的歌逐首 `report::record_song(Status::Archived, &s, None)`。为此把 `Archive::filter` 改为返回 `(kept, skipped_songs: Vec<Song>)`，`skip_archived` 用 `skipped_songs.len()` 打印并记录。
- `src/cmd/mod.rs` `resolve_all`：解析不到的歌 `record_song(Status::Unresolved, &song, Some(why.into()))`（why 与现有提示一致："拿不到无损" / "无可用直链"）。实现：`.map` 中解析失败时在闭包内记录后返回 None。
- `src/download.rs` `download_all`：每首完成后（记录存档之后）调用 `crate::report::record_outcome(item, path, &outcome)`。

- [ ] **Step 5: 参数与安装**

`CommonArgs`：

```rust
/// 运行结束时把下载汇总写成 JSON（- 为标准输出）[默认: 配置 [defaults] report]
#[arg(long, value_name = "FILE")]
pub report: Option<PathBuf>,
```

`Defaults`：`pub report: Option<String>`。`CommonArgs::report_path(&self, d: &Defaults) -> Option<PathBuf>`：命令行优先，否则 `d.report` 经 `expand_home`。

`src/main.rs`：在每个带 `common` 的分支里，构造 settings 后：`if !json { install_report(common.report_path(&defaults)) }`（`get` 无 json 参数，直接安装），其中

```rust
fn install_report(path: Option<PathBuf>) {
    if let Some(p) = path {
        report::install(p);
    }
}
```

`run` 改为：`let result = dispatch(...).await; if let Err(e) = report::finish() { eprintln!("✘ {e:#}"); } result`（把原 `match` 抽成 `async fn dispatch(cli, sources, defaults) -> Result<bool>`）。

`src/main.rs` tests（或 cli tests）加 `report_not_installed_for_json`：解析 `uta search x --json --report -`，断言 main 中的判定函数 `wants_report(&cli.command) == false`。为可测，把"是否安装"抽成 `fn report_path_for(cmd: &Command, d: &Defaults) -> Option<PathBuf>`，json 为 true 时返回 None。

- [ ] **Step 6: 运行**：`cargo test` 全过；`cargo run -- get 001zMQr71F1Qo8 -q hq -o /tmp/uta-t --report - 2>/dev/null | jq .ok` 输出 1。

- [ ] **Step 7: 提交**：`git commit -am "新增 --report：下载汇总 JSON（含解析不到与存档跳过）"`

---

### Task 4: `uta upgrade`

**Files:**
- Create: `src/upgrade.rs`、`src/cmd/upgrade.rs`
- Modify: `src/retag.rs`（`find` 改 `pub`；`walk` 跳过 `.uta-replaced`；`collect_files` 不变）
- Modify: `src/cmd/mod.rs`（抽出 `download_to`）
- Modify: `src/cli.rs`（`Command::Upgrade`）、`src/main.rs`

**Interfaces:**
- Consumes: `retag::{collect_files, query_for, find}`、`tags::read_info`、`Sources::resolve` / `resolve_fallback`、`report::set_replaced`。
- Produces:
  - `upgrade::REPLACED_DIR: &str = ".uta-replaced"`
  - `upgrade::is_lossy(path: &Path) -> bool`
  - `upgrade::target_path(path: &Path, ext: &str) -> Option<PathBuf>`（扩展名与原文件相同时返回 None）
  - `upgrade::backup_path(root: &Path, file: &Path) -> PathBuf`（不存在的路径；重名加 ` (1)`）
  - `upgrade::with_roots(inputs: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>>`（(根, 文件)，只含有损文件，按文件去重）
  - `upgrade::move_file(from: &Path, to: &Path) -> Result<()>`（rename，跨设备回退 copy + remove）
  - `cmd::download_to(sources, items: &[Item], paths: &[PathBuf], settings) -> Result<Vec<Outcome>>`

- [ ] **Step 1: 写失败测试（`src/upgrade.rs`）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("uta-upgrade-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lossy_extensions() {
        assert!(is_lossy(Path::new("a.mp3")));
        assert!(is_lossy(Path::new("a.M4A")));
        assert!(is_lossy(Path::new("a.ogg")));
        assert!(!is_lossy(Path::new("a.flac")));
    }

    #[test]
    fn target_path_changes_extension() {
        assert_eq!(target_path(Path::new("/m/晴天 - 周杰伦.mp3"), "flac"), Some(PathBuf::from("/m/晴天 - 周杰伦.flac")));
        assert_eq!(target_path(Path::new("/m/1.0 - x.mp3"), "flac"), Some(PathBuf::from("/m/1.0 - x.flac")));
    }

    #[test]
    fn target_path_same_ext() {
        assert_eq!(target_path(Path::new("/m/a.m4a"), "m4a"), None);
        assert_eq!(target_path(Path::new("/m/a.MP3"), "mp3"), None);
    }

    #[test]
    fn backup_keeps_relative_path_and_dedupes() {
        let root = tmpdir("backup");
        let file = root.join("a/b/x.mp3");
        let b1 = backup_path(&root, &file);
        assert_eq!(b1, root.join(".uta-replaced/a/b/x.mp3"));
        std::fs::create_dir_all(b1.parent().unwrap()).unwrap();
        std::fs::write(&b1, b"").unwrap();
        assert_eq!(backup_path(&root, &file), root.join(".uta-replaced/a/b/x (1).mp3"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn roots_for_dirs_and_files() {
        let root = tmpdir("roots");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join(".uta-replaced")).unwrap();
        for f in ["a.mp3", "sub/b.ogg", "c.flac", ".uta-replaced/old.mp3"] {
            std::fs::write(root.join(f), b"").unwrap();
        }
        let got = with_roots(&[root.clone(), root.join("sub/b.ogg")]).unwrap();
        assert_eq!(got, vec![(root.clone(), root.join("a.mp3")), (root.clone(), root.join("sub/b.ogg"))]);
        let single = with_roots(&[root.join("sub/b.ogg")]).unwrap();
        assert_eq!(single, vec![(root.join("sub"), root.join("sub/b.ogg"))]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn move_file_creates_dirs() {
        let root = tmpdir("move");
        std::fs::write(root.join("x.mp3"), b"1").unwrap();
        move_file(&root.join("x.mp3"), &root.join(".uta-replaced/d/x.mp3")).unwrap();
        assert!(!root.join("x.mp3").exists());
        assert_eq!(std::fs::read(root.join(".uta-replaced/d/x.mp3")).unwrap(), b"1");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
```

`src/retag.rs` 的 `collects_audio_recursively` 测试加一行：创建 `.uta-replaced/old.flac`，断言结果中不含它。

- [ ] **Step 2: 运行确认失败**：`cargo test upgrade` → 编译失败。

- [ ] **Step 3: 实现 `src/upgrade.rs`**

```rust
//! `uta upgrade` 的纯逻辑：哪些文件可升级、新文件放哪、原文件移到哪。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::retag;

/// 原文件的备份目录（位于扫描根目录下）。
pub const REPLACED_DIR: &str = ".uta-replaced";
const LOSSY: &[&str] = &["mp3", "m4a", "ogg"];

fn ext_lower(p: &Path) -> Option<String> {
    p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)
}

pub fn is_lossy(p: &Path) -> bool {
    ext_lower(p).is_some_and(|e| LOSSY.contains(&e.as_str()))
}

/// 同目录同主名换扩展名；与原扩展名相同（不算升级）时返回 None。
pub fn target_path(path: &Path, ext: &str) -> Option<PathBuf> {
    if ext_lower(path).as_deref() == Some(&ext.to_ascii_lowercase()) {
        return None;
    }
    Some(path.with_extension(ext))
}

/// `<root>/.uta-replaced/<相对路径>`；已存在时在主名后加 ` (1)`、` (2)`…
pub fn backup_path(root: &Path, file: &Path) -> PathBuf {
    let rel = file.strip_prefix(root).unwrap_or_else(|_| Path::new(file.file_name().unwrap_or_default()));
    let base = root.join(REPLACED_DIR).join(rel);
    if !base.exists() {
        return base;
    }
    let stem = base.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = base.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| base.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("总能找到不存在的文件名")
}

/// 展开输入为 (扫描根, 文件)：目录的根是它自己，单个文件的根是所在目录；只保留有损文件，文件去重（先出现的根优先）。
pub fn with_roots(inputs: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for input in inputs {
        let root = if input.is_dir() {
            input.clone()
        } else {
            input.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        for f in retag::collect_files(std::slice::from_ref(input))? {
            if is_lossy(&f) && seen.insert(f.clone()) {
                out.push((root.clone(), f));
            }
        }
    }
    Ok(out)
}

/// 移动文件（自动创建目录）；跨文件系统时复制后删除。
pub fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("无法创建目录 {}", dir.display()))?;
    }
    if std::fs::rename(from, to).is_err() {
        std::fs::copy(from, to).with_context(|| format!("无法复制 {} 到 {}", from.display(), to.display()))?;
        std::fs::remove_file(from).with_context(|| format!("无法删除 {}", from.display()))?;
    }
    Ok(())
}
```

`src/retag.rs` `walk`：`if ty.is_dir() { if e.file_name() != crate::upgrade::REPLACED_DIR { walk(...)?; } }`；`async fn find` 改为 `pub async fn find`。

- [ ] **Step 4: 抽出 `download_to`（`src/cmd/mod.rs`）**

把 `download_and_report` 中"建客户端 → `download_all` + Ctrl-C select"部分抽为：

```rust
/// 下载到给定路径；Ctrl-C 时保留 `.part` 并返回 [`Cancelled`]。
pub async fn download_to(
    sources: &Sources,
    covers: &CoverCache,
    items: &[Item],
    paths: &[PathBuf],
    settings: &Settings,
) -> Result<Vec<Outcome>> { /* 原 select! 逻辑原样搬入 */ }
```

`download_and_report` 改为 `let paths = plan_paths(...); let outcomes = download_to(sources, &covers, items, &paths, settings).await?;` 其余不变。

- [ ] **Step 5: CLI**

`src/cli.rs` `Command`：

```rust
/// 把已有的有损文件（mp3 / m4a / ogg）升级为无损：匹配 → 下载到原位置（换扩展名）→ 原文件移到 .uta-replaced/
Upgrade {
    /// 文件或目录（目录递归）
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// 到哪些音源匹配（逗号分隔，按顺序尝试）[默认: [defaults] source，未配置为 qq]
    #[arg(short = 's', long, value_enum, value_delimiter = ',', value_name = "SOURCE")]
    source: Vec<SourceKind>,
    /// 最高音质档位（至少 sq）[默认: master]
    #[arg(short = 'q', long, value_enum)]
    max_quality: Option<Level>,
    /// 匹配与解析并发数 [默认: 8]
    #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
    jobs: Option<u16>,
    /// 下载并发数 [默认: 4]
    #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
    download_jobs: Option<u16>,
    /// 不从其他音源补链接
    #[arg(long)]
    no_fallback: bool,
    /// 只列出能升级到什么，不下载
    #[arg(long)]
    dry_run: bool,
    /// 运行结束时把汇总写成 JSON（- 为标准输出）
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,
},
```

在 `main.rs` 中把它转换成 `Settings`：用 `CommonArgs { source, lossless: true, no_fallback, max_quality, jobs, download_jobs, report, ..Default }`（为 `CommonArgs` 派生 `Default`）调用 `.settings(&defaults)`；若 `max_quality < sq` 由 `settings()` 已有检查报错。`dry_run` 时不安装报告。

- [ ] **Step 6: 流程 `src/cmd/upgrade.rs`**

```rust
//! `uta upgrade`：把有损文件升级为无损。

use std::path::{Path, PathBuf};

use anyhow::Result;
use futures::{StreamExt, stream};

use super::download_to;
use crate::cli::Settings;
use crate::download::{Item, Outcome};
use crate::model::Song;
use crate::report;
use crate::retag;
use crate::source::Sources;
use crate::tags::{self, CoverCache};
use crate::upgrade;

/// 单个文件匹配 + 解析的结果。
enum Found {
    Ready(Item),
    Unmatched(String),
    NoLossless(Song),
    Failed(anyhow::Error),
}

async fn find_one(sources: &Sources, path: &Path, settings: &Settings) -> Found {
    let p = path.to_path_buf();
    let info = match tokio::task::spawn_blocking(move || tags::read_info(&p)).await {
        Ok(Ok(i)) => i,
        Ok(Err(e)) => return Found::Failed(e),
        Err(e) => return Found::Failed(anyhow::anyhow!("读取任务异常退出：{e}")),
    };
    let (title, artist) = retag::query_for(path, &info);
    if title.is_empty() {
        return Found::Unmatched("标签和文件名里都没有歌名".into());
    }
    let song = match retag::find(sources, &settings.sources, &title, artist.as_deref(), info.duration).await {
        Ok(Some(s)) => s,
        Ok(None) => return Found::Unmatched(format!("没有歌名、歌手、时长都对得上的结果（{title}）")),
        Err(e) => return Found::Failed(e.context("搜索失败")),
    };
    let r = match sources.resolve(&song, settings.opts).await {
        None if settings.fallback => sources.resolve_fallback(&song, settings.opts).await,
        r => r,
    };
    match r {
        Some(r) => Found::Ready(Item::new(song, r)),
        None => Found::NoLossless(song),
    }
}

fn base(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// 把原文件移到备份目录，打印并写入报告。
fn replace(root: &Path, original: &Path, new: &Path) -> Result<PathBuf> {
    let to = upgrade::backup_path(root, original);
    upgrade::move_file(original, &to)?;
    report::set_replaced(new, &to);
    Ok(to)
}

pub async fn upgrade(sources: &Sources, paths: &[PathBuf], dry_run: bool, settings: &Settings) -> Result<bool> {
    let files = upgrade::with_roots(paths)?;
    if files.is_empty() {
        eprintln!("没有找到有损音频文件（mp3 / m4a / ogg）");
        return Ok(true);
    }
    eprintln!("共 {} 个有损文件，匹配并解析无损链接（并发 {}）…", files.len(), settings.jobs);
    let mut found: Vec<(usize, Found)> = stream::iter(files.iter().enumerate())
        .map(|(i, (_, f))| async move { (i, find_one(sources, f, settings).await) })
        .buffer_unordered(settings.jobs)
        .collect()
        .await;
    found.sort_by_key(|(i, _)| *i);

    let (mut unmatched, mut failed, mut best) = (0, 0, 0);
    // (根, 原文件, 条目, 目标路径)
    let mut todo: Vec<(&Path, &Path, Item, PathBuf)> = Vec::new();
    for ((root, file), (_, f)) in files.iter().zip(found) {
        let name = base(file);
        match f {
            Found::Unmatched(why) => { unmatched += 1; eprintln!("? {name}：{why}"); }
            Found::Failed(e) => { failed += 1; eprintln!("✘ {name}：{e:#}"); }
            Found::NoLossless(song) => {
                best += 1;
                report::record_song(report::Status::Unresolved, &song, Some("拿不到无损".into()));
                eprintln!("· {name}：拿不到无损，保持不变");
            }
            Found::Ready(item) => match upgrade::target_path(file, &item.resolved.probe.ext) {
                None => { best += 1; eprintln!("· {name}：没有更好的格式，保持不变"); }
                Some(target) => {
                    eprintln!("→ {name} ⇒ {}（{} {:.1} MB）", base(&target), item.resolved.quality, item.resolved.probe.size as f64 / 1048576.0);
                    todo.push((root, file, item, target));
                }
            },
        }
    }
    if dry_run || todo.is_empty() {
        eprintln!("完成：可升级 {}，保持不变 {best}，未匹配 {unmatched}，失败 {failed}", todo.len());
        return Ok(unmatched == 0 && failed == 0);
    }
    // 目标已存在：直接移走原文件，不重复下载
    let (exists, fresh): (Vec<_>, Vec<_>) = todo.into_iter().partition(|(.., t)| t.exists());
    let mut upgraded = 0;
    for (root, file, item, target) in &exists {
        report::record_outcome(item, target, &Outcome::Skipped);
        match replace(root, file, target) {
            Ok(_) => { upgraded += 1; eprintln!("✔ {}（已有 {}，原文件已移走）", base(file), base(target)); }
            Err(e) => { failed += 1; eprintln!("✘ {}：{e:#}", base(file)); }
        }
    }
    let items: Vec<Item> = fresh.iter().map(|(.., it, _)| it.clone()).collect();
    let targets: Vec<PathBuf> = fresh.iter().map(|(.., t)| t.clone()).collect();
    let covers = CoverCache::default();
    let outcomes = download_to(sources, &covers, &items, &targets, settings).await?;
    for ((root, file, _, target), o) in fresh.iter().zip(&outcomes) {
        match o {
            Outcome::Downloaded { .. } | Outcome::Skipped => match replace(root, file, target) {
                Ok(to) => { upgraded += 1; eprintln!("✔ {} → {}", base(file), to.display()); }
                Err(e) => { failed += 1; eprintln!("✘ {}：{e:#}", base(file)); }
            },
            Outcome::Failed(_) => failed += 1,
        }
    }
    eprintln!("完成：升级 {upgraded}，保持不变 {best}，未匹配 {unmatched}，失败 {failed}");
    Ok(unmatched == 0 && failed == 0)
}
```

`upgrade` 使用的 `Settings` 已强制 `lossless_only = true`；`settings.archive` 照常（`download_all` 会记录）。`cmd/mod.rs` 加 `mod upgrade; pub use upgrade::upgrade;`，`main.rs` 加分支与 `mod upgrade;`。

- [ ] **Step 7: 运行**：`cargo test` 全过。真实验证：用 `uta get 001zMQr71F1Qo8 -q hq -o /tmp/uta-up` 下一首 mp3，然后 `cargo run -- upgrade /tmp/uta-up --dry-run`，再 `cargo run -- upgrade /tmp/uta-up -q sq`，确认 `.flac` 生成、`.uta-replaced/` 中有原 mp3，再跑一次时提示没有有损文件。

- [ ] **Step 8: 提交**：`git commit -am "新增 uta upgrade：有损文件升级为无损，原文件移到 .uta-replaced/"`

---

### Task 5: `uta sync`

**Files:**
- Modify: `src/config.rs`（`SyncEntry`、`SyncKind`、`Config.sync`）
- Modify: `src/cli.rs`（`Command::Sync`、`Settings.dry_run`）
- Modify: `src/cmd/collection.rs`（dry_run）、`src/cmd/chart.rs`（`-y` 取第一个）
- Create: `src/cmd/sync.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `cmd::{playlist, chart, album, artist, user}`、`download_each`、`Pick`。
- Produces:
  - `config::SyncKind { Playlist, Chart, Album, ArtistTop, User }`（serde `rename_all = "kebab-case"`）
  - `config::SyncEntry { name: Option<String>, kind: SyncKind, target: String, source: Option<SourceKind>, output: Option<String>, num: Option<u32> }`，方法 `label(&self) -> String`
  - `cmd::sync::select(entries: &[SyncEntry], wanted: &[String]) -> Result<Vec<usize>>`
  - `Settings.dry_run: bool`（只在 sync 中为 true）

- [ ] **Step 1: 写失败测试**

`src/config.rs` tests：

```rust
#[test]
fn sync_entries_parse() {
    let c: Config = toml::from_str(r#"
        [[sync]]
        kind = "playlist"
        target = "https://y.qq.com/n/ryqq/playlist/7039749142"
        [[sync]]
        name = "热歌"
        kind = "chart"
        target = "热歌榜"
        source = "163"
        output = "~/Music/榜单"
        num = 50
        [[sync]]
        kind = "artist-top"
        target = "周杰伦"
    "#).unwrap();
    assert_eq!(c.sync.len(), 3);
    assert_eq!(c.sync[1].kind, SyncKind::Chart);
    assert_eq!(c.sync[1].source, Some(SourceKind::Netease));
    assert_eq!(c.sync[1].label(), "热歌");
    assert_eq!(c.sync[2].label(), "周杰伦");
    assert_eq!(c.sync[2].kind, SyncKind::ArtistTop);
}

#[test]
fn sync_entry_errors() {
    let bad_kind = toml::from_str::<Config>("[[sync]]\nkind = \"song\"\ntarget = \"x\"");
    assert!(bad_kind.unwrap_err().to_string().contains("playlist"));
    assert!(toml::from_str::<Config>("[[sync]]\nkind = \"album\"").is_err());
    assert!(toml::from_str::<Config>("[[sync]]\nkind = \"album\"\ntarget = \"x\"\nfoo = 1").is_err());
}
```

`src/cmd/sync.rs` tests：

```rust
#[test]
fn selection() {
    let e = |name: Option<&str>, target: &str| SyncEntry {
        name: name.map(Into::into), kind: SyncKind::Playlist, target: target.into(),
        source: None, output: None, num: None,
    };
    let entries = vec![e(Some("日推"), "1"), e(None, "2"), e(Some("榜"), "3")];
    assert_eq!(select(&entries, &[]).unwrap(), vec![0, 1, 2]);
    assert_eq!(select(&entries, &["榜".into(), "1".into()]).unwrap(), vec![2, 0]);
    assert_eq!(select(&entries, &["2".into(), "2".into()]).unwrap(), vec![1]);
    assert!(select(&entries, &["9".into()]).is_err());
    assert!(select(&entries, &["不存在".into()]).is_err());
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test sync` → 编译失败。

- [ ] **Step 3: 配置**

```rust
/// `[[sync]]` 的订阅类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncKind { Playlist, Chart, Album, ArtistTop, User }

/// `uta sync` 的一条订阅。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncEntry {
    /// 别名（`uta sync <名字>` 用）；不写时显示 target
    #[serde(default)]
    pub name: Option<String>,
    pub kind: SyncKind,
    /// 链接 / id / 榜单名 / 歌手名 / 用户 id
    pub target: String,
    #[serde(default)]
    pub source: Option<SourceKind>,
    /// 输出目录，支持 `~/`；默认 [defaults] output
    #[serde(default)]
    pub output: Option<String>,
    /// 前 N 首（artist-top 为热门歌曲数，默认 50）
    #[serde(default)]
    pub num: Option<u32>,
}

impl SyncEntry {
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.target.clone())
    }
}
```

`Config` 加 `pub sync: Vec<SyncEntry>,`（`#[serde(default)]` 已在结构体级别）。`SourceKind` 已支持 `"163"` 反序列化（`[defaults] source` 已在用）。

- [ ] **Step 4: `Settings.dry_run` 与 collection / chart**

`Settings` 加 `pub dry_run: bool`，`CommonArgs::settings` 中为 `false`。`download_collection_in` 在 `skip_archived` 之后：

```rust
if settings.dry_run {
    eprintln!("{} 首新歌（--dry-run，不下载）", songs.len());
    return Ok(true);
}
```

（放在 `songs.is_empty()` 判断之后；`download_collection` 中 `settings.m3u && !json && !settings.dry_run` 才写 m3u。）

`src/cmd/chart.rs`：`Err(cands)` 且 `pick.yes` 时取第一个部分匹配：

```rust
Err(cands) if pick.yes => {
    let first = charts.iter().find(|c| c.name == cands[0]).expect("候选来自列表");
    eprintln!("“{q}”匹配到多个榜单（{}），使用第一个：{}", cands.join("、"), first.name);
    first
}
```

（放在 `cands.is_empty()` 分支之后、多候选报错分支之前。）

- [ ] **Step 5: CLI 与流程**

`Command::Sync`：

```rust
/// 同步配置文件里的订阅（[[sync]]：歌单 / 榜单 / 专辑 / 歌手热门 / 用户歌单），只下新歌
Sync {
    /// 只同步这些（名字或序号）；不写为全部
    #[arg(value_name = "NAME")]
    only: Vec<String>,
    /// 列出全部订阅
    #[arg(long, conflicts_with = "dry_run")]
    list: bool,
    /// 只显示每条有几首新歌，不下载
    #[arg(long)]
    dry_run: bool,
    /// 只保留无损结果
    #[arg(long)]
    lossless: bool,
    #[arg(long)]
    no_fallback: bool,
    #[arg(short = 'q', long, value_enum)]
    max_quality: Option<Level>,
    #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=64))]
    jobs: Option<u16>,
    #[arg(short = 'J', long, value_parser = clap::value_parser!(u16).range(1..=16))]
    download_jobs: Option<u16>,
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,
},
```

`main.rs`：构造 `CommonArgs { lossless, no_fallback, max_quality, jobs, download_jobs, report, ..Default::default() }.settings(&defaults)?`，再 `cmd::sync(&sources, &config.sync, only, list, dry_run, base_settings, &defaults)`（`config.sync` 需在 `config.defaults` 移出前取出：`let sync_entries = config.sync.clone();`）。

`src/cmd/sync.rs`：

```rust
//! `uta sync`：按配置文件里的 `[[sync]]` 增量同步歌单、榜单、专辑、歌手热门歌曲、用户歌单。

use std::sync::Arc;

use anyhow::Result;

use super::{ArtistArgs, Pick, album, artist, chart, download_each, playlist, user};
use crate::archive::Archive;
use crate::cli::Settings;
use crate::config::{Defaults, SyncEntry, SyncKind, expand_home};
use crate::source::Sources;
use crate::ui;

const EXAMPLE: &str = r#"[[sync]]
name = "我喜欢"                 # 可选
kind = "playlist"              # playlist | chart | album | artist-top | user
target = "https://y.qq.com/n/ryqq/playlist/7039749142"
# source = "163"  output = "~/Music/歌单"  num = 50"#;

/// 按名字或序号（从 1 开始）选择；不写为全部。保序去重。
pub fn select(entries: &[SyncEntry], wanted: &[String]) -> Result<Vec<usize>> {
    if wanted.is_empty() {
        return Ok((0..entries.len()).collect());
    }
    let mut out = Vec::new();
    for w in wanted {
        let i = entries
            .iter()
            .position(|e| e.name.as_deref() == Some(w.as_str()))
            .or_else(|| w.parse::<usize>().ok().filter(|n| (1..=entries.len()).contains(n)).map(|n| n - 1))
            .ok_or_else(|| anyhow::anyhow!("没有名为“{w}”的订阅（uta sync --list 查看）"))?;
        if !out.contains(&i) {
            out.push(i);
        }
    }
    Ok(out)
}

fn kind_label(k: SyncKind) -> &'static str {
    match k {
        SyncKind::Playlist => "歌单",
        SyncKind::Chart => "榜单",
        SyncKind::Album => "专辑",
        SyncKind::ArtistTop => "歌手热门",
        SyncKind::User => "用户歌单",
    }
}

fn print_list(entries: &[SyncEntry], defaults: &Defaults) {
    ui::print_rows(
        &["#", "名字", "类型", "音源", "目标", "输出目录"],
        0,
        entries.iter().enumerate().map(|(i, e)| {
            [
                (i + 1).to_string(),
                e.label(),
                kind_label(e.kind).to_string(),
                e.source.map(|k| k.label().to_string()).unwrap_or_default(),
                e.target.clone(),
                e.output.clone().or_else(|| defaults.output.clone()).unwrap_or_else(|| ".".into()),
            ]
        }),
    );
}

/// 一条订阅用的设置：音源、输出目录按条目覆盖。
fn entry_settings(base: &Settings, e: &SyncEntry) -> Settings {
    let mut s = base.clone();
    if let Some(k) = e.source {
        s.sources = vec![k];
    }
    if let Some(o) = &e.output {
        s.output = expand_home(o);
    }
    s
}

async fn run_one(sources: &Sources, e: &SyncEntry, s: &Settings) -> Result<bool> {
    let pick = Pick { num: e.num, json: false, yes: true };
    match e.kind {
        SyncKind::Playlist => playlist(sources, &e.target, pick, s).await,
        SyncKind::Chart => chart(sources, Some(&e.target), pick, s).await,
        SyncKind::Album => album(sources, Some(&e.target), None, e.num, false, true, s).await,
        SyncKind::User => user(sources, &e.target, false, Pick { num: None, ..pick }, s).await,
        SyncKind::ArtistTop => {
            let args = ArtistArgs {
                query: Some(&e.target), mid: None, kinds: &[], order: Default::default(),
                num: None, top: Some(e.num.unwrap_or(50)), json: false, yes: true,
            };
            artist(sources, args, s).await
        }
    }
}

pub async fn sync(
    sources: &Sources,
    entries: &[SyncEntry],
    only: &[String],
    list: bool,
    mut base: Settings,
    defaults: &Defaults,
) -> Result<bool> {
    if entries.is_empty() {
        eprintln!("配置文件里没有订阅。在 config.toml 中添加，例如：\n\n{EXAMPLE}\n");
        return Ok(false);
    }
    if list {
        print_list(entries, defaults);
        return Ok(true);
    }
    if base.archive.is_none() {
        let path = dirs::data_dir().map(|d| d.join("uta").join("archive.txt"))
            .ok_or_else(|| anyhow::anyhow!("找不到数据目录，请在配置中设置 [defaults] archive"))?;
        eprintln!("sync 需要下载存档，未配置时使用 {}", path.display());
        base.archive = Some(Arc::new(Archive::load(&path)?));
    }
    let picked = select(entries, only)?;
    let names: Vec<String> = picked.iter().map(|&i| entries[i].label()).collect();
    download_each(&names, ("条", "订阅"), |k| {
        let e = &entries[picked[k]];
        let s = entry_settings(&base, e);
        async move { run_one(sources, e, &s).await }
    })
    .await
}
```

`sync` 不接受 `--no-archive`（参数中没有该项，故无需报错）。`--dry-run` 由 `main.rs` 设置 `settings.dry_run = true`。`--list` / `--dry-run` 时不安装报告。（`ArtistArgs.order` 若 `AlbumOrder` 未实现 `Default`，写 `AlbumOrder::New`。）

`src/cmd/mod.rs`：`mod sync; pub use sync::sync;`。

- [ ] **Step 6: 运行**：`cargo test` 全过。真实验证：临时配置 `/tmp/uta-sync.toml`（复制本机配置并追加一条小歌单 `num = 3` 与一条 `chart` `num = 2`），`cargo run -- --config /tmp/uta-sync.toml sync --list`、`sync --dry-run`、`sync -q hq`，再跑一次 `sync --dry-run` 应显示"0 首新歌"或"没有需要下载的歌曲"。

- [ ] **Step 7: 提交**：`git commit -am "新增 uta sync：按 [[sync]] 增量同步歌单、榜单、专辑、歌手热门、用户歌单"`

---

### Task 6: `uta dupes`

**Files:**
- Create: `src/dupes.rs`、`src/cmd/dupes.rs`
- Modify: `src/tags.rs`（`read_audio`）、`src/cli.rs`、`src/main.rs`

**Interfaces:**
- Consumes: `retag::{collect_files, query_for}`。
- Produces:
  - `tags::AudioProps { bits: Option<u8>, sample_rate: Option<u32>, bitrate: Option<u32> }`；`tags::read_audio(path) -> Result<(FileInfo, AudioProps)>`
  - `dupes::Track { path, title, artist, duration, format, bits, sample_rate, bitrate, size }`（Serialize）
  - `dupes::norm_title(&str) -> String`、`dupes::norm_artist(&str) -> String`
  - `dupes::rank_key(&Track) -> impl Ord`；`dupes::groups(Vec<Track>) -> Vec<Vec<Track>>`（组内第一个为建议保留）
  - `dupes::scan(files: &[PathBuf]) -> (Vec<Track>, usize /*无法读取*/)`

- [ ] **Step 1: 写失败测试（`src/dupes.rs`）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, title: &str, artist: &str, dur: u64, format: &str, bits: Option<u8>, br: Option<u32>, size: u64) -> Track {
        Track {
            path: path.into(), title: title.into(), artist: artist.into(), duration: dur,
            format: format.into(), bits, sample_rate: Some(44100), bitrate: br, size,
        }
    }

    #[test]
    fn normalization() {
        assert_eq!(norm_title("晴天 (Live)"), norm_title("晴天"));
        assert_eq!(norm_title("晴天（Live版）"), "晴天");
        assert_eq!(norm_title("Ｈｅｌｌｏ　World [Remastered 2011]"), "helloworld");
        assert_eq!(norm_title("夜曲【伴奏】"), "夜曲");
        assert_eq!(norm_title("(Intro)"), "(intro)"); // 整个歌名都是括号时不去掉
        assert_eq!(norm_artist("周杰伦, 费玉清"), "周杰伦");
        assert_eq!(norm_artist("A & B"), "a");
    }

    #[test]
    fn grouping_by_key_and_duration() {
        let files = vec![
            t("a.mp3", "晴天", "周杰伦", 269, "mp3", None, Some(320), 10),
            t("b.flac", "晴天 (Live)", "周杰伦", 271, "flac", Some(16), Some(900), 30),
            t("c.flac", "晴天", "周杰伦", 330, "flac", Some(24), Some(2000), 60),
            t("d.mp3", "夜曲", "周杰伦", 226, "mp3", None, Some(128), 4),
            t("e.mp3", "晴天", "陈奕迅", 269, "mp3", None, Some(320), 10),
        ];
        let g = groups(files);
        assert_eq!(g.len(), 1);
        let paths: Vec<_> = g[0].iter().map(|t| t.path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["b.flac", "a.mp3"]);
    }

    #[test]
    fn unknown_duration_joins_group() {
        let g = groups(vec![
            t("a.mp3", "x", "y", 0, "mp3", None, Some(128), 1),
            t("b.mp3", "x", "y", 200, "mp3", None, Some(320), 2),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0][0].path, PathBuf::from("b.mp3"));
    }

    #[test]
    fn ranking_prefers_lossless_then_depth() {
        let mp3 = t("a", "x", "y", 1, "mp3", None, Some(320), 100);
        let f16 = t("b", "x", "y", 1, "flac", Some(16), Some(900), 30);
        let f24 = t("c", "x", "y", 1, "flac", Some(24), Some(1500), 50);
        let mut v = vec![mp3, f16, f24];
        v.sort_by(|a, b| rank_key(b).cmp(&rank_key(a)));
        assert_eq!(v.iter().map(|t| t.path.to_string_lossy().into_owned()).collect::<Vec<_>>(), ["c", "b", "a"]);
    }

    #[test]
    fn scan_skips_broken() {
        let dir = std::env::temp_dir().join(format!("uta-dupes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.flac"), b"not audio").unwrap();
        let (tracks, broken) = scan(&[dir.join("bad.flac")]);
        assert!(tracks.is_empty());
        assert_eq!(broken, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test dupes` → 编译失败。

- [ ] **Step 3: `tags::read_audio`（`src/tags.rs`，紧跟 `read_info`）**

```rust
/// 音频参数（查重排序用）。
#[derive(Debug, Default, Clone, Copy)]
pub struct AudioProps {
    pub bits: Option<u8>,
    pub sample_rate: Option<u32>,
    /// kbps
    pub bitrate: Option<u32>,
}

/// 读取标题、歌手、时长与音频参数。同步函数。
pub fn read_audio(path: &Path) -> Result<(FileInfo, AudioProps)> {
    use lofty::file::{AudioFile, TaggedFileExt};
    let f = open(path).context("无法解析音频文件")?;
    let tag = f.primary_tag().or_else(|| f.first_tag());
    let get = |v: Option<std::borrow::Cow<'_, str>>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let p = f.properties();
    Ok((
        FileInfo {
            title: tag.and_then(|t| get(t.title())),
            artist: tag.and_then(|t| get(t.artist())),
            duration: p.duration().as_secs(),
        },
        AudioProps { bits: p.bit_depth(), sample_rate: p.sample_rate(), bitrate: p.audio_bitrate() },
    ))
}
```

并把 `read_info` 改为 `read_audio(path).map(|(i, _)| i)`（消除重复）。

- [ ] **Step 4: 实现 `src/dupes.rs`**

```rust
//! `uta dupes`：离线查找曲库里的重复歌曲，给出建议保留的版本。不改动任何文件。
//!
//! 同一首：规范化歌名（忽略大小写、全半角、末尾括号里的版本说明）与第一歌手一致，且时长相差不超过 5 秒。

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::retag;
use crate::tags;

#[derive(Debug, Clone, Serialize)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    /// 秒，未知为 0
    pub duration: u64,
    /// 小写扩展名
    pub format: String,
    pub bits: Option<u8>,
    pub sample_rate: Option<u32>,
    /// kbps
    pub bitrate: Option<u32>,
    pub size: u64,
}

impl Track {
    pub fn lossless(&self) -> bool {
        self.format == "flac" || (self.format == "m4a" && self.bits.is_some())
    }
}

fn halfwidth(c: char) -> char {
    match c {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        c => c,
    }
}

const BRACKETS: &[(char, char)] = &[('(', ')'), ('[', ']'), ('【', '】')];

/// 去掉末尾的括号段（可多段），整个歌名都是括号时保留。
fn strip_version(s: &str) -> &str {
    let mut s = s.trim_end();
    loop {
        let Some(last) = s.chars().last() else { return s };
        let Some(&(open, _)) = BRACKETS.iter().find(|(_, close)| *close == last) else { return s };
        let Some(i) = s.rfind(open) else { return s };
        let head = s[..i].trim_end();
        if head.is_empty() {
            return s;
        }
        s = head;
    }
}

pub fn norm_title(s: &str) -> String {
    let hw: String = s.chars().map(halfwidth).map(|c| match c { '（' => '(', '）' => ')', c => c }).collect();
    strip_version(&hw).chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

pub fn norm_artist(s: &str) -> String {
    let hw: String = s.chars().map(halfwidth).collect();
    let first = hw.split([',', '，', '、', '/', '&']).map(str::trim).find(|a| !a.is_empty()).unwrap_or("");
    first.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// 越大越好：无损 → 位深 → 采样率 → 码率 → 文件大小。
pub fn rank_key(t: &Track) -> (bool, u8, u32, u32, u64) {
    (t.lossless(), t.bits.unwrap_or(0), t.sample_rate.unwrap_or(0), t.bitrate.unwrap_or(0), t.size)
}

/// 分组：键相同、按时长排序后相邻相差 ≤5 秒（未知时长并入相邻组）；只返回 ≥2 个文件的组，组内按建议保留排序，组按首个文件路径排序。
pub fn groups(tracks: Vec<Track>) -> Vec<Vec<Track>> {
    use std::collections::BTreeMap;
    let mut by_key: BTreeMap<(String, String), Vec<Track>> = BTreeMap::new();
    for t in tracks {
        let key = (norm_title(&t.title), norm_artist(&t.artist));
        if key.0.is_empty() {
            continue;
        }
        by_key.entry(key).or_default().push(t);
    }
    let mut out = Vec::new();
    for (_, mut v) in by_key {
        v.sort_by_key(|t| t.duration);
        let mut cur: Vec<Track> = Vec::new();
        let mut last_known: Option<u64> = None;
        for t in v {
            let split = match (last_known, t.duration) {
                (Some(l), d) if d != 0 => d - l > 5,
                _ => false,
            };
            if split {
                out.push(std::mem::take(&mut cur));
            }
            if t.duration != 0 {
                last_known = Some(t.duration);
            }
            cur.push(t);
        }
        out.push(cur);
    }
    out.retain(|g| g.len() >= 2);
    for g in &mut out {
        g.sort_by(|a, b| rank_key(b).cmp(&rank_key(a)).then_with(|| a.path.cmp(&b.path)));
    }
    out.sort_by(|a, b| a[0].path.cmp(&b[0].path));
    out
}

fn read_track(path: &Path) -> anyhow::Result<Track> {
    let (info, props) = tags::read_audio(path)?;
    let (title, artist) = retag::query_for(path, &info);
    Ok(Track {
        path: path.to_path_buf(),
        title,
        artist: artist.unwrap_or_default(),
        duration: info.duration,
        format: path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default(),
        bits: props.bits,
        sample_rate: props.sample_rate,
        bitrate: props.bitrate,
        size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
    })
}

/// 读取全部文件；返回 (能读的, 无法读取的个数)。同步函数。
pub fn scan(files: &[PathBuf]) -> (Vec<Track>, usize) {
    let mut ok = Vec::new();
    let mut broken = 0;
    for f in files {
        match read_track(f) {
            Ok(t) => ok.push(t),
            Err(e) => {
                tracing::debug!("{}: {e:#}", f.display());
                broken += 1;
            }
        }
    }
    (ok, broken)
}
```

注：`grouping_by_key_and_duration` 中 b（271）与 a（269）一组，c（330）单独成组被丢弃，e 歌手不同；组内 flac 在前。`unknown_duration_joins_group`：时长 0 排在最前，不触发切分。

- [ ] **Step 5: CLI 与输出 `src/cmd/dupes.rs`**

`Command::Dupes`：

```rust
/// 离线查找重复歌曲（同歌名、同歌手、时长相近），列出各版本并标出建议保留的；不改动文件
Dupes {
    /// 文件或目录（目录递归）
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// 只输出 JSON
    #[arg(long)]
    json: bool,
},
```

`main.rs` 在加载配置之前处理（不需要网络与配置）：`if let Command::Dupes { paths, json } = &cli.command { return cmd::dupes(paths, *json).await; }`。

```rust
//! `uta dupes`：列出重复歌曲。

use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;

use crate::dupes::{self, Track};
use crate::retag;
use crate::ui;

#[derive(Serialize)]
struct JsonFile<'a> {
    #[serde(flatten)]
    track: &'a Track,
    keep: bool,
}

#[derive(Serialize)]
struct JsonGroup<'a> {
    title: &'a str,
    artist: &'a str,
    files: Vec<JsonFile<'a>>,
}

fn quality(t: &Track) -> String {
    match (t.bits, t.sample_rate) {
        (Some(b), Some(sr)) => format!("{b}bit/{:.1}kHz", sr as f64 / 1000.0),
        (None, Some(sr)) => format!("{:.1}kHz", sr as f64 / 1000.0),
        _ => String::new(),
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1048576.0)
}

pub async fn dupes(paths: &[PathBuf], json: bool) -> Result<bool> {
    let files = retag::collect_files(paths)?;
    if files.is_empty() {
        anyhow::bail!("没有找到音频文件（支持 flac / mp3 / m4a / ogg）");
    }
    let (tracks, broken) = tokio::task::spawn_blocking(move || dupes::scan(&files)).await?;
    let groups = dupes::groups(tracks);
    if json {
        let out: Vec<JsonGroup> = groups.iter().map(|g| JsonGroup {
            title: &g[0].title,
            artist: &g[0].artist,
            files: g.iter().enumerate().map(|(i, t)| JsonFile { track: t, keep: i == 0 }).collect(),
        }).collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(true);
    }
    let mut freeable = 0;
    for g in &groups {
        eprintln!("\n{} - {}", g[0].title, g[0].artist);
        ui::print_rows(
            &["", "格式", "规格", "码率", "大小", "路径"],
            0,
            g.iter().enumerate().map(|(i, t)| {
                [
                    if i == 0 { "保留".to_string() } else { String::new() },
                    t.format.clone(),
                    quality(t),
                    t.bitrate.map(|b| format!("{b}k")).unwrap_or_default(),
                    mb(t.size),
                    ui::display_dir(&t.path),
                ]
            }),
        );
        freeable += g[1..].iter().map(|t| t.size).sum::<u64>();
    }
    let files: usize = groups.iter().map(Vec::len).sum();
    eprintln!("\n{} 组重复，共 {files} 个文件，删去非建议保留的可释放约 {}", groups.len(), mb(freeable));
    if broken > 0 {
        eprintln!("{broken} 个文件无法解析，已跳过（-v 查看原因）");
    }
    Ok(true)
}
```

（`ui::print_rows` 的列数参数为数组；若其签名要求固定长度 `[String; N]` 与表头长度一致，按上面 6 列。`ui::display_dir` 若只接受目录也可用于文件路径——它只做规范化显示；如不合适改用 `t.path.display().to_string()`。）

`src/main.rs` 加 `mod dupes;`；`src/cmd/mod.rs` 加 `mod dupes; pub use dupes::dupes;`。

- [ ] **Step 6: 运行**：`cargo test` 全过。真实验证：Task 4 的 `/tmp/uta-up` 中把 `.uta-replaced/` 里的 mp3 复制回来，`cargo run -- dupes /tmp/uta-up` 显示一组（flac 保留），`--json` 输出 `keep: true` 在 flac 上。

- [ ] **Step 7: 提交**：`git commit -am "新增 uta dupes：离线查找重复歌曲并给出建议保留的版本"`

---

### Task 7: 文档与最终验证

**Files:**
- Modify: `README.md`、`README.zh-CN.md`、`config.example.toml`、`CLAUDE.md`（里程碑"已做"列表追加 upgrade / sync / dupes / 代理 / 熔断缓存 / 下载汇总）

- [ ] **Step 1: README（中英文同步）**
  - Usage 代码块新增：`uta upgrade ~/Music`、`uta upgrade ~/Music --dry-run`、`uta sync`、`uta sync --list`、`uta dupes ~/Music`、`uta --proxy socks5h://127.0.0.1:1080 search ...`、`uta playlist <id> --report report.json`。
  - Global options 表新增 `--proxy <URL>`、`--reset-breakers`。
  - Common download options 表新增 `--report <FILE>`。
  - 新章节：`uta upgrade`（规则：只处理 mp3/m4a/ogg；目标同名换扩展名；原文件移到 `.uta-replaced/`；`--dry-run`）、`uta sync`（`[[sync]]` 字段表、存档必需、`--list`/`--dry-run`/按名字或序号）、`uta dupes`（规则与排序、`--json`）、"Proxy"、"Report format"（JSON 示例）、熔断缓存一句话（`~/.cache/uta/breakers.json`，`--reset-breakers`，`doctor` 总是实测）。
- [ ] **Step 2: `config.example.toml`**：新增

```toml
[network]
# 代理：http:// https:// socks5:// socks5h://；"none" 表示不用任何代理（包括环境变量）。
# 不配置时读取 HTTPS_PROXY 等环境变量。命令行 --proxy 优先。
# proxy = "socks5h://127.0.0.1:1080"
```

`[defaults]` 中加 `# report = "~/.local/share/uta/last-report.json"   # 每次下载后写汇总 JSON（- 为标准输出）`；文件末尾加注释掉的 `[[sync]]` 示例（与 `cmd/sync.rs` 的 `EXAMPLE` 一致，并列出全部 kind）。
- [ ] **Step 3: 全量检查**：`cargo fmt && cargo clippy -- -D warnings && cargo test`；`cargo build --release --target x86_64-unknown-linux-musl`（若本机有 musl 目标）确认 socks 不引入 OpenSSL：`cargo tree -i openssl-sys` 应无结果。
- [ ] **Step 4: 真实运行**：`uta search 十一月的萧邦 --json -n 3`；`uta get 001zMQr71F1Qo8 -q sq -o /tmp/uta-final --report -`；`uta upgrade`、`uta sync --dry-run`、`uta dupes` 各跑一次（同 Task 4–6 的验证）；`uta doctor` 后检查 `~/.cache/uta/breakers.json`。
- [ ] **Step 5: 提交**：`git commit -am "README / 配置示例：upgrade、sync、dupes、代理、熔断缓存、--report"`
