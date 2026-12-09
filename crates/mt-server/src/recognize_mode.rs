//! 识别模式开关（#15 AC1 / #13 AC3）。
//!
//! 三种模式是「新识别规则」上线的三档台阶：
//!
//! | 模式 | 生效结论 | 专辑级对齐（v2 口径） |
//! |---|---|---|
//! | `legacy`（默认） | 逐曲独立识别 | **不跑**——新规则不上线 |
//! | `shadow` | 逐曲独立识别 | 跑，但只记录分歧：不改提案、不写盘 |
//! | `v2` | 专辑级对齐（曲名 / 曲序，#810） | 即结论 |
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
//! [`V2`] 不能随便启用：必须先过评估门禁（见 [`eval_gate`]）。
//! 启用后的行为差异（#810）落在批量刮削的**曲名 / 曲序**上：见
//! `album_shadow::align_conclusions`。

use rusqlite::Connection;
use std::path::Path;

/// `legacy`：现行口径——逐曲独立识别是**唯一生效结论**，新规则不上线。
pub const LEGACY: &str = "legacy";

/// `shadow`：现行口径 + 影子——专辑级对齐照跑，但只记录分歧，不改结论、不写盘。
pub const SHADOW: &str = "shadow";

/// `v2`：专辑级对齐成为结论（#810：批量刮削的曲名 / 曲序；必须先过评估门禁）。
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

/// v2 自己的评估结论文件，相对数据目录（#833 裁决 A：独立报告文件）。
///
/// 由离线流程产出：`mt-eval replay-gate --json <data_dir>/eval/replay-gate.json`
/// （`replay-gate.json` 就是 `mt_eval::replay::ReplayReport`）。服务端**只读**，
/// 不写它、也不碰 `precision_stat` 的安全阀口径。
pub const EVAL_REPORT_REL: &str = "eval/replay-gate.json";

/// 结论有效期（天）：超过就当作「没有结论」（#833 裁决 A 的过期约定）。
pub const EVAL_REPORT_MAX_AGE_DAYS: u64 = 30;

/// 读 v2 自己的评估结论：`(holdout 自动精度, Wilson 95% 下界, 出处说明)`。
///
/// 文件缺失 / 过期 / 读不出来都返回**原因**（会原样进 API 文案）。
fn read_eval_report(data_dir: &Path) -> Result<(f64, Option<f64>, String), String> {
    let path = data_dir.join(EVAL_REPORT_REL);
    let meta = std::fs::metadata(&path).map_err(|_| {
        format!(
            "v2 评估结论缺失（{}）：先跑 mt-eval replay-gate --json {} 生成",
            path.display(),
            path.display()
        )
    })?;
    let age = std::time::SystemTime::now()
        .duration_since(meta.modified().unwrap_or(std::time::SystemTime::now()))
        .unwrap_or_default();
    let days = age.as_secs() / 86_400;
    if age.as_secs() >= EVAL_REPORT_MAX_AGE_DAYS * 86_400 {
        return Err(format!(
            "v2 评估结论已过期（{days} 天前，上限 {EVAL_REPORT_MAX_AGE_DAYS} 天）：重跑 mt-eval replay-gate 刷新"
        ));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("v2 评估结论读不出来（{}）：{e}", path.display()))?;
    let doc: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("v2 评估结论不是合法 JSON（{}）：{e}", path.display()))?;
    let holdout = doc.get("holdout_stats").ok_or_else(|| {
        format!(
            "v2 评估结论缺 holdout_stats 段（不是 replay-gate 报告？）：{}",
            path.display()
        )
    })?;
    let precision = holdout
        .get("auto_precision")
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| {
            format!(
                "v2 评估结论里 holdout 没有自动精度（auto_precision 为空：holdout 没有 auto 条目）：{}",
                path.display()
            )
        })?;
    let lb = holdout
        .get("auto_precision_wilson_lower_95")
        .and_then(serde_json::Value::as_f64);
    Ok((precision, lb, format!("{}（{days} 天前）", path.display())))
}

/// 评估门禁：`v2` 能不能启用的判据（#833 裁决 A：换成 v2 自己的评估结论）。
///
/// 判据（按顺序，任一不满足就拒，理由写进 API 文案）：
///
/// 1. `<data_dir>/eval/replay-gate.json` 存在、合法、不超过
///    [`EVAL_REPORT_MAX_AGE_DAYS`] 天；
/// 2. holdout 的 Wilson 95% 下界 ≥ [`mt_core::BreakCfg`] 的 `lb_threshold`（与写入闸门同一把尺子）；
/// 3. **不劣于 legacy**：现行引擎抽检样本够时，v2 的 holdout 自动精度不得低于它。
///
/// 与旧口径的差别（#790 验收 2）：旧的读 `precision_stat` 全表求和，量的是**现行引擎**
/// 的精度，证明不了「v2 不劣于 legacy」；现在读的是 v2 自己的影子评估结论。
/// 没有结论文件就**不放行**（正向证据原则：没数据 ≠ 通过）。
pub fn eval_gate(conn: &Connection, data_dir: &Path) -> (bool, String) {
    let (precision, lb, source) = match read_eval_report(data_dir) {
        Ok(v) => v,
        Err(why) => return (false, why),
    };
    let cfg = mt_core::BreakCfg::default();
    let Some(lb) = lb else {
        return (
            false,
            format!("v2 评估结论里没有 Wilson 95% 下界：{source}"),
        );
    };
    if lb < cfg.lb_threshold {
        return (
            false,
            format!(
                "v2 holdout 自动精度下界 {lb:.4} < {:.2}：{source}",
                cfg.lb_threshold
            ),
        );
    }
    let (samples, correct, _) = crate::automation::global_precision(conn);
    if samples >= cfg.min_samples {
        let legacy = correct as f64 / samples as f64;
        if precision < legacy {
            return (
                false,
                format!(
                    "v2 holdout 自动精度 {precision:.4} 低于现行引擎抽检精度 {legacy:.4}（{samples} 条）：{source}"
                ),
            );
        }
    }
    (
        true,
        format!(
            "v2 评估结论：holdout 自动精度 {precision:.4}，Wilson 95% 下界 {lb:.4} ≥ {:.2}；{source}",
            cfg.lb_threshold
        ),
    )
}

/// `v2` 现在能不能启用；不能时给出**为什么**。
///
/// 只剩**评估门禁**一道（[`eval_gate`]）：门禁不达标就拒，达标就允许启用。
///
/// 早先还有第二道「引擎尚未落地」的恒真门（专辑级对齐成为结论的写回路径未实现），
/// 已由 #810 落地：`v2` 档下批量刮削的曲名 / 曲序取专辑级对齐的结论
/// （`album_shadow::align_conclusions` → `routes/scrape.rs::batch_merge_items`）。
/// 门禁的数据源已按 #833 裁决 A 换成 v2 自己的评估结论文件（`eval/replay-gate.json`），
/// 不再是现行引擎的抽检精度。
pub fn v2_block_reason(conn: &Connection, data_dir: &Path) -> Option<String> {
    let (passed, why) = eval_gate(conn, data_dir);
    if passed {
        return None;
    }
    Some(format!("评估门禁未通过：{why}"))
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

    /// 每个用例一个独立的数据目录（并行跑测试时不能互相踩结论文件）。
    fn data_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mt-eval-gate-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 写一份「v2 自己的评估结论」（只放门禁真正读的两项，形状同 `ReplayReport`）。
    fn write_report(dir: &std::path::Path, precision: f64, lb: Option<f64>) -> std::path::PathBuf {
        let path = dir.join(EVAL_REPORT_REL);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lb = match lb {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        };
        std::fs::write(
            &path,
            format!(
                r#"{{"schema":"replay-gate/1","holdout_stats":{{"auto_precision":{precision},"auto_precision_wilson_lower_95":{lb}}}}}"#
            ),
        )
        .unwrap();
        path
    }

    /// 把结论文件的时间戳往前推（过期用例用）。
    fn backdate(path: &std::path::Path, days: u64) {
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    /// 没有 v2 自己的评估结论 ⇒ 不通过（正向证据原则：没数据 ≠ 放行）。
    ///
    /// 旧口径在这里会**放行**（它只看现行引擎的抽检精度），所以本用例钉住的正是
    /// #833 裁决 A 换掉的那个行为。
    #[test]
    fn eval_gate_needs_an_eval_report() {
        let conn = gate_db();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('audit', 100, 100, 0)",
            [],
        )
        .unwrap();
        let dir = data_dir("missing");
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "没有 v2 评估结论时不能放行：{why}");
        assert!(
            why.contains("评估结论缺失"),
            "理由要说明结论文件缺失：{why}"
        );
        assert!(why.contains(EVAL_REPORT_REL), "理由要指出文件位置：{why}");
    }

    /// 结论文件超过有效期 ⇒ 不通过（30 天）。
    #[test]
    fn eval_gate_rejects_expired_report() {
        let conn = gate_db();
        let dir = data_dir("expired");
        let path = write_report(&dir, 1.0, Some(0.96));
        backdate(&path, EVAL_REPORT_MAX_AGE_DAYS + 1);
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "过期结论不能当证据：{why}");
        assert!(why.contains("过期"), "理由要说明结论已过期：{why}");
    }

    /// 结论文件不是合法 JSON ⇒ 不通过（不能把读不出的文件当成通过）。
    #[test]
    fn eval_gate_rejects_unreadable_report() {
        let conn = gate_db();
        let dir = data_dir("broken");
        let path = dir.join(EVAL_REPORT_REL);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not json").unwrap();
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "读不出的结论不能放行：{why}");
        assert!(why.contains("不是合法 JSON"), "理由要说明文件坏了：{why}");
    }

    /// v2 自己的下界不达标 ⇒ 不通过。
    #[test]
    fn eval_gate_rejects_low_v2_precision() {
        let conn = gate_db();
        let dir = data_dir("low");
        write_report(&dir, 0.90, Some(0.90));
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "下界不达标时不能放行 v2：{why}");
        assert!(why.contains("下界"), "理由要说明下界不够：{why}");
    }

    /// 结论够新、下界达标、现行引擎没有抽检样本（不做对比）⇒ 通过。
    #[test]
    fn eval_gate_passes_on_fresh_passing_report() {
        let conn = gate_db();
        let dir = data_dir("pass");
        write_report(&dir, 1.0, Some(0.9592));
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(passed, "结论达标时应当放行 v2：{why}");
        assert!(why.contains("Wilson 95% 下界"), "通过理由要带上依据：{why}");
    }

    /// 结论达标但**劣于现行引擎** ⇒ 不通过（不劣于 legacy 是硬条件）。
    ///
    /// 现行引擎侧故意拆成两行：只有按**全表求和**才凑够 100 条全对（精度 1.0）；
    /// 只看 `audit` 行会得到 20 条 < 30 而跳过对比 —— 那样本用例会绿得莫名其妙。
    #[test]
    fn eval_gate_rejects_worse_than_legacy() {
        let conn = gate_db();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|ge0.99|mp3', 80, 80, 0), ('audit', 20, 20, 0)",
            [],
        )
        .unwrap();
        let dir = data_dir("worse");
        write_report(&dir, 0.995, Some(0.9898));
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "v2 比现行引擎差时不能放行：{why}");
        assert!(why.contains("低于现行引擎"), "理由要说明劣于 legacy：{why}");
        assert!(why.contains("100 条"), "对比口径必须是全表求和：{why}");
    }

    /// 下界与点估计不能读反：点估计 0.97 配下界 0.9155 时必须拒。
    ///
    /// 变异（把 `auto_precision` 与 `auto_precision_wilson_lower_95` 读反）下本用例红 ——
    /// 否则「门禁看的是下界还是点估计」没有被钉住。
    #[test]
    fn eval_gate_reads_the_wilson_lower_bound_not_the_point_estimate() {
        let conn = gate_db();
        let dir = data_dir("fields");
        write_report(&dir, 0.97, Some(0.9155));
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(
            !passed,
            "下界 0.9155 不达标时不能因为点估计 0.97 就放行：{why}"
        );
        assert!(why.contains("下界"), "理由要说明是下界不够：{why}");
    }

    /// 满 30 天即过期：边界按秒算，不按整天截断（否则 30 天 23 小时仍放行）。
    #[test]
    fn eval_gate_rejects_report_at_the_age_boundary() {
        let conn = gate_db();
        let dir = data_dir("boundary");
        let path = write_report(&dir, 1.0, Some(0.96));
        backdate(&path, EVAL_REPORT_MAX_AGE_DAYS);
        let (passed, why) = eval_gate(&conn, &dir);
        assert!(!passed, "满 30 天的结论已过期：{why}");
        assert!(why.contains("过期"), "理由要说明结论已过期：{why}");
    }
    /// 门禁不达标 ⇒ 拒绝，且理由指向门禁（不是「引擎没落地」那种恒真理由）。
    #[test]
    fn v2_is_blocked_by_the_eval_gate_only() {
        let conn = gate_db();
        let dir = data_dir("blocked");
        let reason = v2_block_reason(&conn, &dir).expect("门禁不达标时 v2 必须有拒绝理由");
        assert!(
            reason.contains("评估门禁"),
            "理由要带上评估门禁现状：{reason}"
        );
        assert!(
            !reason.contains("引擎没落地"),
            "引擎缺口已由 #810 堵上，不该再拿它当拒绝理由：{reason}"
        );
    }

    /// 门禁达标 ⇒ **允许**启用 v2。
    ///
    /// 变异（把 `v2_block_reason` 改回恒 `Some`）下本用例红。
    #[test]
    fn v2_is_allowed_once_the_eval_gate_passes() {
        let conn = gate_db();
        let dir = data_dir("allowed");
        write_report(&dir, 1.0, Some(0.96));
        assert!(
            v2_block_reason(&conn, &dir).is_none(),
            "门禁达标后 v2 必须可启用：{:?}",
            v2_block_reason(&conn, &dir)
        );
    }
}
