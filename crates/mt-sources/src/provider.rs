//! 统一数据源抽象（M1 第一片）：类型 + trait + 注册表 + 健康状态。
//!
//! 这一片是**纯重构**：把各源的「请求描述 + 解析」收敛到同一套类型，
//! 现有调用路径暂时不动（迁移留给下一片）。
//!
//! 约束：provider 只做请求描述与解析，不持 DB 句柄；HTTP 一律走宿主注入的
//! `HttpGet`。文本源不碰文件系统；本地文件源（`album.nfo` / `.mt.json`）
//! 只读取宿主经 [`SourceContext`] 注入的曲目路径**同目录**侧车，不做任意遍历
//! （文件源不契合 `search(query)` 语义，由宿主在派发时携带路径上下文）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::http::HttpGet;
use crate::itunes::ITunes;
use crate::musicbrainz::MusicBrainz;
use crate::netease::{NETEASE_USER_AGENT, NetEase};
use crate::qqmusic::{QQ_USER_AGENT, QQMusic};
use crate::{Candidate, SourceError};

// ---------------------------------------------------------------- 类型

/// 源能提供什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    /// 元数据（标题/艺术家/专辑/曲序…）
    Metadata,
    /// 封面图片
    Cover,
    /// 音频指纹
    Fingerprint,
}

/// 源的静态描述。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceDescriptor {
    /// 稳定标识：`musicbrainz` / `itunes` / `discogs` / `coverart`
    pub id: &'static str,
    pub name: &'static str,
    pub kind: SourceKind,
    /// 是否需要凭据（token / key）
    pub requires_key: bool,
    /// 每秒请求上限，0 = 不限
    pub rate_per_sec: f64,
    pub homepage: &'static str,
}

/// 统一查询条件。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchQuery {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub duration_ms: Option<u64>,
    pub isrc: Option<String>,
}

/// 宿主注入的路径上下文（#1031 迭代 9：本地 NFO / `.mt.json` 文件源）。
///
/// 本地侧车是**文件源**，内容就在曲目同目录，不契合 `search(query)` 的
/// 「按标题/歌手检索」语义。这里把「曲目在哪」作为派发参数由宿主注入：
/// 文本源忽略它；文件源只在拿到上下文时读取 `track_file` 同目录的
/// `album.nfo` / `.mt.json`（曲目级 `<stem>.mt.json` 优先），没有上下文
/// 一律安全跳过（返回空候选、不报错）。
///
/// 只存路径、不存 DB 句柄；宿主负责从库（library.base_dir + track.rel_path）
/// 算出路径再注入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceContext {
    /// 曲目音频文件路径（同目录即侧车所在目录；文件名 stem 用于定位曲目级 `.mt.json`）。
    pub track_file: Option<PathBuf>,
}

impl SourceContext {
    /// 从曲目音频文件路径构造上下文。
    pub fn from_track_file(path: impl Into<PathBuf>) -> Self {
        Self {
            track_file: Some(path.into()),
        }
    }

    /// 侧车所在目录（曲目文件的父目录）。
    pub fn track_dir(&self) -> Option<&Path> {
        self.track_file.as_deref().and_then(Path::parent)
    }

    /// 曲目文件名 stem（不含扩展名），用于匹配 `<stem>.mt.json`。
    pub fn track_stem(&self) -> Option<&str> {
        self.track_file
            .as_deref()
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
    }
}

/// 统一候选结果。
#[derive(Debug, Clone, PartialEq)]
pub struct SourceCandidate {
    pub source_id: String,
    /// 源侧的稳定 id（MB release id / iTunes collectionId…）
    pub external_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    /// 时长（秒；文本源有，MB release 候选没有）
    pub duration_sec: Option<u32>,
    pub isrc: Option<String>,
    /// (url, 边长)，按边长降序更好用
    pub cover_urls: Vec<(String, u32)>,
    /// 源自评分（≤0.05 影响，见 SPEC §22.6）
    pub score_hint: f32,
    /// 原始片段，调试用
    pub raw: serde_json::Value,
}

/// 源在清单里的状态（#338 选项 A：四态可区分）。
///
/// 旧模型只有 `enabled: bool` + 一句 `unavailable_reason`，于是
/// 「用户显式关掉」与「开关还停在默认位置（用户从没动过）」被折成同一句
/// 「已在设置中关闭」——那是在替用户编造他没做过的操作。
/// 这里把状态升成一等枚举，清单与界面都能据此如实区分四档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// 需要凭据但没配（缺 token / key）。
    Unconfigured,
    /// 用户**显式**关掉了。
    Disabled,
    /// 开关停在默认位置——用户从没动过它（不是他关的）。
    DefaultOff,
    /// 可用。
    Enabled,
}

impl SourceState {
    /// API 契约里的稳定字符串（前端按它分档，不解析文案）。
    pub fn as_str(self) -> &'static str {
        match self {
            SourceState::Unconfigured => "unconfigured",
            SourceState::Disabled => "disabled",
            SourceState::DefaultOff => "default_off",
            SourceState::Enabled => "enabled",
        }
    }

    /// 是否可用：只有 `Enabled` 可用（其余三档都不可用）。
    pub fn is_enabled(self) -> bool {
        matches!(self, SourceState::Enabled)
    }

    /// 不可用原因（给设置页显示）；可用时为 `None`。
    ///
    /// 文案必须说清「用户到底动没动过开关」：
    /// 「已在设置中关闭」只对用户显式关掉的情形成立，
    /// 默认位置要说成「默认关闭」，否则就是在替用户编造操作。
    pub fn reason(self, d: &SourceDescriptor) -> Option<String> {
        match self {
            SourceState::Enabled => None,
            SourceState::Unconfigured => Some(if d.requires_key {
                format!("未配置 {} token", d.name)
            } else {
                format!("{} 不可用", d.name)
            }),
            SourceState::Disabled => Some(format!("{} 已在设置中关闭", d.name)),
            SourceState::DefaultOff => Some(format!("{} 默认关闭（可在设置中开启）", d.name)),
        }
    }
}

// ---------------------------------------------------------------- trait

/// 元数据源。
pub trait MetadataSource: Send + Sync {
    fn descriptor(&self) -> &'static SourceDescriptor;
    /// 源当前的状态（默认可用）。四态可区分（#338）。
    fn state(&self) -> SourceState {
        SourceState::Enabled
    }
    /// 是否可用（未启用 / 无 key 时为 false）
    fn enabled(&self) -> bool {
        self.state().is_enabled()
    }
    /// 运行时更新启用状态（#1031 第 3b-2 片：registry 每次派发前按配置同步）。
    /// 默认 no-op；适配器需覆盖（MB/QQ/网易云更新 self.enabled）。
    fn set_enabled(&mut self, _enabled: bool) {}
    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError>;
    /// 带宿主路径上下文的派发入口（#1031 迭代 9）。
    ///
    /// 默认委托给 [`MetadataSource::search`] 并忽略上下文——文本源不需要路径。
    /// 本地文件源（`nfo`）覆盖本方法：只有拿到 `Some(ctx)` 才读同目录侧车，
    /// 无上下文时返回 `Ok(Vec::new())`（安全跳过，不报错）。这样
    /// `SourceRegistry::search_all` 的既有文本源调用方与测试无需改动。
    fn search_with_context(
        &self,
        q: &SearchQuery,
        _ctx: Option<&SourceContext>,
    ) -> Result<Vec<SourceCandidate>, SourceError> {
        self.search(q)
    }
    /// 不可用时给出明确原因（给设置页显示）
    fn unavailable_reason(&self) -> Option<String> {
        self.state().reason(self.descriptor())
    }
}

// ---------------------------------------------------------------- 描述符

pub const MUSICBRAINZ_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "musicbrainz",
    name: "MusicBrainz",
    kind: SourceKind::Metadata,
    requires_key: false,
    rate_per_sec: 1.0,
    homepage: "https://musicbrainz.org",
};

pub const ITUNES_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "itunes",
    name: "iTunes Search API",
    kind: SourceKind::Metadata,
    requires_key: false,
    rate_per_sec: 0.4,
    homepage: "https://performance-partners.apple.com",
};

pub const DISCOGS_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "discogs",
    name: "Discogs",
    kind: SourceKind::Metadata,
    requires_key: true,
    rate_per_sec: 0.9,
    homepage: "https://www.discogs.com",
};

pub const COVERART_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "coverart",
    name: "Cover Art Archive",
    kind: SourceKind::Cover,
    requires_key: false,
    rate_per_sec: 0.4,
    homepage: "https://coverartarchive.org",
};

pub const QQ_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "qq",
    name: "QQ 音乐",
    kind: SourceKind::Metadata,
    requires_key: false,
    rate_per_sec: 1.5,
    homepage: "https://y.qq.com",
};

pub const NETEASE_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: "netease",
    name: "网易云音乐",
    kind: SourceKind::Metadata,
    requires_key: false,
    rate_per_sec: 1.5,
    homepage: "https://music.163.com",
};

/// 客户端工厂：`HttpGet` 不可克隆，所以适配器持有「能造出客户端」的闭包，
/// 每次搜索取一个新实例（测试里就能塞进假客户端，生产用 UreqClient）。
type ClientFactory = Box<dyn Fn() -> Box<dyn HttpGet> + Send + Sync>;

// ---------------------------------------------------------------- 适配器

/// MusicBrainz 适配器：把 `Candidate` 映射成统一的 `SourceCandidate`。
pub struct MusicBrainzSource {
    make_client: ClientFactory,
    base: String,
    /// 设置页的开关：用户在 `/api/sources` 关掉 MB 后，清单必须如实报不可用
    /// （#338：以前这里恒为「可用」，清单在替用户说谎）。
    enabled: bool,
}

impl MusicBrainzSource {
    /// 用工厂注入 HTTP 客户端（测试用假客户端，生产用 UreqClient）。
    pub fn with_factory(f: impl Fn() -> Box<dyn HttpGet> + Send + Sync + 'static) -> Self {
        Self {
            make_client: Box::new(f),
            base: "https://musicbrainz.org".to_string(),
            enabled: true,
        }
    }

    pub fn with_base(mut self, base: String) -> Self {
        self.base = base;
        self
    }

    /// 注入用户在设置页保存的启用状态（默认启用）。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl MetadataSource for MusicBrainzSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &MUSICBRAINZ_DESCRIPTOR
    }

    fn state(&self) -> SourceState {
        if self.enabled {
            SourceState::Enabled
        } else {
            SourceState::Disabled
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        let mb = MusicBrainz::with_client_shared(
            (self.make_client)(),
            self.base.clone(),
            crate::musicbrainz::MB_USER_AGENT.to_string(),
        );
        let hits = mb.search_release(&crate::musicbrainz::ReleaseQuery {
            title: q.title.clone(),
            artist: q.artist.clone(),
        })?;
        Ok(hits
            .iter()
            .map(|c| candidate_from(c, MUSICBRAINZ_DESCRIPTOR.id))
            .collect())
    }
}

/// iTunes 适配器：专辑维度检索，封面 600×600。
pub struct ITunesSource {
    make_client: ClientFactory,
}

impl ITunesSource {
    pub fn with_factory(f: impl Fn() -> Box<dyn HttpGet> + Send + Sync + 'static) -> Self {
        Self {
            make_client: Box::new(f),
        }
    }
}

impl MetadataSource for ITunesSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &ITUNES_DESCRIPTOR
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        let term = match q.artist.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            Some(a) => format!("{} {}", q.title, a),
            None => q.title.clone(),
        };
        let hits = ITunes::with_client(
            (self.make_client)(),
            "https://itunes.apple.com".to_string(),
            crate::itunes::ITUNES_USER_AGENT.to_string(),
        )
        .search_albums(&term, 10)?;
        Ok(hits
            .iter()
            .map(|h| SourceCandidate {
                source_id: ITUNES_DESCRIPTOR.id.to_string(),
                external_id: h.collection_id.map(|i| i.to_string()).unwrap_or_default(),
                title: Some(h.album.clone()),
                artist: Some(h.artist.clone()),
                album: Some(h.album.clone()),
                year: h.year,
                track_count: h.track_count,
                duration_sec: None,
                isrc: None,
                cover_urls: cover_urls_from(h.artwork_600.as_deref(), h.artwork_100.as_deref()),
                score_hint: 0.0,
                raw: serde_json::Value::Null,
            })
            .collect())
    }
}

/// Discogs 适配器。
pub struct DiscogsSource {
    make_client: ClientFactory,
    base: String,
    token: Option<String>,
    /// 设置页开关的**三态**（#338）：
    /// `Some(true/false)` = 用户显式开/关；`None` = 用户从没动过（停在默认位置）。
    ///
    /// 旧模型是 `enabled: bool`，「从没动过」在写库那一刻就被折成了 `false`，
    /// 于是清单只能说「已在设置中关闭」——替用户编造了一次他没做过的操作。
    switch: Option<bool>,
}

impl DiscogsSource {
    pub fn with_factory(f: impl Fn() -> Box<dyn HttpGet> + Send + Sync + 'static) -> Self {
        Self {
            make_client: Box::new(f),
            base: "https://api.discogs.com".to_string(),
            token: None,
            switch: None,
        }
    }

    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token.filter(|t| !t.trim().is_empty());
        self
    }

    /// 注入用户在设置页保存的启用状态（= 显式开/关）。
    pub fn with_enabled(self, enabled: bool) -> Self {
        self.with_switch(Some(enabled))
    }

    /// 注入开关的三态：`None` = 用户从没动过开关（默认位置）。
    pub fn with_switch(mut self, switch: Option<bool>) -> Self {
        self.switch = switch;
        self
    }
}

impl MetadataSource for DiscogsSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &DISCOGS_DESCRIPTOR
    }

    fn state(&self) -> SourceState {
        // 没 key 才是新装用户的真实阻塞原因；开关关闭只在「有 key 但被关掉」时
        // 才更贴切，否则会把从未配置过的 Discogs 说成用户主动关闭。
        if self.token.is_none() {
            return SourceState::Unconfigured;
        }
        match self.switch {
            Some(true) => SourceState::Enabled,
            Some(false) => SourceState::Disabled,
            None => SourceState::DefaultOff,
        }
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        let dg = crate::discogs::Discogs::with_client(
            (self.make_client)(),
            self.base.clone(),
            crate::discogs::DISCOGS_USER_AGENT.to_string(),
            self.token.clone(),
        );
        let hits = dg.search_release(&crate::discogs::DiscogsQuery {
            title: q.title.clone(),
            artist: q.artist.clone(),
        })?;
        Ok(hits
            .iter()
            .map(|c| candidate_from(c, DISCOGS_DESCRIPTOR.id))
            .collect())
    }
}

/// QQ 音乐适配器（#1031 第 2 片）：把生产文本源 `QQMusic` 接成 `MetadataSource`。
///
/// 保留生产语义：term = `title + " " + artist`（与 `matcher::search_text_against`
/// 逐字一致）、每源 8 条；开关由宿主经 `with_enabled` 注入（provider 不碰 DB）。
/// 限流/缓存由 `QQMusic` 内部的进程级共享实现，与生产同源。
pub struct QQSource {
    make_client: ClientFactory,
    base: String,
    ua: String,
    enabled: bool,
}

impl QQSource {
    /// 用工厂注入 HTTP 客户端（测试用假客户端，生产用 UreqClient）。
    pub fn with_factory(f: impl Fn() -> Box<dyn HttpGet> + Send + Sync + 'static) -> Self {
        Self {
            make_client: Box::new(f),
            base: "https://c.y.qq.com".to_string(),
            ua: QQ_USER_AGENT.to_string(),
            enabled: true,
        }
    }

    pub fn with_base(mut self, base: String) -> Self {
        self.base = base;
        self
    }

    /// 注入用户在设置页保存的启用状态（默认启用）。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl MetadataSource for QQSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &QQ_DESCRIPTOR
    }

    fn state(&self) -> SourceState {
        if self.enabled {
            SourceState::Enabled
        } else {
            SourceState::Disabled
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        let qq = QQMusic::with_client((self.make_client)(), self.base.clone(), self.ua.clone());
        let hits = qq.search_tracks(&term_from_query(q), 8)?;
        Ok(hits.into_iter().map(qq_to_candidate).collect())
    }
}

/// 网易云音乐适配器（#1031 第 2 片）：把生产文本源 `NetEase` 接成 `MetadataSource`。
///
/// 与 QQ 同构：term 同构造、每源 8 条、开关经 `with_enabled` 注入；
/// 限流/缓存由 `NetEase` 进程级共享实现。网易云搜索不返回年份，故 `year=None`。
pub struct NetEaseSource {
    make_client: ClientFactory,
    base: String,
    ua: String,
    enabled: bool,
}

impl NetEaseSource {
    pub fn with_factory(f: impl Fn() -> Box<dyn HttpGet> + Send + Sync + 'static) -> Self {
        Self {
            make_client: Box::new(f),
            base: "https://music.163.com".to_string(),
            ua: NETEASE_USER_AGENT.to_string(),
            enabled: true,
        }
    }

    pub fn with_base(mut self, base: String) -> Self {
        self.base = base;
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl MetadataSource for NetEaseSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &NETEASE_DESCRIPTOR
    }

    fn state(&self) -> SourceState {
        if self.enabled {
            SourceState::Enabled
        } else {
            SourceState::Disabled
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        let ne = NetEase::with_client((self.make_client)(), self.base.clone(), self.ua.clone());
        let hits = ne.search_tracks(&term_from_query(q), 8)?;
        Ok(hits.into_iter().map(netease_to_candidate).collect())
    }
}

/// 与生产 `matcher::search_text_against` 逐字一致的 term 构造：`title + " " + artist`。
fn term_from_query(q: &SearchQuery) -> String {
    let mut term = q.title.trim().to_string();
    if let Some(a) = q.artist.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        if !term.is_empty() {
            term.push(' ');
        }
        term.push_str(a);
    }
    term
}

/// 把 QQ 命中映射成统一候选（艺术家用 ` & ` 连接，与 `matcher.rs` 一致）。
fn qq_to_candidate(h: crate::qqmusic::TrackHit) -> SourceCandidate {
    SourceCandidate {
        source_id: QQ_DESCRIPTOR.id.to_string(),
        external_id: h.song_mid.unwrap_or_default(),
        title: Some(h.title.clone()).filter(|t| !t.is_empty()),
        artist: joined_artists(&h.artists),
        album: h.album.clone().filter(|a| !a.is_empty()),
        year: h.year.filter(|y| *y >= 1900),
        track_count: None,
        duration_sec: h.duration_sec,
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: 0.0,
        raw: serde_json::Value::Null,
    }
}

/// 把网易云命中映射成统一候选（艺术家用 ` & ` 连接，与 `matcher.rs` 一致）。
fn netease_to_candidate(h: crate::netease::NetEaseHit) -> SourceCandidate {
    SourceCandidate {
        source_id: NETEASE_DESCRIPTOR.id.to_string(),
        external_id: h.song_id.unwrap_or_default(),
        title: Some(h.title.clone()).filter(|t| !t.is_empty()),
        artist: joined_artists(&h.artists),
        album: h.album.clone().filter(|a| !a.is_empty()),
        year: None,
        track_count: None,
        duration_sec: h.duration_sec,
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: 0.0,
        raw: serde_json::Value::Null,
    }
}

/// 多个艺术家用 ` & ` 连接（与 `matcher::push_hit` 的显示约定一致）。
fn joined_artists(artists: &[String]) -> Option<String> {
    let joined: Vec<&str> = artists
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join(" & "))
    }
}

/// 把旧的 `Candidate` 映射成统一候选。
fn candidate_from(c: &Candidate, source_id: &str) -> SourceCandidate {
    SourceCandidate {
        source_id: source_id.to_string(),
        external_id: c.release_id.clone(),
        title: Some(c.title.clone()).filter(|t| !t.is_empty()),
        artist: c.artist.clone(),
        album: None,
        year: c.year,
        track_count: c.track_count,
        duration_sec: None,
        isrc: None,
        cover_urls: c
            .extra
            .get("cover_image")
            .map(|u| vec![(u.clone(), 0u32)])
            .unwrap_or_default(),
        score_hint: 0.0,
        raw: serde_json::Value::Null,
    }
}

/// 从大图/小图构造 cover_urls（边长按已知尺寸填）。
fn cover_urls_from(big: Option<&str>, small: Option<&str>) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    if let Some(u) = big {
        out.push((u.to_string(), 600));
    }
    if let Some(u) = small {
        out.push((u.to_string(), 100));
    }
    out
}

// ---------------------------------------------------------------- 健康

/// 连续失败达到阈值后的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthState {
    Healthy,
    /// 熔断中（仍可手动重试）
    Degraded,
}

/// 单源健康。
#[derive(Debug, Clone, Default)]
pub struct Health {
    pub consecutive_failures: u32,
    /// 熔断截止时间
    pub open_until: Option<Instant>,
    pub last_error: Option<String>,
}

/// 连续失败几次后熔断。
pub const FAILURE_THRESHOLD: u32 = 5;

/// 熔断时长随失败次数递增：30s → 5min → 30min。
pub fn backoff_for(failures: u32) -> Duration {
    match failures {
        0..=FAILURE_THRESHOLD => Duration::from_secs(30),
        6..=8 => Duration::from_secs(300),
        _ => Duration::from_secs(1800),
    }
}

// ---------------------------------------------------------------- 注册表

/// 单个源在清单接口/设置页里的状态。
#[derive(Debug, Clone)]
pub struct ProviderStatus {
    pub descriptor: &'static SourceDescriptor,
    pub enabled: bool,
    pub unavailable_reason: Option<String>,
    /// 四态状态（#338）：`enabled` 与 `unavailable_reason` 都由它派生，
    /// 清单与界面据此区分「显式关闭」与「默认关闭」。
    pub state: SourceState,
}

/// 源注册表 + 健康状态。
pub struct SourceRegistry {
    sources: Vec<Box<dyn MetadataSource>>,
    health: HashMap<String, Health>,
}

impl Default for SourceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceRegistry {
    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
            health: HashMap::new(),
        }
    }

    pub fn register(&mut self, src: Box<dyn MetadataSource>) {
        self.health
            .insert(src.descriptor().id.to_string(), Health::default());
        self.sources.push(src);
    }

    /// 运行时更新某源启用状态（#1031 第 3b-2 片：派发前按配置同步）。
    /// 找不到该 id 时静默（不 panic）。
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        for src in &mut self.sources {
            if src.descriptor().id == id {
                src.set_enabled(enabled);
            }
        }
    }

    /// 按注册顺序列出描述符。
    pub fn descriptors(&self) -> Vec<&'static SourceDescriptor> {
        self.sources.iter().map(|s| s.descriptor()).collect()
    }

    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// 记录一次成功：清零失败数、解除熔断。
    pub fn record_success(&mut self, id: &str) {
        let h = self.health.entry(id.to_string()).or_default();
        h.consecutive_failures = 0;
        h.open_until = None;
        h.last_error = None;
    }

    /// 记录一次失败；达到阈值则熔断。
    pub fn record_failure(&mut self, id: &str, err: &str) {
        let h = self.health.entry(id.to_string()).or_default();
        h.consecutive_failures += 1;
        h.last_error = Some(err.to_string());
        if h.consecutive_failures >= FAILURE_THRESHOLD {
            h.open_until = Some(Instant::now() + backoff_for(h.consecutive_failures));
        }
    }

    /// 当前健康状态。
    pub fn health_of(&self, id: &str) -> HealthState {
        match self.health.get(id) {
            Some(h) => match h.open_until {
                Some(until) if Instant::now() < until => HealthState::Degraded,
                _ => HealthState::Healthy,
            },
            None => HealthState::Healthy,
        }
    }

    /// 健康快照（给 API / 设置页）。
    pub fn health_snapshot(&self, id: &str) -> Option<&Health> {
        self.health.get(id)
    }

    /// 逐源状态（给清单接口 / 设置页自省用），顺序与 `descriptors()` 一致。
    ///
    /// `enabled` / `unavailable_reason` 取自适配器的真实实现
    /// （例如没 token 的 Discogs 会报不可用），不是写死的 `true` / `None`。
    pub fn provider_statuses(&self) -> Vec<ProviderStatus> {
        self.sources
            .iter()
            .map(|s| ProviderStatus {
                descriptor: s.descriptor(),
                // enabled / unavailable_reason 走 trait 的默认实现（由 state 派生），
                // 适配器要自定义文案时仍可覆盖——但覆盖后必须让 state 与之一致。
                enabled: s.enabled(),
                unavailable_reason: s.unavailable_reason(),
                state: s.state(),
            })
            .collect()
    }

    /// 多源派发 seam（#1031 第 1 片）：按注册顺序确定性遍历，只派发
    /// 「enabled 且未熔断」的源，调用 `search` 并记录 success/failure/health。
    ///
    /// 被跳过的源：`enabled()` 为 false（disabled / default_off / unconfigured），
    /// 或 `health_of(id) == Degraded`（熔断中）。跳过者不返回、不计入结果。
    ///
    /// 返回每个**已派发**源的 `(source_id, Result)`，顺序 = 注册顺序，
    /// 供调用方聚合与后续片的多源融合（`fuse_candidates`）使用。
    ///
    /// 借用规则：先只读遍历派发（`search(&self)`），遍历结束后再写健康
    /// （`record_success` / `record_failure(&mut self)`），避免不可变/可变
    /// 借用冲突；本 crate `#![forbid(unsafe_code)]`，不使用任何 unsafe。
    pub fn search_all(
        &mut self,
        q: &SearchQuery,
        only: &[&str],
    ) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
        self.search_all_with_context(q, only, None)
    }

    /// 带宿主路径上下文的多源派发（#1031 迭代 9）。
    ///
    /// 与 [`SourceRegistry::search_all`] 相同的确定性派发/健康记录规则，区别是
    /// 把 `ctx` 透传给每个源的 [`MetadataSource::search_with_context`]。文本源
    /// 忽略它；文件源（`nfo`）据此读取曲目同目录侧车，`ctx = None` 时安全返回空。
    /// 既有 `search_all(q, only)` 等价于 `search_all_with_context(q, only, None)`。
    pub fn search_all_with_context(
        &mut self,
        q: &SearchQuery,
        only: &[&str],
        ctx: Option<&SourceContext>,
    ) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
        let mut outcomes: Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> = Vec::new();
        for src in &self.sources {
            let id = src.descriptor().id.to_string();
            // only 非空时只派发指定源（避免重复派发其它源，如 api_match 已单独查 MB）。
            if !only.is_empty() && !only.contains(&id.as_str()) {
                continue;
            }
            if !src.enabled() {
                continue;
            }
            if self.health_of(&id) == HealthState::Degraded {
                continue;
            }
            let r = src.search_with_context(q, ctx);
            outcomes.push((id, r));
        }
        for (id, r) in &outcomes {
            match r {
                Ok(_) => self.record_success(id),
                Err(e) => self.record_failure(id, &e.to_string()),
            }
        }
        outcomes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeClient;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn mb_client(body: &str) -> FakeClient {
        let mut c = FakeClient::new();
        c.responses.insert(
            "https://musicbrainz.org/ws/2/release/?query=release%3A%22Willow%20Lane%22%20AND%20artist%3A%22The%20Lanterns%22&fmt=json".to_string(),
            body.to_string(),
        );
        c
    }

    #[test]
    fn mb_adapter_maps_candidates() {
        // `MusicBrainzSource::search` 走 `retry::run_with_retry_after`（共用进程级 MB 冷却）。
        let _cooldown = crate::retry::test_cooldown_lock();
        let body = r#"{"releases":[{"id":"r-1","title":"Willow Lane","artist-credit":[{"name":"The Lanterns"}],"date":"1969-09-26","track-count":17}]}"#;
        let src = MusicBrainzSource::with_factory(move || Box::new(mb_client(body)));
        let q = SearchQuery {
            title: "Willow Lane".into(),
            artist: Some("The Lanterns".into()),
            ..Default::default()
        };
        let cands = src.search(&q).expect("搜索失败");
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, "musicbrainz");
        assert_eq!(c.external_id, "r-1");
        assert_eq!(c.title.as_deref(), Some("Willow Lane"));
        assert_eq!(c.artist.as_deref(), Some("The Lanterns"));
        assert_eq!(c.year, Some(1969));
        assert_eq!(c.track_count, Some(17));
    }

    /// #86：直接覆盖生产 `MetadataSource::search()`。先用共享构造器把一条
    /// release 响应写进进程级缓存，再让 provider 的工厂返回**不同**响应。
    /// 只有 `search()` 走 `with_client_shared` 才会命中共享缓存拿到 seed 结果；
    /// 若退回 `with_client`（独立缓存），会得到工厂自己的响应，断言即失败。
    #[test]
    fn mb_adapter_search_hits_process_shared_cache() {
        let _cooldown = crate::retry::test_cooldown_lock();
        struct BodyClient {
            body: String,
        }
        impl crate::http::HttpGet for BodyClient {
            fn get(
                &self,
                _url: &str,
                _headers: &[(&str, &str)],
            ) -> Result<String, crate::http::HttpError> {
                Ok(self.body.clone())
            }
        }

        let base = "https://mb-provider-shared.test".to_string();
        let q = crate::musicbrainz::ReleaseQuery {
            title: "SharedBudgetProbe-20261130".into(),
            artist: None,
        };
        let seed_body =
            r#"{"releases":[{"id":"shared-seed","title":"SharedBudgetProbe","track-count":1}]}"#;
        let own_body =
            r#"{"releases":[{"id":"provider-own","title":"SharedBudgetProbe","track-count":1}]}"#;

        // 通过共享构造器把 seed 响应写进进程级缓存（独立 URL，避免与其它测试撞键）。
        let seeder = MusicBrainz::with_client_shared(
            Box::new(BodyClient {
                body: seed_body.to_string(),
            }),
            base.clone(),
            crate::musicbrainz::MB_USER_AGENT.to_string(),
        );
        let seeded = seeder.search_release(&q).expect("seed 查询失败");
        assert_eq!(seeded.len(), 1, "seed 必须成功写入共享缓存");

        // provider 的工厂刻意返回另一份响应：命中共享缓存才会拿到 shared-seed。
        let own_body = own_body.to_string();
        let src = MusicBrainzSource::with_factory(move || {
            Box::new(BodyClient {
                body: own_body.clone(),
            })
        })
        .with_base(base);
        let cands = src
            .search(&SearchQuery {
                title: q.title.clone(),
                ..Default::default()
            })
            .expect("provider search 失败");
        assert_eq!(cands.len(), 1);
        assert_eq!(
            cands[0].external_id, "shared-seed",
            "search() 必须读进程级共享缓存（with_client_shared），不能新建独立缓存"
        );
    }

    #[test]
    fn itunes_adapter_maps_cover_urls() {
        let body = r#"{"resultCount":1,"results":[{
          "collectionId":1440857781,"collectionName":"Willow Lane (Remastered)",
          "artistName":"The Lanterns",
          "artworkUrl100":"https://is1.mzstatic.com/x/100x100bb.jpg",
          "artworkUrl600":"https://is1.mzstatic.com/x/600x600bb.jpg",
          "trackCount":17,"releaseDate":"1969-09-26T07:00:00Z"}]}"#;
        let url =
            "https://itunes.apple.com/search?term=Willow+Lane+The+Lanterns&entity=album&limit=10";
        let url = url.to_string();
        let body = body.to_string();
        let src = ITunesSource::with_factory(move || {
            let mut client = FakeClient::new();
            client.responses.insert(url.clone(), body.clone());
            Box::new(client)
        });
        let q = SearchQuery {
            title: "Willow Lane".into(),
            artist: Some("The Lanterns".into()),
            ..Default::default()
        };
        let cands = src.search(&q).expect("搜索失败");
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, "itunes");
        assert_eq!(c.external_id, "1440857781");
        assert_eq!(c.album.as_deref(), Some("Willow Lane (Remastered)"));
        assert_eq!(c.year, Some(1969));
        assert_eq!(
            c.cover_urls,
            vec![
                ("https://is1.mzstatic.com/x/600x600bb.jpg".to_string(), 600),
                ("https://is1.mzstatic.com/x/100x100bb.jpg".to_string(), 100),
            ],
            "大图在前，小图在后"
        );
    }

    #[test]
    fn registry_lists_descriptors_in_order() {
        let mut reg = SourceRegistry::new();
        assert!(reg.is_empty());
        reg.register(Box::new(MusicBrainzSource::with_factory(|| {
            Box::new(FakeClient::new())
        })));
        reg.register(Box::new(ITunesSource::with_factory(|| {
            Box::new(FakeClient::new())
        })));
        let ids: Vec<&str> = reg.descriptors().iter().map(|d| d.id).collect();
        assert_eq!(ids, vec!["musicbrainz", "itunes"]);
        assert_eq!(reg.len(), 2);
        assert_eq!(reg.descriptors()[0].kind, SourceKind::Metadata);
        assert_eq!(reg.descriptors()[1].rate_per_sec, 0.4);
    }

    /// issue #14：`/api/sources/providers` 的自省必须暴露真实启用状态与不可用原因，
    /// 否则设置页会把没有 token 的源显示成可用（现在 API 端写死 `enabled: true`）。
    #[test]
    fn provider_statuses_expose_real_enabled_and_reason() {
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(MusicBrainzSource::with_factory(|| {
            Box::new(FakeClient::new())
        })));
        reg.register(Box::new(
            DiscogsSource::with_factory(|| Box::new(FakeClient::new())).with_token(None),
        ));
        let statuses = reg.provider_statuses();
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0].descriptor.id, "musicbrainz");
        assert!(statuses[0].enabled, "MB 无需 key，默认启用");
        assert_eq!(statuses[0].unavailable_reason, None);
        assert_eq!(statuses[1].descriptor.id, "discogs");
        assert!(!statuses[1].enabled, "没 token 的 Discogs 必须报不可用");
        assert_eq!(
            statuses[1].unavailable_reason.as_deref(),
            Some("未配置 Discogs token")
        );
    }

    /// issue #103：默认关闭（未配置 key）的源注册后，`provider_statuses()` 必须原样
    /// 保留 `enabled=false` 与精确原因，不能写死 `true` 或把原因丢成 `None`。
    /// 计数器让「关闭后零请求」可被观察（见下方派发测试）。
    static DEFAULT_OFF_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
        id: "fake-default-off",
        name: "Fake Default-Off Source",
        kind: SourceKind::Metadata,
        requires_key: true,
        rate_per_sec: 0.0,
        homepage: "https://example.invalid",
    };

    /// 克隆共享同一个请求计数器：注册进 registry 的那份与实际被派发的那份
    /// 是同一个逻辑源，因此计数能反映「这个源」是否出网。
    #[derive(Clone)]
    struct CountingFake {
        enabled: bool,
        reason: Option<&'static str>,
        calls: Arc<AtomicUsize>,
    }

    impl CountingFake {
        fn new(enabled: bool, reason: Option<&'static str>) -> Self {
            Self {
                enabled,
                reason,
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn sharing_calls(
            enabled: bool,
            reason: Option<&'static str>,
            calls: Arc<AtomicUsize>,
        ) -> Self {
            Self {
                enabled,
                reason,
                calls,
            }
        }
    }

    impl MetadataSource for CountingFake {
        fn descriptor(&self) -> &'static SourceDescriptor {
            &DEFAULT_OFF_DESCRIPTOR
        }

        fn state(&self) -> SourceState {
            if self.enabled {
                SourceState::Enabled
            } else {
                SourceState::DefaultOff
            }
        }

        fn enabled(&self) -> bool {
            self.enabled
        }

        fn unavailable_reason(&self) -> Option<String> {
            self.reason.map(|r| r.to_string())
        }

        fn search(&self, _q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }
    }

    #[test]
    fn provider_statuses_preserve_default_off_and_reason() {
        let mut reg = SourceRegistry::new();
        // 未配置 key：真实 Discogs 适配器（无 token）
        reg.register(Box::new(
            DiscogsSource::with_factory(|| Box::new(FakeClient::new())).with_token(None),
        ));
        // 显式关闭：真实 Discogs 适配器（有 token 但开关被关掉）
        reg.register(Box::new(
            DiscogsSource::with_factory(|| Box::new(FakeClient::new()))
                .with_token(Some("a-real-looking-token".to_string()))
                .with_enabled(false),
        ));
        // 默认关闭（未配置 key）：受控 fake，原因必须逐字保留
        reg.register(Box::new(CountingFake::new(
            false,
            Some("默认关闭（未配置 key）"),
        )));

        let statuses = reg.provider_statuses();
        assert_eq!(statuses.len(), 3);
        assert!(
            statuses.iter().all(|s| !s.enabled),
            "三类状态都不可用，不能写死 enabled=true"
        );
        let reasons: Vec<&str> = statuses
            .iter()
            .map(|s| s.unavailable_reason.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(
            reasons,
            vec![
                "未配置 Discogs token",
                "Discogs 已在设置中关闭",
                "默认关闭（未配置 key）",
            ],
            "三类原因必须互不混淆，且精确文案原样保留"
        );
        assert_eq!(statuses[2].descriptor.id, "fake-default-off");
    }

    /// issue #338（选项 A）：四档状态与各自的原因文案。
    ///
    /// 这一层是清单的**词表**：文案错一句，界面就会替用户说错话
    /// （旧文案把「用户从没动过开关」说成「已在设置中关闭」）。
    #[test]
    fn source_state_four_states_are_distinguishable_with_truthful_reasons() {
        let d = &DISCOGS_DESCRIPTOR;
        // 可用：没有原因。
        assert_eq!(SourceState::Enabled.as_str(), "enabled");
        assert!(SourceState::Enabled.is_enabled());
        assert_eq!(SourceState::Enabled.reason(d), None);

        // 缺凭据：说清缺的是 token。
        assert_eq!(SourceState::Unconfigured.as_str(), "unconfigured");
        assert!(!SourceState::Unconfigured.is_enabled());
        assert_eq!(
            SourceState::Unconfigured.reason(d).as_deref(),
            Some("未配置 Discogs token")
        );

        // 用户显式关掉：说「已在设置中关闭」（这次用户确实做过）。
        assert_eq!(SourceState::Disabled.as_str(), "disabled");
        assert!(!SourceState::Disabled.is_enabled());
        assert_eq!(
            SourceState::Disabled.reason(d).as_deref(),
            Some("Discogs 已在设置中关闭")
        );

        // 从没动过：不能说「已关闭」——那是在编造用户没做过的操作。
        assert_eq!(SourceState::DefaultOff.as_str(), "default_off");
        assert!(!SourceState::DefaultOff.is_enabled());
        assert_eq!(
            SourceState::DefaultOff.reason(d).as_deref(),
            Some("Discogs 默认关闭（可在设置中开启）")
        );

        // 四档两两不同：状态串与原因文案都不能撞车。
        let all = [
            SourceState::Unconfigured,
            SourceState::Disabled,
            SourceState::DefaultOff,
            SourceState::Enabled,
        ];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i].as_str(), all[j].as_str(), "状态串必须两两不同");
                assert_ne!(all[i].reason(d), all[j].reason(d), "原因文案必须两两不同");
            }
        }
    }

    /// issue #338：Discogs 适配器的开关三态 → 四档状态。
    /// 「用户从没动过」与「用户显式关掉」必须落到不同状态。
    #[test]
    fn discogs_adapter_maps_switch_tri_state_to_source_state() {
        let tok = Some("a-real-looking-token".to_string());
        let mk = |token: Option<String>, switch: Option<bool>| {
            DiscogsSource::with_factory(|| Box::new(FakeClient::new()))
                .with_token(token)
                .with_switch(switch)
        };
        // 缺 token：无论开关在哪一档，都是「缺凭据」。
        assert_eq!(mk(None, Some(true)).state(), SourceState::Unconfigured);
        assert_eq!(mk(None, None).state(), SourceState::Unconfigured);
        // 有 token：开关三态 → 三档状态。
        assert_eq!(mk(tok.clone(), Some(true)).state(), SourceState::Enabled);
        assert_eq!(mk(tok.clone(), Some(false)).state(), SourceState::Disabled);
        assert_eq!(mk(tok.clone(), None).state(), SourceState::DefaultOff);
        // 可用性与原因由状态派生，适配器不再各写各的。
        let off = mk(tok.clone(), None);
        assert!(!off.enabled());
        assert_eq!(
            off.unavailable_reason().as_deref(),
            Some("Discogs 默认关闭（可在设置中开启）")
        );
        let on = mk(tok.clone(), Some(true));
        assert!(on.enabled());
        assert_eq!(on.unavailable_reason(), None);
    }

    /// 测试内的派发 seam：只读 `provider_statuses()` 的 enabled 决定要不要 search。
    /// 残留差异：`SourceRegistry` 目前只有状态查询（M1 纯重构，没有 trait-object
    /// 派发方法），所以这里用受控 fake 模拟派发；生产侧的零请求门闩在 mt-server
    /// 的 albumsource / qqsource / config 中，已有各自测试覆盖。
    fn dispatch_if_enabled(status: &ProviderStatus, src: &CountingFake, q: &SearchQuery) {
        if status.enabled {
            let _ = src.search(q);
        }
    }

    #[test]
    fn disabled_fake_issues_zero_requests_and_enabled_fake_increments() {
        let q = SearchQuery {
            title: "probe".into(),
            ..Default::default()
        };
        let calls = Arc::new(AtomicUsize::new(0));

        // 关闭态：清单报 enabled=false → 派发必须 0 请求
        let off = CountingFake::sharing_calls(false, Some("默认关闭（未配置 key）"), calls.clone());
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(off.clone()));
        let status = reg.provider_statuses().remove(0);
        assert!(!status.enabled);
        dispatch_if_enabled(&status, &off, &q);
        assert_eq!(off.calls.load(Ordering::SeqCst), 0, "关闭后 fake 源零请求");

        // 变异检查：同一计数器上把 fake 改成 enabled=true，派发必须真的 +1，
        // 证明上面的 0 不是因为 seam 根本不会出网。
        let on = CountingFake::sharing_calls(true, None, calls.clone());
        let mut reg_on = SourceRegistry::new();
        reg_on.register(Box::new(on.clone()));
        let on_status = reg_on.provider_statuses().remove(0);
        assert!(on_status.enabled);
        dispatch_if_enabled(&on_status, &on, &q);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "开启后必须计数为 1，证明派发 seam 有效"
        );
    }

    /// issue #338（选项 A）：适配器给出**三种**互不相同的不可用形态。
    ///
    /// 这里断言的是**真实适配器**，不是测试自造的 fake：fake 能编出任意文案
    /// （仓库里既有的 `provider_statuses_preserve_default_off_and_reason` 就是
    /// 拿 fake 冒充「默认关闭」的），证明不了生产上真实存在哪些形态。
    ///
    /// 三种形态：
    /// - 没 token → `unconfigured`（「未配置 Discogs token」）；
    /// - 有 token + 用户显式关掉 → `disabled`（「Discogs 已在设置中关闭」）；
    /// - 有 token + 用户**从没动过**开关 → `default_off`（「Discogs 默认关闭（可在设置中开启）」）。
    #[test]
    fn discogs_adapter_distinguishes_three_unavailable_shapes() {
        let status_of = |token: Option<&str>, switch: Option<bool>| {
            let mut reg = SourceRegistry::new();
            reg.register(Box::new(
                DiscogsSource::with_factory(|| Box::new(FakeClient::new()))
                    .with_token(token.map(str::to_string))
                    .with_switch(switch),
            ));
            reg.provider_statuses().remove(0)
        };

        // 未配置 key（开关开着也没 token）。
        let no_key = status_of(None, Some(true));
        assert!(!no_key.enabled, "没 token 必须报不可用");
        assert_eq!(no_key.state, SourceState::Unconfigured);
        assert_eq!(
            no_key.unavailable_reason.as_deref(),
            Some("未配置 Discogs token")
        );

        // 显式关闭（有 token，开关被关掉）。
        let off = status_of(Some("tok-shape-probe"), Some(false));
        assert!(!off.enabled, "开关关掉必须报不可用");
        assert_eq!(off.state, SourceState::Disabled);
        assert_eq!(
            off.unavailable_reason.as_deref(),
            Some("Discogs 已在设置中关闭")
        );

        // 从没动过开关（有 token，开关行从未写过）。
        let never_touched = status_of(Some("tok-shape-probe"), None);
        assert!(!never_touched.enabled, "停在默认位置也不可用");
        assert_eq!(never_touched.state, SourceState::DefaultOff);
        assert_eq!(
            never_touched.unavailable_reason.as_deref(),
            Some("Discogs 默认关闭（可在设置中开启）"),
            "用户从没动过开关，不能说成「已在设置中关闭」"
        );

        // 开关打开且有 token。
        let on = status_of(Some("tok-shape-probe"), Some(true));
        assert!(on.enabled, "开关打开且有 token 必须报可用");
        assert_eq!(on.state, SourceState::Enabled);
        assert_eq!(on.unavailable_reason, None);

        // 三种不可用形态去重后必须仍是三种：清单得给得出第三种文案。
        let mut reasons: Vec<&str> = vec![
            no_key.unavailable_reason.as_deref().unwrap_or(""),
            off.unavailable_reason.as_deref().unwrap_or(""),
            never_touched.unavailable_reason.as_deref().unwrap_or(""),
        ];
        reasons.sort_unstable();
        reasons.dedup();
        assert_eq!(
            reasons,
            vec![
                "Discogs 已在设置中关闭",
                "Discogs 默认关闭（可在设置中开启）",
                "未配置 Discogs token",
            ],
            "三种不可用形态必须互不相同（#338 选项 A）"
        );
    }

    /// 共享同一份 `FakeClient` 的句柄：`FakeClient` 不可克隆，但注册表里那一份
    /// 与实际派发那一份必须是同一个逻辑源，计数器才反映「这个源是否出网」。
    #[derive(Clone)]
    struct SharedFake(Arc<FakeClient>);

    impl crate::http::HttpGet for SharedFake {
        fn get(
            &self,
            url: &str,
            headers: &[(&str, &str)],
        ) -> Result<String, crate::http::HttpError> {
            self.0.get(url, headers)
        }
    }

    /// 造一个 Discogs 查询（artist 留空：URL 里不会多出 `&artist=`）。
    fn discogs_query(title: &str) -> SearchQuery {
        SearchQuery {
            title: title.to_string(),
            artist: None,
            ..Default::default()
        }
    }

    /// issue #103 追加（现状钉住，**不是**期望行为）：Discogs **关闭态在清单上的形状**
    /// （`enabled == false` + 精确原因），以及同一 seam 在开启态**真的会出网且只出 1 次**。
    ///
    /// ⚠️ 本用例**不**断言「关闭后零 HTTP 请求」（评审 R336-B2 的修正）：
    /// `SourceRegistry` 目前只有状态查询（M1 纯重构，没有 trait-object 派发方法），
    /// 本层**没有任何生产门闩**可以观测；在层内造「零请求」只能写成
    /// `if status.enabled { … }` 这种「由测试自己的 if 保证分支不进」的真空断言
    /// ——本用例**曾经**就是这么写的，已删除。
    ///
    /// 真正的「关闭后零请求」证据在 mt-server 侧（骑真实生产门闩
    /// `albumsource::lookup_with`）：`crates/mt-server/src/routes/config.rs` 的
    /// `providers_list_ignores_musicbrainz_switch_while_request_gate_holds_zero_requests`。
    /// 本层反向事实由 `discogs_adapter_does_not_gate_requests_itself` 钉住
    /// （关闭态适配器被直接调用**照样出网**）。
    #[test]
    fn closed_discogs_status_has_exact_manifest_shape() {
        // 本用例只有一个真实探针，但它**必须用独立 query**：进程级 Discogs 缓存按
        // (token 指纹, URL) 共享，同一 URL 的第二次搜索会命中缓存而**不再发请求**，
        // 未来若在同一用例里加探针不换 URL，计数就废了（评审 R336 提示）。
        let mut fake = FakeClient::new();
        fake.responses.insert(
            "https://api.discogs.com/database/search?q=ZeroRequestProbeOn&type=release&per_page=10"
                .to_string(),
            r#"{"results":[{"id":9002,"title":"ZeroRequestProbeOn","year":"2001"}]}"#.to_string(),
        );
        let fake = Arc::new(fake);

        // 注意：外层闭包按引用捕获 `fake`，内层 `move` 闭包拿走的是克隆出来的 Arc，
        // 这样同一个闭包可以反复调用（每次都造一个新的适配器实例）。
        let make = || {
            let shared = fake.clone();
            DiscogsSource::with_factory(move || Box::new(SharedFake(shared.clone())))
                .with_token(Some("tok-zero-request".to_string()))
        };

        // 关闭态：只钉**清单形状**（enabled=false + 精确原因）；本层不做「因此零请求」断言。
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(make().with_enabled(false)));
        let status = reg.provider_statuses().remove(0);
        assert!(!status.enabled, "关闭态必须在清单里报不可用");
        assert_eq!(
            status.unavailable_reason.as_deref(),
            Some("Discogs 已在设置中关闭")
        );
        // 调用方按清单状态短路：enabled=false 就不派发。本层**不**断言「因此零请求」——
        // 那会变成由测试自己的 if 保证的真空断言（评审 R336-B2）；零请求证据在
        // mt-server 侧骑真实门闩的用例里（见上方文档注释）。

        // 对照组：开启态必须恰好发出 1 次 HTTP 请求 —— 证明这条 seam 与计数器**真的可用**
        // （本用例不再用它去反证任何「0」，见上方文档注释）。
        let mut reg_on = SourceRegistry::new();
        reg_on.register(Box::new(make().with_enabled(true)));
        let on_status = reg_on.provider_statuses().remove(0);
        assert!(on_status.enabled, "开启态必须在清单里报可用");
        let hits = make()
            .with_enabled(true)
            .search(&discogs_query("ZeroRequestProbeOn"))
            .expect("开启态搜索应成功");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].external_id, "9002");
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            1,
            "开启态：必须恰好发出 1 次 HTTP 请求（证明这条 seam 与计数器可用；本用例不含「关闭态 0 次」断言）"
        );
    }

    /// issue #103 追加（现状钉住，**不是**期望行为）：
    /// `DiscogsSource::search()` **从不检查** `enabled` / `token`——
    /// 关闭态的适配器被直接调用时**照样真的发出 HTTP GET**。
    ///
    /// 也就是说「关闭后零请求」是**调用方**的契约（调用方必须先读
    /// `provider_statuses()` 的 `enabled`，不可用就不派发），不是适配器自带的闸门。
    /// 这里把这条事实钉死，免得以后误以为「适配器会自己拦」。
    ///
    /// 若将来真把闸门下沉进适配器（属新生产行为），这条用例会变红；
    /// 届时应改写它，而不是悄悄删掉。
    #[test]
    fn discogs_adapter_does_not_gate_requests_itself() {
        let mut fake = FakeClient::new();
        fake.responses.insert(
            "https://api.discogs.com/database/search?q=ZeroRequestProbeDirect&type=release&per_page=10"
                .to_string(),
            r#"{"results":[{"id":9003,"title":"ZeroRequestProbeDirect","year":"2001"}]}"#.to_string(),
        );
        let fake = Arc::new(fake);
        let make = || {
            let shared = fake.clone();
            DiscogsSource::with_factory(move || Box::new(SharedFake(shared.clone())))
                .with_token(Some("tok-direct-probe".to_string()))
        };

        // 清单如实报不可用（调用方据此短路）。
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(make().with_enabled(false)));
        let status = reg.provider_statuses().remove(0);
        assert!(!status.enabled, "关闭态必须在清单里报不可用");

        // 但适配器自己不会拦：直接调用关闭态适配器照样真的出网 1 次。
        let hits = make()
            .with_enabled(false)
            .search(&discogs_query("ZeroRequestProbeDirect"))
            .expect("关闭态适配器被直接调用时仍会真的发请求");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].external_id, "9003");
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            1,
            "现状：适配器不拦请求，关闭态被直接调用时仍会发出 1 次 HTTP 请求"
        );
    }

    #[test]
    fn health_degrades_after_five_failures() {
        let mut reg = SourceRegistry::new();
        for _ in 0..4 {
            reg.record_failure("musicbrainz", "503");
        }
        assert_eq!(reg.health_of("musicbrainz"), HealthState::Healthy);
        reg.record_failure("musicbrainz", "503");
        assert_eq!(reg.health_of("musicbrainz"), HealthState::Degraded);
        let h = reg.health_snapshot("musicbrainz").unwrap();
        assert_eq!(h.consecutive_failures, 5);
        assert_eq!(h.last_error.as_deref(), Some("503"));
        assert!(h.open_until.is_some());
    }

    #[test]
    fn health_backoff_escalates_and_success_resets() {
        let mut reg = SourceRegistry::new();
        for _ in 0..5 {
            reg.record_failure("itunes", "boom");
        }
        let first = reg.health_snapshot("itunes").unwrap().open_until.unwrap();
        // 失败更多 → 熔断更久
        for _ in 0..2 {
            reg.record_failure("itunes", "boom");
        }
        let later = reg.health_snapshot("itunes").unwrap().open_until.unwrap();
        assert!(later > first, "熔断时间应变长");

        // 成功一次即清零
        reg.record_success("itunes");
        assert_eq!(reg.health_of("itunes"), HealthState::Healthy);
        let h = reg.health_snapshot("itunes").unwrap();
        assert_eq!(h.consecutive_failures, 0);
        assert!(h.open_until.is_none());
        assert!(h.last_error.is_none());
    }

    // ---------------------------------------------------------------- 派发 seam（#1031 第 1 片）

    /// 造一个**独立 id** 的静态描述符（测试里多个 probe 需要互不相同的
    /// registry 健康键，不能共用同一个 descriptor）。测试二进制短命，泄漏可接受。
    fn probe_descriptor(id: &str) -> &'static SourceDescriptor {
        Box::leak(Box::new(SourceDescriptor {
            id: Box::leak(id.to_string().into_boxed_str()),
            name: "Probe",
            kind: SourceKind::Metadata,
            requires_key: false,
            rate_per_sec: 0.0,
            homepage: "https://example.invalid",
        }))
    }

    /// 可控 probe：独立 id、可开关、可返回成功/失败，`calls` 共享计数出网次数。
    #[derive(Clone)]
    struct ProbeSource {
        descriptor: &'static SourceDescriptor,
        enabled: bool,
        calls: Arc<AtomicUsize>,
        fail: bool,
    }

    impl ProbeSource {
        fn new(id: &str, enabled: bool, fail: bool, calls: Arc<AtomicUsize>) -> Self {
            Self {
                descriptor: probe_descriptor(id),
                enabled,
                calls,
                fail,
            }
        }
    }

    impl MetadataSource for ProbeSource {
        fn descriptor(&self) -> &'static SourceDescriptor {
            self.descriptor
        }

        fn state(&self) -> SourceState {
            if self.enabled {
                SourceState::Enabled
            } else {
                SourceState::DefaultOff
            }
        }

        fn enabled(&self) -> bool {
            self.enabled
        }

        fn search(&self, _q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(SourceError::Unavailable("probe 故意失败".to_string()));
            }
            Ok(vec![SourceCandidate {
                source_id: self.descriptor.id.to_string(),
                external_id: "probe-1".to_string(),
                title: Some("Probe".to_string()),
                artist: None,
                album: None,
                year: None,
                track_count: None,
                duration_sec: None,
                isrc: None,
                cover_urls: Vec::new(),
                score_hint: 0.0,
                raw: serde_json::Value::Null,
            }])
        }
    }

    /// a. 只派发 enabled 源：disabled/default_off 源零请求。
    #[test]
    fn search_all_dispatches_only_enabled_sources() {
        let mut reg = SourceRegistry::new();
        let enabled_calls = Arc::new(AtomicUsize::new(0));
        let disabled_calls = Arc::new(AtomicUsize::new(0));
        reg.register(Box::new(ProbeSource::new(
            "probe-enabled",
            true,
            false,
            enabled_calls.clone(),
        )));
        reg.register(Box::new(ProbeSource::new(
            "probe-disabled",
            false,
            false,
            disabled_calls.clone(),
        )));

        let q = SearchQuery {
            title: "probe".into(),
            ..Default::default()
        };
        let out = reg.search_all(&q, &[]);
        assert_eq!(
            enabled_calls.load(Ordering::SeqCst),
            1,
            "enabled 源必须被派发"
        );
        assert_eq!(
            disabled_calls.load(Ordering::SeqCst),
            0,
            "disabled 源必须零请求"
        );
        assert_eq!(out.len(), 1, "只有已派发的源进入结果");
        assert_eq!(out[0].0, "probe-enabled");
        assert!(out[0].1.is_ok());
    }

    /// b. 熔断（Degraded）中的源被跳过，其余源仍派发。
    #[test]
    fn search_all_skips_circuit_broken_sources() {
        let mut reg = SourceRegistry::new();
        let broken_calls = Arc::new(AtomicUsize::new(0));
        let healthy_calls = Arc::new(AtomicUsize::new(0));
        reg.register(Box::new(ProbeSource::new(
            "probe-broken",
            true,
            false,
            broken_calls.clone(),
        )));
        reg.register(Box::new(ProbeSource::new(
            "probe-healthy",
            true,
            false,
            healthy_calls.clone(),
        )));

        // 连续 5 次失败把 probe-broken 打到熔断。
        for _ in 0..FAILURE_THRESHOLD {
            reg.record_failure("probe-broken", "boom");
        }
        assert_eq!(reg.health_of("probe-broken"), HealthState::Degraded);

        let q = SearchQuery {
            title: "probe".into(),
            ..Default::default()
        };
        let out = reg.search_all(&q, &[]);
        assert_eq!(
            broken_calls.load(Ordering::SeqCst),
            0,
            "熔断中的源必须被跳过"
        );
        assert_eq!(healthy_calls.load(Ordering::SeqCst), 1, "未熔断的源仍派发");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "probe-healthy");
    }

    /// c. 派发记录健康：成功清零失败数；失败累积到阈值熔断。
    #[test]
    fn search_all_records_success_and_failure() {
        let mut reg = SourceRegistry::new();
        let ok_calls = Arc::new(AtomicUsize::new(0));
        let err_calls = Arc::new(AtomicUsize::new(0));
        reg.register(Box::new(ProbeSource::new(
            "probe-ok",
            true,
            false,
            ok_calls.clone(),
        )));
        reg.register(Box::new(ProbeSource::new(
            "probe-err",
            true,
            true,
            err_calls.clone(),
        )));

        // 先累积 4 次失败（还差 1 次到阈值）。
        for _ in 0..(FAILURE_THRESHOLD - 1) {
            reg.record_failure("probe-err", "prev");
        }

        let q = SearchQuery {
            title: "probe".into(),
            ..Default::default()
        };
        let out = reg.search_all(&q, &[]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().any(|(id, r)| id == "probe-ok" && r.is_ok()));
        assert!(out.iter().any(|(id, r)| id == "probe-err" && r.is_err()));

        // probe-ok 成功 → 失败数清零、健康。
        assert_eq!(reg.health_of("probe-ok"), HealthState::Healthy);
        assert_eq!(
            reg.health_snapshot("probe-ok")
                .unwrap()
                .consecutive_failures,
            0
        );
        assert!(
            reg.health_snapshot("probe-ok")
                .unwrap()
                .last_error
                .is_none()
        );
        // probe-err 第 5 次失败 → 熔断。
        assert_eq!(reg.health_of("probe-err"), HealthState::Degraded);
        assert_eq!(
            reg.health_snapshot("probe-err")
                .unwrap()
                .consecutive_failures,
            FAILURE_THRESHOLD
        );
    }

    /// d. 派发顺序 = 注册顺序（确定性）。
    #[test]
    fn search_all_follows_registration_order() {
        let mut reg = SourceRegistry::new();
        let c1 = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::new(AtomicUsize::new(0));
        reg.register(Box::new(ProbeSource::new("probe-first", true, false, c1)));
        reg.register(Box::new(ProbeSource::new("probe-second", true, false, c2)));

        let q = SearchQuery {
            title: "probe".into(),
            ..Default::default()
        };
        let out = reg.search_all(&q, &[]);
        let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["probe-first", "probe-second"],
            "必须按注册顺序确定性派发"
        );
    }

    // ---------------------------------------------------------------- QQ / 网易云适配器（#1031 第 2 片）

    /// QQ 适配器：假客户端命中后把 TrackHit 映射成统一候选。
    #[test]
    fn qq_adapter_maps_candidates() {
        let body = r#"{"code":0,"data":{"song":{"list":[
            {"songname":"Willow Lane","songmid":"qq-1","albumname":"Willow Lane",
             "interval":223,"pubtime":1969,"singer":[{"name":"The Lanterns"}]}]}}}"#;
        // 唯一 term，避免命中进程级共享缓存。
        let q = SearchQuery {
            title: "QQAdapterProbe".into(),
            artist: Some("ProbeArtist".into()),
            ..Default::default()
        };
        let url = "https://qq.test/soso/fcgi-bin/client_search_cp?w=QQAdapterProbe+ProbeArtist&format=json&n=8&cr=1&t=0";
        let url = url.to_string();
        let body = body.to_string();
        let src = QQSource::with_factory(move || {
            let mut c = FakeClient::new();
            c.responses.insert(url.clone(), body.clone());
            Box::new(c)
        })
        .with_base("https://qq.test".to_string());

        let cands = src.search(&q).expect("搜索失败");
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, "qq");
        assert_eq!(c.external_id, "qq-1");
        assert_eq!(c.title.as_deref(), Some("Willow Lane"));
        assert_eq!(c.artist.as_deref(), Some("The Lanterns"));
        assert_eq!(c.album.as_deref(), Some("Willow Lane"));
        assert_eq!(c.year, Some(1969));
    }

    /// 网易云适配器：假客户端命中后把 NetEaseHit 映射成统一候选。
    #[test]
    fn netease_adapter_maps_candidates() {
        let body = r#"{"result":{"songs":[
            {"name":"星辉长夜","id":1,"duration":302000,
             "artists":[{"name":"Echowave"}],"album":{"name":"时光列车","id":11}}]}}"#;
        let q = SearchQuery {
            title: "NetEaseAdapterProbe".into(),
            artist: Some("ProbeArtist".into()),
            ..Default::default()
        };
        let url = "https://netease.test/api/search/get/web?s=NetEaseAdapterProbe+ProbeArtist&type=1&limit=8";
        let url = url.to_string();
        let body = body.to_string();
        let src = NetEaseSource::with_factory(move || {
            let mut c = FakeClient::new();
            c.responses.insert(url.clone(), body.clone());
            Box::new(c)
        })
        .with_base("https://netease.test".to_string());

        let cands = src.search(&q).expect("搜索失败");
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, "netease");
        assert_eq!(c.external_id, "1");
        assert_eq!(c.title.as_deref(), Some("星辉长夜"));
        assert_eq!(c.artist.as_deref(), Some("Echowave"));
        assert_eq!(c.album.as_deref(), Some("时光列车"));
        assert_eq!(c.year, None, "网易云搜索不返回年份");
    }

    /// 关闭态：适配器如实报 Disabled（供 registry 派发时跳过）。
    #[test]
    fn qq_adapter_disabled_reports_disabled_state() {
        let src = QQSource::with_factory(|| Box::new(FakeClient::new())).with_enabled(false);
        assert_eq!(src.state(), SourceState::Disabled);
        assert!(!src.enabled());
        let on = QQSource::with_factory(|| Box::new(FakeClient::new()));
        assert_eq!(on.state(), SourceState::Enabled);
        assert!(on.enabled());
    }

    /// term 构造与生产 `matcher::search_text_against` 逐字一致。
    #[test]
    fn term_from_query_builds_title_space_artist() {
        let q = SearchQuery {
            title: "麦浪".into(),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        assert_eq!(term_from_query(&q), "麦浪 陆云舟");
        let no_artist = SearchQuery {
            title: "麦浪".into(),
            artist: None,
            ..Default::default()
        };
        assert_eq!(term_from_query(&no_artist), "麦浪");
        let empty_artist = SearchQuery {
            title: "麦浪".into(),
            artist: Some("   ".into()),
            ..Default::default()
        };
        assert_eq!(term_from_query(&empty_artist), "麦浪");
    }

    /// 多艺术家用 ` & ` 连接（与 `matcher::push_hit` 显示约定一致）。
    #[test]
    fn joined_artists_uses_ampersand() {
        assert_eq!(
            joined_artists(&["甲".into(), "乙".into()]),
            Some("甲 & 乙".to_string())
        );
        assert_eq!(joined_artists(&[]), None);
        assert_eq!(joined_artists(&["".into(), "   ".into()]), None);
    }
}
