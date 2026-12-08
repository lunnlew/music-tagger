//! 识别模式开关（#15 AC1 / #13 AC3）。
//!
//! 三种模式是「新识别规则」上线的三档台阶：
//!
//! | 模式 | 生效结论 | 专辑级对齐（v2 口径） |
//! |---|---|---|
//! | `legacy`（默认） | 逐曲独立识别 | **不跑**——新规则不上线 |
//! | `shadow` | 逐曲独立识别 | 跑，但只记录分歧：不改提案、不写盘 |
//! | `v2` | 专辑级对齐 | 即结论（引擎侧尚未落地） |
//!
//! 口径依据：
//!
//! - #15「What to build」：**新识别规则不直接上线**：先影子重算，输出
//!   「会改变 X 条、其中 Y 条现行是错的」，人工抽看后再切 `v2`；保留 `legacy` 回退开关。
//! - #1 §13（`spec/SPEC-recognition-engine-v1.md`）：增加识别模式开关
//!   `legacy` / `shadow` / `v2`；**默认 `legacy`**，影子通过后切 `v2`。
//!
//! 所以「专辑级对齐」属于**新规则**：默认档（`legacy`）不跑它。
//! 用户显式切到 `shadow` 才跑影子（仍然只记录分歧，结论不变），
//! 切回 `legacy` 随时可切——这就是规格里说的「保留 `legacy` 回退开关」。
//!
//! [`V2`] 目前**不能启用**：专辑级对齐成为结论的写回路径还没落地，
//! 且必须先过评估门禁（见 [`eval_gate`]）。两道门各自独立，理由见 [`v2_block_reason`]。

use rusqlite::Connection;

/// `legacy`：现行口径——逐曲独立识别是**唯一生效结论**，新规则不上线。
pub const LEGACY: &str = "legacy";

/// `shadow`：现行口径 + 影子——专辑级对齐照跑，但只记录分歧，不改结论、不写盘。
pub const SHADOW: &str = "shadow";

/// `v2`：专辑级对齐成为结论（引擎侧尚未落地，且必须先过评估门禁）。
pub const V2: &str = "v2";

/// 三个合法取值（**唯一来源**：配置项校验与界面下拉都从这里取）。
pub const MODES: [&str; 3] = [LEGACY, SHADOW, V2];

/// 取值是否合法：只认 [`MODES`] 里的三个。
pub fn is_valid(raw: &str) -> bool {
    MODES.contains(&raw)
}

/// 生效模式：缺失或**非法**一律回落 `legacy`。
///
/// 非法值回落而不是「猜一个」：默认档是最保守的一档，
/// 一个写错的 `recognize.mode` 不能悄悄变成另一种模式。
/// 写入侧另有校验（`routes/config.rs` 的 `api_config_put`），这里守的是**读**侧。
pub fn effective(raw: Option<&str>) -> &'static str {
    match raw {
        Some(SHADOW) => SHADOW,
        Some(V2) => V2,
        _ => LEGACY,
    }
}

/// 评估门禁：`v2` 能不能启用的**精度**判据。
///
/// 判据与写入闸门**同一把尺子**（[`mt_core::BreakCfg`] 的默认口径：
/// 抽检样本 ≥ 30 条、Wilson 95% 下界 ≥ 0.95），数据也取自同一张
/// `precision_stat` 表的全表求和（与熔断状态机 `automation::state_after`
/// 的查询逐字一致）。
///
/// 取「抽检下界」而不是「当前熔断状态」：样本不足时熔断状态仍是 `Auto`
/// （「不下结论」），拿它当门禁等于「没数据 ⇒ 放行」。
/// 这里要求**正向证据**：样本够且下界达标才算通过。
///
/// 返回 `(是否通过, 依据)`；依据会原样写进 API 的错误文案，用户看得懂为什么不能开。
pub fn eval_gate(conn: &Connection) -> (bool, String) {
    let (samples, correct, lb) = crate::automation::global_precision(conn);
    let cfg = mt_core::BreakCfg::default();
    if samples < cfg.min_samples {
        return (
            false,
            format!(
                "抽检样本不足（{samples}/{} 条），还没到能下结论的样本量",
                cfg.min_samples
            ),
        );
    }
    match lb {
        Some(lb) if lb >= cfg.lb_threshold => (
            true,
            format!(
                "抽检 {samples} 条（正确 {correct}），Wilson 95% 下界 {lb:.4} ≥ {:.2}",
                cfg.lb_threshold
            ),
        ),
        Some(lb) => (
            false,
            format!(
                "抽检 {samples} 条（正确 {correct}），Wilson 95% 下界 {lb:.4} < {:.2}",
                cfg.lb_threshold
            ),
        ),
        None => (false, "抽检下界不可用".to_string()),
    }
}

/// `v2` 现在能不能启用；不能时给出**为什么**。
///
/// 两道门各自独立，任何一道不过都拦：
///
/// 1. **评估门禁**（[`eval_gate`]）：现行引擎的抽检精度必须先达标；
/// 2. **引擎缺口**：专辑级对齐成为结论的写回路径还没落地（#15 的残余）。
///
/// 第 2 条现在是恒成立的，所以 `v2` 一律拒；第 1 条的代码已经就位，
/// 引擎落地后不用再补一道判断。
pub fn v2_block_reason(conn: &Connection) -> Option<String> {
    let (passed, why) = eval_gate(conn);
    if !passed {
        return Some(format!("评估门禁未通过：{why}"));
    }
    Some(format!(
        "v2 引擎尚未落地（专辑级对齐成为结论的写回路径未实现）；评估门禁现状：{why}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三个合法值 + 非法值。
    #[test]
    fn only_three_modes_are_valid() {
        for m in MODES {
            assert!(is_valid(m), "{m} 必须是合法模式");
        }
        assert!(!is_valid(""));
        assert!(!is_valid("v3"));
        assert!(!is_valid("LEGACY"), "大小写不同的写法不认");
        assert!(!is_valid(" legacy"), "前后空格也不认");
    }

    /// 缺失或非法 ⇒ 回落 `legacy`（默认档最保守）。
    #[test]
    fn invalid_or_missing_falls_back_to_legacy() {
        assert_eq!(effective(None), LEGACY);
        assert_eq!(effective(Some("")), LEGACY);
        assert_eq!(effective(Some("v3")), LEGACY);
        assert_eq!(effective(Some("Shadow")), LEGACY);
        assert_eq!(effective(Some(SHADOW)), SHADOW);
        assert_eq!(effective(Some(V2)), V2);
    }

    fn gate_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE precision_stat (
                source_name TEXT, sample_count INTEGER, correct_count INTEGER, evaluated_at INTEGER)",
            [],
        )
        .unwrap();
        conn
    }

    /// 没有抽检样本 ⇒ 不通过（不能「没数据就放行」）。
    #[test]
    fn eval_gate_needs_samples() {
        let conn = gate_db();
        let (passed, why) = eval_gate(&conn);
        assert!(!passed, "没有样本时不能放行 v2：{why}");
        assert!(why.contains("样本不足"), "理由要说明是样本不够：{why}");
    }

    /// 样本够但全错 ⇒ 不通过。
    #[test]
    fn eval_gate_rejects_low_precision() {
        let conn = gate_db();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('audit', 40, 10, 0)",
            [],
        )
        .unwrap();
        let (passed, why) = eval_gate(&conn);
        assert!(!passed, "下界不达标时不能放行 v2：{why}");
        assert!(why.contains("下界"), "理由要说明下界不够：{why}");
    }

    /// 样本够且全对 ⇒ 通过。
    ///
    /// 样本量取 100：Wilson 下界在**全对**时也只有 `n/(n+z²)`，
    /// `n=40` 时才 0.9124 —— 门禁要的 0.95 至少要 73 条全对才够得着。
    #[test]
    fn eval_gate_passes_on_good_precision() {
        let conn = gate_db();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('audit', 100, 100, 0)",
            [],
        )
        .unwrap();
        let (passed, why) = eval_gate(&conn);
        assert!(passed, "样本足且全对时应当放行 v2：{why}");
    }

    /// `v2` 现在一律拒（引擎未落地），且理由里带评估门禁现状。
    #[test]
    fn v2_is_blocked_with_a_reason() {
        let conn = gate_db();
        let reason = v2_block_reason(&conn).expect("v2 必须有拒绝理由");
        assert!(
            reason.contains("评估门禁"),
            "理由要带上评估门禁现状：{reason}"
        );
    }

    /// 门禁的样本口径 = **全表求和**（与熔断状态机同一句 SQL）。
    ///
    /// 只统计 `source_name = 'audit'` 是错的：生产抽检落的是**分档行**
    /// （`源|档|文件类型`），`audit` 只是老的全局行。只看 `audit` 会让门禁
    /// 永远判「样本不足」——v2 永远开不了，而这类断言本身看不出来。
    #[test]
    fn eval_gate_counts_every_precision_row() {
        let conn = gate_db();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|ge0.99|mp3', 80, 80, 0), ('audit', 20, 20, 0)",
            [],
        )
        .unwrap();
        let (samples, correct, lb) = crate::automation::global_precision(&conn);
        assert_eq!(samples, 100, "样本数必须是全表求和，不是只数 audit 行");
        assert_eq!(correct, 100);
        assert!(
            lb.is_some_and(|v| v >= 0.95),
            "全对 100 条的下界必须达标：{lb:?}"
        );
        let (passed, why) = eval_gate(&conn);
        assert!(passed, "全表口径下达标就该放行：{why}");
    }
}
