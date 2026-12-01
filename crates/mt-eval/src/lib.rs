//! mt-eval：golden 金标回放与门禁（spec/SPEC-m-tooling.md / T43–T44）。

#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod eval;
pub mod golden;
pub mod replay;

pub use eval::{GateReport, ScanRow, candidates_for, evaluate, run_gate, scan};
pub use golden::{GoldenAlbum, is_holdout_id, to_local_meta};
pub use replay::{
    CandidateAlbum, CandidateScore, Confusion, Counts, FixtureCandidate, FixtureTrack, ItemOutcome,
    MARGIN, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW, REQUIRED_HARD_CASES, ReplayError, ReplayReport,
    SCHEMA, SplitStats, Thresholds, covered_hard_cases, is_dangerous, load_dir, load_file,
    missing_hard_cases, replay, run_replay_gate, validate_album, validate_set, wilson_lower_95,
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
    fn gate_detects_regression() {
        // 构造一张「期望 release 配错」的专辑：decide 会指向它，应记失败
        let bad = golden::GoldenAlbum {
            id: "reg-bad".to_string(),
            fidelity: "known-good".to_string(),
            artist: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            year: Some(2003),
            tracks: vec![
                golden::GoldenTrack {
                    title: Some("以父之名".to_string()),
                    duration_sec: 342,
                },
                golden::GoldenTrack {
                    title: Some("晴天".to_string()),
                    duration_sec: 269,
                },
            ],
            expected: golden::Expected {
                decision: "auto".to_string(),
                release: Some(golden::GoldenRelease {
                    artist: "王菲".to_string(), // 错的艺术家 → 期望候选分很低
                    album: "寓言".to_string(),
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
