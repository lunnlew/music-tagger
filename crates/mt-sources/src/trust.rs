//! 多源融合「信任校准」共享口径（#1031 第 4 片后半 → 迭代 8 生产接线）。
//!
//! 评估侧（`mt-eval::fusion_calib` 的融合门禁）与生产侧（`mt-server` 的 `/api/match`
//! 融合视图、后台刮削自动采纳）必须用**同一份来源信任表、同一组阈值、同一个决策
//! 规则**，否则两侧口径会悄悄漂移：门禁说 auto 的形态，生产可能放行/拦住另一批。
//!
//! 这里只放纯函数与常量，不碰网络/数据库：
//! - [`source_trust`]：生产可用的来源信任表（未知源保守默认 [`UNKNOWN_SOURCE_TRUST`]）；
//! - [`normalize_trust`]：非有限（NaN/±∞）与负值 fail-closed 按 0.0；
//! - [`calibrated_proposal_decision`] / [`conservative_item_decision`]：决策规则；
//! - [`calibrate_proposal`] / [`calibrate_proposal_with`] / [`calibrate_sources_with`]：
//!   单条融合建议的信任证据 + 校准决策（评估侧传入夹具信任映射，生产侧用信任表）。
//!
//! ## 决策口径（阈值唯一来源在本模块）
//!
//! 一条融合建议「可自动采纳」当且仅当：
//! 1. `confidence >= MIN_AUTO`（0.80）；
//! 2. 胜出值至少被 [`FUSION_MIN_SUPPORT`]（2）个不同源支持；
//! 3. 胜出源里最高 `source_trust` ≥ [`FUSION_MIN_WINNER_TRUST`]（0.85）；
//! 4. 没有信任冲突：`alternatives` 里反对源的最高 `source_trust` **不大于**胜出源最高值。
//!
//! 不满足 auto 时：`confidence >= MIN_REVIEW`（0.50）→ review，否则 none。
//! 多条建议/整条候选保守聚合：任一 review → review；全 auto → auto；空 → none。
//!
//! ## 来源信任表（与评估侧夹具逐项一致）
//!
//! 数值取 `tests/golden/fusion/v1` 夹具的 `source_trust`，是评估口径的基准；
//! 一致性由 `crates/mt-eval/src/fusion_calib.rs` 的
//! `production_trust_table_matches_shipped_fixture_trust_values` 守卫。
//!
//! | source_id | trust | 依据 |
//! |---|---|---|
//! | `acoustid` | 1.0 | 声纹指纹命中，生产 `source_trust_for` 也是 1.0 |
//! | `mt.json` | 1.0 | 本地无损侧车（`nfo::TRUST_MT_JSON`） |
//! | `nfo` | 0.95 | 本地 `album.nfo`（评估夹具与 `nfo::TRUST_NFO` 同值；写入门控 `source_trust_for` 另为 0.9，两者均 ≥ 0.85） |
//! | `musicbrainz` | 0.9 | 发行库权威源（夹具 0.9，与 `source_trust_for` 默认 0.9 一致） |
//! | `discogs` | 0.9 | 发行库（评估夹具 0.9；写入门控 `source_trust_for` 为 0.85，两者均 ≥ 0.85） |
//! | `deezer` | 0.85 | 夹具 0.85（刚过信任下限；与 `TIER_HIGH_MIN` 同值） |
//! | `itunes` | 0.8 | 网络搜索源，命中质量低于发行库（夹具 0.8，低于下限） |
//! | `netease` | 0.6 | 中文文本源，噪声高（夹具 0.6，低于下限） |
//! | `qq` / `qqmusic` | 0.55 | 中文文本源，噪声高（夹具 0.55，低于下限） |
//! | 其它（未知源） | [`UNKNOWN_SOURCE_TRUST`] = 0.0 | 保守默认：等同评估侧「缺映射按 0」，未知源既不能把建议抬到 auto，也不会伪造高信任反对票 |
//!
//! 注意：这张表同时用于**融合信任校准**与**打分路径的来源可信度**（`mt-server::matcher` /
//! `textsource` / `qqsource` / `nfosource` 的 `TrackMeta.source_trust` 均从本表取值）；
//! 但不替换 `mt-server::patches::source_trust_for`（后者服务写入闸门，未知来源沿用 0.9 的
//! 旧行为以免误拦既有自动写入，文本源 0.45 / nfo 0.9 也是独立的写入口径）。两侧用途不同，
//! 但已知源在关键阈值 0.85 两侧的判定一致：高质源（mb/discogs/nfo/mt.json/acoustid/deezer）
//! 过线，中低质源（itunes/netease/qq）不过线。

use std::collections::BTreeMap;

use crate::fuse::FusedProposal;

/// auto 判定下限（`mt-eval::thresholds::MIN_AUTO` re-export 自本常量）。
///
/// 既有 `replay::decide` 口径：top1 分 ≥ 该值且与 top2 的分差 ≥ `MARGIN` 才自动采纳；
/// 也是多源融合建议 auto 的 confidence 下限。
///
/// 维持 0.80，不上调至 0.85：
/// - 第 4 片前半首批 8 张融合夹具：`MIN_AUTO=0.80` 时 auto 6 条、危险误配 2 条
///   （网易云/QQ 两个低质源 2:1 误配，`fuse_candidates` 的 0.8 档不看 `source_trust`）；
///   `0.85` 时危险误配 0，但复跑既有 replay-gate 会红：两张真实 auto 夹具（0.834 / 0.846）
///   被误杀成 Review（train failures=2）；
/// - 第 4 片后半 19 张融合夹具旧口径对照：`0.80` auto 15 / 危险误配 7 / 漏自动 0；
///   `0.85` auto 6 / 危险误配 2 / 漏自动 4（抬阈值既救不了「全低质源一致 1.0」的误配，
///   又误杀高质源 0.8 档真配对）；
/// - 信任校准口径（confidence 仍以 0.80 为下限）：train 15 条全对，危险误配 0，
///   冲突场景误采纳率 0.000，高置信档一致率 1.000。
///
/// 低质源误配由 [`FUSION_MIN_WINNER_TRUST`] / 信任冲突 / [`FUSION_MIN_SUPPORT`] 拦截，
/// 而不是抬高全局阈值。
pub const MIN_AUTO: f32 = 0.80;

/// 低于该分判 none（否则 review）。
pub const MIN_REVIEW: f32 = 0.50;

/// 胜出值最少独立源数（多源同值加成硬规则）。
///
/// `fuse_candidates` 当前只在 `support >= 2` 时给出 0.8 / 1.0 的 confidence，
/// 单源（或两源各一票的平票）固定 0.5。这里显式再钉一次 2：单源自己说自己对
/// 不算笃定，即使未来 confidence 规则变化也不能绕过。
pub const FUSION_MIN_SUPPORT: usize = 2;

/// 胜出源最高 `source_trust` 下限（信任校准）。
///
/// 融合建议要自动采纳，除 confidence ≥ [`MIN_AUTO`] 外，还要求：
/// - 胜出值至少被 [`FUSION_MIN_SUPPORT`] 个不同源支持；
/// - 胜出源里最高 `source_trust` ≥ 本值（0.85）；
/// - 没有信任冲突：`alternatives` 里反对源的最高 `source_trust` 不大于胜出源最高值。
///
/// 取值依据：
/// - 高质源（MusicBrainz / Discogs / NFO / mt.json / AcoustID / deezer）信任度 0.85–1.0
///   （评估夹具 0.85–1.0，生产表见模块文档）；
/// - 中/低质源：iTunes 0.8，网易云/QQ 生产 `source_trust_for` 0.45、夹具 0.6 / 0.55；
/// - 与展示档位 `mt_sources::fuse::TIER_HIGH_MIN`（0.85）同值：融合置信度
///   「高置信」档的语义与「可信源多源支持」对齐。
///
/// 0.80 会把「iTunes 0.8 + deezer 0.85 凑出的 2:1 多数」在无冲突时误放行；
/// 0.90 会把 Discogs（生产 `source_trust_for` 0.85、夹具 0.9）与「胜出源 0.85、
/// 反对源 0.85 同级」的边界卡死；0.85 与写入门控 `source_trust_for`（discogs 0.85 /
/// nfo 0.9 / 默认 0.9 / qq·netease 0.45）及展示档位对齐，并给中/低质源留出明确间隔。
pub const FUSION_MIN_WINNER_TRUST: f32 = 0.85;

/// 冲突场景误采纳率上限（train 口径）。
///
/// 冲突场景 = 该条夹具存在带 `alternatives` 的融合建议（即不同源给出不同值）。
/// 误采纳 = 校准决策为 `auto` 且 `expected_decision` 不是 `auto`。
/// 阈值 0.0：冲突场景一条都不允许危险自动采纳（与既有 replay 门禁的 `dangerous == 0`
/// 同一安全底线）。
pub const FUSION_MAX_CONFLICT_MISADOPT: f64 = 0.0;

/// 高置信档可信采纳一致率下限（train 口径）。
///
/// 「高置信档」= 夹具最高建议 confidence 落在 `mt_sources::fuse::confidence_tier`
/// 的 `High` 档（≥ 0.85，即 `fuse_candidates` 的 1.0 档；0.8 档展示为 `review`）。
/// 「可信采纳」= 校准决策为 `auto` 且 `expected_decision == "auto"`。
/// 一致率 = 高置信档里符合 expected 的比例。
///
/// 实测（19 张融合夹具）：高置信档 train 5 条全部符合 expected（一致率 1.000）；
/// 旧口径（只看 confidence ≥ 0.80）把「全低质源一致 1.0」放成 auto，train 高置信档
/// 一致率 4/5 = 0.800 ⇒ 0.95 能拦住这种「档位与信任脱节」。0.95 允许极少量边界样例，
/// 但任何系统性漂移都会把一致率打穿。
pub const FUSION_MIN_TIER_AGREEMENT: f64 = 0.95;

/// 未知来源的保守信任默认值：0.0。
///
/// 与评估侧「缺映射按 0.0（fail-closed）」同一口径：未知源不能把建议抬到 auto，
/// 也不能作为「高信任反对源」制造 trust_conflict。
pub const UNKNOWN_SOURCE_TRUST: f32 = 0.0;

/// 源信任度归一：非有限值（NaN / ±∞）与负值按 0.0 处理（fail-closed）。
pub fn normalize_trust(trust: f32) -> f32 {
    if trust.is_finite() && trust > 0.0 {
        trust
    } else {
        0.0
    }
}

/// 生产可用的来源信任表：`source_id`（大小写/空白不敏感）→ `source_trust`。
///
/// 未知/空来源返回 [`UNKNOWN_SOURCE_TRUST`]（0.0，保守）。数值与评估侧夹具逐项一致，
/// 详见模块文档。
pub fn source_trust(source_id: &str) -> f32 {
    match source_id.trim().to_ascii_lowercase().as_str() {
        "acoustid" => 1.0,
        "mt.json" => 1.0,
        "nfo" => 0.95,
        "musicbrainz" | "discogs" => 0.9,
        "deezer" => 0.85,
        "itunes" => 0.8,
        "netease" => 0.6,
        "qq" | "qqmusic" => 0.55,
        _ => UNKNOWN_SOURCE_TRUST,
    }
}

/// 单条融合建议的信任校准证据。
#[derive(Debug, Clone, PartialEq)]
pub struct ProposalCalibration {
    /// 胜出源里最高的 `source_trust`（缺映射/非有限按 0）。
    pub winner_trust: Option<f32>,
    /// 反对源（`alternatives`）里最高的 `source_trust`；无备选为 None。
    pub dissent_trust: Option<f32>,
    /// 信任冲突：存在 trust 严格高于胜出源最高值的反对源。
    pub trust_conflict: bool,
    /// 该建议的校准决策：`"auto"` | `"review"` | `"none"`。
    pub decision: &'static str,
}

/// 信任校准后的单条建议决策（auto | review | none）。
///
/// auto 条件见模块文档；不满足时按 `confidence >= MIN_REVIEW` 降级为 review，
/// 否则 none（无 confidence 或低于 review 下限）。
///
/// **非有限输入 fail-closed**：`confidence` / `winner_trust` 为 NaN 或 ±∞ 时
/// 不会满足 `>=` 比较，最终落到 none；`winner_trust = Some(NaN)` 经
/// [`normalize_trust`] 视为 0.0，不会通过信任下限。
pub fn calibrated_proposal_decision(
    confidence: f32,
    support: usize,
    winner_trust: Option<f32>,
    trust_conflict: bool,
) -> &'static str {
    let winner_ok = winner_trust
        .map(normalize_trust)
        .is_some_and(|t| t >= FUSION_MIN_WINNER_TRUST);
    let auto_ok = confidence.is_finite()
        && confidence >= MIN_AUTO
        && support >= FUSION_MIN_SUPPORT
        && winner_ok
        && !trust_conflict;
    if auto_ok {
        "auto"
    } else if confidence.is_finite() && confidence >= MIN_REVIEW {
        "review"
    } else {
        "none"
    }
}

/// 多条建议 → 一条候选/整条专辑的决策：保守聚合（任一 review → review；
/// 全 auto → auto；空 → none）。
pub fn conservative_item_decision(decisions: &[&str]) -> &'static str {
    if decisions.is_empty() {
        "none"
    } else if decisions.iter().all(|d| *d == "auto") {
        "auto"
    } else if decisions.iter().any(|d| *d == "auto" || *d == "review") {
        "review"
    } else {
        "none"
    }
}

fn max_trust_with<F>(aliases: &[String], trust_of: &F) -> Option<f32>
where
    F: Fn(&str) -> f32,
{
    aliases
        .iter()
        .map(|s| normalize_trust(trust_of(s.trim())))
        .fold(None, |acc: Option<f32>, t| {
            Some(acc.map_or(t, |a| a.max(t)))
        })
}

/// 按给定信任函数校准一条建议：胜出信任 / 反对信任 / 信任冲突 / 决策。
///
/// `trust_of` 接收 `source_id` 返回其信任度；非有限/负值按 [`normalize_trust`]
/// fail-closed 成 0.0。评估侧用夹具 `source_trust` 映射，生产侧用 [`source_trust`]。
pub fn calibrate_sources_with<F>(
    confidence: f32,
    sources: &[String],
    alternative_sources: &[String],
    trust_of: F,
) -> ProposalCalibration
where
    F: Fn(&str) -> f32,
{
    let winner_trust = max_trust_with(sources, &trust_of);
    let dissent_trust = max_trust_with(alternative_sources, &trust_of);
    let trust_conflict = match (winner_trust, dissent_trust) {
        (Some(w), Some(d)) => d > w,
        _ => false,
    };
    let decision =
        calibrated_proposal_decision(confidence, sources.len(), winner_trust, trust_conflict);
    ProposalCalibration {
        winner_trust,
        dissent_trust,
        trust_conflict,
        decision,
    }
}

/// 按给定信任函数校准一条 [`FusedProposal`]（备选源从 `alternatives` 的首元素取）。
pub fn calibrate_proposal_with<F>(p: &FusedProposal, trust_of: F) -> ProposalCalibration
where
    F: Fn(&str) -> f32,
{
    let alternative_sources: Vec<String> = p
        .alternatives
        .iter()
        .map(|(source, _)| source.clone())
        .collect();
    calibrate_sources_with(p.confidence, &p.sources, &alternative_sources, trust_of)
}

/// 按生产的来源信任表（[`source_trust`]）校准一条融合建议。
pub fn calibrate_proposal(p: &FusedProposal) -> ProposalCalibration {
    calibrate_proposal_with(p, source_trust)
}

/// 一组融合建议（同一候选/同一专辑）→ 保守聚合后的校准决策。
pub fn conservative_fusion_decision(fields: &[FusedProposal]) -> &'static str {
    let decisions: Vec<&str> = fields
        .iter()
        .map(|p| calibrate_proposal(p).decision)
        .collect();
    conservative_item_decision(&decisions)
}

/// 评估侧便捷：夹具 `(source_id → trust)` 映射 → 信任函数。
///
/// 映射缺失返回 0.0（fail-closed）；映射值在建表时已 [`normalize_trust`]。
pub fn trust_lookup<'a>(trusts: &'a BTreeMap<&'a str, f32>) -> impl Fn(&str) -> f32 + 'a {
    move |source_id: &str| trusts.get(source_id.trim()).copied().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposal(confidence: f32, sources: &[&str], alternatives: &[(&str, &str)]) -> FusedProposal {
        let sources: Vec<String> = sources.iter().map(|s| (*s).to_string()).collect();
        FusedProposal {
            field: "artist".to_string(),
            value: "The Lanterns".to_string(),
            from: sources.first().cloned(),
            alternatives: alternatives
                .iter()
                .map(|(s, v)| ((*s).to_string(), (*v).to_string()))
                .collect(),
            sources,
            confidence,
        }
    }

    #[test]
    fn source_trust_table_is_case_and_whitespace_insensitive() {
        assert_eq!(source_trust("musicbrainz"), 0.9);
        assert_eq!(source_trust(" MusicBrainz "), 0.9);
        assert_eq!(source_trust("DISCOGS"), 0.9);
        assert_eq!(source_trust("nfo"), 0.95);
        assert_eq!(source_trust("mt.json"), 1.0);
        assert_eq!(source_trust("acoustid"), 1.0);
        assert_eq!(source_trust("itunes"), 0.8);
        assert_eq!(source_trust("deezer"), 0.85);
        assert_eq!(source_trust("netease"), 0.6);
        assert_eq!(source_trust("qq"), 0.55);
        assert_eq!(source_trust("qqmusic"), 0.55);
        // 未知/空来源：保守默认 0.0。
        assert_eq!(source_trust("unknown-source"), UNKNOWN_SOURCE_TRUST);
        assert_eq!(source_trust(""), UNKNOWN_SOURCE_TRUST);
        assert_eq!(source_trust("   "), UNKNOWN_SOURCE_TRUST);
    }

    /// sidecar 常量与共享信任表是同一口径（`nfo::TRUST_*` 不再另立一套 0.9/1.0）。
    #[test]
    fn nfo_constants_match_shared_trust_table() {
        assert_eq!(crate::nfo::TRUST_MT_JSON, source_trust("mt.json"));
        assert_eq!(crate::nfo::TRUST_NFO, source_trust("nfo"));
    }

    #[test]
    fn normalize_trust_fails_closed_on_non_finite_and_negative() {
        assert_eq!(normalize_trust(0.9), 0.9);
        assert_eq!(normalize_trust(0.0), 0.0);
        assert_eq!(normalize_trust(-0.1), 0.0);
        assert_eq!(normalize_trust(f32::NAN), 0.0);
        assert_eq!(normalize_trust(f32::INFINITY), 0.0);
        assert_eq!(normalize_trust(f32::NEG_INFINITY), 0.0);
    }

    #[test]
    fn trusted_majority_is_auto_but_low_quality_majority_is_review() {
        // 高质源 2:1：胜出信任 0.9 >= 0.85，反对源 0.6 不高于 0.9 -> auto。
        let trusted = calibrate_proposal(&proposal(
            0.8,
            &["musicbrainz", "discogs"],
            &[("netease", "Various Artists")],
        ));
        assert_eq!(trusted.winner_trust, Some(0.9));
        assert_eq!(trusted.dissent_trust, Some(0.6));
        assert!(!trusted.trust_conflict);
        assert_eq!(trusted.decision, "auto");

        // 低质源 2:1：胜出信任 0.6 < 0.85，反对源 0.9 更高 -> 冲突 + review。
        let low_quality = calibrate_proposal(&proposal(
            0.8,
            &["netease", "qq"],
            &[("musicbrainz", "The Lanterns")],
        ));
        assert_eq!(low_quality.winner_trust, Some(0.6));
        assert_eq!(low_quality.dissent_trust, Some(0.9));
        assert!(low_quality.trust_conflict);
        assert_eq!(low_quality.decision, "review");
    }

    #[test]
    fn trust_conflict_blocks_even_when_winner_trust_passes_floor() {
        // 胜出：iTunes 0.8 + deezer 0.85 -> max 0.85 刚好过线；反对：MB 0.9 > 0.85。
        let conflict = calibrate_proposal(&proposal(
            0.8,
            &["itunes", "deezer"],
            &[("musicbrainz", "The Lanterns")],
        ));
        assert_eq!(conflict.winner_trust, Some(0.85));
        assert_eq!(conflict.dissent_trust, Some(0.9));
        assert!(conflict.trust_conflict);
        assert_eq!(conflict.decision, "review");
    }

    #[test]
    fn unknown_sources_cannot_reach_auto() {
        // 两个未知源一致（confidence 1.0）：胜出信任 0.0 < 0.85 -> review。
        let unknown = calibrate_proposal(&proposal(1.0, &["unknown-a", "unknown-b"], &[]));
        assert_eq!(unknown.winner_trust, Some(UNKNOWN_SOURCE_TRUST));
        assert_eq!(unknown.decision, "review");

        // 未知源胜出 + 已知源反对：信任冲突，review。
        let opposed = calibrate_proposal(&proposal(
            0.8,
            &["unknown-a", "unknown-b"],
            &[("musicbrainz", "The Lanterns")],
        ));
        assert!(opposed.trust_conflict);
        assert_eq!(opposed.decision, "review");
    }

    #[test]
    fn non_finite_trust_values_fail_closed() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            let cal = calibrate_sources_with(
                1.0,
                &["source-a".to_string(), "source-b".to_string()],
                &[],
                |_| bad,
            );
            assert_eq!(cal.winner_trust, Some(0.0), "非有限/负 trust 按 0：{bad}");
            assert_eq!(cal.decision, "review", "trust={bad} 不得 auto");
        }
        // confidence 非有限同样 fail-closed 到 none。
        assert_eq!(
            calibrated_proposal_decision(f32::NAN, 2, Some(0.9), false),
            "none"
        );
        assert_eq!(
            calibrated_proposal_decision(f32::INFINITY, 2, Some(0.9), false),
            "none"
        );
        assert_eq!(
            calibrated_proposal_decision(f32::NEG_INFINITY, 2, Some(0.9), false),
            "none"
        );
        // winner_trust 非有限即便直接传入也不算过线。
        assert_eq!(
            calibrated_proposal_decision(0.8, 2, Some(f32::NAN), false),
            "review"
        );
    }

    #[test]
    fn single_source_support_is_review_even_with_trusted_source() {
        // 高信任源独一票：confidence 0.5、support 1 -> review（不是 auto）。
        let single = calibrate_proposal(&proposal(0.5, &["nfo"], &[]));
        assert_eq!(single.winner_trust, Some(0.95));
        assert_eq!(single.decision, "review");
        // 即便 confidence 被抬到 0.8，support=1 也过不了硬规则。
        assert_eq!(
            calibrated_proposal_decision(0.8, 1, Some(0.95), false),
            "review"
        );
    }

    #[test]
    fn conservative_aggregation_downgrades_on_any_review_or_none() {
        assert_eq!(conservative_item_decision(&[]), "none");
        assert_eq!(conservative_item_decision(&["auto", "auto"]), "auto");
        assert_eq!(conservative_item_decision(&["auto", "review"]), "review");
        assert_eq!(conservative_item_decision(&["auto", "none"]), "review");
        assert_eq!(conservative_item_decision(&["none", "none"]), "none");

        let auto = proposal(1.0, &["musicbrainz", "discogs"], &[]);
        let review = proposal(0.5, &["nfo"], &[]);
        assert_eq!(
            conservative_fusion_decision(&[auto.clone(), auto.clone()]),
            "auto"
        );
        assert_eq!(conservative_fusion_decision(&[auto, review]), "review");
        assert_eq!(conservative_fusion_decision(&[]), "none");
    }

    #[test]
    fn trust_lookup_defaults_missing_source_to_zero() {
        let mut map: BTreeMap<&str, f32> = BTreeMap::new();
        map.insert("musicbrainz", 0.9);
        let lookup = trust_lookup(&map);
        assert_eq!(lookup("musicbrainz"), 0.9);
        assert_eq!(lookup(" musicbrainz "), 0.9);
        assert_eq!(lookup("missing"), 0.0);
    }
}
