//! mt-sources: 数据源接口、限流缓存与本地来源。spec/SPEC-m-sources.md
//!
//! 约束（§22）：所有出网都在宿主侧；插件只能提交请求描述（L3 沙箱在 T47 后接）。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod cache;
pub mod coverart;
pub mod discogs;
pub mod fuse;
pub mod http;
pub mod itunes;
pub mod musicbrainz;
pub mod netease;
pub mod nfo;
pub mod provider;
pub mod proxy;
pub mod qqmusic;
pub mod rate;
pub mod retry;
pub mod textsearch;
pub mod trust;

use std::collections::HashMap;

pub use coverart::{CAA_USER_AGENT, CoverArtArchive, CoverImage};
pub use discogs::{DISCOGS_USER_AGENT, Discogs, DiscogsImage, DiscogsQuery, DiscogsRelease};
pub use fuse::{ConfidenceTier, Current, FusedProposal, confidence_tier, fuse_candidates};
pub use http::{HttpGet, UreqClient};
pub use itunes::{AlbumHit, ITUNES_USER_AGENT, ITunes};
pub use musicbrainz::{MusicBrainz, ReleaseQuery};
pub use netease::{NETEASE_USER_AGENT, NetEase, NetEaseHit};
pub use nfo::{
    AlbumNfo, MT_JSON_SOURCE_ID, NFO_SOURCE_ID, NfoSource, TRUST_MT_JSON, TRUST_NFO, parse_mt_json,
    parse_nfo,
};
pub use provider::{
    DiscogsSource, Health, HealthState, ITunesSource, MetadataSource, MusicBrainzSource,
    NetEaseSource, QQSource, SearchQuery, SourceCandidate, SourceContext, SourceDescriptor,
    SourceKind, SourceRegistry,
};
pub use qqmusic::{QQ_USER_AGENT, QQMusic, TrackHit as QQTrackHit};
pub use trust::{
    ProposalCalibration, UNKNOWN_SOURCE_TRUST, calibrate_proposal, calibrate_proposal_with,
    calibrate_sources_with, calibrated_proposal_decision, conservative_fusion_decision,
    conservative_item_decision, normalize_trust, source_trust,
};

/// 一个候选 release（来自任何源）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Candidate {
    pub source: Option<String>,
    pub release_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    /// 源特有字段（如 MB 的 disambiguation）
    pub extra: HashMap<String, String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("网络错误: {0}")]
    Http(String),
    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("XML 解析失败: {0}")]
    Xml(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("源不可用: {0}")]
    Unavailable(String),
}
