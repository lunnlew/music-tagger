//! 自动化策略（§19.2 / T31）：L0–L3 分级与决策。
//!
//! 铁律：L4（完全自动、无人工）永远不存在。
//! L1 只补空字段；覆盖非空字段必须 L2 且精度门控通过。

use mt_core::CircuitState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// 只读：扫描与建议，不写
    L0,
    /// 只补空字段，置信度 ≥ 0.90
    L1,
    /// 可在精度门控下覆盖非空字段，≥ 0.85
    L2,
    /// 保守覆盖 + 更严阈值，≥ 0.95
    L3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 自动写入
    Write,
    /// 生成建议，等待复核
    Suggest,
    /// 锁/门控阻止
    Blocked,
}

#[derive(Debug, Clone, Copy)]
pub struct PolicyInput {
    pub level: Level,
    pub confidence: f32,
    /// 目标字段当前为空（L1 只此情形可写）
    pub field_empty: bool,
    pub circuit: CircuitState,
    /// 该曲目被锁（业务锁/工程锁）
    pub locked: bool,
    /// 来源可信度（本地 sidecar 更高）
    pub source_trust: f32,
}

pub fn decide(i: &PolicyInput) -> Action {
    if i.locked {
        return Action::Blocked;
    }
    // 熔断期间所有等级都降级为建议
    if matches!(i.circuit, CircuitState::Suspended) {
        return Action::Suggest;
    }

    let threshold = match i.level {
        Level::L0 => return Action::Suggest,
        Level::L1 => 0.90,
        Level::L2 => 0.85,
        Level::L3 => 0.95,
    };
    if i.confidence < threshold {
        return Action::Suggest;
    }
    if !i.field_empty && i.level == Level::L1 {
        return Action::Suggest; // L1 不许覆盖已有值
    }
    // 低可信来源不允许自动覆盖（插件的信任上限 0.05 体现在 confidence 里）
    if !i.field_empty && i.source_trust < 0.5 {
        return Action::Suggest;
    }
    Action::Write
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(level: Level, conf: f32, empty: bool) -> PolicyInput {
        PolicyInput {
            level,
            confidence: conf,
            field_empty: empty,
            circuit: CircuitState::Auto,
            locked: false,
            source_trust: 0.9,
        }
    }

    #[test]
    fn l0_never_writes() {
        assert_eq!(decide(&input(Level::L0, 0.99, true)), Action::Suggest);
    }

    #[test]
    fn l1_only_fills_empty_fields() {
        assert_eq!(decide(&input(Level::L1, 0.95, true)), Action::Write);
        assert_eq!(decide(&input(Level::L1, 0.95, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L1, 0.85, true)), Action::Suggest);
    }

    #[test]
    fn l2_can_overwrite_above_threshold() {
        assert_eq!(decide(&input(Level::L2, 0.86, false)), Action::Write);
        assert_eq!(decide(&input(Level::L2, 0.80, false)), Action::Suggest);
    }

    #[test]
    fn l3_needs_very_high_confidence() {
        assert_eq!(decide(&input(Level::L3, 0.96, false)), Action::Write);
        assert_eq!(decide(&input(Level::L3, 0.90, false)), Action::Suggest);
    }

    #[test]
    fn suspended_downgrades_everything() {
        let mut i = input(Level::L3, 0.99, true);
        i.circuit = CircuitState::Suspended;
        assert_eq!(decide(&i), Action::Suggest);
    }

    #[test]
    fn locked_is_blocked_even_at_l3() {
        let mut i = input(Level::L3, 0.99, true);
        i.locked = true;
        assert_eq!(decide(&i), Action::Blocked);
    }

    #[test]
    fn low_trust_source_cannot_overwrite() {
        let mut i = input(Level::L2, 0.99, false);
        i.source_trust = 0.3;
        assert_eq!(decide(&i), Action::Suggest);
    }
}
