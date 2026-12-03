//! 准确率门控（§19.7 / T30）：Wilson 下界 + 自动化状态机。
//!
//! 原则：用「置信区间下界」而不是点估计判定精度——样本少时下界
//! 会被压低，宁可多抽检，不让低置信度批量写入。

/// Wilson 得分区间下界（95%，z=1.96）。
///
/// 两种「没有可用数据」都返回 `None`：
/// - `n == 0`：没有样本；
/// - `k > n`：**非法计数**（成功数不可能超过样本数）。不拦时 `p = k/n > 1`，
///   根号内为负 ⇒ `sqrt` 得 `NaN`，而 `clamp(0, 1)` 不会把 `NaN` 救回来，
///   `Some(NaN)` 流入状态机后与阈值的比较恒为 `false` ⇒ 熔断被 fail-open 绕过（#412）。
///
/// 非法计数返回 `None` 与参考实现 `crates/mt-eval/src/replay.rs::wilson_lower_95`
/// 口径一致（#413）：两份实现不再各说各话。
pub fn wilson_lower(k: u64, n: u64) -> Option<f64> {
    if n == 0 || k > n {
        return None;
    }
    let z = 1.96;
    let z2 = z * z;
    let p = k as f64 / n as f64;
    let denom = 1.0 + z2 / n as f64;
    let center = p + z2 / (2.0 * n as f64);
    let margin = z * ((p * (1.0 - p) / n as f64 + z2 / (4.0 * n as f64 * n as f64)).sqrt());
    Some(((center - margin) / denom).clamp(0.0, 1.0))
}

/// 自动化状态机：AUTO →（精度下界跌破阈值）→ SUSPENDED
/// →（人工介入 + 抽检达标）→ PROBATION 限量放行 → AUTO。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CircuitState {
    Auto,
    Suspended,
    Probation,
}

#[derive(Debug, Clone, Copy)]
pub struct BreakCfg {
    /// 最少样本数；不足时不下结论（保持 Auto，但持续抽检）
    pub min_samples: u64,
    /// 精度下界阈值（低于即 SUSPENDED）
    pub lb_threshold: f64,
    /// 人工介入后抽检多少批进入 PROBATION
    pub probation_after_batches: u32,
}

impl Default for BreakCfg {
    fn default() -> Self {
        Self {
            min_samples: 30,
            lb_threshold: 0.95,
            probation_after_batches: 2,
        }
    }
}

/// 给定抽检结果与当前状态，判定下一步。
///
/// `None` 下界（没有样本 / 非法计数 `k > n`）**不移动状态**：没有可用数据时
/// 保持原状，尤其不能让 `Probation` 在非法计数下被放行回 `Auto`（#412）。
pub fn next_state(
    cur: CircuitState,
    k: u64,
    n: u64,
    cfg: &BreakCfg,
    manual_checked_batches: u32,
) -> CircuitState {
    let lb = wilson_lower(k, n);
    match (cur, lb) {
        (_, None) => cur, // 没数据维持原状
        (CircuitState::Auto, Some(lb)) => {
            if n < cfg.min_samples {
                CircuitState::Auto
            } else if lb < cfg.lb_threshold {
                CircuitState::Suspended
            } else {
                CircuitState::Auto
            }
        }
        (CircuitState::Suspended, Some(lb)) => {
            if n < cfg.min_samples {
                CircuitState::Suspended
            } else if lb >= cfg.lb_threshold
                && manual_checked_batches >= cfg.probation_after_batches
            {
                CircuitState::Probation
            } else {
                CircuitState::Suspended
            }
        }
        (CircuitState::Probation, Some(lb)) => {
            if lb < cfg.lb_threshold {
                CircuitState::Suspended // 限流期又失准 → 直接再熔断
            } else {
                CircuitState::Auto
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_zero_samples_is_none() {
        assert_eq!(wilson_lower(0, 0), None);
    }

    #[test]
    fn wilson_penalizes_small_samples() {
        // 全对：样本越多下界越高（越敢信）
        let small = wilson_lower(10, 10).unwrap();
        let large = wilson_lower(1000, 1000).unwrap();
        assert!(large > small, "大样本下界应更高: {small} vs {large}");
        assert!(large > 0.99);
    }

    #[test]
    fn wilson_counts_wrong_answers() {
        let perfect = wilson_lower(100, 100).unwrap();
        let imperfect = wilson_lower(90, 100).unwrap();
        assert!(perfect > imperfect);
        assert!(imperfect < 0.95, "90% 点估计的下界必须 < 0.95");
    }

    #[test]
    fn state_machine_flows() {
        let cfg = BreakCfg::default();

        // 全对，样本足 → Auto
        assert_eq!(
            next_state(CircuitState::Auto, 100, 100, &cfg, 0),
            CircuitState::Auto
        );
        // 失准 → Suspended
        assert_eq!(
            next_state(CircuitState::Auto, 85, 100, &cfg, 0),
            CircuitState::Suspended
        );
        // 人工检查 2 批后恢复 → Probation
        assert_eq!(
            next_state(CircuitState::Suspended, 100, 100, &cfg, 2),
            CircuitState::Probation
        );
        // 样本不足不能放行
        assert_eq!(
            next_state(CircuitState::Suspended, 5, 5, &cfg, 2),
            CircuitState::Suspended
        );
        // Probation 期间失准 → 立刻再熔断
        assert_eq!(
            next_state(CircuitState::Probation, 80, 100, &cfg, 0),
            CircuitState::Suspended
        );
        // Probation 良好 → 回 Auto（99/100 的下界仍只有 0.943，需更大样本）
        assert_eq!(
            next_state(CircuitState::Probation, 99, 100, &cfg, 0),
            CircuitState::Suspended
        );
        assert_eq!(
            next_state(CircuitState::Probation, 999, 1000, &cfg, 0),
            CircuitState::Auto
        );
    }

    // —— Wilson 下界：0 / 1 / 越界端点 ——

    /// 置信度下界 0 端点：全错（k=0）时下界恰为 0，夹取后不出现负数。
    #[test]
    fn wilson_zero_correct_lower_bound_is_zero() {
        let lb = wilson_lower(0, 100).expect("n>0");
        assert_eq!(lb, 0.0, "全错的下界应被夹到 0");
    }

    /// 置信度下界 1 端点：全对也小于 1（小样本惩罚），不会顶到 1。
    #[test]
    fn wilson_all_correct_lower_bound_is_below_one() {
        let lb = wilson_lower(100, 100).expect("n>0");
        assert!(lb < 1.0, "全对的下界也必须 < 1：{lb}");
        assert!(
            (lb - 0.963_005_192_523_998).abs() < 1e-12,
            "n=100 全对的 Wilson 下界应约为 0.963005：{lb}"
        );
    }

    /// 越界（k > n）：非法计数不参与判定，返回 `None`，
    /// 与参考实现 `crates/mt-eval/src/replay.rs`（`wilson_lower_95`：n=0 或
    /// k>n 返回 None）口径一致（#412 选项 A / #413）。
    #[test]
    fn wilson_k_greater_than_n_should_be_none() {
        assert_eq!(
            wilson_lower(101, 100),
            None,
            "期望：k>n 属非法计数，应返回 None（与 mt-eval 的 wilson_lower_95 一致）"
        );
    }

    // —— next_state：阈值等号、min_samples 等号、越界 NaN 的合流 ——

    /// 下界恰好等于阈值：Auto 不熔断、Suspended 可进 Probation、Probation 回 Auto。
    /// 钉住三个分支的严格/非严格比较方向（这是当前契约，非 fail-open）。
    #[test]
    fn threshold_equality_branches_use_not_below() {
        let lb = wilson_lower(100, 100).expect("n>0");
        let cfg = BreakCfg {
            lb_threshold: lb, // 令比较恰好取等号
            ..BreakCfg::default()
        };
        assert_eq!(
            next_state(CircuitState::Auto, 100, 100, &cfg, 0),
            CircuitState::Auto,
            "lb == threshold 时 Auto 不熔断（lb < threshold 为 false）"
        );
        assert_eq!(
            next_state(CircuitState::Suspended, 100, 100, &cfg, 2),
            CircuitState::Probation,
            "lb == threshold 时 Suspended 可进 Probation（lb >= threshold 为 true）"
        );
        assert_eq!(
            next_state(CircuitState::Probation, 100, 100, &cfg, 0),
            CircuitState::Auto,
            "lb == threshold 时 Probation 回 Auto（lb < threshold 为 false）"
        );
    }

    /// min_samples 边界：n=29 样本不足不判；n=30 恰好开始判（全对下界仍 <0.95）。
    #[test]
    fn min_samples_equality_starts_deciding() {
        let cfg = BreakCfg::default(); // min_samples = 30
        assert_eq!(
            next_state(CircuitState::Auto, 29, 29, &cfg, 0),
            CircuitState::Auto,
            "n < min_samples 时不下结论"
        );
        assert_eq!(
            next_state(CircuitState::Auto, 30, 30, &cfg, 0),
            CircuitState::Suspended,
            "n == min_samples 就开始用下界判定；30/30 的下界 ≈0.8865 < 0.95"
        );
    }

    /// 越界样本数（k > n）：非法计数表示「没有可用数据」，状态机**不移动状态**
    /// ——尤其不得让 Probation 回到 Auto（限流期被放行是写入闸门上的真实风险）。
    ///
    /// 三个状态都钉住 `(_, None) => cur` 这一支（#412 选项 A）。
    #[test]
    fn out_of_range_lower_bound_must_not_release_probation() {
        let cfg = BreakCfg::default();
        assert_eq!(
            next_state(CircuitState::Probation, 101, 100, &cfg, 0),
            CircuitState::Probation,
            "期望：非法计数下不得放行（Probation 不应回到 Auto）"
        );
        assert_eq!(
            next_state(CircuitState::Auto, 101, 100, &cfg, 0),
            CircuitState::Auto,
            "非法计数不移动状态"
        );
        assert_eq!(
            next_state(CircuitState::Suspended, 101, 100, &cfg, 9),
            CircuitState::Suspended,
            "非法计数不能让 Suspended 进 Probation"
        );
    }
}
