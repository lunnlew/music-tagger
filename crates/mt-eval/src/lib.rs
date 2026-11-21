//! mt-eval：golden 金标回放与门禁（spec/SPEC-m-tooling.md / T43–T44）。

pub mod eval;
pub mod golden;

pub use eval::{candidates_for, evaluate, run_gate, GateReport};
pub use golden::{to_local_meta, GoldenAlbum};

/// cargo test 冒烟：金标必须能加载（数量与非 holdout 划分）。
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn golden_v1_loads_and_splits() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden/v1/known-good.jsonl");
        let albums = golden::load(&p).expect("golden 应可加载");
        assert!(!albums.is_empty(), "known-good 不能为空");
        let (train, holdout, _) = golden::split_stats(&albums);
        assert!(train > 0);
        assert!(holdout > 0, "holdout 30% 应非空");
    }

    #[test]
    fn gate_recall_meets_threshold_on_train() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/golden/v1");
        let rep = run_gate(&p).expect("门禁应通过");
        assert!(rep.auto_recall >= 0.95, "auto recall {}", rep.auto_recall);
    }
}