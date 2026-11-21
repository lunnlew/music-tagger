//! HTTP 响应缓存：内存 TTL（磁盘版接 http_cache 表，T28）。

use std::collections::HashMap;
use std::sync::Mutex;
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
        let mut map = self.map.lock().unwrap();
        let now = Instant::now();
        map.retain(|_, v| now.duration_since(v.0) < self.ttl);
        map.get(key).map(|(_, body)| body.clone())
    }

    pub fn put(&self, key: &str, body: String) {
        let mut map = self.map.lock().unwrap();
        map.insert(key.to_string(), (Instant::now(), body));
    }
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
