//! Discogs 数据源（M3 增强）：`GET /database/search` + `GET /releases/{id}`。
//!
//! 官方约定（<https://www.discogs.com/developers>）：
//! - **User-Agent 必填**，且要能标识应用；缺失或过于通用会被直接 403。
//! - 认证二选一：`Authorization: Discogs token=<TOKEN>`（推荐）或 `?token=`；
//!   搜索接口需要凭据。
//! - 限流：认证 60 次/分钟、未认证 25 次/分钟；响应头
//!   `X-Discogs-Ratelimit / -Used / -Remaining`。
//!
//! 这里统一 0.9 次/秒（认证）或 0.4 次/秒（未认证），并做 7 天 TTL 缓存；
//! 瞬时错误走 `retry`，但**不共用** MB 的全局忙碌冷却（两个服务互不影响）。

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;

use crate::cache::TtlCache;
use crate::http::{HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::retry::{RetryPolicy, run_isolated};
use crate::{Candidate, SourceError};

pub const DISCOGS_USER_AGENT: &str = "MusicShelf/0.2 +https://github.com/lunnlew/music-tagger";

/// 搜索查询：标题（专辑名）+ 艺术家。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiscogsQuery {
    pub title: String,
    pub artist: Option<String>,
}

impl DiscogsQuery {
    /// 自由文本查询串：`"专辑 艺术家"`（Discogs 的 `q` 是全文检索）。
    pub fn to_q(&self) -> String {
        match self.artist.as_deref().map(str::trim) {
            Some(a) if !a.is_empty() => format!("{} {}", self.title.trim(), a),
            _ => self.title.trim().to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchResp {
    results: Option<Vec<SearchItem>>,
}

#[derive(Debug, Deserialize)]
struct SearchItem {
    id: Option<i64>,
    title: Option<String>,
    year: Option<String>,
    #[serde(default)]
    format: Vec<String>,
    country: Option<String>,
    #[serde(default)]
    label: Vec<String>,
    cover_image: Option<String>,
    master_id: Option<i64>,
}

/// 发行详情（只取对建议有用的字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct DiscogsRelease {
    pub id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub artists: Vec<String>,
    /// (厂牌, 目录号)
    pub labels: Vec<(String, String)>,
    /// 例如 "Vinyl LP Album Reissue"
    pub formats: Vec<String>,
    /// 曲目标题（按 tracklist 顺序，跳过 index/heading 等非曲目行）
    pub track_titles: Vec<String>,
    /// 与 `track_titles` 同序的原始 position（如 `A1` / `1-01` / `2-03`）。
    /// 多碟/黑胶的碟号与曲序只能从这里还原；旧缓存没有该字段 ⇒ 空。
    pub track_positions: Vec<Option<String>>,
    /// 与 `track_titles` 同序的作曲者（Discogs tracklist `extraartists` 里
    /// rold 含 Composed/Written 的人；没有就是 None）。
    pub track_composers: Vec<Option<String>>,
    /// 发行流派（Discogs `genres`；`styles` 更细，暂不混入）。
    pub genres: Vec<String>,
    /// 主图 URL（可能为空；来自 `cover_image`，小图）
    pub cover_url: Option<String>,
    /// 全部图片（primary 优先、大图优先），用于封面候选
    pub images: Vec<DiscogsImage>,
}

#[derive(Debug, Deserialize)]
struct ReleaseResp {
    id: Option<i64>,
    title: Option<String>,
    year: Option<i32>,
    #[serde(default)]
    artists: Vec<Named>,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    formats: Vec<Format>,
    #[serde(default)]
    tracklist: Vec<Track>,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    styles: Vec<String>,
    #[serde(default)]
    images: Vec<Image>,
}

#[derive(Debug, Deserialize)]
struct Named {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Label {
    name: Option<String>,
    catno: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Format {
    name: Option<String>,
    #[serde(default)]
    descriptions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Track {
    title: Option<String>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default, rename = "type_")]
    type_: Option<String>,
    #[serde(default)]
    extraartists: Vec<ExtraArtist>,
}

#[derive(Debug, Deserialize)]
struct ExtraArtist {
    name: Option<String>,
    role: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Image {
    #[serde(rename = "type")]
    kind: Option<String>,
    uri: Option<String>,
    uri150: Option<String>,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
}

/// 一张发行图片（大图 + 缩略图 + 尺寸）。
///
/// Discogs 的 `uri` 是原始大小的图（数百到上千像素），`uri150` 是 150px 缩略图；
/// 封面要的是 `uri`，缩略图只在界面预览时用。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiscogsImage {
    pub uri: String,
    pub thumb: Option<String>,
    pub width: u32,
    pub height: u32,
    /// `type == "primary"`：Discogs 标记的主图（通常是正面封面）
    pub primary: bool,
}

pub struct Discogs {
    client: Box<dyn HttpGet>,
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    base: String,
    ua: String,
    token: Option<String>,
    /// 「测试连接」等探测用：true 时完全绕过共享缓存，强制真发请求。
    /// 限流仍然共享，不借探测绕过配额。
    bypass_cache: bool,
}

impl Default for Discogs {
    fn default() -> Self {
        Self::with_client(
            Box::new(UreqClient::for_source("discogs")),
            "https://api.discogs.com".to_string(),
            DISCOGS_USER_AGENT.to_string(),
            None,
        )
    }
}

impl Discogs {
    pub fn with_client(
        client: Box<dyn HttpGet>,
        base: String,
        ua: String,
        token: Option<String>,
    ) -> Self {
        // 认证 60/min、未认证 25/min；留余量。
        // 进程级共享：认证与匿名必须分开命名空间，否则速率与缓存会串用凭据。
        let authed = token.as_deref().is_some_and(|t| !t.trim().is_empty());
        let namespace = if authed {
            "discogs-auth"
        } else {
            "discogs-anon"
        };
        let per_sec = if authed { 0.9 } else { 0.4 };
        Self {
            client,
            rate: crate::rate::shared(namespace, per_sec),
            cache: crate::cache::shared(namespace, Duration::from_hours(24 * 7)),
            base,
            ua: ua.trim().to_string(),
            token,
            bypass_cache: false,
        }
    }

    /// 与 `with_client` 相同，但**不读也不写进程级共享缓存**：每次都真发请求。
    ///
    /// 用于「测试连接」这类必须反映当前服务状态/凭据状态的探测——7 天 TTL
    /// 的缓存成功结果会让 Discogs 已宕机、被限流、token 被撤销时仍误报可用。
    pub fn with_client_no_cache(
        client: Box<dyn HttpGet>,
        base: String,
        ua: String,
        token: Option<String>,
    ) -> Self {
        let mut d = Self::with_client(client, base, ua, token);
        d.bypass_cache = true;
        d
    }

    /// 缓存键带上凭据指纹（只放短哈希，token 原文绝不入键/日志），
    /// 避免两个不同 token 共用 `discogs-auth` 命名空间时串用缓存。
    fn cache_key(&self, url: &str) -> String {
        match self
            .token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            Some(token) => {
                let mut h: u64 = 0xcbf29ce484222325;
                for b in token.bytes() {
                    h = (h ^ b as u64).wrapping_mul(0x100000001b3);
                }
                format!("{h:016x}:{url}")
            }
            None => format!("anon:{url}"),
        }
    }

    /// 带认证与 UA 的 GET（含重试与缓存）。
    fn get(&self, url: &str) -> Result<String, SourceError> {
        let cache_key = self.cache_key(url);
        if !self.bypass_cache
            && let Some(b) = self.cache.get(&cache_key)
        {
            return Ok(b);
        }
        let mut headers: Vec<(&str, &str)> = vec![
            ("User-Agent", self.ua.as_str()),
            ("Accept", "application/json"),
        ];
        // Authorization 需要拼字符串，生命周期放到局部
        let auth = self
            .token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!("Discogs token={t}"));
        if let Some(a) = auth.as_deref() {
            headers.push(("Authorization", a));
        }
        let body = run_isolated(RetryPolicy::default(), || {
            self.rate.wait();
            self.client.get_or_empty(url, &headers)
        })
        .map_err(SourceError::from)?;
        if !self.bypass_cache && !body.is_empty() {
            self.cache.put(&cache_key, body.clone());
        }
        Ok(body)
    }

    /// 搜索发行（`/database/search?type=release`）。
    pub fn search_release(&self, q: &DiscogsQuery) -> Result<Vec<Candidate>, SourceError> {
        if q.title.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut url = format!(
            "{}/database/search?q={}&type=release&per_page=10",
            self.base,
            urlencode(&q.to_q())
        );
        // 额外给 artist 过滤能显著降低噪声（Discogs 的 q 是全文检索）
        if let Some(a) = q.artist.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            url.push_str(&format!("&artist={}", urlencode(a)));
        }
        let body = self.get(&url)?;
        if body.is_empty() {
            return Ok(Vec::new());
        }
        let resp: SearchResp = serde_json::from_str(&body).map_err(SourceError::Json)?;
        Ok(resp
            .results
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let id = r.id?;
                let raw = r.title.unwrap_or_default();
                let (artist, album) = split_title(&raw);
                let mut extra = HashMap::new();
                if !r.format.is_empty() {
                    extra.insert("format".to_string(), r.format.join(" "));
                }
                if let Some(c) = r.country.filter(|c| !c.trim().is_empty()) {
                    extra.insert("country".to_string(), c);
                }
                // 搜索结果的 label 里混着压片厂/出版方等公司致谢，只保留首个（主厂牌）；
                // 需要目录号时走 /releases/{id} 详情（那里 labels[] 是结构化的）
                let labels: Vec<String> = dedup(r.label);
                if let Some(first) = labels.first() {
                    extra.insert("label".to_string(), first.clone());
                }
                if let Some(m) = r.master_id {
                    extra.insert("master_id".to_string(), m.to_string());
                }
                if let Some(img) = r.cover_image.filter(|u| !u.trim().is_empty()) {
                    extra.insert("cover_image".to_string(), img);
                }
                Some(Candidate {
                    source: Some("discogs".into()),
                    release_id: id.to_string(),
                    title: album,
                    artist,
                    year: r.year.and_then(|y| y.trim().parse().ok()),
                    track_count: None,
                    extra,
                })
            })
            .collect())
    }

    /// 发行详情（`/releases/{id}`）：拿到年份、厂牌、格式、曲目数与主图。
    pub fn release(&self, id: i64) -> Result<DiscogsRelease, SourceError> {
        let url = format!("{}/releases/{}", self.base, id);
        let body = self.get(&url)?;
        if body.is_empty() {
            return Err(SourceError::Unavailable(format!(
                "Discogs release {id} 不存在"
            )));
        }
        let r: ReleaseResp = serde_json::from_str(&body).map_err(SourceError::Json)?;
        let labels = dedup_pairs(
            r.labels
                .into_iter()
                .map(|l| (l.name.unwrap_or_default(), l.catno.unwrap_or_default()))
                .collect(),
        );
        let formats: Vec<String> = r
            .formats
            .into_iter()
            .map(|f| {
                let mut parts = Vec::new();
                if let Some(n) = f.name.filter(|n| !n.is_empty()) {
                    parts.push(n);
                }
                parts.extend(f.descriptions.into_iter().filter(|d| !d.trim().is_empty()));
                parts.join(" ")
            })
            .filter(|s| !s.is_empty())
            .collect();
        // 只保留真正的曲目行（type_ = "track"），跳过 heading/index。
        // 标题与 position 必须**同序成对**收集：多碟的碟号只在 position 里。
        let mut track_titles = Vec::new();
        let mut track_positions = Vec::new();
        let mut track_composers = Vec::new();
        for t in r.tracklist {
            if !t
                .type_
                .as_deref()
                .map(|k| k.eq_ignore_ascii_case("track"))
                .unwrap_or(true)
            {
                continue;
            }
            let Some(title) = t.title.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let composer = {
                let mut names: Vec<String> = t
                    .extraartists
                    .iter()
                    .filter(|a| {
                        a.role
                            .as_deref()
                            .map(|r| {
                                let r = r.to_ascii_lowercase();
                                r.contains("composed") || r.contains("written")
                            })
                            .unwrap_or(false)
                    })
                    .filter_map(|a| a.name.as_deref())
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .collect();
                names.dedup();
                (!names.is_empty()).then(|| names.join("、"))
            };
            track_titles.push(title);
            track_positions.push(
                t.position
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty()),
            );
            track_composers.push(composer);
        }
        // 优先 primary 图
        let cover_url = r
            .images
            .iter()
            .find(|i| i.kind.as_deref() == Some("primary"))
            .or_else(|| r.images.first())
            .and_then(|i| i.uri.clone());
        Ok(DiscogsRelease {
            id: r.id.unwrap_or(id),
            title: r.title.unwrap_or_default(),
            year: r.year,
            artists: r
                .artists
                .into_iter()
                .filter_map(|a| a.name)
                .filter(|n| !n.trim().is_empty())
                .collect(),
            labels,
            formats,
            track_titles,
            track_positions,
            track_composers,
            genres: r
                .genres
                .into_iter()
                .chain(r.styles)
                .map(|g| g.trim().to_string())
                .filter(|g| !g.is_empty())
                .collect(),
            cover_url,
            images: rank_images(&r.images),
        })
    }
}

/// 把 serde 出来的图片排好序：primary 在前，其次像素面积大的在前；
/// 没有 `uri` 的（Discogs 偶尔给空）直接丢掉。
fn rank_images(images: &[Image]) -> Vec<DiscogsImage> {
    let mut out: Vec<DiscogsImage> = images
        .iter()
        .filter_map(|i| {
            let uri = i.uri.as_deref().map(str::trim).filter(|u| !u.is_empty())?;
            Some(DiscogsImage {
                uri: uri.to_string(),
                thumb: i
                    .uri150
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .map(str::to_string),
                width: i.width,
                height: i.height,
                primary: i.kind.as_deref() == Some("primary"),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        // primary 先；再按面积降序；面积相同时按 url 稳定排序
        b.primary
            .cmp(&a.primary)
            .then((b.width as u64 * b.height as u64).cmp(&(a.width as u64 * a.height as u64)))
            .then(a.uri.cmp(&b.uri))
    });
    out
}

/// Discogs 的搜索结果标题形如 `"Artist - Album"`；按第一个 `" - "` 拆分。
fn split_title(raw: &str) -> (Option<String>, String) {
    match raw.split_once(" - ") {
        Some((a, t)) => {
            let a = a.trim();
            (
                if a.is_empty() {
                    None
                } else {
                    Some(a.to_string())
                },
                t.trim().to_string(),
            )
        }
        None => (None, raw.trim().to_string()),
    }
}

fn dedup(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for it in items {
        let it = it.trim().to_string();
        if it.is_empty() || out.iter().any(|x| x == &it) {
            continue;
        }
        out.push(it);
    }
    out
}

fn dedup_pairs(items: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, c) in items {
        let n = n.trim().to_string();
        if n.is_empty() {
            continue;
        }
        let c = c.trim().to_string();
        if out.iter().any(|(x, y)| x == &n && y == &c) {
            continue;
        }
        out.push((n, c));
    }
    out
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeClient;

    fn client_with(url: &str, body: &str) -> FakeClient {
        let mut f = FakeClient::new();
        f.responses.insert(url.to_string(), body.to_string());
        f
    }

    #[test]
    fn instances_share_rate_and_cache_per_credential() {
        let mk = |token: Option<&str>| {
            Discogs::with_client(
                Box::new(FakeClient::new()),
                "https://api.discogs.com".into(),
                "ua".into(),
                token.map(str::to_string),
            )
        };
        let a1 = mk(Some("tok-one"));
        let a2 = mk(Some("tok-two"));
        let anon1 = mk(None);
        let anon2 = mk(None);
        assert!(
            std::sync::Arc::ptr_eq(&a1.rate, &a2.rate),
            "两个认证实例共享同一速率预算"
        );
        assert!(
            std::sync::Arc::ptr_eq(&a1.cache, &a2.cache),
            "两个认证实例共享同一缓存容器"
        );
        assert!(
            std::sync::Arc::ptr_eq(&anon1.rate, &anon2.rate),
            "两个匿名实例共享同一速率预算"
        );
        assert!(
            !std::sync::Arc::ptr_eq(&a1.rate, &anon1.rate)
                && !std::sync::Arc::ptr_eq(&a1.cache, &anon1.cache),
            "认证与匿名必须分开命名空间，避免速率与缓存串用"
        );
        // 保持既有速率策略：认证 0.9/s，匿名 0.4/s，本任务不调参。
        assert_eq!(a1.rate.interval(), Duration::from_secs_f64(1.0 / 0.9));
        assert_eq!(anon1.rate.interval(), Duration::from_secs_f64(1.0 / 0.4));
    }

    #[test]
    fn cache_keys_are_isolated_across_tokens_without_leaking_token() {
        let a = Discogs::with_client(
            Box::new(FakeClient::new()),
            "https://api.discogs.com".into(),
            "ua".into(),
            Some("tok-one".into()),
        );
        let b = Discogs::with_client(
            Box::new(FakeClient::new()),
            "https://api.discogs.com".into(),
            "ua".into(),
            Some("tok-two".into()),
        );
        let url = "https://api.discogs.com/database/search?q=x";
        let ka = a.cache_key(url);
        let kb = b.cache_key(url);
        assert_ne!(ka, kb, "不同 token 的缓存键必须不同");
        assert!(!ka.contains("tok-one") && !kb.contains("tok-two"));
        assert!(ka.ends_with(url) && kb.ends_with(url));
    }

    /// Discogs images[]：要 uri（大图）而不是 uri150；primary 排前面；缺 uri 的跳过。
    /// 真实网络：需要 MT_DISCOGS_KEY，默认忽略。
    /// 跑法：`MT_DISCOGS_KEY=... cargo test -p mt-sources -- --ignored live_release`
    ///
    /// 验证的是「详情里的 images[] 能被解析成带 primary 的候选」——
    /// 单测用的是手写 JSON，这里用真实响应兜住字段漂移。
    #[test]
    #[ignore = "需要网络与 MT_DISCOGS_KEY"]
    fn live_release_images_have_primary() {
        let Ok(token) = std::env::var("MT_DISCOGS_KEY") else {
            eprintln!("跳过：没有 MT_DISCOGS_KEY");
            return;
        };
        let dg = Discogs::with_client(
            Box::new(crate::http::UreqClient::for_source("discogs")),
            "https://api.discogs.com".to_string(),
            DISCOGS_USER_AGENT.to_string(),
            Some(token),
        );
        let hits = dg
            .search_release(&DiscogsQuery {
                title: "Abbey Road".into(),
                artist: Some("The Beatles".into()),
            })
            .expect("搜索失败");
        assert!(!hits.is_empty(), "应能搜到 Abbey Road");

        // 依次看前几个发行，找到带图的
        for hit in hits.iter().take(3) {
            let id: i64 = hit.release_id.parse().expect("release id 应为数字");
            let rel = dg.release(id).expect("详情失败");
            if rel.images.is_empty() {
                continue;
            }
            let first = &rel.images[0];
            assert!(first.uri.starts_with("http"), "首图 uri 应是完整 URL");
            assert!(
                first.width > 0 && first.height > 0,
                "真实数据应带尺寸，实际 {}x{}",
                first.width,
                first.height
            );
            assert!(rel.images.iter().any(|i| i.primary), "至少有一张 primary");
            assert!(
                rel.images[0].primary,
                "排序后 primary 应在最前（实际首图 primary={}）",
                rel.images[0].primary
            );
            eprintln!(
                "实测 release {} ({}) images={} 首图 {}x{}",
                id,
                rel.title,
                rel.images.len(),
                first.width,
                first.height
            );
            return;
        }
        panic!("前 3 个发行都没有图片");
    }

    #[test]
    fn images_use_full_size_and_rank_primary_first() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"images":[
                {"type":"secondary","uri":"https://i.discogs.com/b.jpg","uri150":"https://i.discogs.com/b150.jpg","width":600,"height":600},
                {"type":"primary","uri":"https://i.discogs.com/a.jpg","uri150":"https://i.discogs.com/a150.jpg","width":1200,"height":1200},
                {"type":"secondary"}
            ]}"#,
        )
        .unwrap();
        let resp: ReleaseResp = serde_json::from_value(v).unwrap();
        let imgs = rank_images(&resp.images);
        assert_eq!(imgs.len(), 2, "缺 uri 的应被跳过");
        assert_eq!(
            imgs[0].uri, "https://i.discogs.com/a.jpg",
            "primary 应排第一"
        );
        assert!(imgs[0].primary);
        assert_eq!(imgs[0].width, 1200);
        assert_eq!(
            imgs[0].thumb.as_deref(),
            Some("https://i.discogs.com/a150.jpg")
        );
        assert_eq!(imgs[1].uri, "https://i.discogs.com/b.jpg");
    }

    #[test]
    fn q_joins_title_and_artist() {
        let q = DiscogsQuery {
            title: " Abbey Road ".into(),
            artist: Some("The Beatles".into()),
        };
        assert_eq!(q.to_q(), "Abbey Road The Beatles");
        let q = DiscogsQuery {
            title: "乐与怒".into(),
            artist: None,
        };
        assert_eq!(q.to_q(), "乐与怒");
    }

    #[test]
    fn parses_search_results_with_artist_split() {
        let url = "https://dg.test/database/search?q=Abbey%20Road%20The%20Beatles&type=release&per_page=10&artist=The%20Beatles";
        let body = r#"{"results":[
          {"id":14186441,"title":"The Beatles - Abbey Road","year":"2019",
           "format":["Vinyl","LP"],"country":"Worldwide",
           "label":["Apple Records","Apple Records"],
           "cover_image":"https://img/x.jpg","master_id":24047}
        ]}"#;
        let dg = Discogs::with_client(
            Box::new(client_with(url, body)),
            "https://dg.test".into(),
            DISCOGS_USER_AGENT.into(),
            Some("tok".into()),
        );
        let hits = dg
            .search_release(&DiscogsQuery {
                title: "Abbey Road".into(),
                artist: Some("The Beatles".into()),
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        let c = &hits[0];
        assert_eq!(c.source.as_deref(), Some("discogs"));
        assert_eq!(c.release_id, "14186441");
        assert_eq!(c.title, "Abbey Road");
        assert_eq!(c.artist.as_deref(), Some("The Beatles"));
        assert_eq!(c.year, Some(2019));
        assert_eq!(
            c.extra.get("country").map(String::as_str),
            Some("Worldwide")
        );
        assert_eq!(
            c.extra.get("label").map(String::as_str),
            Some("Apple Records"),
            "厂牌应去重"
        );
        assert_eq!(c.extra.get("master_id").map(String::as_str), Some("24047"));
    }

    #[test]
    fn empty_title_makes_no_request() {
        let mut f = FakeClient::new();
        f.responses.clear();
        let dg = Discogs::with_client(Box::new(f), "https://dg.test".into(), "ua".into(), None);
        assert!(
            dg.search_release(&DiscogsQuery::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_release_detail() {
        let url = "https://dg.test/releases/14186441";
        let body = r#"{"id":14186441,"title":"Abbey Road","year":1969,
          "artists":[{"name":"The Beatles"}],
          "labels":[{"name":"Apple Records","catno":"PCS 7088"},{"name":"Apple Records","catno":"PCS 7088"}],
          "formats":[{"name":"Vinyl","descriptions":["LP","Album"]}],
          "tracklist":[{"position":"A1","title":"Come Together","type_":"track"},
                       {"title":"Side B","type_":"heading"},
                       {"position":"B1","title":"Here Comes the Sun","type_":"track"}],
          "images":[{"type":"secondary","uri":"https://img/s.jpg"},{"type":"primary","uri":"https://img/p.jpg"}]}"#;
        let dg = Discogs::with_client(
            Box::new(client_with(url, body)),
            "https://dg.test".into(),
            "ua".into(),
            Some("tok".into()),
        );
        let r = dg.release(14186441).unwrap();
        assert_eq!(r.title, "Abbey Road");
        assert_eq!(r.year, Some(1969));
        assert_eq!(r.artists, vec!["The Beatles".to_string()]);
        assert_eq!(
            r.labels,
            vec![("Apple Records".to_string(), "PCS 7088".to_string())],
            "厂牌+目录号应去重"
        );
        assert_eq!(r.formats, vec!["Vinyl LP Album".to_string()]);
        assert_eq!(
            r.track_titles,
            vec![
                "Come Together".to_string(),
                "Here Comes the Sun".to_string()
            ],
            "heading 行不算曲目"
        );
        assert_eq!(
            r.track_positions,
            vec![Some("A1".to_string()), Some("B1".to_string())],
            "position 与标题同序保留，heading 行不占位"
        );
        assert_eq!(
            r.cover_url.as_deref(),
            Some("https://img/p.jpg"),
            "优选主图"
        );
    }

    #[test]
    fn second_call_hits_cache() {
        let url = "https://dg.test/database/search?q=X&type=release&per_page=10";
        // 只装一份响应：第二次若还去请求就拿不到数据（缓存命中才可能成功）
        let dg = Discogs::with_client(
            Box::new(client_with(
                url,
                r#"{"results":[{"id":1,"title":"A - X"}]}"#,
            )),
            "https://dg.test".into(),
            "ua".into(),
            None,
        );
        let a = dg
            .search_release(&DiscogsQuery {
                title: "X".into(),
                artist: None,
            })
            .unwrap();
        assert_eq!(a.len(), 1);
        let b = dg
            .search_release(&DiscogsQuery {
                title: "X".into(),
                artist: None,
            })
            .unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn split_title_without_separator() {
        let (a, t) = split_title("Just A Title");
        assert!(a.is_none());
        assert_eq!(t, "Just A Title");
        let (a, t) = split_title("Beyond - 乐与怒");
        assert_eq!(a.as_deref(), Some("Beyond"));
        assert_eq!(t, "乐与怒");
    }
}
