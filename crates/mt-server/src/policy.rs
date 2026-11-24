//! 自动化策略（§19.2 / T31）：L0–L3 分级与决策。
//!
//! 铁律：L4（完全自动、无人工）永远不存在。
//!
//! 级别 = **机器能替人做多少事**，必须单调：越高做的事越多、门槛越松。
//! 之前的定义是反的（L2 覆盖阈值 0.85 比 L3 的 0.95 更松），
//! 用户读「L3」以为是「更自动」，实际更保守——现在按单调重排：
//!
//! | 级别 | 允许写什么 | 置信度门槛 |
//! |---|---|---|
//! | L0 | 只生成建议 | — |
//! | L1 | 只补空字段 | ≥ 0.90 |
//! | L2 | 可覆盖已有字段 | ≥ 0.90 |
//! | L3 | 可覆盖已有字段 | ≥ 0.85（更松 = 自动化更多） |
//!
//! L1 不许覆盖已有值：补空是「加法」，写错只是多个错值；覆盖是「减法」，
//! 会抹掉原本正确的信息——竞品最严重的数据事故都出在覆盖式批量写入上。

use mt_core::CircuitState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// 只读：扫描与建议，不写
    L0,
    /// 只补空字段，置信度 ≥ 0.90
    L1,
    /// 可覆盖非空字段，置信度 ≥ 0.90
    L2,
    /// 可覆盖非空字段，置信度 ≥ 0.85（门槛更松，自动化更多）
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
        Level::L2 => 0.90,
        // L3 门槛更松：级别越高，机器能替人做越多事
        Level::L3 => 0.85,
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
        assert_eq!(decide(&input(Level::L2, 0.91, false)), Action::Write);
        assert_eq!(decide(&input(Level::L2, 0.89, false)), Action::Suggest);
    }

    #[test]
    fn l3_is_more_permissive_than_l2() {
        // 级别越高做的事越多、门槛越松：L3 能在 L2 够不着的分数上写入
        assert_eq!(decide(&input(Level::L3, 0.86, false)), Action::Write);
        assert_eq!(decide(&input(Level::L2, 0.86, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L3, 0.84, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L3, 0.96, false)), Action::Write);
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
