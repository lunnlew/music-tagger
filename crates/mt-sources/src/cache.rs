//! HTTP 响应缓存：内存 TTL（磁盘版接 http_cache 表，T28）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct TtlCache {
    map: Mutex<HashMap<String, (Instant, String)>>,
    ttl: Duration,
}

impl TtlCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        // 锁毒化后取回内部值继续：缓存读不到不致命，panic 才致命
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        map.retain(|_, v| now.duration_since(v.0) < self.ttl);
        map.get(key).map(|(_, body)| body.clone())
    }

    pub fn put(&self, key: &str, body: String) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(key.to_string(), (Instant::now(), body));
    }
}

/// 进程级共享的响应缓存（按源名）。
///
/// 同一个源被多个线程/分片用时，共享缓存才有效：否则同一张专辑的几十首歌
/// 各自查一次源，纯浪费配额（MB 尤其致命）。
pub fn shared(name: &'static str, ttl: Duration) -> std::sync::Arc<TtlCache> {
    static REG: OnceLock<Mutex<HashMap<&'static str, std::sync::Arc<TtlCache>>>> =
        OnceLock::new();
    let reg = REG.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = reg.lock().unwrap_or_else(|e| e.into_inner());
    m.entry(name)
        .or_insert_with(|| std::sync::Arc::new(TtlCache::new(ttl)))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_until_ttl() {
        let c = TtlCache::new(Duration::from_secs(60));
        c.put("k", "v".into());
        assert_eq!(c.get("k").as_deref(), Some("v"));
    }

    #[test]
    fn expired_entries_are_dropped() {
        let c = TtlCache::new(Duration::from_millis(20));
        c.put("k", "v".into());
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(c.get("k"), None);
    }

    #[test]
    fn missing_key_is_none() {
        let c = TtlCache::new(Duration::from_secs(60));
        assert_eq!(c.get("nope"), None);
    }
}
