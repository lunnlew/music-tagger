//! 准确率门控（§19.7 / T30）：Wilson 下界 + 自动化状态机。
//!
//! 原则：用「置信区间下界」而不是点估计判定精度——样本少时下界
//! 会被压低，宁可多抽检，不让低置信度批量写入。

/// Wilson 得分区间下界（95%，z=1.96）。n=0 返回 None。
pub fn wilson_lower(k: u64, n: u64) -> Option<f64> {
    if n == 0 {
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
}
