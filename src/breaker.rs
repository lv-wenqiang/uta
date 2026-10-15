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

type Map = HashMap<String, Entry>;

/// 一次运行共享的熔断表；`path` 为 None 时只在内存中。
pub struct Breakers {
    path: Option<PathBuf>,
    map: Mutex<Map>,
}

pub fn default_path() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("uta").join("breakers.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 读取仍有效的条目；文件不存在或损坏视为空。
fn read(path: &PathBuf) -> Map {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Map>(&text) {
        Ok(mut m) => {
            let t = now();
            m.retain(|_, e| e.until > t);
            m
        }
        Err(e) => {
            debug!("熔断缓存 {} 无法解析，忽略: {e}", path.display());
            Map::new()
        }
    }
}

impl Breakers {
    /// 读取缓存中仍有效的熔断。
    pub fn load(path: Option<PathBuf>) -> Breakers {
        let map = path.as_ref().map(read).unwrap_or_default();
        for (k, e) in &map {
            debug!(
                "{k} 在缓存中处于熔断（{}），剩余 {} 分钟",
                e.reason,
                e.until.saturating_sub(now()).div_ceil(60)
            );
        }
        Breakers {
            path,
            map: Mutex::new(map),
        }
    }

    /// 不读缓存（doctor 要实测每个接口），但结果仍写回。
    pub fn fresh(path: Option<PathBuf>) -> Breakers {
        Breakers {
            path,
            map: Mutex::new(Map::new()),
        }
    }

    /// 熔断原因；未熔断或已过期返回 None。
    pub fn reason(&self, key: &str) -> Option<String> {
        let m = self.map.lock().expect("熔断锁");
        m.get(key)
            .filter(|e| e.until > now())
            .map(|e| e.reason.clone())
    }

    /// 熔断 `key`；之前未熔断时返回 true（调用方据此只提示一次）。
    pub fn trip(&self, key: &str, reason: &str, ttl: Duration) -> bool {
        let entry = Entry {
            until: now() + ttl.as_secs(),
            reason: reason.to_string(),
        };
        let first = {
            let mut m = self.map.lock().expect("熔断锁");
            let first = m.get(key).is_none_or(|e| e.until <= now());
            m.insert(key.to_string(), entry.clone());
            first
        };
        if first {
            self.save(|m| {
                m.insert(key.to_string(), entry);
            });
        }
        first
    }

    /// 实测可用：清除 `key` 的熔断。
    pub fn clear(&self, key: &str) {
        self.map.lock().expect("熔断锁").remove(key);
        self.save(|m| {
            m.remove(key);
        });
    }

    /// 重新读取文件（合并其他进程的写入）、应用修改、原子写回；失败只记日志。
    fn save(&self, apply: impl FnOnce(&mut Map)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("uta-breaker-{}-{name}.json", std::process::id()));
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
        assert!(
            Breakers::load(Some(p.clone()))
                .reason("netease.tmetu")
                .is_none()
        );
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
    fn keeps_other_process_entries() {
        let p = tmp("merge");
        let a = Breakers::load(Some(p.clone()));
        let b = Breakers::load(Some(p.clone()));
        a.trip("netease.jfjt", "连不上", TTL_UNREACHABLE);
        b.trip("qq.tang", "配额", TTL_QUOTA);
        let c = Breakers::load(Some(p.clone()));
        assert!(c.reason("netease.jfjt").is_some() && c.reason("qq.tang").is_some());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn no_path_is_memory_only() {
        let b = Breakers::load(None);
        assert!(b.trip("k", "r", TTL_QUOTA));
        assert_eq!(b.reason("k").as_deref(), Some("r"));
    }
}
