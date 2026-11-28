//! MusicBrainz 内置源：强制 1 rps、TTL 缓存、User-Agent（§22.8 / §23.4）。

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;

use crate::cache::TtlCache;
use crate::http::{HttpError, HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::{Candidate, SourceError};

pub const MB_USER_AGENT: &str = "MusicShelf/0.2 ( https://github.com/lunnlew/music-tagger )";

/// release 搜索查询。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseQuery {
    pub title: String,
    pub artist: Option<String>,
}

impl ReleaseQuery {
    /// 组 MB query：`release:"标题" AND artist:"艺术家"`，全部转义引号。
    fn to_mb_query(&self) -> String {
        let esc = |s: &str| s.replace('"', r#"\""#);
        let mut parts = vec![format!("release:\"{}\"", esc(&self.title))];
        if let Some(a) = &self.artist
            && !a.trim().is_empty()
        {
            parts.push(format!("artist:\"{}\"", esc(a)));
        }
        parts.join(" AND ")
    }
}

#[derive(Debug, Deserialize)]
struct MbRelease {
    id: String,
    title: String,
    #[serde(rename = "artist-credit")]
    artist_credit: Option<Vec<MbCredit>>,
    date: Option<String>,
    #[serde(rename = "track-count")]
    track_count: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct MbCredit {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbResponse {
    releases: Option<Vec<MbRelease>>,
}

pub struct MusicBrainz {
    client: Box<dyn HttpGet>,
    /// 限流器与缓存都是**进程级共享**的（见 `shared`）。
    ///
    /// 原来它们是实例字段，而 `MusicBrainz::default()` 每次调用都新建实例
    /// → 每个实例的限流器都是全新的、第一个请求立即放行 → **限流等于没生效**：
    /// 4 个刮削分片各自新建 client，对 MB 的实际速率远超 1 req/s → 503
    /// → 触发全局熔断 → 全员跳过 MB（实测 300 首抽样只产出 5 条建议）。
    /// 缓存同理失效：同一张专辑的几十首歌各查一次 MB，纯浪费配额。
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    base: String,
    ua: String,
}

/// 进程级共享的限流器与响应缓存。
///
/// MB 的 1 req/s 是**按 IP** 算的，所以整个进程（所有分片、所有线程）必须共用
/// 一个限流器才有效。
fn shared() -> (std::sync::Arc<RateLimiter>, std::sync::Arc<TtlCache>) {
    static SHARED: std::sync::OnceLock<(std::sync::Arc<RateLimiter>, std::sync::Arc<TtlCache>)> =
        std::sync::OnceLock::new();
    SHARED
        .get_or_init(|| {
            (
                std::sync::Arc::new(RateLimiter::new(1.0)), // MB 强制 1 req/s
                std::sync::Arc::new(TtlCache::new(Duration::from_hours(1))),
            )
        })
        .clone()
}

/// 进程级共享的 MB 限流器（`musicbrainz` 源，1 req/s）。
///
/// 供 `mt-server` 的 recording 详情查询复用：release 搜索（本 crate）与
/// recording 详情（mt-server）必须共用**同一个**速率预算，否则两套互不相识
/// 的限流叠加后实际速率仍可能超过 MB 按 IP 计的上限（#36）。
pub fn shared_rate() -> std::sync::Arc<RateLimiter> {
    shared().0
}

/// 规范化 base URL：去空白、去尾部斜杠；空的/纯空白回落官方地址。
///
/// 单独抽出来是为了可测——``set_var`` 在 Rust 2024 里是 unsafe，
/// 而这个 crate 禁止 unsafe，所以测试只覆盖纯逻辑。
fn normalize_base(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .map(|v| v.trim_end_matches('/'))
        .filter(|v| !v.is_empty())
        .unwrap_or("https://musicbrainz.org")
        .to_string()
}

/// 默认 base：可用 `MT_MB_BASE` 覆盖（测试打桩 / 自建镜像用）。
pub fn default_base() -> String {
    normalize_base(std::env::var("MT_MB_BASE").ok().as_deref())
}

impl Default for MusicBrainz {
    fn default() -> Self {
        Self::with_client_shared(
            Box::new(UreqClient::for_source("musicbrainz")),
            default_base(),
            MB_USER_AGENT.to_string(),
        )
    }
}

impl MusicBrainz {
    /// 测试用的独立实例（自己的限流器与缓存，不影响全局）。
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self::with_client_and_rate(
            client,
            base,
            ua,
            std::sync::Arc::new(RateLimiter::new(1.0)),
            std::sync::Arc::new(TtlCache::new(Duration::from_hours(1))),
        )
    }

    /// 供调用方回归断言：本实例是否使用进程级共享的 MB 速率预算（#36）。
    pub fn rate(&self) -> &std::sync::Arc<RateLimiter> {
        &self.rate
    }

    /// 生产构造器：限流器与缓存都取进程级共享实例（#36）。
    ///
    /// `with_client` 每次新建独立限流器，只适合测试隔离；所有生产调用点
    /// 必须用本构造器，否则 recording 与 release 两套预算会各自放行 1 req/s，
    /// 合计仍超过 MB 按 IP 的 1 req/s 上限。
    pub fn with_client_shared(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        let (rate, cache) = shared();
        Self::with_client_and_rate(client, base, ua, rate, cache)
    }

    /// 指定共享限流器与缓存（生产路径）。
    pub fn with_client_and_rate(
        client: Box<dyn HttpGet>,
        base: String,
        ua: String,
        rate: std::sync::Arc<RateLimiter>,
        cache: std::sync::Arc<TtlCache>,
    ) -> Self {
        Self {
            client,
            rate,
            cache,
            base,
            ua,
        }
    }

    pub fn search_release(&self, q: &ReleaseQuery) -> Result<Vec<Candidate>, SourceError> {
        let query = urlencode(&q.to_mb_query());
        let url = format!("{}/ws/2/release/?query={}&fmt=json", self.base, query);

        let body = match self.cache.get(&url) {
            Some(b) => b,
            None => {
                // 503/429/传输错误是瞬时的：退避重试，且每次尝试都过限速器（不超速）
                let b = crate::retry::run(crate::retry::RetryPolicy::default(), || {
                    self.rate.wait();
                    self.client
                        .get_or_empty(&url, &[("User-Agent", self.ua.as_str())])
                })
                .map_err(SourceError::from)?;
                // 404（无结果）不缓存空串，直接返回空
                if b.is_empty() {
                    return Ok(Vec::new());
                }
                self.cache.put(&url, b.clone());
                b
            }
        };

        let resp: MbResponse = serde_json::from_str(&body).map_err(SourceError::Json)?;
        Ok(resp
            .releases
            .unwrap_or_default()
            .into_iter()
            .map(|r| Candidate {
                source: Some("musicbrainz".into()),
                release_id: r.id,
                title: r.title,
                artist: r
                    .artist_credit
                    .and_then(|c| c.into_iter().find_map(|c| c.name)),
                year: r
                    .date
                    .and_then(|d| d.chars().take(4).collect::<String>().parse().ok()),
                track_count: r.track_count,
                extra: HashMap::new(),
            })
            .collect())
    }
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

impl From<HttpError> for SourceError {
    fn from(e: HttpError) -> Self {
        SourceError::Http(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeClient;

    #[test]
    fn mb_base_normalization() {
        // 未设置 -> 官方地址
        assert_eq!(normalize_base(None), "https://musicbrainz.org");
        // 设置 -> 采用，并去掉尾斜杠
        assert_eq!(
            normalize_base(Some("http://127.0.0.1:9999/")),
            "http://127.0.0.1:9999"
        );
        // 多余空白
        assert_eq!(
            normalize_base(Some("  http://stub:8080  ")),
            "http://stub:8080"
        );
        // 空串/纯空白 -> 回落官方地址，避免拼出坏 URL
        assert_eq!(normalize_base(Some("")), "https://musicbrainz.org");
        assert_eq!(normalize_base(Some("   ")), "https://musicbrainz.org");
    }

    #[test]
    fn builds_mb_query_with_escaping() {
        let q = ReleaseQuery {
            title: "晴天".into(),
            artist: Some("周杰伦".into()),
        };
        assert_eq!(q.to_mb_query(), "release:\"晴天\" AND artist:\"周杰伦\"");
    }

    #[test]
    fn recording_and_release_queries_use_the_same_shared_mb_rate() {
        let a = shared_rate();
        let b = shared_rate();
        assert!(
            std::sync::Arc::ptr_eq(&a, &b),
            "共享限流器必须跨调用是同一实例"
        );
        let mb = MusicBrainz::default();
        assert!(
            std::sync::Arc::ptr_eq(&mb.rate, &a),
            "release 搜索必须使用 recording 复用的那个限流器（1 req/s 按 IP 计）"
        );
        let produced = MusicBrainz::with_client_shared(
            Box::new(crate::http::FakeClient::new()),
            "https://mb.test".into(),
            MB_USER_AGENT.into(),
        );
        assert!(
            std::sync::Arc::ptr_eq(&produced.rate, &a),
            "生产构造器也必须走同一份共享预算，不能每次新建独立限流器"
        );
    }

    #[test]
    fn parses_release_response_and_uses_cache() {
        let body = r#"{"releases":[
            {"id":"r1","title":"叶惠美","artist-credit":[{"name":"周杰伦"}],"date":"2003-07-31","track-count":11}
        ]}"#;
        let url = "https://mb.test/ws/2/release/?query=release%3A%22%E5%A4%8F%22&fmt=json";
        let mut fake = FakeClient::new();
        fake.responses.insert(url.to_string(), body.to_string());

        let mb = MusicBrainz::with_client(
            Box::new(fake),
            "https://mb.test".to_string(),
            "music-shelf-test".to_string(),
        );
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        let hits = mb.search_release(&q).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].release_id, "r1");
        assert_eq!(hits[0].year, Some(2003));
        assert_eq!(hits[0].track_count, Some(11));

        // 第二次命中缓存：HTTP 只调一次
        let hits2 = mb.search_release(&q).unwrap();
        assert_eq!(hits2, hits);
        assert!(mb.cache.get(url).is_some());
    }
}
