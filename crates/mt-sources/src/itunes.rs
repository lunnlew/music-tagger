//! iTunes Search API：专辑封面（无 key、覆盖中文）。
//!
//! 实测要点（2026-11）：
//! - `GET https://itunes.apple.com/search?term=<专辑>+<艺术家>&entity=album&limit=10`
//!   能得到结果；**不能加 `country=CN`**，加了华语专辑常返回 0 条。
//! - 结果里的 `artworkUrl100` 形如 `.../100x100bb.jpg`，把 `100x100bb` 换成
//!   `600x600bb` 就能拿到大图（同一 CDN，无需额外请求）。
//! - 检索是模糊的：`晨雾岭 陆云舟` 会返回完全无关的古典专辑，所以调用方必须
//!   用专辑/艺术家相似度过滤（见 `mt-server::coversource`）。
//! - 响应 Content-Type 是 `text/javascript`，按 JSON 解析即可。

use std::time::Duration;

use serde::Deserialize;

use crate::SourceError;
use crate::cache::TtlCache;
use crate::http::{HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::retry::{RetryPolicy, run_isolated};

pub const ITUNES_USER_AGENT: &str = "MusicShelf/0.2 +https://github.com/lunnlew/music-tagger";

/// 一条 iTunes 专辑结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumHit {
    pub collection_id: Option<i64>,
    pub album: String,
    pub artist: String,
    /// 600x600 大图（已从 100x100 升级）
    pub artwork_600: Option<String>,
    /// 100x100 缩略图
    pub artwork_100: Option<String>,
    pub track_count: Option<u32>,
    pub year: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct SearchResp {
    #[serde(default)]
    results: Vec<RawAlbum>,
}

#[derive(Debug, Deserialize)]
struct RawAlbum {
    #[serde(rename = "collectionId")]
    collection_id: Option<i64>,
    #[serde(rename = "collectionName")]
    collection_name: Option<String>,
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    #[serde(rename = "artworkUrl100")]
    artwork_url100: Option<String>,
    #[serde(rename = "trackCount")]
    track_count: Option<u32>,
    #[serde(rename = "releaseDate")]
    release_date: Option<String>,
}

pub struct ITunes {
    client: Box<dyn HttpGet>,
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    base: String,
    ua: String,
}

impl Default for ITunes {
    fn default() -> Self {
        Self::with_client(
            Box::new(UreqClient::for_source("itunes")),
            "https://itunes.apple.com".to_string(),
            ITUNES_USER_AGENT.to_string(),
        )
    }
}

impl ITunes {
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self {
            client,
            // 官方没有公开配额；保守 2/s，避免被临时封。
            // 进程级共享：每次请求都新建实例，实例内限流形同虚设。
            rate: crate::rate::shared("itunes", 2.0),
            cache: crate::cache::shared("itunes", Duration::from_hours(24 * 14)),
            base,
            ua: ua.trim().to_string(),
        }
    }

    /// 搜专辑。`term` 一般是「专辑名 艺术家」。
    pub fn search_albums(&self, term: &str, limit: u32) -> Result<Vec<AlbumHit>, SourceError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 50);
        let url = format!(
            "{}/search?term={}&entity=album&limit={}",
            self.base,
            urlencode(term),
            limit
        );
        let (body, from_cache) = match self.cache.get(&url) {
            Some(b) => (b, true),
            None => {
                let b = run_isolated(RetryPolicy::default(), || {
                    self.rate.wait();
                    self.client.get_or_empty(
                        &url,
                        &[
                            ("User-Agent", self.ua.as_str()),
                            ("Accept", "application/json"),
                        ],
                    )
                })
                .map_err(SourceError::from)?;
                (b, false)
            }
        };
        // 空体（含 404 映射）保持既有「无结果」语义，但绝不写缓存。
        if body.trim().is_empty() {
            return Ok(Vec::new());
        }
        // 先解析校验再缓存：非 JSON 不进 14 天缓存。
        let resp: SearchResp = serde_json::from_str(&body).map_err(SourceError::Json)?;
        let hits: Vec<AlbumHit> = resp
            .results
            .into_iter()
            .filter_map(|r| {
                let album = r.collection_name.filter(|s| !s.trim().is_empty())?;
                let artwork_100 = r.artwork_url100.filter(|u| !u.trim().is_empty());
                Some(AlbumHit {
                    collection_id: r.collection_id,
                    album,
                    artist: r.artist_name.unwrap_or_default(),
                    artwork_600: artwork_100.as_deref().map(upgrade_artwork),
                    artwork_100,
                    track_count: r.track_count,
                    year: r
                        .release_date
                        .as_deref()
                        .and_then(|d| d.get(0..4))
                        .and_then(|y| y.parse().ok()),
                })
            })
            .collect();
        if !from_cache && crate::cache::is_cacheable(&body) {
            if hits.is_empty() {
                self.cache
                    .put_with_ttl(&url, body, crate::cache::NEGATIVE_TTL);
            } else {
                self.cache.put(&url, body);
            }
        }
        Ok(hits)
    }
}

/// `.../100x100bb.jpg` → `.../600x600bb.jpg`；其它形态原样返回。
pub fn upgrade_artwork(url: &str) -> String {
    url.replace("100x100bb", "600x600bb")
        .replace("/100x100.", "/600x600.")
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeClient;

    fn it_with(url: &str, body: &str) -> ITunes {
        let mut f = FakeClient::new();
        f.responses.insert(url.to_string(), body.to_string());
        ITunes::with_client(Box::new(f), "https://it.test".into(), "ua".into())
    }

    #[test]
    fn upgrades_artwork_to_600() {
        assert_eq!(
            upgrade_artwork("https://is1.mzstatic.com/x/100x100bb.jpg"),
            "https://is1.mzstatic.com/x/600x600bb.jpg"
        );
        assert_eq!(
            upgrade_artwork("https://is1.mzstatic.com/x/100x100.jpg"),
            "https://is1.mzstatic.com/x/600x600.jpg"
        );
        // 已经是别的尺寸：不动
        assert_eq!(
            upgrade_artwork("https://is1.mzstatic.com/x/300x300bb.jpg"),
            "https://is1.mzstatic.com/x/300x300bb.jpg"
        );
    }

    #[test]
    fn parses_results_with_year_and_track_count() {
        let url = "https://it.test/search?term=Willow+Lane+The+Lanterns&entity=album&limit=10";
        let body = r#"{"resultCount":1,"results":[{
          "collectionId":1440857781,"collectionName":"Willow Lane (Remastered)",
          "artistName":"The Lanterns",
          "artworkUrl100":"https://is1.mzstatic.com/x/100x100bb.jpg",
          "trackCount":17,"releaseDate":"1969-09-26T07:00:00Z"}]}"#;
        let it = it_with(url, body);
        let hits = it.search_albums("Willow Lane The Lanterns", 10).unwrap();
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(h.album, "Willow Lane (Remastered)");
        assert_eq!(h.artist, "The Lanterns");
        assert_eq!(h.year, Some(1969));
        assert_eq!(h.track_count, Some(17));
        assert_eq!(
            h.artwork_600.as_deref(),
            Some("https://is1.mzstatic.com/x/600x600bb.jpg")
        );
    }

    #[test]
    fn empty_body_is_not_cached_and_recovers_on_next_call() {
        let client = crate::http::SequenceClient::new(vec![
            "".into(),
            r#"{"resultCount":1,"results":[{"collectionName":"Recovered","artistName":"Artist"}]}"#
                .into(),
        ]);
        let it = ITunes::with_client(Box::new(client), "https://itunes.test".into(), "ua".into());
        // 空响应体不能被当作有效结果缓存 14 天（404 仍按既有语义返回空结果）。
        assert!(it.search_albums("cache-probe-it", 10).unwrap().is_empty());
        // 恢复后必须重新请求并拿到专辑。
        let hits = it.search_albums("cache-probe-it", 10).unwrap();
        assert_eq!(hits[0].album, "Recovered");
        // 有效响应才进缓存，第三次无需新请求。
        assert_eq!(
            it.search_albums("cache-probe-it", 10).unwrap()[0].album,
            "Recovered"
        );
    }

    #[test]
    fn instances_share_process_rate_and_cache() {
        let a = ITunes::with_client(
            Box::new(FakeClient::new()),
            "https://it.test".into(),
            "ua".into(),
        );
        let b = ITunes::with_client(
            Box::new(FakeClient::new()),
            "https://it.test".into(),
            "ua".into(),
        );
        assert!(
            std::sync::Arc::ptr_eq(&a.rate, &b.rate),
            "同进程多个 iTunes 实例必须共享限流预算"
        );
        assert!(
            std::sync::Arc::ptr_eq(&a.cache, &b.cache),
            "同进程多个 iTunes 实例必须共享响应缓存"
        );
    }

    #[test]
    fn second_instance_hits_first_instances_cache() {
        let url = "https://it.test/search?term=shared-cache-probe&entity=album&limit=10";
        let body = r#"{"resultCount":1,"results":[{"collectionName":"SharedCache","artistName":"Artist"}]}"#;
        let first = it_with(url, body);
        assert_eq!(
            first.search_albums("shared-cache-probe", 10).unwrap()[0].album,
            "SharedCache"
        );
        // 第二个实例没有任何预置响应：只能靠跨实例共享缓存才能成功
        let second = it_with(url, "");
        let hits = second.search_albums("shared-cache-probe", 10).unwrap();
        assert_eq!(
            hits[0].album, "SharedCache",
            "同进程第二个实例应命中第一个实例写入的缓存"
        );
    }

    #[test]
    fn empty_term_makes_no_request() {
        let it = it_with("https://it.test/search?term=x&entity=album&limit=10", "{}");
        assert!(it.search_albums("   ", 10).unwrap().is_empty());
    }

    #[test]
    fn zero_results_is_empty_not_error() {
        let url = "https://it.test/search?term=nothing&entity=album&limit=5";
        let it = it_with(url, r#"{"resultCount":0,"results":[]}"#);
        assert!(it.search_albums("nothing", 5).unwrap().is_empty());
    }

    #[test]
    fn limit_is_clamped() {
        let url = "https://it.test/search?term=x&entity=album&limit=50";
        let it = it_with(url, r#"{"results":[]}"#);
        // 传入 999 会被夹到 50，URL 才会命中 FakeClient
        assert!(it.search_albums("x", 999).unwrap().is_empty());
    }

    #[test]
    fn chinese_album_is_url_encoded() {
        let url = format!(
            "https://it.test/search?term={}&entity=album&limit=5",
            urlencode("风暴夜 Echowave")
        );
        let it = it_with(
            &url,
            r#"{"results":[{"collectionName":"風暴夜","artistName":"Echowave","artworkUrl100":"https://i/100x100bb.jpg"}]}"#,
        );
        let hits = it.search_albums("风暴夜 Echowave", 5).unwrap();
        assert_eq!(hits[0].album, "風暴夜");
        assert!(
            hits[0]
                .artwork_600
                .as_deref()
                .unwrap()
                .contains("600x600bb")
        );
    }
}
