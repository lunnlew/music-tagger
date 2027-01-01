//! 网易云音乐搜索（文本检索）：与 QQ 音乐互补的中文源。
//!
//! 实测要点（2026-11）：
//! - `GET https://music.163.com/api/search/get/web?s=<词>&type=1&limit=<条数>`
//! - **必须带 `Referer: https://music.163.com/`**，否则返回空
//! - 每条结果含 `name / id / artists[].name / album.name / duration(毫秒)`
//! - 结果排序比 QQ 更乱：搜「Echowave 星辉长夜」前三条是正版专辑、
//!   拼盘合辑、国语版——**必须按打分择优，不能取第一条**
//! - 搜索接口不给发行年份（要再查专辑详情），所以这里只产出
//!   标题/艺术家/专辑，年份留给其它源
//!
//! 与 QQ 共用 `textsearch::pick_best` 的打分逻辑。

use std::time::Duration;

use serde::Deserialize;

use crate::SourceError;
use crate::cache::TtlCache;
use crate::http::{HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::retry::{RetryPolicy, run_isolated};

pub const NETEASE_USER_AGENT: &str = "MusicShelf/0.2 +https://github.com/lunnlew/music-tagger";

/// 一条网易云搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetEaseHit {
    /// 站内歌曲 id，写进 external_ids
    pub song_id: Option<String>,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    /// 时长（秒）；接口给的是毫秒
    pub duration_sec: Option<u32>,
}

impl crate::textsearch::TextHit for NetEaseHit {
    fn hit_title(&self) -> &str {
        &self.title
    }
    fn hit_artists(&self) -> &[String] {
        &self.artists
    }
    fn hit_duration_sec(&self) -> Option<u32> {
        self.duration_sec
    }
}

#[derive(Debug, Deserialize)]
struct SearchResp {
    #[serde(default)]
    result: Option<SearchResult>,
}

#[derive(Debug, Deserialize)]
struct SearchResult {
    #[serde(default)]
    songs: Vec<RawSong>,
}

#[derive(Debug, Deserialize)]
struct RawSong {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    artists: Vec<RawArtist>,
    #[serde(default)]
    album: Option<RawAlbum>,
    /// 毫秒
    #[serde(default)]
    duration: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawArtist {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawAlbum {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<i64>,
}

pub struct NetEase {
    client: Box<dyn HttpGet>,
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    base: String,
    ua: String,
}

impl Default for NetEase {
    fn default() -> Self {
        Self::with_client(
            Box::new(UreqClient::for_source("netease")),
            "https://music.163.com".to_string(),
            NETEASE_USER_AGENT.to_string(),
        )
    }
}

impl NetEase {
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self {
            client,
            // 非官方接口：保守 1.5 次/秒
            // 进程级共享：限流与缓存必须跨实例共享才有效（见 rate::shared）
            rate: crate::rate::shared("netease", 1.5),
            cache: crate::cache::shared("netease", Duration::from_hours(24 * 7)),
            base,
            ua: ua.trim().to_string(),
        }
    }

    /// 按「标题 + 艺术家」搜曲目。调用方需自行打分择优。
    pub fn search_tracks(&self, term: &str, limit: u32) -> Result<Vec<NetEaseHit>, SourceError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 30);
        let url = format!(
            "{}/api/search/get/web?s={}&type=1&limit={}",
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
                            ("Referer", "https://music.163.com/"),
                            ("Accept", "application/json"),
                        ],
                    )
                })
                .map_err(SourceError::from)?;
                (b, false)
            }
        };
        // 先解析校验再缓存：错误 JSON 不进 7 天缓存，有效空结果只留 60s 短负缓存。
        let hits = parse_search(body.as_bytes())?;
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

/// 解析搜索结果。纯函数便于用固定样本做单测（不联网）。
pub fn parse_search(body: &[u8]) -> Result<Vec<NetEaseHit>, SourceError> {
    let text = String::from_utf8_lossy(body);
    let json = if text.trim_start().starts_with('{') {
        text.to_string()
    } else if let (Some(a), Some(b)) = (text.find('('), text.rfind(')')) {
        text[a + 1..b].to_string()
    } else {
        text.to_string()
    };
    let resp: SearchResp = serde_json::from_str(&json)
        .map_err(|e| SourceError::Unavailable(format!("网易云响应解析失败：{e}")))?;
    let songs = resp.result.map(|r| r.songs).unwrap_or_default();
    Ok(songs
        .into_iter()
        .filter_map(|s| {
            let title = s.name?;
            Some(NetEaseHit {
                song_id: s.id.map(|v| v.to_string()),
                title,
                artists: s.artists.into_iter().filter_map(|a| a.name).collect(),
                album: s
                    .album
                    .as_ref()
                    .and_then(|a| a.name.clone())
                    .filter(|v| !v.is_empty()),
                album_id: s.album.and_then(|a| a.id).map(|v| v.to_string()),
                duration_sec: s.duration.map(|ms| (ms / 1000) as u32).filter(|v| *v > 0),
            })
        })
        .collect())
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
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
    use crate::textsearch::pick_best;

    const SAMPLE: &str = r#"{
      "result": {
        "songs": [
          {"name": "星辉长夜", "id": 1, "duration": 302000,
           "artists": [{"name": "Echowave"}], "album": {"name": "时光列车", "id": 11}},
          {"name": "星辉长夜(国语)", "id": 2, "duration": 300000,
           "artists": [{"name": "Echowave"}], "album": {"name": "Paradise", "id": 12}}
        ]
      }
    }"#;

    #[test]
    fn parses_hits_with_duration_in_seconds() {
        let hits = parse_search(SAMPLE.as_bytes()).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "星辉长夜");
        assert_eq!(hits[0].duration_sec, Some(302));
        assert_eq!(hits[0].album.as_deref(), Some("时光列车"));
        assert_eq!(hits[0].song_id.as_deref(), Some("1"));
    }

    #[test]
    fn picks_exact_over_localised_version() {
        let hits = parse_search(SAMPLE.as_bytes()).unwrap();
        let (idx, score) = pick_best("星辉长夜", Some("Echowave"), Some(302), &hits).unwrap();
        assert_eq!(idx, 0);
        assert!(score > 0.9);
    }

    #[test]
    fn error_json_is_not_cached_and_recovers_on_next_call() {
        let client = crate::http::SequenceClient::new(vec![
            r#"{"code":400}"#.into(),
            r#"{"code":200,"result":{"songs":[{"id":9,"name":"Recovered","artists":[{"name":"Artist"}]}]}}"#.into(),
        ]);
        let ne = NetEase::with_client(Box::new(client), "https://netease.test".into(), "ua".into());
        // 第一次是错误 JSON（解析成空结果）：不得写入 7 天缓存。
        assert!(ne.search_tracks("cache-probe-ne", 10).unwrap().is_empty());
        // 服务恢复后下一次请求必须拿到新响应，而不是旧错误体。
        let hits = ne.search_tracks("cache-probe-ne", 10).unwrap();
        assert_eq!(hits[0].title, "Recovered");
        // 第三次走有效缓存（SequenceClient 已无预置响应）。
        assert_eq!(
            ne.search_tracks("cache-probe-ne", 10).unwrap()[0].title,
            "Recovered"
        );
    }

    #[test]
    fn tolerates_empty_result() {
        assert!(parse_search(b"{\"result\":{}}").unwrap().is_empty());
        assert!(parse_search(b"{\"code\":400}").unwrap().is_empty());
    }
}
