//! 复核（review）域。
//!
//! review_item 表（评审队列）已删除（Q9 裁决：生产代码无人写入、恒空，
//! 复核队列由 `scrape_proposal` 承担，见 SPEC-migrate-accept-semantics / ADR-0001）。
//! 这里只保留噪声预算公式：自动化设置与熔断还在用它。

/// 预算 = clamp(5% × 曲目数, 10, 200)；超出即暂停自动化。
pub const BUDGET_RATIO: f64 = 0.05;
pub const BUDGET_MAX: i64 = 200;
pub const BUDGET_MIN: i64 = 10;

pub fn budget_for(total_tracks: i64) -> i64 {
    ((total_tracks as f64 * BUDGET_RATIO).ceil() as i64).clamp(BUDGET_MIN, BUDGET_MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn budget_clamps_between_10_and_200() {
        assert_eq!(budget_for(10), 10);
        assert_eq!(budget_for(100), 10); // 5% = 5 → 下限 10
        assert_eq!(budget_for(1000), 50);
        assert_eq!(budget_for(100_000), 200); // 上限 200
    }
}
