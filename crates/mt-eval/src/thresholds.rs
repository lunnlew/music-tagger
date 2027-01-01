//! 决策与门禁阈值（评估侧入口）。
//!
//! 既有 golden 门禁（[`crate::eval`]）与候选级 replay 门禁（[`crate::replay`]）
//! 必须用同一份阈值：两处各写一份字面量时，改了一处另一处会静默沿用旧值，
//! 两道门禁口径漂移且无任何告警（评审 M-351-3）。
//!
//! **多源融合信任校准阈值（`MIN_AUTO` / `MIN_REVIEW` / `FUSION_*`）的唯一来源已迁到
//! [`mt_sources::trust`]**（迭代 8）：生产侧（`mt-server` 的 `/api/match` 融合视图与
//! 后台刮削自动采纳）与评估侧共用同一组常量与同一个决策规则，避免「门禁一套、生产一套」
//! 悄悄漂移。这里只做 re-export，既有 `crate::thresholds::*` 引用与文档口径不变。
//!
//! 改这里的值（或 [`mt_sources::trust`] 里的定义）= 显式变更口径，必须同时复跑：
//! - `mt-eval --set tests/golden/v1 gate`（旧 golden 门禁）
//! - `mt-eval replay --dir tests/golden/candidates/v1`（候选级门禁）
//! - `mt-eval replay-gate --engine fusion --dir tests/golden/fusion/v1`（多源融合门禁）
//! - `mt-eval replay-gate --engine track --dir tests/golden/candidates/v1`（逐曲门禁）
//! - `cargo test --locked --workspace --exclude mt-app`（生产侧融合/刮削用例）

pub use mt_sources::trust::{
    FUSION_MAX_CONFLICT_MISADOPT, FUSION_MIN_SUPPORT, FUSION_MIN_TIER_AGREEMENT,
    FUSION_MIN_WINNER_TRUST, MIN_AUTO, MIN_REVIEW,
};

/// auto recall 下限（门禁用，train 子集口径）。
pub const MIN_AUTO_RECALL: f64 = 0.95;

/// top1 与 top2 的最小分差：差不过说明分不清，必须人工复核。
pub const MARGIN: f32 = 0.05;
