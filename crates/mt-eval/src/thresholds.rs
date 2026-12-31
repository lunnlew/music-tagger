//! 决策与门禁阈值（**唯一来源**）。
//!
//! 既有 golden 门禁（[`crate::eval`]）与候选级 replay 门禁（[`crate::replay`]）
//! 必须用同一份阈值：两处各写一份字面量时，改了一处另一处会静默沿用旧值，
//! 两道门禁口径漂移且无任何告警（评审 M-351-3）。
//!
//! 改这里的值 = 显式变更口径，必须同时复跑：
//! - `mt-eval --set tests/golden/v1 gate`（旧 golden 门禁）
//! - `mt-eval replay --dir tests/golden/candidates/v1`（候选级门禁）

/// auto 判定下限：top1 分 ≥ 该值且与 top2 的分差 ≥ [`MARGIN`] 才自动采纳。
///
/// **#1031 第 4 片多源融合校准实测（维持 0.80，不上调至 0.85）**：
/// 融合夹具 `mt-eval fusion-gate --dir tests/golden/fusion/v1`（8 张，
/// 每条取最高建议 confidence 后 `{"0.5": 2, "0.8": 4, "1.0": 2}`）：
/// - `MIN_AUTO=0.80`：auto 6 条、危险误配 2 条（网易云/QQ 两个低质源 2:1 误配，
///   `fuse_candidates` 的 0.8 档不看 `source_trust`）；
/// - `MIN_AUTO=0.85`：auto 2 条、危险误配 0 条，但**复跑既有 replay-gate 会红**：
///   `cand-empty-no-local-titles`（0.834）与 `cand-empty-tags-tanya-noalbum`（0.846）
///   两张真实 auto 夹具被误杀成 Review（train failures=2）。
///
/// 设计 §4 要求 `replay-gate` 全绿、无回归，因此**不**改 `MIN_AUTO`；低质源 2:1
/// 误配风险记为残余，应在 `fuse_candidates` 的置信度里引入 `source_trust` 权重，
/// 而不是靠抬高全局 auto 阈值误杀单源真配对。
pub const MIN_AUTO: f32 = 0.80;

/// 低于该分判 NoMatch（否则判 Review）。
pub const MIN_REVIEW: f32 = 0.50;

/// top1 与 top2 的最小分差：差不过说明分不清，必须人工复核。
pub const MARGIN: f32 = 0.05;

/// auto recall 下限（门禁用，train 子集口径）。
pub const MIN_AUTO_RECALL: f64 = 0.95;
