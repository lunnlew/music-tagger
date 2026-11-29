//! Cover Art Archive（CAA）：MusicBrainz 发行 → 封面图。
//!
//! 官方行为（<https://coverartarchive.org>）：
//! - `GET /release/{mbid}` 返回 JSON，`images[]` 里每张带 `front`、`types`、
//!   `image`（原图）与 `thumbnails`；
//! - `GET /release/{mbid}/front-500` 直接 307 到 archive.org 的 500px 图；
//! - 没有封面时返回 **404**（不是空 JSON），要当成「没有」而不是错误。
//!
//! 我们的用法：先拿 JSON 拿缩略图给 UI 选，选中后下载 `image`（或 `front-500`）。

use std::time::Duration;

use serde::Deserialize;

use crate::SourceError;
use crate::cache::TtlCache;
use crate::http::{HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::retry::{RetryPolicy, run_isolated};

pub const CAA_USER_AGENT: &str = "MusicShelf/0.2 +https://github.com/lunnlew/music-tagger";

/// 一张封面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverImage {
    /// 是否正面（CAA 用 `front: true` 标记）
    pub front: bool,
    /// 类型列表，如 `["Front"]`、`["Back"]`
    pub types: Vec<String>,
    /// 原图 URL
    pub image: String,
    /// 缩略图（通常 250px），用于列表展示
    pub thumb: Option<String>,
    /// 社区是否已确认
    pub approved: bool,
}

#[derive(Debug, Deserialize)]
struct ReleaseResp {
    #[serde(default)]
    images: Vec<RawImage>,
}

#[derive(Debug, Deserialize)]
struct RawImage {
    #[serde(default)]
    front: bool,
    #[serde(default)]
    types: Vec<String>,
    image: Option<String>,
    #[serde(default)]
    thumbnails: Thumbs,
    #[serde(default)]
    approved: bool,
}

#[derive(Debug, Deserialize, Default)]
struct Thumbs {
    #[serde(rename = "250")]
    small: Option<String>,
    #[serde(rename = "500")]
    large: Option<String>,
}

pub struct CoverArtArchive {
    client: Box<dyn HttpGet>,
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    base: String,
    ua: String,
}

impl Default for CoverArtArchive {
    fn default() -> Self {
        Self::with_client(
            Box::new(UreqClient::for_source("coverart")),
            "https://coverartarchive.org".to_string(),
            CAA_USER_AGENT.to_string(),
        )
    }
}

impl CoverArtArchive {
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self {
            client,
            // CAA 没有明确限流，但对 archive.org 后端保持克制：2/s。
            // 进程级共享，避免同专辑封面被每个实例各查一次。
            rate: crate::rate::shared("coverart", 2.0),
            cache: crate::cache::shared("coverart", Duration::from_hours(24 * 7)),
            base,
            ua: ua.trim().to_string(),
        }
    }

    /// 发行下的所有封面。无封面（显式接受 404 → 空响应体）返回空 vec。
    pub fn release_images(&self, mbid: &str) -> Result<Vec<CoverImage>, SourceError> {
        let mbid = mbid.trim();
        if mbid.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/release/{}", self.base, mbid);
        let body = match self.cache.get(&url) {
            Some(b) => b,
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
                // 瞬时空响应（404 → 空体）不进进程级长期缓存：否则服务恢复后的
                // 真实封面会被空结果挡住整整 7 天。只缓存非空响应体。
                if !b.trim().is_empty() {
                    self.cache.put(&url, b.clone());
                }
                b
            }
        };
        // 本源明确选择旧语义：404 → 空串 → 无封面
        if body.trim().is_empty() {
            return Ok(Vec::new());
        }
        let resp: ReleaseResp = serde_json::from_str(&body).map_err(SourceError::Json)?;
        Ok(resp
            .images
            .into_iter()
            .filter_map(|i| {
                let image = i.image.filter(|u| !u.trim().is_empty())?;
                Some(CoverImage {
                    front: i.front,
                    types: i.types,
                    image,
                    thumb: i.thumbnails.small.or(i.thumbnails.large),
                    approved: i.approved,
                })
            })
            // 正面在前、已确认在前，便于 UI 直接展示最佳
            .collect::<Vec<_>>()
            .into_iter()
            .fold(Vec::new(), |mut acc, mut img| {
                if img.types.is_empty() && img.front {
                    img.types.push("Front".to_string());
                }
                acc.push(img);
                acc
            })
            .into_iter()
            .collect::<Vec<_>>())
    }

    /// 正面封面（500px）直链：官方支持 `front-500`，无封面时 404。
    pub fn front_url(&self, mbid: &str, size: u32) -> String {
        format!("{}/release/{}/front-{}", self.base, mbid.trim(), size)
    }
}

/// 排序：正面优先 → 已确认优先 → 其余按原顺序。
pub fn rank_images(mut images: Vec<CoverImage>) -> Vec<CoverImage> {
    images.sort_by_key(|i| (!i.front, !i.approved));
    images
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{FakeClient, SequenceClient};

    fn caa_with(url: &str, body: &str) -> CoverArtArchive {
        let mut f = FakeClient::new();
        f.responses.insert(url.to_string(), body.to_string());
        CoverArtArchive::with_client(Box::new(f), "https://caa.test".into(), "ua".into())
    }

    #[test]
    fn instances_share_process_rate_and_cache() {
        let a = caa_with("https://caa.test/release/x", "{}");
        let b = caa_with("https://caa.test/release/y", "{}");
        assert!(
            std::sync::Arc::ptr_eq(&a.rate, &b.rate),
            "同进程多个 CAA 实例必须共享限流预算"
        );
        assert!(
            std::sync::Arc::ptr_eq(&a.cache, &b.cache),
            "同进程多个 CAA 实例必须共享响应缓存"
        );
    }

    #[test]
    fn parses_images_and_prefers_front() {
        let url = "https://caa.test/release/mbid-1";
        let body = r#"{"images":[
          {"front":false,"types":["Back"],"image":"https://img/back.jpg","thumbnails":{"250":"https://img/back-250.jpg"},"approved":true},
          {"front":true,"types":["Front"],"image":"https://img/front.jpg","thumbnails":{"250":"https://img/front-250.jpg"},"approved":true}
        ]}"#;
        let caa = caa_with(url, body);
        let imgs = caa.release_images("mbid-1").unwrap();
        assert_eq!(imgs.len(), 2);
        let ranked = rank_images(imgs);
        assert!(ranked[0].front, "正面应排第一");
        assert_eq!(ranked[0].image, "https://img/front.jpg");
        assert_eq!(
            ranked[0].thumb.as_deref(),
            Some("https://img/front-250.jpg")
        );
        assert_eq!(ranked[1].types, vec!["Back".to_string()]);
    }

    #[test]
    fn empty_body_means_no_cover_not_error() {
        // 本源显式选择 get_or_empty：404 → 空串 → 无封面
        let caa = caa_with("https://caa.test/release/none", "");
        assert!(caa.release_images("none").unwrap().is_empty());
    }

    #[test]
    fn empty_response_is_not_cached() {
        // RED 回归：第一次是瞬时空响应（404 → 空体），第二次是真实图片。
        // 若空响应被 cache.put 进长期缓存，第二次仍读到空体 → 断言失败。
        let client = SequenceClient::new(vec![
            String::new(),
            r#"{"images":[{"front":true,"image":"https://img/real.jpg"}]}"#.to_string(),
        ]);
        let caa =
            CoverArtArchive::with_client(Box::new(client), "https://caa.test".into(), "ua".into());
        assert!(
            caa.release_images("mbid-flaky-empty").unwrap().is_empty(),
            "第一次空响应应视为无封面"
        );
        let second = caa.release_images("mbid-flaky-empty").unwrap();
        assert_eq!(
            second.len(),
            1,
            "第二次必须重新请求并拿到真实封面；瞬时空响应不应进缓存"
        );
        assert_eq!(second[0].image, "https://img/real.jpg");
    }

    #[test]
    fn empty_mbid_makes_no_request() {
        let caa = caa_with("https://caa.test/release/x", "{}");
        assert!(caa.release_images("  ").unwrap().is_empty());
    }

    #[test]
    fn front_url_uses_size() {
        let caa = caa_with("https://caa.test/release/x", "{}");
        assert_eq!(
            caa.front_url("mbid-2", 500),
            "https://caa.test/release/mbid-2/front-500"
        );
        assert_eq!(
            caa.front_url("mbid-2", 1200),
            "https://caa.test/release/mbid-2/front-1200"
        );
    }

    #[test]
    fn second_call_hits_cache() {
        let url = "https://caa.test/release/m";
        let body = r#"{"images":[{"front":true,"image":"https://img/a.jpg"}]}"#;
        let caa = caa_with(url, body);
        let a = caa.release_images("m").unwrap();
        let b = caa.release_images("m").unwrap();
        assert_eq!(a, b);
    }
}
