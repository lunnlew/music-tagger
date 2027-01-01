//! mt-eval：golden 金标回放与门禁（spec/SPEC-m-tooling.md / T43–T44）。

#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod eval;
pub mod fusion_calib;
pub mod golden;
pub mod replay;
pub mod report;
pub mod shadow;
pub mod thresholds;

pub use eval::{GateReport, ScanRow, candidates_for, evaluate, run_gate, scan};
pub use fusion_calib::{
    FusionCurrent, FusionDistribution, FusionFailure, FusionFixture, FusionItem, FusionSplitStats,
    ProposalSummary, ProposalTrust, SCHEMA as FUSION_SCHEMA, ThresholdComparison,
    caliber_description, calibrated_proposal_decision, conservative_item_decision,
    decision_from_confidence, fusion_verdict, load_fusion_dir, summarize,
};
pub use golden::{GoldenAlbum, is_holdout_id, to_local_meta};
pub use replay::{
    CandidateAlbum, CandidateScore, Confusion, Counts, FIELD_NAMES, FieldDiff, FieldF1Stats,
    FieldScore, FixtureCandidate, FixtureTrack, GateVerdict, ItemOutcome, REQUIRED_HARD_CASES,
    ReplayError, ReplayReport, SCHEMA, SplitStats, Thresholds, covered_hard_cases, gate_verdict,
    is_dangerous, load_dir, load_file, missing_hard_cases, replay, run_replay_gate, validate_album,
    validate_set, wilson_lower_95,
};
pub use report::{render_fusion_report, render_human_report};
pub use shadow::{
    REAL_LIBRARY_HARD_CASE, SampleAlbum, SampleExpected, ShadowItem, ShadowPick, ShadowReport,
    ShadowSample, compare, compare_album, compare_default, load_samples,
};
// 决策阈值：唯一来源（`eval` / `replay` / `fusion_calib` 三道门禁共用，见 `thresholds` 模块）。
pub use thresholds::{
    FUSION_MAX_CONFLICT_MISADOPT, FUSION_MIN_SUPPORT, FUSION_MIN_TIER_AGREEMENT,
    FUSION_MIN_WINNER_TRUST, MARGIN, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW,
};

/// cargo test 冒烟：金标必须能加载（数量与非 holdout 划分）。
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn golden_v1_loads_and_splits() {
        let p =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/v1/known-good.jsonl");
        let albums = golden::load(&p).expect("golden 应可加载");
        assert!(!albums.is_empty(), "known-good 不能为空");
        let (train, holdout, _) = golden::split_stats(&albums);
        assert!(train > 0);
        assert!(holdout > 0, "holdout 30% 应非空");
    }

    #[test]
    fn gate_recall_meets_threshold_on_train() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/v1");
        let rep = run_gate(&p).expect("门禁应通过");
        assert!(rep.auto_recall >= 0.95, "auto recall {}", rep.auto_recall);
    }

    #[test]
    fn golden_gate_and_candidate_gate_share_thresholds() {
        // M-351-3：两道门禁必须用同一份阈值常量，不是各自复制一份字面量
        // （改一处另一处静默沿用旧值 → 两道门禁口径漂移且无告警）。
        // 把共享常量的字面值钉住：改阈值 = 显式改口径，必须同时复跑两道门禁。
        assert_eq!(thresholds::MIN_AUTO, 0.80);
        assert_eq!(thresholds::MIN_REVIEW, 0.50);
        assert_eq!(thresholds::MARGIN, 0.05);
        assert_eq!(thresholds::MIN_AUTO_RECALL, 0.95);
        // 多源融合门禁阈值（#1031 第 4 片后半）：改值 = 显式改口径，必须复跑融合门禁。
        assert_eq!(thresholds::FUSION_MIN_WINNER_TRUST, 0.85);
        assert_eq!(thresholds::FUSION_MIN_SUPPORT, 2);
        assert_eq!(thresholds::FUSION_MAX_CONFLICT_MISADOPT, 0.0);
        assert_eq!(thresholds::FUSION_MIN_TIER_AGREEMENT, 0.95);
        // replay 侧引用的是同一份常量（不是另立一套）。
        assert_eq!(replay::MIN_AUTO, thresholds::MIN_AUTO);
        assert_eq!(replay::MIN_REVIEW, thresholds::MIN_REVIEW);
        assert_eq!(replay::MARGIN, thresholds::MARGIN);
        assert_eq!(replay::MIN_AUTO_RECALL, thresholds::MIN_AUTO_RECALL);
        // 候选级报告暴露的阈值必须就是共享常量。
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1");
        let rep = replay::replay(&replay::load_dir(&dir).expect("候选夹具应可加载"));
        assert_eq!(rep.thresholds.min_auto, thresholds::MIN_AUTO);
        assert_eq!(rep.thresholds.min_review, thresholds::MIN_REVIEW);
        assert_eq!(rep.thresholds.margin, thresholds::MARGIN);
        assert!(
            rep.fusion.is_none(),
            "既有 61 张夹具没有 fusion 数据，报告不得新增该键（schema 向后兼容）"
        );
    }

    #[test]
    fn gate_detects_regression() {
        // 构造一张「期望 release 配错」的专辑：decide 会指向它，应记失败
        let bad = golden::GoldenAlbum {
            id: "reg-bad".to_string(),
            fidelity: "known-good".to_string(),
            artist: "諐鯋龃".to_string(),
            album: "濑莄墆".to_string(),
            year: Some(2003),
            tracks: vec![
                golden::GoldenTrack {
                    title: Some("瓍覌薶廒".to_string()),
                    duration_sec: 342,
                },
                golden::GoldenTrack {
                    title: Some("踗惂".to_string()),
                    duration_sec: 269,
                },
            ],
            expected: golden::Expected {
                decision: "auto".to_string(),
                release: Some(golden::GoldenRelease {
                    artist: "鹎簎".to_string(), // 错的艺术家 → 期望候选分很低
                    album: "锇嶭".to_string(),
                    year: Some(2000),
                    source_trust: 0.9,
                }),
            },
        };
        // id 必须落在 train（30% holdout 会被跳过）
        let mut bad = bad;
        for i in 0..10 {
            bad.id = format!("reg-bad-{i}");
            if !golden::is_holdout(&bad) {
                break;
            }
        }
        let rep = evaluate(&[bad.clone()]);
        assert!(rep.train >= 1, "测试样例必须落入 train");
        assert_eq!(rep.failures.len(), 1, "配错的期望必须被抓出来");
        assert_eq!(rep.auto_correct, 0);
    }
}
