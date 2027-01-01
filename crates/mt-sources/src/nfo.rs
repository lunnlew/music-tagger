//! 本地源：`album.nfo`（Kodi/Emby）与 `.mt.json`（我方无损格式，回灌时 source_trust=1.0）。

use std::path::Path;

use mt_core::TagSet;
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::SourceError;
use crate::provider::{
    MetadataSource, SearchQuery, SourceCandidate, SourceContext, SourceDescriptor, SourceKind,
    SourceState,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumNfo {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub genre: Option<String>,
}

impl AlbumNfo {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.artist.is_none() && self.year.is_none() && self.genre.is_none()
    }
}

/// 解析 album.nfo（只取 album 层常用字段，未知标签忽略）。
pub fn parse_nfo(xml: &str) -> Result<AlbumNfo, SourceError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut cur = String::new();
    let mut out = AlbumNfo::default();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name: &str = qname.as_ref();
                cur = name.to_lowercase();
            }
            Ok(Event::Text(t)) => {
                let raw: &str = t.as_ref();
                let text = quick_xml::escape::unescape(raw)
                    .map_err(|e| SourceError::Xml(e.to_string()))?;
                let v = text.trim();
                if v.is_empty() {
                    continue;
                }
                match cur.as_str() {
                    "title" => out.title = Some(v.to_string()),
                    "artist" => out.artist = Some(v.to_string()),
                    "year" => out.year = v.parse().ok(),
                    "genre" => out.genre = Some(v.to_string()),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => cur.clear(),
            Ok(Event::Eof) => break,
            Err(e) => return Err(SourceError::Xml(e.to_string())),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// 从磁盘读取 album.nfo。
pub fn read_nfo(path: impl AsRef<Path>) -> Result<AlbumNfo, SourceError> {
    let xml = std::fs::read_to_string(path).map_err(SourceError::Io)?;
    parse_nfo(&xml)
}

/// `.mt.json`：我们自己的无损导出，直接反序列化成 TagSet。
pub fn parse_mt_json(json: &str) -> Result<TagSet, SourceError> {
    serde_json::from_str(json).map_err(SourceError::Json)
}

pub fn read_mt_json(path: impl AsRef<Path>) -> Result<TagSet, SourceError> {
    let s = std::fs::read_to_string(path).map_err(SourceError::Io)?;
    parse_mt_json(&s)
}

/// sidecar 的可信度（§6.5）：.mt.json 最高，nfo 次之。
///
/// 与共享信任表 `mt_sources::trust::source_trust` 同值（`mt.json` 1.0 / `nfo` 0.95），
/// 打分路径与融合信任校准共用同一口径；一致性由 `trust.rs` 的单测守卫。
pub const TRUST_MT_JSON: f32 = 1.0;
pub const TRUST_NFO: f32 = 0.95;

/// 本地侧车源的注册 id（开关/清单/派发用的统一 id，对应 `/api/sources` 的 `nfo` 行）。
///
/// 候选的 `source_id` 更细：`.mt.json` 命中记 `mt.json`、`album.nfo` 命中记 `nfo`
/// （与融合信任表 `mt_sources::trust::source_trust` 的键一致）。
pub const NFO_SOURCE_ID: &str = "nfo";
/// `.mt.json` 候选的 `source_id`。
pub const MT_JSON_SOURCE_ID: &str = "mt.json";

/// 本地侧车文件源的描述符（#1031 迭代 9）。
///
/// id 用统一的 `nfo`（与配置开关 `config::source_enabled(conn, "nfo")` 同名），
/// 一个文件源统一产出 `.mt.json` / `album.nfo` 两种候选，避免同一开关下注册
/// 两个无法分别配置的源。
pub const NFO_DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    id: NFO_SOURCE_ID,
    name: "本地 NFO / mt.json",
    kind: SourceKind::Metadata,
    requires_key: false,
    rate_per_sec: 0.0,
    homepage: "",
};

/// 本地 NFO / `.mt.json` 文件源：注册进 [`crate::SourceRegistry`]，由宿主经
/// [`SourceContext`] 注入曲目路径后派发。
///
/// 语义（与既有 `mt-server::nfosource` 一致）：
/// - 没有路径上下文（`search_with_context` 收到 `None`）→ 返回空候选、不报错；
/// - 有上下文：先看同目录曲目级 `<stem>.mt.json`，再回退 `.mt.json`；
///   命中 `source_id = "mt.json"`；否则看 `album.nfo`，命中 `source_id = "nfo"`；
/// - `album.nfo` 只有专辑级字段：`title = None`、`album = nfo.title`；
/// - 开关由宿主按 `config::source_enabled(conn, "nfo")` 同步（[`set_enabled`]）。
///
/// 文件读取失败（损坏的 XML/JSON）按「没命中」跳过，不让一个坏文件把源熔断。
pub struct NfoSource {
    enabled: bool,
}

impl NfoSource {
    pub fn new() -> Self {
        Self { enabled: true }
    }

    /// 注入宿主从配置读到的启用状态（默认启用）。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Default for NfoSource {
    fn default() -> Self {
        Self::new()
    }
}

impl MetadataSource for NfoSource {
    fn descriptor(&self) -> &'static SourceDescriptor {
        &NFO_DESCRIPTOR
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

    /// 纯文本查询对文件源没有意义：无路径上下文时不命中也不报错。
    fn search(&self, _q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
        Ok(Vec::new())
    }

    fn search_with_context(
        &self,
        _q: &SearchQuery,
        ctx: Option<&SourceContext>,
    ) -> Result<Vec<SourceCandidate>, SourceError> {
        let Some(ctx) = ctx else {
            return Ok(Vec::new());
        };
        let Some(dir) = ctx.track_dir() else {
            return Ok(Vec::new());
        };
        let stem = ctx.track_stem().unwrap_or("");

        // .mt.json 是本项目自己的无损格式，优先于 album.nfo。
        let track_json = dir.join(format!("{stem}.mt.json"));
        let json_path = if track_json.is_file() {
            track_json
        } else {
            dir.join(".mt.json")
        };
        if json_path.is_file()
            && let Ok(tags) = read_mt_json(&json_path)
        {
            return Ok(vec![candidate_from_mt_json(&tags)]);
        }

        let nfo_path = dir.join("album.nfo");
        if nfo_path.is_file()
            && let Ok(nfo) = read_nfo(&nfo_path)
        {
            return Ok(vec![candidate_from_nfo(&nfo)]);
        }

        Ok(Vec::new())
    }
}

/// `.mt.json` TagSet → 统一候选（`source_id = "mt.json"`）。
///
/// `raw` 里带 `track_no`（`SourceCandidate` 没有曲序字段，宿主的既有侧车
/// 召回仍需要它）。
fn candidate_from_mt_json(tags: &TagSet) -> SourceCandidate {
    SourceCandidate {
        source_id: MT_JSON_SOURCE_ID.to_string(),
        external_id: MT_JSON_SOURCE_ID.to_string(),
        title: tags.title.clone(),
        artist: tags.artist.clone(),
        album: tags.album.clone(),
        year: tags.year,
        track_count: None,
        duration_sec: None,
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: 0.0,
        raw: serde_json::json!({ "track_no": tags.track_no }),
    }
}

/// `album.nfo` → 统一候选（`source_id = "nfo"`）。
///
/// `album.nfo` 没有曲目标题，也不提供曲序/时长：`title = None`，
/// 专辑名放在 `album`（与既有侧车召回把 `nfo.title` 当专辑字段一致）。
fn candidate_from_nfo(nfo: &AlbumNfo) -> SourceCandidate {
    SourceCandidate {
        source_id: NFO_SOURCE_ID.to_string(),
        external_id: "album.nfo".to_string(),
        title: None,
        artist: nfo.artist.clone(),
        album: nfo.title.clone(),
        year: nfo.year,
        track_count: None,
        duration_sec: None,
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: 0.0,
        raw: serde_json::json!({ "genre": nfo.genre }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kodi_style_nfo() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<album>
  <title>晨雾岭</title>
  <artist>陆云舟</artist>
  <year>2003</year>
  <genre>Pop</genre>
  <review>ignored</review>
</album>"#;
        let nfo = parse_nfo(xml).unwrap();
        assert_eq!(nfo.title.as_deref(), Some("晨雾岭"));
        assert_eq!(nfo.artist.as_deref(), Some("陆云舟"));
        assert_eq!(nfo.year, Some(2003));
        assert_eq!(nfo.genre.as_deref(), Some("Pop"));
    }

    #[test]
    fn tolerates_missing_fields_and_empty_doc() {
        let nfo = parse_nfo("<album></album>").unwrap();
        assert!(nfo.is_empty());
        assert!(parse_nfo("not xml").is_ok(), "非 XML 文本不应 panic");
    }

    #[test]
    fn parses_mt_json_roundtrip() {
        let tags = TagSet {
            title: Some("晚风".into()),
            track_no: Some(3),
            ..Default::default()
        };
        let json = serde_json::to_string(&tags).unwrap();
        let back = parse_mt_json(&json).unwrap();
        assert_eq!(back, tags);
    }

    #[test]
    fn invalid_json_is_error() {
        assert!(matches!(parse_mt_json("{"), Err(SourceError::Json(_))));
    }

    // ---------------------------------------------------------------- 文件源（#1031 迭代 9）

    use crate::provider::{
        HealthState, MetadataSource, QQ_DESCRIPTOR, SourceRegistry, SourceState,
    };

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mt-nfo-source-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 无路径上下文时本地文件源安全跳过：不命中、不报错、不使源熔断。
    #[test]
    fn nfo_source_without_context_is_safe_noop() {
        let src = NfoSource::default();
        let q = SearchQuery {
            title: "占位曲目".into(),
            ..Default::default()
        };
        assert!(src.search(&q).unwrap().is_empty(), "文本 search 不命中");
        assert!(
            src.search_with_context(&q, None).unwrap().is_empty(),
            "无上下文时不命中"
        );

        let mut reg = SourceRegistry::new();
        reg.register(Box::new(NfoSource::default()));
        let out = reg.search_all_with_context(&q, &[], None);
        assert_eq!(out.len(), 1, "源仍被派发，但安全返回空");
        assert_eq!(out[0].0, NFO_SOURCE_ID);
        assert!(
            out[0].1.as_ref().expect("无上下文不应报错").is_empty(),
            "无上下文时零候选"
        );
        assert_eq!(reg.health_of(NFO_SOURCE_ID), HealthState::Healthy);
    }

    /// 有上下文时从同目录读侧车：曲目级 `<stem>.mt.json` 优先，其次 `.mt.json`，
    /// 再回退 `album.nfo`；候选 `source_id` 用既有命名 `mt.json` / `nfo`。
    #[test]
    fn nfo_source_reads_same_dir_mt_json_then_album_nfo() {
        // 1) 曲目级 `<stem>.mt.json` 优先于专辑级 `.mt.json` 与 album.nfo。
        let dir = temp_dir("mt-json");
        std::fs::write(
            dir.join("占位曲目.mt.json"),
            serde_json::json!({
                "title": "占位曲目",
                "artist": "占位歌手",
                "album": "占位专辑",
                "year": 2003,
                "track_no": 3,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({ "title": "专辑级占位曲目" }).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("album.nfo"),
            "<album><title>占位专辑 NFO</title><artist>占位歌手</artist><year>2004</year></album>",
        )
        .unwrap();
        let file = dir.join("占位曲目.flac");
        let ctx = SourceContext::from_track_file(&file);
        assert_eq!(ctx.track_dir(), Some(dir.as_path()));
        assert_eq!(ctx.track_stem(), Some("占位曲目"));
        let q = SearchQuery::default();
        let src = NfoSource::default();
        let cands = src.search_with_context(&q, Some(&ctx)).unwrap();
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, MT_JSON_SOURCE_ID);
        assert_eq!(c.title.as_deref(), Some("占位曲目"));
        assert_eq!(c.artist.as_deref(), Some("占位歌手"));
        assert_eq!(c.album.as_deref(), Some("占位专辑"));
        assert_eq!(c.year, Some(2003));
        assert_eq!(
            c.raw.get("track_no").and_then(|v| v.as_u64()),
            Some(3),
            "track_no 经 raw 带出"
        );
        let _ = std::fs::remove_dir_all(&dir);

        // 2) 无曲目级 json 时回退专辑级 `.mt.json`。
        let dir = temp_dir("album-json");
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({ "title": "占位曲目二", "artist": "占位歌手" }).to_string(),
        )
        .unwrap();
        let ctx = SourceContext::from_track_file(dir.join("占位曲目二.flac"));
        let cands = src.search_with_context(&q, Some(&ctx)).unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source_id, MT_JSON_SOURCE_ID);
        assert_eq!(cands[0].title.as_deref(), Some("占位曲目二"));
        let _ = std::fs::remove_dir_all(&dir);

        // 3) 只有 album.nfo：title 未知（None），专辑名放 album。
        let dir = temp_dir("nfo-only");
        std::fs::write(
            dir.join("album.nfo"),
            "<album><title>占位专辑 NFO</title><artist>占位歌手</artist><year>2004</year></album>",
        )
        .unwrap();
        let ctx = SourceContext::from_track_file(dir.join("占位曲目三.flac"));
        let cands = src.search_with_context(&q, Some(&ctx)).unwrap();
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.source_id, NFO_SOURCE_ID);
        assert_eq!(c.title, None, "album.nfo 没有曲目标题");
        assert_eq!(c.album.as_deref(), Some("占位专辑 NFO"));
        assert_eq!(c.artist.as_deref(), Some("占位歌手"));
        assert_eq!(c.year, Some(2004));
        let _ = std::fs::remove_dir_all(&dir);

        // 4) 目录里没有侧车（或上下文指向别处）：不命中也不报错。
        let dir = temp_dir("empty");
        let ctx = SourceContext::from_track_file(dir.join("占位曲目四.flac"));
        assert!(src.search_with_context(&q, Some(&ctx)).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 本地文件源可被开关关闭（供 registry 配置同步使用）。
    #[test]
    fn nfo_source_reports_enabled_state() {
        let on = NfoSource::default();
        assert_eq!(on.state(), SourceState::Enabled);
        let off = NfoSource::default().with_enabled(false);
        assert_eq!(off.state(), SourceState::Disabled);
        let mut src = NfoSource::default();
        src.set_enabled(false);
        assert!(!src.enabled());
    }

    /// 假文本源：返回与本地侧车同值的候选，用于验证多源融合与信任校准。
    struct FakeTextSource {
        enabled: bool,
    }

    impl MetadataSource for FakeTextSource {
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

        fn search(&self, _q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError> {
            Ok(vec![SourceCandidate {
                source_id: "qq".to_string(),
                external_id: "qq-占位".to_string(),
                title: Some("占位曲目".to_string()),
                artist: Some("占位歌手".to_string()),
                album: Some("占位专辑".to_string()),
                year: Some(2003),
                track_count: None,
                duration_sec: Some(269),
                isrc: None,
                cover_urls: Vec::new(),
                score_hint: 0.0,
                raw: serde_json::Value::Null,
            }])
        }
    }

    /// 有上下文时本地侧车候选进入 `search_all` 并通过 `fuse_candidates` 与文本源
    /// 融合；同值时按共享信任表（`mt.json` 1.0 / `nfo` 0.95 > 0.85 下限）校准为 auto。
    #[test]
    fn local_sidecar_enters_search_all_and_fuses_agreeing_with_text_source() {
        use crate::fuse::{Current, fuse_candidates};
        use crate::trust::calibrate_proposal;

        let dir = temp_dir("fusion");
        std::fs::write(
            dir.join("占位曲目.mt.json"),
            serde_json::json!({
                "title": "占位曲目",
                "artist": "占位歌手",
                "album": "占位专辑",
                "year": 2003,
            })
            .to_string(),
        )
        .unwrap();
        let ctx = SourceContext::from_track_file(dir.join("占位曲目.flac"));
        let q = SearchQuery {
            title: "占位曲目".into(),
            ..Default::default()
        };

        let mut reg = SourceRegistry::new();
        reg.register(Box::new(NfoSource::default()));
        reg.register(Box::new(FakeTextSource { enabled: true }));
        let out = reg.search_all_with_context(&q, &[], Some(&ctx));
        let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec![NFO_SOURCE_ID, "qq"], "按注册顺序派发");

        let cands: Vec<SourceCandidate> = out
            .into_iter()
            .flat_map(|(_, r)| r.expect("本地源不应报错"))
            .collect();
        assert_eq!(cands.len(), 2);
        assert!(cands.iter().any(|c| c.source_id == MT_JSON_SOURCE_ID));
        assert!(cands.iter().any(|c| c.source_id == "qq"));

        let fused = fuse_candidates(&cands, &Current::default());
        for field in ["title", "artist", "album", "year"] {
            let p = fused
                .iter()
                .find(|p| p.field == field)
                .unwrap_or_else(|| panic!("缺少融合字段 {field}: {fused:?}"));
            assert_eq!(p.confidence, 1.0, "本地侧车 + 文本源同值应满信心：{field}");
            assert!(
                p.sources.contains(&MT_JSON_SOURCE_ID.to_string())
                    && p.sources.contains(&"qq".to_string()),
                "融合证据保留本地源与文本源：{field} sources={:?}",
                p.sources
            );
            let cal = calibrate_proposal(p);
            assert_eq!(
                cal.winner_trust,
                Some(1.0),
                "mt.json 信任 1.0（共享信任表）"
            );
            assert_eq!(
                cal.decision, "auto",
                "胜出信任 1.0 ≥ 0.85、support 2、无冲突：{field} → auto"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `album.nfo` 与文本源同值时：有本地高信任源支持的字段（artist/album/year）
    /// 校准为 auto；标题只有文本源单票（0.55 < 0.85）仍为 review —— 保守口径不放宽。
    #[test]
    fn album_nfo_fusion_promotes_shared_fields_but_title_stays_review() {
        use crate::fuse::{Current, fuse_candidates};
        use crate::trust::{calibrate_proposal, conservative_fusion_decision};

        let dir = temp_dir("nfo-fusion");
        std::fs::write(
            dir.join("album.nfo"),
            "<album><title>占位专辑</title><artist>占位歌手</artist><year>2003</year></album>",
        )
        .unwrap();
        let ctx = SourceContext::from_track_file(dir.join("占位曲目.flac"));
        let q = SearchQuery::default();
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(NfoSource::default()));
        reg.register(Box::new(FakeTextSource { enabled: true }));
        let out = reg.search_all_with_context(&q, &[], Some(&ctx));
        let cands: Vec<SourceCandidate> = out
            .into_iter()
            .flat_map(|(_, r)| r.expect("本地源不应报错"))
            .collect();
        assert!(cands.iter().any(|c| c.source_id == NFO_SOURCE_ID));

        let fused = fuse_candidates(&cands, &Current::default());
        let artist = fused.iter().find(|p| p.field == "artist").unwrap();
        assert_eq!(artist.confidence, 1.0);
        let cal = calibrate_proposal(artist);
        assert_eq!(cal.winner_trust, Some(0.95), "nfo 共享信任表 0.95");
        assert_eq!(cal.decision, "auto");

        let title = fused.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(
            title.sources,
            vec!["qq".to_string()],
            "album.nfo 不提供标题票"
        );
        assert_eq!(calibrate_proposal(title).decision, "review");
        assert_eq!(
            conservative_fusion_decision(&fused),
            "review",
            "只要有一项 review 整条保守聚合为 review"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 源被关闭（`set_enabled(false)`）时 registry 不派发本地源；重新开启后恢复。
    #[test]
    fn disabled_local_sidecar_is_not_dispatched() {
        let dir = temp_dir("disabled");
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({ "title": "占位曲目" }).to_string(),
        )
        .unwrap();
        let ctx = SourceContext::from_track_file(dir.join("占位曲目.flac"));
        let mut reg = SourceRegistry::new();
        reg.register(Box::new(NfoSource::default().with_enabled(false)));
        let out = reg.search_all_with_context(&SearchQuery::default(), &[], Some(&ctx));
        assert!(out.is_empty(), "关闭态不得派发");

        reg.set_enabled(NFO_SOURCE_ID, true);
        let out = reg.search_all_with_context(&SearchQuery::default(), &[], Some(&ctx));
        assert_eq!(out.len(), 1, "开启后恢复派发");
        assert_eq!(out[0].1.as_ref().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
