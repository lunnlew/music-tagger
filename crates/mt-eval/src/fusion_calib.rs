//! 多源融合阈值校准（#1031 第 4 片 / 设计 §3）。
//!
//! 与 `replay.rs` 的专辑级 `score_album + decide` 口径**分开**：这里只跑
//! `mt_sources::fuse::fuse_candidates` —— 逐字段、按 `source_id` 聚合的多源投票。
//! 两者共用同一份夹具结构（`CandidateAlbum` 加可选 `fusion` 字段，serde 向后兼容），
//! 因此不会破坏既有 61 张候选夹具的 schema 与门禁断言。
//!
//! 融合置信度只有三档（见 `mt_sources::fuse`）：
//! - 1.0：≥2 个不同源且全部一致；
//! - 0.8：≥2 源支持胜出值，但存在分歧；
//! - 0.5：单源支持（或两源各一票按优先级决胜）。
//!
//! 每条夹具按「最高建议 confidence」与 `MIN_AUTO` / `MIN_REVIEW` 得到融合建议决策，
//! 与夹具的 `fusion.expected_decision` 对照；同时把 0.80 与 0.85 两档的结果并排输出，
//! 用实测分布回答设计 §3 的问题（而不是凭猜）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mt_sources::fuse::{Current, FusedProposal, fuse_candidates};
use mt_sources::provider::SourceCandidate;

use crate::replay::{CandidateAlbum, ReplayError, load_file};
use crate::thresholds::{MIN_AUTO, MIN_REVIEW};

/// 机器可读的融合校准报告 schema。
pub const SCHEMA: &str = "mt-eval/fusion-calibration/v1";

/// 固定参与对比的候选 MIN_AUTO 档位（设计 §3.2 的问题）。
pub const COMPARE_MIN_AUTO: [f32; 2] = [0.80, 0.85];

/// 融合时拿来比对「值是否真的变了」的当前本地标签。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct FusionCurrent {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
}

impl From<&FusionCurrent> for Current {
    fn from(c: &FusionCurrent) -> Self {
        Self {
            title: c.title.clone(),
            artist: c.artist.clone(),
            album: c.album.clone(),
            year: c.year,
        }
    }
}

/// 夹具里的一条融合期望（向后兼容：老夹具没有 `fusion` 字段）。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct FusionFixture {
    /// 本地清单当前标签（融合时的 `Current`）。
    #[serde(default)]
    pub current: FusionCurrent,
    /// 场景类别：unanimous / majority_split / single_source / low_quality_risk …
    pub scenario: String,
    /// 期望的融合建议决策：auto | review | none。
    pub expected_decision: String,
    /// 人读备注：为什么这条期望是这个决策。
    #[serde(default)]
    pub note: String,
}

/// 把夹具候选转成 `SourceCandidate`（同一份 `source_id` + 逐源 `source_trust`）。
pub fn to_source_candidate(c: &crate::replay::FixtureCandidate) -> SourceCandidate {
    SourceCandidate {
        source_id: c.source_id.clone().unwrap_or_default(),
        external_id: c
            .external_id
            .clone()
            .unwrap_or_else(|| c.release_id.clone()),
        // 专辑级候选的 `title` 就是专辑名（与 `provider::ITunesSource` 的映射一致）。
        title: c.title.clone(),
        artist: c.artist.clone(),
        album: c.title.clone(),
        year: c.year,
        track_count: c.track_count,
        duration_sec: c.tracks.first().map(|t| t.duration_sec),
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: c.source_trust,
        raw: serde_json::Value::Null,
    }
}

fn conf_key(conf: f32) -> String {
    format!("{conf:.1}")
}

/// 建议 confidence → 决策（与 `decide` 共用 MIN_AUTO / MIN_REVIEW 口径）。
pub fn decision_from_confidence(conf: Option<f32>, min_auto: f32) -> &'static str {
    match conf {
        Some(c) if c >= min_auto => "auto",
        Some(c) if c >= MIN_REVIEW => "review",
        _ => "none",
    }
}

/// 一条融合建议的机器可读摘要。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ProposalSummary {
    pub field: String,
    pub value: String,
    pub from: Option<String>,
    pub sources: Vec<String>,
    pub alternatives: Vec<(String, String)>,
    pub confidence: f32,
}

impl From<&FusedProposal> for ProposalSummary {
    fn from(p: &FusedProposal) -> Self {
        Self {
            field: p.field.clone(),
            value: p.value.clone(),
            from: p.from.clone(),
            sources: p.sources.clone(),
            alternatives: p.alternatives.clone(),
            confidence: p.confidence,
        }
    }
}

/// 单条夹具的融合校准结果。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionItem {
    pub id: String,
    pub scenario: String,
    pub expected: String,
    /// 当前 `MIN_AUTO` 下的融合建议决策。
    pub got: String,
    /// 以 0.80 / 0.85 两档分别得到的决策。
    pub got_at_0_80: String,
    pub got_at_0_85: String,
    /// 本条所有建议里的最高 confidence（无建议时为 None）。
    pub max_confidence: Option<f32>,
    /// 本条逐建议 confidence 直方图。
    pub confidence_hist: BTreeMap<String, usize>,
    pub proposals: Vec<ProposalSummary>,
    pub pass: bool,
    /// 危险误配：期望不是 auto，却给出 auto。
    pub dangerous: bool,
}

/// 按场景分组的统计。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ScenarioStats {
    pub total: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub auto_count: usize,
    pub max_confidence_hist: BTreeMap<String, usize>,
}

/// 一个 MIN_AUTO 档位的汇总对比。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ThresholdComparison {
    pub min_auto: f32,
    pub auto: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub missed_auto: usize,
}

/// 整个夹具集的融合置信度分布与阈值对比。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionDistribution {
    pub schema: String,
    pub min_auto: f32,
    pub items: usize,
    /// 全部建议的 confidence 直方图（键 "0.5" / "0.8" / "1.0"）。
    pub proposal_confidence_hist: BTreeMap<String, usize>,
    /// 全部夹具「取最高建议 confidence」后的直方图。
    pub album_max_confidence_hist: BTreeMap<String, usize>,
    pub by_scenario: BTreeMap<String, ScenarioStats>,
    pub auto: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub comparisons: Vec<ThresholdComparison>,
    /// 逐条结果（按 id 升序，与 replay 报告同一确定性口径）。
    pub items_out: Vec<FusionItem>,
}

fn eval_item(album: &CandidateAlbum, min_auto: f32) -> FusionItem {
    let fusion = album.fusion.as_ref().expect("调用方已确认存在 fusion 字段");
    let source_cands: Vec<SourceCandidate> =
        album.candidates.iter().map(to_source_candidate).collect();
    let proposals = fuse_candidates(&source_cands, &Current::from(&fusion.current));
    let max_conf = proposals.iter().map(|p| p.confidence).reduce(f32::max);
    let mut confidence_hist: BTreeMap<String, usize> = BTreeMap::new();
    for p in &proposals {
        *confidence_hist.entry(conf_key(p.confidence)).or_insert(0) += 1;
    }
    let got = decision_from_confidence(max_conf, min_auto);
    let expected = fusion.expected_decision.trim().to_string();
    FusionItem {
        id: album.id.trim().to_string(),
        scenario: fusion.scenario.trim().to_string(),
        pass: got == expected,
        dangerous: got == "auto" && expected != "auto",
        expected,
        got: got.to_string(),
        got_at_0_80: decision_from_confidence(max_conf, COMPARE_MIN_AUTO[0]).to_string(),
        got_at_0_85: decision_from_confidence(max_conf, COMPARE_MIN_AUTO[1]).to_string(),
        max_confidence: max_conf,
        confidence_hist,
        proposals: proposals.iter().map(ProposalSummary::from).collect(),
    }
}

/// 加载融合校准夹具目录：逐条校验 + id 唯一，不要求 8 类硬例齐全。
pub fn load_fusion_dir(dir: &Path) -> Result<Vec<CandidateAlbum>, ReplayError> {
    let entries = std::fs::read_dir(dir).map_err(|source| ReplayError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ReplayError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut albums = Vec::new();
    for path in &paths {
        albums.extend(load_file(path)?);
    }
    let mut ids = BTreeSet::new();
    for album in &albums {
        let id = album.id.trim().to_string();
        if !ids.insert(id.clone()) {
            return Err(ReplayError::Validate(format!("重复 id: {id}")));
        }
        let Some(fusion) = &album.fusion else {
            return Err(ReplayError::Validate(format!(
                "{id}: 融合夹具缺 fusion 字段"
            )));
        };
        if fusion.scenario.trim().is_empty() {
            return Err(ReplayError::Validate(format!("{id}: 融合夹具缺 scenario")));
        }
        if !matches!(fusion.expected_decision.trim(), "auto" | "review" | "none") {
            return Err(ReplayError::Validate(format!(
                "{id}: fusion.expected_decision 非法（{:?}）",
                fusion.expected_decision
            )));
        }
        if album.candidates.iter().any(|c| c.source_id.is_none()) {
            return Err(ReplayError::Validate(format!(
                "{id}: 融合候选必须带 source_id"
            )));
        }
    }
    Ok(albums)
}

/// 汇总融合置信度分布（无任何 `fusion` 字段时返回 None，保持既有 v1 报告不变）。
pub fn summarize(albums: &[CandidateAlbum]) -> Option<FusionDistribution> {
    if !albums.iter().any(|a| a.fusion.is_some()) {
        return None;
    }
    let mut items_out: Vec<FusionItem> = Vec::new();
    let mut proposal_confidence_hist: BTreeMap<String, usize> = BTreeMap::new();
    let mut album_max_confidence_hist: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_scenario: BTreeMap<String, ScenarioStats> = BTreeMap::new();
    for album in albums {
        if album.fusion.is_none() {
            continue;
        }
        let item = eval_item(album, MIN_AUTO);
        for p in &item.proposals {
            *proposal_confidence_hist
                .entry(conf_key(p.confidence))
                .or_insert(0) += 1;
        }
        *album_max_confidence_hist
            .entry(
                item.max_confidence
                    .map(conf_key)
                    .unwrap_or_else(|| "none".into()),
            )
            .or_insert(0) += 1;
        let scenario = by_scenario.entry(item.scenario.clone()).or_default();
        scenario.total += 1;
        if item.pass {
            scenario.pass += 1;
        }
        if item.dangerous {
            scenario.dangerous += 1;
        }
        if item.got == "auto" {
            scenario.auto_count += 1;
        }
        *scenario
            .max_confidence_hist
            .entry(
                item.max_confidence
                    .map(conf_key)
                    .unwrap_or_else(|| "none".into()),
            )
            .or_insert(0) += 1;
        items_out.push(item);
    }
    items_out.sort_by(|a, b| a.id.cmp(&b.id));
    let auto = items_out.iter().filter(|i| i.got == "auto").count();
    let pass = items_out.iter().filter(|i| i.pass).count();
    let dangerous = items_out.iter().filter(|i| i.dangerous).count();
    let comparisons = COMPARE_MIN_AUTO
        .iter()
        .map(|&min_auto| {
            let (auto, pass, dangerous) = items_out
                .iter()
                .map(|i| {
                    let got = decision_from_confidence(i.max_confidence, min_auto);
                    (
                        got == "auto",
                        got == i.expected,
                        got == "auto" && i.expected != "auto",
                    )
                })
                .fold((0, 0, 0), |(a, p, d), (ia, ip, id)| {
                    (
                        a + usize::from(ia),
                        p + usize::from(ip),
                        d + usize::from(id),
                    )
                });
            ThresholdComparison {
                min_auto,
                auto,
                pass,
                dangerous,
                missed_auto: items_out
                    .iter()
                    .filter(|i| {
                        i.expected == "auto"
                            && decision_from_confidence(i.max_confidence, min_auto) != "auto"
                    })
                    .count(),
            }
        })
        .collect();
    Some(FusionDistribution {
        schema: SCHEMA.to_string(),
        min_auto: MIN_AUTO,
        items: items_out.len(),
        proposal_confidence_hist,
        album_max_confidence_hist,
        by_scenario,
        auto,
        pass,
        dangerous,
        comparisons,
        items_out,
    })
}

/// 融合校准报告的**结构**判定：夹具非空、每条都给出建议摘要即可通过。
///
/// 这里刻意**不**把 `dangerous`/`pass` 当作阻断条件：#1031 的实测结论是「0.80 档有
/// 2 条低质源误配、0.85 档会回归既有 replay-gate」，二者都是需要人看见的数据，
/// 而不是让校准 CLI 自己变红。危险误配与 expected 偏差在 JSON/人读报告与 CLI 输出里
/// 如实展示，供阈值决策使用。
pub fn fusion_verdict(dist: &FusionDistribution) -> crate::replay::GateVerdict {
    let mut reasons = Vec::new();
    if dist.items == 0 {
        reasons.push("融合校准夹具为空".to_string());
    }
    if dist.items_out.iter().any(|i| i.max_confidence.is_none()) {
        reasons.push("存在未产出任何融合建议的夹具（请检查 current 与候选字段）".to_string());
    }
    crate::replay::GateVerdict {
        passed: reasons.is_empty(),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fusion_album(
        id: &str,
        scenario: &str,
        expected: &str,
        sources: &[(&str, f32, &str)],
    ) -> CandidateAlbum {
        let candidates: Vec<crate::replay::FixtureCandidate> = sources
            .iter()
            .map(|(sid, trust, artist)| {
                serde_json::from_value::<crate::replay::FixtureCandidate>(serde_json::json!({
                    "release_id": format!("{sid}-{id}"),
                    "source_id": sid,
                    "external_id": format!("ext-{sid}"),
                    "title": "U87",
                    "artist": artist,
                    "year": 2005,
                    "track_count": 2,
                    "source_trust": trust,
                    "tracks": [{"title":"浮夸","duration_sec":285,"track_no":1}]
                }))
                .expect("candidate json")
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": id,
            "hard_case": "script_variant",
            "note": "融合校准探针",
            "artist": "陈奕迅",
            "album": "U87",
            "year": 2005,
            "tracks": [{"title":"浮夸","duration_sec":285,"track_no":1}],
            "candidates": candidates,
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": scenario,
                "expected_decision": expected,
                "current": {"album": "U87", "artist": "旧歌手", "title": "U87", "year": 2005}
            }
        }))
        .expect("album json")
    }

    #[test]
    fn confidence_buckets_match_fuse_candidates_rules() {
        let unanimous = fusion_album(
            "f-unanimous",
            "unanimous",
            "auto",
            &[("musicbrainz", 0.9, "陈奕迅"), ("discogs", 0.9, "陈奕迅")],
        );
        let majority = fusion_album(
            "f-majority",
            "majority_split",
            "auto",
            &[
                ("musicbrainz", 0.9, "陈奕迅"),
                ("discogs", 0.9, "陈奕迅"),
                ("netease", 0.6, "群星"),
            ],
        );
        let single = fusion_album(
            "f-single",
            "single_source",
            "review",
            &[("itunes", 0.8, "陈奕迅")],
        );
        let dist = summarize(&[unanimous, majority, single]).expect("应有融合分布");
        assert_eq!(dist.items, 3);
        let by_id: BTreeMap<_, _> = dist.items_out.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(by_id["f-unanimous"].max_confidence, Some(1.0));
        assert_eq!(by_id["f-majority"].max_confidence, Some(0.8));
        assert_eq!(by_id["f-single"].max_confidence, Some(0.5));
        assert_eq!(dist.album_max_confidence_hist.get("1.0"), Some(&1));
        assert_eq!(dist.album_max_confidence_hist.get("0.8"), Some(&1));
        assert_eq!(dist.album_max_confidence_hist.get("0.5"), Some(&1));
    }

    #[test]
    fn legacy_albums_without_fusion_leave_report_field_none() {
        let album = fusion_album(
            "f-legacy",
            "single_source",
            "review",
            &[("itunes", 0.8, "陈奕迅")],
        );
        let mut legacy = album;
        legacy.fusion = None;
        assert!(summarize(std::slice::from_ref(&legacy)).is_none());
    }

    fn fusion_fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/fusion/v1")
    }

    #[test]
    fn shipped_fusion_fixtures_cover_four_scenarios_and_confidence_buckets() {
        let albums = load_fusion_dir(&fusion_fixture_dir()).expect("融合夹具应可加载");
        assert_eq!(albums.len(), 8, "应有 8 张融合校准夹具");
        let dist = summarize(&albums).expect("应有融合分布");
        assert_eq!(dist.items, 8);
        assert_eq!(dist.by_scenario.len(), 4);
        assert!(
            dist.album_max_confidence_hist
                .get("1.0")
                .is_some_and(|n| *n >= 2),
            "至少 2 张完全一致（1.0）夹具：{:?}",
            dist.album_max_confidence_hist
        );
        assert!(
            dist.album_max_confidence_hist
                .get("0.8")
                .is_some_and(|n| *n >= 4),
            "至少 4 张 0.8 分歧/误配夹具：{:?}",
            dist.album_max_confidence_hist
        );
        assert!(
            dist.album_max_confidence_hist
                .get("0.5")
                .is_some_and(|n| *n >= 2),
            "至少 2 张单源（0.5）夹具：{:?}",
            dist.album_max_confidence_hist
        );
        // 0.80 档放过低质源误配，0.85 档拦住；由真实夹具钉住这一实测差异。
        let c80 = dist
            .comparisons
            .iter()
            .find(|c| c.min_auto == 0.80)
            .expect("0.80 档");
        let c85 = dist
            .comparisons
            .iter()
            .find(|c| c.min_auto == 0.85)
            .expect("0.85 档");
        assert!(c80.dangerous > 0, "0.80 档应测出低质源误配");
        assert_eq!(c85.dangerous, 0, "0.85 档应拦住全部低质源误配");
        assert_eq!(
            dist.dangerous,
            if dist.min_auto == 0.80 {
                c80.dangerous
            } else {
                c85.dangerous
            },
            "当前 MIN_AUTO 的危险误配数应与对应档位一致"
        );
    }
}
