//! HTTP 响应缓存：内存 TTL（磁盘版接 http_cache 表，T28）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Entry = (Instant, Option<Duration>, String);

pub struct TtlCache {
    map: Mutex<HashMap<String, Entry>>,
    ttl: Duration,
}

/// 有效空结果的短负缓存：服务恢复后能尽快重新请求，错误响应则完全不缓存。
pub const NEGATIVE_TTL: Duration = Duration::from_secs(60);

/// 响应体是否值得长期缓存：只接受 JSON 对象，且显式错误码视为无效。
/// HTML 风控页、空体、截断响应、JSONP 外壳里的错误码一律拒绝。
pub fn is_cacheable(body: &str) -> bool {
    let text = body.trim();
    if text.is_empty() {
        return false;
    }
    let json = if text.starts_with('{') {
        text.to_string()
    } else if let (Some(a), Some(b)) = (text.find('('), text.rfind(')')) {
        text[a + 1..b].to_string()
    } else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
        return false;
    };
    if !value.is_object() {
        return false;
    }
    for key in ["code", "errcode", "error_code", "ret", "status"] {
        let Some(value) = value.get(key) else {
            continue;
        };
        // 数字码与字符串码都识别，避免 {"code":"400"} 混入长期缓存。
        let code = match value {
            serde_json::Value::String(s) => s.parse::<i64>().ok(),
            _ => value.as_i64(),
        };
        if let Some(n) = code
            && n != 0
            && n != 200
        {
            return false;
        }
    }
    true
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
        map.retain(|_, (at, ttl, _)| now.duration_since(*at) < ttl.unwrap_or(self.ttl));
        map.get(key).map(|(_, _, body)| body.clone())
    }

    pub fn put(&self, key: &str, body: String) {
        self.put_with_ttl(key, body, self.ttl);
    }

    /// 单条自定义 TTL：有效空结果用短负缓存，避免错误体长期驻留。
    pub fn put_with_ttl(&self, key: &str, body: String, ttl: Duration) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(key.to_string(), (Instant::now(), Some(ttl), body));
    }
}

/// 进程级共享的响应缓存（按源名）。
///
/// 同一个源被多个线程/分片用时，共享缓存才有效：否则同一张专辑的几十首歌
/// 各自查一次源，纯浪费配额（MB 尤其致命）。
pub fn shared(name: &'static str, ttl: Duration) -> std::sync::Arc<TtlCache> {
    static REG: OnceLock<Mutex<HashMap<&'static str, std::sync::Arc<TtlCache>>>> = OnceLock::new();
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
    fn short_ttl_entry_expires_before_default() {
        let c = TtlCache::new(Duration::from_secs(60));
        c.put_with_ttl("k", "v".into(), Duration::from_millis(20));
        assert_eq!(c.get("k").as_deref(), Some("v"));
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(c.get("k"), None, "短负缓存到期后应可重新请求");
    }

    #[test]
    fn error_bodies_are_not_cacheable() {
        assert!(!is_cacheable(""));
        assert!(!is_cacheable("<html>blocked</html>"));
        assert!(!is_cacheable("{\"code\":400}"));
        assert!(!is_cacheable("{\"code\":\"400\"}"));
        assert!(!is_cacheable("callback({\"code\":502})"));
        assert!(is_cacheable("{\"resultCount\":0,\"results\":[]}"));
    }

    #[test]
    fn missing_key_is_none() {
        let c = TtlCache::new(Duration::from_secs(60));
        assert_eq!(c.get("nope"), None);
    }
}
