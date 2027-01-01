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
//! ## 校准口径（#1031 第 4 片后半）
//!
//! 前半（PR #1100）的实测结论是：只看 confidence 时 0.8 档分不清「高质源 2:1 真配对」
//! 与「低质源 2:1 误配」，抬 `MIN_AUTO` 到 0.85 又会回归既有 replay-gate。因此这里
//! 在 confidence 之上引入**信任校准**（阈值全部来自 [`crate::thresholds`]）：
//!
//! 一条建议「可自动采纳」当且仅当：
//! 1. `confidence >= MIN_AUTO`（0.80）；
//! 2. 胜出值至少被 [`FUSION_MIN_SUPPORT`]（2）个不同源支持（多源同值加成）；
//! 3. 胜出源里最高 `source_trust` ≥ [`FUSION_MIN_WINNER_TRUST`]（0.85）；
//! 4. 没有信任冲突：`alternatives` 里反对源的最高 `source_trust` **不大于**胜出源最高值。
//!
//! 不满足 auto 时：`confidence >= MIN_REVIEW` → review，否则 none。
//! 一条夹具的决策 = 各建议里**最保守**的那个（任一建议只能 review → 整条 review；
//! 无建议 → none）。保守聚合保证「自动采纳的字段都是可信源多源支持的」。
//!
//! 每条夹具按 id 走 [`crate::golden::is_holdout_id`] 划分 train / holdout；
//! 门禁只阻断 train（与候选级 replay 同一口径），holdout 只报告。
//!
//! 已知边界（记入 README / PR）：
//! - `FusedProposal::alternatives` 只记录每个落选值组的**首个来源**（按夹具候选
//!   输入顺序），同组其它来源的 trust 看不到。夹具候选应把 trust 最高的反对源放在
//!   该组最前；要彻底消除这个边界需要改 `mt_sources::fuse`（生产共享实现）。
//! - 决策规则与阈值已迁到共享模块 [`mt_sources::trust`]（迭代 8），评估侧与生产侧
//!   （`/api/match` 融合视图、后台刮削自动采纳）共用同一份实现；本模块只保留夹具加载、
//!   统计、门禁判定与评估侧的证据字段。生产侧 `fuse_candidates` 的 confidence 仍是
//!   纯票数（信任校准通过 `calibrated_decision` 单独约束自动采纳，不改变 confidence）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mt_sources::fuse::{ConfidenceTier, Current, FusedProposal, confidence_tier, fuse_candidates};
use mt_sources::provider::SourceCandidate;
use mt_sources::trust::{normalize_trust, trust_lookup};

use crate::replay::{CandidateAlbum, GateVerdict, ReplayError, load_file};
use crate::thresholds::{
    FUSION_MAX_CONFLICT_MISADOPT, FUSION_MIN_SUPPORT, FUSION_MIN_TIER_AGREEMENT,
    FUSION_MIN_WINNER_TRUST, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW,
};

pub use mt_sources::trust::{calibrated_proposal_decision, conservative_item_decision};

/// 机器可读的融合校准报告 schema。
pub const SCHEMA: &str = "mt-eval/fusion-calibration/v1";

/// 固定参与对比的候选 MIN_AUTO 档位（设计 §3.2 的问题；旧口径对照，非门禁）。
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

/// `source_id → source_trust` 映射（同一源多候选取最大 trust；缺 `source_id` 的候选忽略）。
fn trust_map(album: &CandidateAlbum) -> BTreeMap<&str, f32> {
    let mut map: BTreeMap<&str, f32> = BTreeMap::new();
    for c in &album.candidates {
        let Some(sid) = c.source_id.as_deref().map(str::trim) else {
            continue;
        };
        if sid.is_empty() {
            continue;
        }
        let trust = normalize_trust(c.source_trust);
        map.entry(sid)
            .and_modify(|t| {
                if trust > *t {
                    *t = trust;
                }
            })
            .or_insert(trust);
    }
    map
}

/// 建议 confidence → 决策（旧口径：只看 confidence；用于 `got_at_0_80/0_85` 对照）。
pub fn decision_from_confidence(conf: Option<f32>, min_auto: f32) -> &'static str {
    match conf {
        Some(c) if c >= min_auto => "auto",
        Some(c) if c >= MIN_REVIEW => "review",
        _ => "none",
    }
}

/// 信任校准后的单条建议证据（`ProposalSummary` 的 additive 字段）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ProposalTrust {
    /// 胜出源里最高的 `source_trust`（缺映射按 0）。
    pub winner_trust: Option<f32>,
    /// 反对源（`alternatives`）里最高的 `source_trust`；无备选为 None。
    pub dissent_trust: Option<f32>,
    /// 信任冲突：存在 trust 严格高于胜出源最高值的反对源。
    pub trust_conflict: bool,
    /// 该建议的校准决策（auto | review | none）。
    pub calibrated_decision: String,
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
    /// 融合置信度档位（`mt_sources::fuse::confidence_tier`：high / review / low / unmatched）。
    pub tier: String,
    /// 多源同值加成：支持该值的独立源数（`sources.len()`）。
    pub support: usize,
    #[serde(flatten)]
    pub trust: ProposalTrust,
}

impl ProposalSummary {
    fn new(p: &FusedProposal, trusts: &BTreeMap<&str, f32>) -> Self {
        // 决策规则与生产侧共用同一份实现（`mt_sources::trust`），信任值来自夹具候选表。
        let cal = mt_sources::trust::calibrate_proposal_with(p, trust_lookup(trusts));
        let support = p.sources.len();
        Self {
            field: p.field.clone(),
            value: p.value.clone(),
            from: p.from.clone(),
            sources: p.sources.clone(),
            alternatives: p.alternatives.clone(),
            confidence: p.confidence,
            tier: confidence_tier(p.confidence).as_str().to_string(),
            support,
            trust: ProposalTrust {
                winner_trust: cal.winner_trust,
                dissent_trust: cal.dissent_trust,
                trust_conflict: cal.trust_conflict,
                calibrated_decision: cal.decision.to_string(),
            },
        }
    }
}

/// 单条夹具的融合校准结果。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionItem {
    pub id: String,
    pub scenario: String,
    pub expected: String,
    /// 是否 holdout 划分（`golden::is_holdout_id`）。
    pub holdout: bool,
    /// 旧口径：只看最高 confidence + `MIN_AUTO` 的决策（非门禁，对照用）。
    pub got: String,
    /// 旧口径：以 0.80 / 0.85 两档分别得到的决策。
    pub got_at_0_80: String,
    pub got_at_0_85: String,
    /// 本条所有建议里的最高 confidence（无建议时为 None）。
    pub max_confidence: Option<f32>,
    /// 本条最高 confidence 对应的融合置信度档位。
    pub tier: String,
    /// 信任校准后的决策（门禁口径：auto | review | none）。
    pub calibrated_decision: String,
    /// 校准口径是否与 expected 一致。
    pub calibrated_pass: bool,
    /// 危险误配（校准口径）：期望不是 auto，却给出 auto。
    pub calibrated_dangerous: bool,
    /// 信任校准证据（逐建议汇总）。
    pub max_winner_trust: Option<f32>,
    pub max_dissent_trust: Option<f32>,
    /// 是否存在信任冲突建议（反对源 trust 严格高于胜出源）。
    pub trust_conflict: bool,
    /// 冲突场景：存在带 `alternatives` 的建议。
    pub conflict: bool,
    /// 本条逐建议 confidence 直方图。
    pub confidence_hist: BTreeMap<String, usize>,
    pub proposals: Vec<ProposalSummary>,
    /// 旧口径（只看 confidence）是否与 expected 一致。
    pub pass: bool,
    /// 旧口径危险误配：期望不是 auto，却给出 auto。
    pub dangerous: bool,
}

/// 按场景分组的统计（旧口径，对照用）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ScenarioStats {
    pub total: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub auto_count: usize,
    pub max_confidence_hist: BTreeMap<String, usize>,
}

/// 一个 MIN_AUTO 档位的汇总对比（旧口径，非门禁）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ThresholdComparison {
    pub min_auto: f32,
    pub auto: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub missed_auto: usize,
}

/// 一个 split（train / holdout）的信任校准统计。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct FusionSplitStats {
    pub total: usize,
    pub expected_auto: usize,
    /// 校准决策为 auto 的条数。
    pub auto: usize,
    /// auto 且 expected == auto（校准口径下 auto 必然符合 expected 时等于 auto）。
    pub auto_correct: usize,
    pub auto_precision: Option<f64>,
    /// auto_correct / expected_auto。
    pub auto_recall: Option<f64>,
    pub review: usize,
    pub none: usize,
    /// 校准决策与 expected 一致的条数。
    pub pass: usize,
    pub pass_rate: Option<f64>,
    /// 校准口径危险误配数（expected != auto 却 auto）。
    pub dangerous: usize,
    /// expected == auto 但校准决策不是 auto（漏自动）。
    pub missed_auto: usize,
    /// 冲突场景条数（存在带 alternatives 的建议）。
    pub conflict_items: usize,
    /// 冲突场景里校准决策为 auto 的条数。
    pub conflict_auto: usize,
    /// 冲突场景误采纳数（expected != auto 却 auto）。
    pub conflict_misadopted: usize,
    /// 冲突场景误采纳率；无冲突场景时为 None。
    pub conflict_misadopt_rate: Option<f64>,
    /// 高置信档（`tier == "high"`）条数。
    pub high_tier_items: usize,
    /// 高置信档里校准决策与 expected 一致的条数。
    pub high_tier_pass: usize,
    /// 高置信档可信采纳一致率（high_tier_pass / high_tier_items）。
    pub tier_agreement: Option<f64>,
    /// 校准口径下不符合 expected 的条目（按 id 升序）。
    pub failures: Vec<FusionFailure>,
}

/// 校准口径下的失败条目（可定位到夹具 id 与逐字段建议）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionFailure {
    pub id: String,
    pub scenario: String,
    pub expected: String,
    pub got: String,
    pub max_confidence: Option<f32>,
    pub tier: String,
    pub max_winner_trust: Option<f32>,
    pub max_dissent_trust: Option<f32>,
    pub trust_conflict: bool,
    pub conflict: bool,
    pub proposals: Vec<ProposalSummary>,
}

impl FusionSplitStats {
    fn finish(&mut self) {
        self.auto_precision =
            (self.auto > 0).then_some(self.auto_correct as f64 / self.auto as f64);
        self.auto_recall = (self.expected_auto > 0)
            .then_some(self.auto_correct as f64 / self.expected_auto as f64);
        self.pass_rate = (self.total > 0).then_some(self.pass as f64 / self.total as f64);
        self.conflict_misadopt_rate = (self.conflict_items > 0)
            .then_some(self.conflict_misadopted as f64 / self.conflict_items as f64);
        self.tier_agreement = (self.high_tier_items > 0)
            .then_some(self.high_tier_pass as f64 / self.high_tier_items as f64);
    }
}

/// 整个夹具集的融合置信度分布、旧口径阈值对比与信任校准统计。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionDistribution {
    pub schema: String,
    /// 校准口径名（门禁使用的决策规则）。
    pub caliber: String,
    pub min_auto: f32,
    pub items: usize,
    /// 全部建议的 confidence 直方图（键 "0.5" / "0.8" / "1.0"）。
    pub proposal_confidence_hist: BTreeMap<String, usize>,
    /// 全部夹具「取最高建议 confidence」后的直方图。
    pub album_max_confidence_hist: BTreeMap<String, usize>,
    /// 按融合置信度档位（high/review/low/unmatched）的条目数。
    pub by_tier: BTreeMap<String, usize>,
    pub by_scenario: BTreeMap<String, ScenarioStats>,
    /// 旧口径（只看 confidence）的汇总（非门禁，对照用）。
    pub auto: usize,
    pub pass: usize,
    pub dangerous: usize,
    pub comparisons: Vec<ThresholdComparison>,
    /// 信任校准门禁口径（train 阻断 / holdout 只报告）。
    pub train: FusionSplitStats,
    pub holdout: FusionSplitStats,
    /// 逐条结果（按 id 升序，与 replay 报告同一确定性口径）。
    pub items_out: Vec<FusionItem>,
}

/// 校准口径的可读描述（写进 JSON 与人读报告）。
pub fn caliber_description() -> String {
    format!(
        "auto iff confidence >= {MIN_AUTO:.2} && support >= {FUSION_MIN_SUPPORT} && winner_trust >= {FUSION_MIN_WINNER_TRUST:.2} && !trust_conflict; \
         else review iff confidence >= {MIN_REVIEW:.2}; else none; item = conservative min over proposals; split by is_holdout_id; gate on train"
    )
}

fn eval_item(album: &CandidateAlbum) -> FusionItem {
    let fusion = album.fusion.as_ref().expect("调用方已确认存在 fusion 字段");
    let trusts = trust_map(album);
    let source_cands: Vec<SourceCandidate> =
        album.candidates.iter().map(to_source_candidate).collect();
    let proposals = fuse_candidates(&source_cands, &Current::from(&fusion.current));
    let max_conf = proposals.iter().map(|p| p.confidence).reduce(f32::max);
    let mut confidence_hist: BTreeMap<String, usize> = BTreeMap::new();
    for p in &proposals {
        *confidence_hist.entry(conf_key(p.confidence)).or_insert(0) += 1;
    }
    let summaries: Vec<ProposalSummary> = proposals
        .iter()
        .map(|p| ProposalSummary::new(p, &trusts))
        .collect();
    let decisions: Vec<&str> = summaries
        .iter()
        .map(|s| s.trust.calibrated_decision.as_str())
        .collect();
    let calibrated_decision = conservative_item_decision(&decisions).to_string();
    let got = decision_from_confidence(max_conf, MIN_AUTO);
    let expected = fusion.expected_decision.trim().to_string();
    let tier = max_conf
        .map(|c| confidence_tier(c).as_str().to_string())
        .unwrap_or_else(|| ConfidenceTier::Unmatched.as_str().to_string());
    let max_winner_trust = summaries
        .iter()
        .filter_map(|s| s.trust.winner_trust)
        .fold(None, |acc: Option<f32>, t| {
            Some(acc.map_or(t, |a| a.max(t)))
        });
    let max_dissent_trust = summaries
        .iter()
        .filter_map(|s| s.trust.dissent_trust)
        .fold(None, |acc: Option<f32>, t| {
            Some(acc.map_or(t, |a| a.max(t)))
        });
    FusionItem {
        id: album.id.trim().to_string(),
        scenario: fusion.scenario.trim().to_string(),
        holdout: crate::golden::is_holdout_id(album.id.trim()),
        pass: got == expected,
        dangerous: got == "auto" && expected != "auto",
        calibrated_pass: calibrated_decision == expected,
        calibrated_dangerous: calibrated_decision == "auto" && expected != "auto",
        expected,
        got: got.to_string(),
        got_at_0_80: decision_from_confidence(max_conf, COMPARE_MIN_AUTO[0]).to_string(),
        got_at_0_85: decision_from_confidence(max_conf, COMPARE_MIN_AUTO[1]).to_string(),
        calibrated_decision,
        max_confidence: max_conf,
        tier,
        max_winner_trust,
        max_dissent_trust,
        trust_conflict: summaries.iter().any(|s| s.trust.trust_conflict),
        conflict: summaries.iter().any(|s| !s.alternatives.is_empty()),
        confidence_hist,
        proposals: summaries,
    }
}

/// 加载融合校准夹具目录：逐条校验 + id 唯一，不要求 8 类硬例齐全。
///
/// 空目录 / 没有任何 `*.jsonl` 时返回校验错误（不 panic）。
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
    if paths.is_empty() {
        return Err(ReplayError::Validate(format!(
            "融合夹具目录下没有 *.jsonl：{}",
            dir.display()
        )));
    }
    let mut albums = Vec::new();
    for path in &paths {
        albums.extend(load_file(path)?);
    }
    if albums.is_empty() {
        return Err(ReplayError::Validate(format!(
            "融合夹具集合为空：{}",
            dir.display()
        )));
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
    let mut by_tier: BTreeMap<String, usize> = BTreeMap::new();
    for album in albums {
        if album.fusion.is_none() {
            continue;
        }
        let item = eval_item(album);
        for p in &item.proposals {
            *proposal_confidence_hist
                .entry(conf_key(p.confidence))
                .or_insert(0) += 1;
        }
        let max_key = item
            .max_confidence
            .map(conf_key)
            .unwrap_or_else(|| "none".into());
        *album_max_confidence_hist
            .entry(max_key.clone())
            .or_insert(0) += 1;
        *by_tier.entry(item.tier.clone()).or_insert(0) += 1;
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
        *scenario.max_confidence_hist.entry(max_key).or_insert(0) += 1;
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
    let (mut train, mut holdout) = (FusionSplitStats::default(), FusionSplitStats::default());
    for item in &items_out {
        let stats = if item.holdout {
            &mut holdout
        } else {
            &mut train
        };
        stats.total += 1;
        if item.expected == "auto" {
            stats.expected_auto += 1;
        }
        match item.calibrated_decision.as_str() {
            "auto" => {
                stats.auto += 1;
                if item.calibrated_pass {
                    stats.auto_correct += 1;
                }
            }
            "review" => stats.review += 1,
            _ => stats.none += 1,
        }
        if item.calibrated_pass {
            stats.pass += 1;
        } else {
            stats.failures.push(FusionFailure {
                id: item.id.clone(),
                scenario: item.scenario.clone(),
                expected: item.expected.clone(),
                got: item.calibrated_decision.clone(),
                max_confidence: item.max_confidence,
                tier: item.tier.clone(),
                max_winner_trust: item.max_winner_trust,
                max_dissent_trust: item.max_dissent_trust,
                trust_conflict: item.trust_conflict,
                conflict: item.conflict,
                proposals: item.proposals.clone(),
            });
        }
        if item.calibrated_dangerous {
            stats.dangerous += 1;
        }
        if item.expected == "auto" && item.calibrated_decision != "auto" {
            stats.missed_auto += 1;
        }
        if item.conflict {
            stats.conflict_items += 1;
            if item.calibrated_decision == "auto" {
                stats.conflict_auto += 1;
                if item.calibrated_dangerous {
                    stats.conflict_misadopted += 1;
                }
            }
        }
        if item.tier == ConfidenceTier::High.as_str() {
            stats.high_tier_items += 1;
            if item.calibrated_pass {
                stats.high_tier_pass += 1;
            }
        }
    }
    train.finish();
    holdout.finish();
    Some(FusionDistribution {
        schema: SCHEMA.to_string(),
        caliber: caliber_description(),
        min_auto: MIN_AUTO,
        items: items_out.len(),
        proposal_confidence_hist,
        album_max_confidence_hist,
        by_tier,
        by_scenario,
        auto,
        pass,
        dangerous,
        comparisons,
        train,
        holdout,
        items_out,
    })
}

/// 融合门禁判定（**阻断**，train 口径；holdout 只报告）。
///
/// 检查顺序与原因：
/// 1. 夹具非空；
/// 2. 每条夹具都产出至少一条融合建议（`expected_decision == "none"` 的 noop 夹具除外）；
/// 3. train 非空（holdout 占比过高或 id 划分异常）；
/// 4. train 校准决策与 expected 不一致的条目为空（点名 id）；
/// 5. train 无危险误配（expected != auto 却 auto）；
/// 6. train 冲突场景误采纳率 ≤ [`FUSION_MAX_CONFLICT_MISADOPT`]（0.0）；
/// 7. train auto recall ≥ [`MIN_AUTO_RECALL`]；
/// 8. train 高置信档可信采纳一致率 ≥ [`FUSION_MIN_TIER_AGREEMENT`]；
/// 9. 覆盖检查：高置信档、review 档、冲突场景都至少有一条 train 夹具（防止夹具退化成只剩一种形态）。
pub fn fusion_verdict(dist: &FusionDistribution) -> GateVerdict {
    let mut reasons = Vec::new();
    if dist.items == 0 {
        reasons.push("融合校准夹具为空".to_string());
    }
    let no_proposal: Vec<&str> = dist
        .items_out
        .iter()
        .filter(|i| i.max_confidence.is_none() && i.expected != "none")
        .map(|i| i.id.as_str())
        .collect();
    if !no_proposal.is_empty() {
        reasons.push(format!(
            "存在未产出任何融合建议的夹具（请检查 current 与候选字段）: {}",
            no_proposal.join(", ")
        ));
    }
    let train = &dist.train;
    if train.total == 0 {
        reasons.push("融合 train 为空（holdout 占比过高，或夹具 id 划分异常）".to_string());
    }
    if !train.failures.is_empty() {
        let ids: Vec<&str> = train.failures.iter().map(|f| f.id.as_str()).collect();
        reasons.push(format!(
            "融合 train 校准失败 {} 条: {}",
            ids.len(),
            ids.join(", ")
        ));
    }
    if train.dangerous > 0 {
        reasons.push(format!(
            "融合 train 危险误配 {} 条（expected != auto 却 auto）",
            train.dangerous
        ));
    }
    if train
        .conflict_misadopt_rate
        .is_some_and(|r| r > FUSION_MAX_CONFLICT_MISADOPT)
    {
        reasons.push(format!(
            "融合 train 冲突场景误采纳率 {:.3} > {FUSION_MAX_CONFLICT_MISADOPT:.3}（{}/{}）",
            train.conflict_misadopt_rate.unwrap_or(0.0),
            train.conflict_misadopted,
            train.conflict_items
        ));
    }
    if train.auto_recall.unwrap_or(1.0) < MIN_AUTO_RECALL {
        reasons.push(format!(
            "融合 train auto recall {:.3} < {MIN_AUTO_RECALL}",
            train.auto_recall.unwrap_or(0.0)
        ));
    }
    if train
        .tier_agreement
        .is_some_and(|a| a < FUSION_MIN_TIER_AGREEMENT)
    {
        reasons.push(format!(
            "融合 train 高置信档可信采纳一致率 {:.3} < {FUSION_MIN_TIER_AGREEMENT}（{}/{}）",
            train.tier_agreement.unwrap_or(0.0),
            train.high_tier_pass,
            train.high_tier_items
        ));
    }
    if train.total > 0 {
        if train.high_tier_items == 0 {
            reasons.push("融合 train 缺高置信档（confidence >= 0.85）夹具".to_string());
        }
        if train.conflict_items == 0 {
            reasons.push("融合 train 缺冲突场景（带 alternatives 的建议）夹具".to_string());
        }
        if !dist
            .items_out
            .iter()
            .any(|i| !i.holdout && i.tier == ConfidenceTier::Review.as_str())
        {
            reasons.push("融合 train 缺 review 档（0.70–0.84）夹具".to_string());
        }
    }
    GateVerdict {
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
                    "title": "F87",
                    "artist": artist,
                    "year": 2005,
                    "track_count": 2,
                    "source_trust": trust,
                    "tracks": [{"title":"耯粐","duration_sec":285,"track_no":1}]
                }))
                .expect("candidate json")
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": id,
            "hard_case": "script_variant",
            "note": "融合校准探针",
            "artist": "稍眘鉩",
            "album": "F87",
            "year": 2005,
            "tracks": [{"title":"耯粐","duration_sec":285,"track_no":1}],
            "candidates": candidates,
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": scenario,
                "expected_decision": expected,
                "current": {"album": "F87", "artist": "旧歌手", "title": "F87", "year": 2005}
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
            &[("musicbrainz", 0.9, "稍眘鉩"), ("discogs", 0.9, "稍眘鉩")],
        );
        let majority = fusion_album(
            "f-majority",
            "majority_split",
            "auto",
            &[
                ("musicbrainz", 0.9, "稍眘鉩"),
                ("discogs", 0.9, "稍眘鉩"),
                ("netease", 0.6, "群星"),
            ],
        );
        let single = fusion_album(
            "f-single",
            "single_source",
            "review",
            &[("itunes", 0.8, "稍眘鉩")],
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
    fn calibrated_rule_separates_trusted_majority_from_low_quality_majority() {
        // 高质源 2:1：胜出源 max trust 0.9 >= 0.85，反对源 0.6 不高于 0.9 -> auto。
        let trusted = fusion_album(
            "f-trusted-majority",
            "majority_split",
            "auto",
            &[
                ("musicbrainz", 0.9, "稍眘鉩"),
                ("discogs", 0.9, "稍眘鉩"),
                ("netease", 0.6, "群星"),
            ],
        );
        // 低质源 2:1：胜出源 max trust 0.6 < 0.85，反对源 0.9 > 0.6 -> review。
        let low_quality = fusion_album(
            "f-low-quality-majority",
            "low_quality_risk",
            "review",
            &[
                ("musicbrainz", 0.9, "稍眘鉩"),
                ("netease", 0.6, "群星"),
                ("qqmusic", 0.55, "群星"),
            ],
        );
        // 单源高 trust：0.5 < MIN_AUTO -> review。
        let single = fusion_album(
            "f-single-nfo",
            "single_source",
            "review",
            &[("nfo", 0.95, "稍眘鉩")],
        );
        let dist = summarize(&[trusted, low_quality, single]).expect("应有融合分布");
        let by_id: BTreeMap<_, _> = dist.items_out.iter().map(|i| (i.id.as_str(), i)).collect();
        assert_eq!(by_id["f-trusted-majority"].calibrated_decision, "auto");
        assert_eq!(by_id["f-trusted-majority"].max_winner_trust, Some(0.9));
        assert_eq!(by_id["f-trusted-majority"].max_dissent_trust, Some(0.6));
        assert!(!by_id["f-trusted-majority"].trust_conflict);
        assert_eq!(
            by_id["f-low-quality-majority"].calibrated_decision, "review",
            "低质源 2:1 不得 auto"
        );
        assert!(by_id["f-low-quality-majority"].trust_conflict);
        assert_eq!(
            by_id["f-low-quality-majority"].got, "auto",
            "旧口径会放行（对照）"
        );
        assert_eq!(by_id["f-single-nfo"].calibrated_decision, "review");
        assert_eq!(dist.train.dangerous, 0);
        assert_eq!(
            dist.train.conflict_items, 2,
            "两条多数夹具都有 alternatives"
        );
        assert_eq!(dist.train.conflict_misadopted, 0);
        assert_eq!(dist.train.conflict_misadopt_rate, Some(0.0));
    }

    #[test]
    fn trust_conflict_blocks_even_when_winner_trust_passes_floor() {
        // 胜出：iTunes 0.8 + deezer 0.85（max 0.85 刚好过下限）；反对：MB 0.9（> 0.85）。
        let conflict = fusion_album(
            "f-conflict",
            "low_quality_risk",
            "review",
            &[
                ("itunes", 0.8, "群星"),
                ("deezer", 0.85, "群星"),
                ("musicbrainz", 0.9, "稍眘鉩"),
            ],
        );
        let dist = summarize(&[conflict]).expect("应有融合分布");
        let item = &dist.items_out[0];
        assert_eq!(item.max_confidence, Some(0.8));
        assert_eq!(item.max_winner_trust, Some(0.85));
        assert_eq!(item.max_dissent_trust, Some(0.9));
        assert!(item.trust_conflict);
        assert_eq!(item.calibrated_decision, "review");
        assert!(item.calibrated_pass);
    }

    #[test]
    fn conservative_aggregation_downgrades_whole_item_on_single_review_proposal() {
        // 三个源对 title/artist/album 完全一致（1.0，trust 0.9/0.9/0.8 -> auto），
        // 但只有 MusicBrainz 给出 year（单源 0.5 -> review）⇒ 整条必须 review。
        let mixed: CandidateAlbum = serde_json::from_value(serde_json::json!({
            "id": "f-mixed",
            "hard_case": "script_variant",
            "artist": "諐鯋龃",
            "album": "濑莄墆",
            "year": 2002,
            "tracks": [{"title":"踗惂","duration_sec":269,"track_no":1}],
            "candidates": [
                {"release_id":"mb-1","source_id":"musicbrainz","title":"濑莄墆","artist":"諐鯋龃","year":2003,"track_count":1,"source_trust":0.9,"tracks":[{"title":"踗惂","duration_sec":269,"track_no":1}]},
                {"release_id":"dg-1","source_id":"discogs","title":"濑莄墆","artist":"諐鯋龃","track_count":1,"source_trust":0.9,"tracks":[{"title":"踗惂","duration_sec":269,"track_no":1}]},
                {"release_id":"it-1","source_id":"itunes","title":"濑莄墆","artist":"諐鯋龃","track_count":1,"source_trust":0.8,"tracks":[{"title":"踗惂","duration_sec":269,"track_no":1}]}
            ],
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": "single_source",
                "expected_decision": "review",
                "current": {"title":"濑莄墆","artist":"諐鯋龃","album":"濑莄墆","year":2002}
            }
        }))
        .expect("album json");
        let dist = summarize(&[mixed]).expect("应有融合分布");
        let item = &dist.items_out[0];
        assert_eq!(
            item.proposals.len(),
            1,
            "只有 year 与现值不同：{:?}",
            item.proposals
        );
        let year = &item.proposals[0];
        assert_eq!(year.field, "year");
        assert_eq!(year.value, "2003");
        assert_eq!(year.confidence, 0.5);
        assert_eq!(year.support, 1);
        assert_eq!(year.tier, "low");
        assert_eq!(year.trust.calibrated_decision, "review");
        assert_eq!(item.calibrated_decision, "review");
        assert!(item.calibrated_pass);
        // 反向：同一形态但 year 由 MB+Discogs 两源一致给出 -> 1.0 且 trust 0.9 -> auto。
        let trusted: CandidateAlbum = serde_json::from_value(serde_json::json!({
            "id": "f-mixed-trusted",
            "hard_case": "script_variant",
            "artist": "諐鯋龃",
            "album": "濑莄墆",
            "year": 2002,
            "tracks": [{"title":"踗惂","duration_sec":269,"track_no":1}],
            "candidates": [
                {"release_id":"mb-1","source_id":"musicbrainz","title":"濑莄墆","artist":"諐鯋龃","year":2003,"track_count":1,"source_trust":0.9,"tracks":[{"title":"踗惂","duration_sec":269,"track_no":1}]},
                {"release_id":"dg-1","source_id":"discogs","title":"濑莄墆","artist":"諐鯋龃","year":2003,"track_count":1,"source_trust":0.9,"tracks":[{"title":"踗惂","duration_sec":269,"track_no":1}]}
            ],
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": "unanimous",
                "expected_decision": "auto",
                "current": {"title":"濑莄墆","artist":"諐鯋龃","album":"濑莄墆","year":2002}
            }
        }))
        .expect("album json");
        let dist = summarize(&[trusted]).expect("应有融合分布");
        assert_eq!(dist.items_out[0].calibrated_decision, "auto");
    }

    #[test]
    fn non_finite_trust_fails_closed_to_review() {
        // 两个源一致（confidence 1.0、support 2），但 source_trust 是 NaN / Inf：
        // 归一化按 0.0，winner_trust = 0 < 0.85 -> review（不得 auto）。
        let album: CandidateAlbum = serde_json::from_value(serde_json::json!({
            "id": "f-nonfinite-trust",
            "hard_case": "script_variant",
            "artist": "占位歌手",
            "album": "占位专辑",
            "year": 2005,
            "tracks": [{"title": "占位曲名", "duration_sec": 285, "track_no": 1}],
            "candidates": [
                {"release_id": "mb-x", "source_id": "musicbrainz", "external_id": "ext-mb", "title": "占位曲名", "artist": "占位歌手", "year": 2005, "track_count": 1, "source_trust": 0.9, "tracks": []},
                {"release_id": "dg-x", "source_id": "discogs", "external_id": "ext-dg", "title": "占位曲名", "artist": "占位歌手", "year": 2005, "track_count": 1, "source_trust": 0.9, "tracks": []}
            ],
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": "low_quality_risk",
                "expected_decision": "review",
                "current": {"title": "占位曲名", "artist": "占位歌手", "album": "占位专辑", "year": 2005}
            }
        }))
        .expect("album json");
        // JSON 不能直接写 NaN/Inf：反序列化后手工注入非有限 trust。
        let mut album = album;
        album.candidates[0].source_trust = f32::NAN;
        album.candidates[1].source_trust = f32::INFINITY;
        let dist = summarize(&[album]).expect("应有融合分布");
        let item = &dist.items_out[0];
        assert_eq!(item.max_confidence, Some(1.0));
        assert_eq!(item.max_winner_trust, Some(0.0));
        assert_eq!(item.calibrated_decision, "review");
        assert!(item.calibrated_pass);
    }

    #[test]
    fn missing_source_id_or_unknown_source_table_fails_closed() {
        // 缺 source_id：trust_map 忽略该候选 -> 胜出信任按 0 -> review。
        let mut no_id: CandidateAlbum = serde_json::from_value(serde_json::json!({
            "id": "f-no-source-id",
            "hard_case": "script_variant",
            "artist": "占位歌手",
            "album": "占位专辑",
            "year": 2005,
            "tracks": [{"title": "占位曲名", "duration_sec": 285, "track_no": 1}],
            "candidates": [
                {"release_id": "r1", "source_id": "musicbrainz", "external_id": "e1", "title": "占位曲名", "artist": "占位歌手", "year": 2005, "track_count": 1, "source_trust": 0.9, "tracks": []},
                {"release_id": "r2", "source_id": "discogs", "external_id": "e2", "title": "占位曲名", "artist": "占位歌手", "year": 2005, "track_count": 1, "source_trust": 0.9, "tracks": []}
            ],
            "expected": {"decision": "review"},
            "fusion": {
                "scenario": "low_quality_risk",
                "expected_decision": "review",
                "current": {"title": "占位曲名", "artist": "占位歌手", "album": "占位专辑", "year": 2005}
            }
        }))
        .expect("album json");
        no_id.candidates[0].source_id = None;
        no_id.candidates[1].source_id = None;
        let dist = summarize(&[no_id]).expect("应有融合分布");
        assert_eq!(dist.items_out[0].calibrated_decision, "review");
        assert_eq!(dist.items_out[0].max_winner_trust, Some(0.0));

        // 生产信任表对未知源给保守默认值（0.0），与评估侧「缺映射按 0」一致：
        // 即使置信度 1.0、两源一致，未知源也不能 auto。
        assert_eq!(
            mt_sources::trust::source_trust("fixture-unknown-a"),
            mt_sources::trust::UNKNOWN_SOURCE_TRUST,
            "评估夹具用的未知源在生产表里必须落到保守默认值"
        );
        let unknown_sources = vec![
            "fixture-unknown-a".to_string(),
            "fixture-unknown-b".to_string(),
        ];
        let cal = mt_sources::trust::calibrate_sources_with(1.0, &unknown_sources, &[], |s| {
            mt_sources::trust::source_trust(s)
        });
        assert_eq!(cal.winner_trust, Some(0.0));
        assert_eq!(cal.decision, "review", "未知源 fail-closed 为 review");
    }

    /// 一致性守卫（迭代 8）：生产来源信任表与出厂融合夹具的 `source_trust` 逐项一致。
    ///
    /// 夹具是评估口径的基准；表与夹具漂移会让门禁说 auto 的形态在生产侧得到不同决策。
    #[test]
    fn production_trust_table_matches_shipped_fixture_trust_values() {
        let albums = load_fusion_dir(&fusion_fixture_dir()).expect("融合夹具应可加载");
        for album in &albums {
            for c in &album.candidates {
                let Some(sid) = c.source_id.as_deref() else {
                    continue;
                };
                assert_eq!(
                    mt_sources::trust::source_trust(sid),
                    mt_sources::trust::normalize_trust(c.source_trust),
                    "夹具 {} 的源 {sid} 信任值与生产表不一致",
                    album.id
                );
            }
        }
    }

    #[test]
    fn legacy_albums_without_fusion_leave_report_field_none() {
        let album = fusion_album(
            "f-legacy",
            "single_source",
            "review",
            &[("itunes", 0.8, "稍眘鉩")],
        );
        let mut legacy = album;
        legacy.fusion = None;
        assert!(summarize(std::slice::from_ref(&legacy)).is_none());
    }

    fn fusion_fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/fusion/v1")
    }

    #[test]
    fn shipped_fusion_fixtures_pass_calibrated_gate_and_keep_legacy_contrast() {
        let albums = load_fusion_dir(&fusion_fixture_dir()).expect("融合夹具应可加载");
        let dist = summarize(&albums).expect("应有融合分布");
        assert!(dist.items >= 8, "融合校准夹具至少 8 张");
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
        // 旧口径对照（非门禁）：0.80 档会放过低质源误配，0.85 档拦住但漏自动。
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
        assert!(c80.dangerous > 0, "旧 0.80 档应测出低质源误配");
        assert!(
            c85.dangerous > 0,
            "旧 0.85 档仍拦不住「全低质源一致（confidence 1.0）」的误配（对照：抬阈值解决不了信任问题）"
        );
        assert!(c85.missed_auto > 0, "旧 0.85 档应误杀高质源多数真配对");
        assert_eq!(
            (c80.dangerous, c80.missed_auto),
            (7, 0),
            "旧 0.80 档：15 auto / 7 危险误配 / 0 漏自动（19 张夹具实测）"
        );
        assert_eq!(
            (c85.dangerous, c85.missed_auto),
            (2, 4),
            "旧 0.85 档：6 auto / 2 危险误配（全低质源一致）/ 4 漏自动（高质源多数）"
        );
        // 新口径（信任校准）：全绿、无危险误配。
        let verdict = fusion_verdict(&dist);
        assert!(
            verdict.passed,
            "出厂融合夹具应通过校准门禁: {:?}",
            verdict.reasons
        );
        assert_eq!(dist.train.dangerous, 0);
        assert_eq!(dist.holdout.dangerous, 0);
        assert_eq!(dist.train.missed_auto, 0);
        assert_eq!(dist.holdout.missed_auto, 0);
        assert!(dist.train.total > 0);
        assert!(dist.train.high_tier_items > 0);
        assert!(dist.train.conflict_items > 0);
    }

    #[test]
    fn fusion_verdict_blocks_on_train_failure_dangerous_and_names_ids() {
        let mut albums = load_fusion_dir(&fusion_fixture_dir()).expect("融合夹具应可加载");
        // 把一条 train 高质多数夹具的期望改成 review -> 校准 auto 变成「危险误配」。
        let victim = albums
            .iter_mut()
            .find(|a| a.id == "fusion-majority-remaster-title")
            .expect("夹具应在");
        victim
            .fusion
            .as_mut()
            .expect("有 fusion 字段")
            .expected_decision = "review".to_string();
        let dist = summarize(&albums).expect("应有融合分布");
        let verdict = fusion_verdict(&dist);
        assert!(!verdict.passed);
        let joined = verdict.reasons.join("; ");
        assert!(
            joined.contains("fusion-majority-remaster-title"),
            "{joined}"
        );
        assert!(joined.contains("危险误配"), "{joined}");
    }

    #[test]
    fn empty_fusion_dir_is_an_error_not_a_panic() {
        let dir = std::env::temp_dir().join(format!("mt-eval-empty-fusion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("应能建临时目录");
        let err = load_fusion_dir(&dir).expect_err("空目录必须报错");
        assert!(err.to_string().contains("没有 *.jsonl"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
