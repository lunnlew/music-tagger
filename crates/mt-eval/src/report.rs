//! 人读报告（Markdown）：把 [`ReplayReport`] 渲染成能直接定位失败样例的表格。
//!
//! 输出是**确定性**的：不写时间戳、不写输出路径，同输入两次渲染逐字节一致
//! （`tests/replay_report.rs::human_report_is_byte_identical_across_runs`）。
//!
//! 内容口径（与 #8「机器可读报告 + 人读报告都能定位失败样例」一一对应）：
//! - 总计 / 通过 / 失败数量，train / holdout 分开；
//! - 每个失败样例：fixture id、hard_case、失败字段、期望值 vs 实际值（决策、候选
//!   release、逐字段原始值）、判据（阈值与 Wilson 95% 下界、该条候选分数）；
//! - 字段级 F1（按字段 TP/FP/FN + precision/recall/F1），train / holdout 各自一张表。

use std::fmt::Write as _;
use std::path::Path;

use crate::fusion_calib::FusionDistribution;
use crate::replay::{
    FIELD_NAMES, FieldF1Stats, GateVerdict, ItemOutcome, ReplayReport, SplitStats, wilson_lower_95,
};
use crate::thresholds::{
    FUSION_MAX_CONFLICT_MISADOPT, FUSION_MIN_SUPPORT, FUSION_MIN_TIER_AGREEMENT,
    FUSION_MIN_WINNER_TRUST, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW,
};

/// 比值渲染：三位小数；无定义用「—」（不伪造 0）。
fn fmt_ratio(value: Option<f64>) -> String {
    value
        .map(|v| format!("{v:.3}"))
        .unwrap_or_else(|| "—".to_string())
}

/// 字段值列表渲染：单值直接给值，多值带个数（超过 3 个只列前 3 个，避免刷屏）。
fn render_values(values: &[String]) -> String {
    match values.len() {
        0 => "（缺）".to_string(),
        1 => values[0].clone(),
        n if n <= 3 => format!("{n} 个值（{}）", values.join(" / ")),
        n => format!(
            "{n} 个值（{} / {} / {} …）",
            values[0], values[1], values[2]
        ),
    }
}

/// 概览表一行（字段多，抽成结构体避免超长参数表）。
struct OverviewRow {
    label: &'static str,
    total: usize,
    pass: usize,
    fail: usize,
    auto: usize,
    auto_correct: usize,
    precision: Option<f64>,
    wilson: Option<f64>,
    recall: Option<f64>,
    album_exact: Option<f64>,
    coverage: Option<f64>,
    accuracy: f64,
    dangerous: usize,
}

impl OverviewRow {
    fn from_stats(label: &'static str, stats: &SplitStats) -> Self {
        Self {
            label,
            total: stats.total,
            pass: stats.total - stats.failures.len(),
            fail: stats.failures.len(),
            auto: stats.auto,
            auto_correct: stats.auto_correct,
            precision: stats.auto_precision,
            wilson: stats.auto_precision_wilson_lower_95,
            recall: stats.auto_recall,
            album_exact: stats.album_exact,
            coverage: stats.coverage,
            accuracy: stats.decision_accuracy,
            dangerous: stats.dangerous,
        }
    }

    /// train + holdout 的合计行：比值由计数重算（不是把两个比值平均）。
    fn merged(rep: &ReplayReport) -> Self {
        let (train, holdout) = (&rep.train_stats, &rep.holdout_stats);
        let auto = train.auto + holdout.auto;
        let auto_correct = train.auto_correct + holdout.auto_correct;
        let expected_auto = train.expected_auto + holdout.expected_auto;
        let fail = train.failures.len() + holdout.failures.len();
        let total = rep.total;
        Self {
            label: "全部（train+holdout）",
            total,
            pass: total - fail,
            fail,
            auto,
            auto_correct,
            precision: (auto > 0).then_some(auto_correct as f64 / auto as f64),
            wilson: wilson_lower_95(auto_correct as u64, auto as u64),
            recall: (expected_auto > 0).then_some(auto_correct as f64 / expected_auto as f64),
            album_exact: (train.judged_albums + holdout.judged_albums > 0).then_some(
                (train.auto_correct + holdout.auto_correct) as f64
                    / (train.judged_albums + holdout.judged_albums) as f64,
            ),
            coverage: (train.judged_albums + holdout.judged_albums > 0).then_some(
                (train.covered_albums + holdout.covered_albums) as f64
                    / (train.judged_albums + holdout.judged_albums) as f64,
            ),
            accuracy: if total == 0 {
                1.0
            } else {
                (total - fail) as f64 / total as f64
            },
            dangerous: train.dangerous + holdout.dangerous,
        }
    }

    fn render(&self) -> String {
        format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.3} | {} |",
            self.label,
            self.total,
            self.pass,
            self.fail,
            self.auto,
            self.auto_correct,
            fmt_ratio(self.precision),
            fmt_ratio(self.wilson),
            fmt_ratio(self.recall),
            fmt_ratio(self.album_exact),
            fmt_ratio(self.coverage),
            self.accuracy,
            self.dangerous,
        )
    }
}

fn render_overview(out: &mut String, rep: &ReplayReport) {
    writeln!(out, "## 概览").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(
        out,
        "| split | 总计 | 通过 | 失败 | auto 条数 | auto 正确 | auto precision | Wilson 95% 下界 | auto recall | album exact | coverage | 决策准确率 | dangerous |"
    )
    .expect("写 String 不会失败");
    writeln!(out, "|---|---|---|---|---|---|---|---|---|---|---|---|---|")
        .expect("写 String 不会失败");
    for row in [
        OverviewRow::from_stats("train", &rep.train_stats),
        OverviewRow::from_stats("holdout", &rep.holdout_stats),
        OverviewRow::merged(rep),
    ] {
        writeln!(out, "{}", row.render()).expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

/// #1023：逐曲 `recognize` 口径（逐曲候选，不是专辑级 `score_album + decide`）。
///
/// **不是门禁**：先用它回答「线上逐曲引擎在同一批候选上是什么表现」，
/// 与专辑级门禁的差异要人看见后再决定是否/怎样切换门禁。
fn render_track_engine(out: &mut String, rep: &ReplayReport) {
    let engine = &rep.track_engine;
    if engine.train.tracks == 0 && engine.holdout.tracks == 0 {
        return;
    }
    writeln!(out, "## 逐曲 recognize 口径（非门禁）").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(
        out,
        "| split | 曲目数 | auto 条数 | auto 正确 | auto precision | Wilson 95% 下界 | coverage |"
    )
    .expect("写 String 不会失败");
    writeln!(out, "|---|---|---|---|---|---|---|").expect("写 String 不会失败");
    for (label, stats) in [("train", &engine.train), ("holdout", &engine.holdout)] {
        writeln!(
            out,
            "| {label} | {} | {} | {} | {} | {} | {} |",
            stats.tracks,
            stats.auto,
            stats.auto_correct,
            fmt_ratio(stats.auto_precision),
            fmt_ratio(stats.auto_precision_wilson_lower_95),
            fmt_ratio(stats.coverage),
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

/// #1031：多源融合（独立报告节，仅在 `ReplayReport.fusion` 存在时渲染）。
fn render_fusion(out: &mut String, rep: &ReplayReport) {
    let Some(dist) = &rep.fusion else {
        return;
    };
    writeln!(out, "## 多源融合（信任校准口径）").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    render_fusion_split_table(out, dist);
    writeln!(out, "- 校准口径：`{}`", dist.caliber).expect("写 String 不会失败");
    writeln!(
        out,
        "- 旧口径（只看 confidence，非门禁）：auto {} · 符合 expected {} · 危险误配 {} · 当前 MIN_AUTO {:.2}",
        dist.auto, dist.pass, dist.dangerous, dist.min_auto
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "- 全部建议 confidence 直方图：{}",
        render_hist(&dist.proposal_confidence_hist)
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "- 每条夹具最高 confidence 直方图：{}",
        render_hist(&dist.album_max_confidence_hist)
    )
    .expect("写 String 不会失败");
    writeln!(out, "- 融合置信度档位分布：{}", render_hist(&dist.by_tier))
        .expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    render_fusion_legacy_table(out, dist);
    render_fusion_scenario_table(out, dist);
    render_fusion_failures(out, dist);
}

fn render_hist(hist: &std::collections::BTreeMap<String, usize>) -> String {
    hist.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 融合门禁的 split 表（train 阻断 / holdout 只报告）。
fn render_fusion_split_table(out: &mut String, dist: &FusionDistribution) {
    writeln!(
        out,
        "| split | 条数 | auto | auto 正确 | auto precision | auto recall | review | none | 符合 expected | 危险误配 | 漏自动 | 冲突场景 | 冲突误采纳 | 冲突误采纳率 | 高置信档 | 高置信档一致 | 一致率 |"
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    )
    .expect("写 String 不会失败");
    for (label, stats) in [("train", &dist.train), ("holdout", &dist.holdout)] {
        writeln!(
            out,
            "| {label} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            stats.total,
            stats.auto,
            stats.auto_correct,
            fmt_ratio(stats.auto_precision),
            fmt_ratio(stats.auto_recall),
            stats.review,
            stats.none,
            stats.pass,
            stats.dangerous,
            stats.missed_auto,
            stats.conflict_items,
            stats.conflict_misadopted,
            fmt_ratio(stats.conflict_misadopt_rate),
            stats.high_tier_items,
            stats.high_tier_pass,
            fmt_ratio(stats.tier_agreement),
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

fn render_fusion_legacy_table(out: &mut String, dist: &FusionDistribution) {
    writeln!(
        out,
        "| 旧口径 MIN_AUTO | auto | 符合 expected | 危险误配 | 漏自动 |"
    )
    .expect("写 String 不会失败");
    writeln!(out, "|---|---|---|---|---|").expect("写 String 不会失败");
    for c in &dist.comparisons {
        writeln!(
            out,
            "| {:.2} | {} | {} | {} | {} |",
            c.min_auto, c.auto, c.pass, c.dangerous, c.missed_auto
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

fn render_fusion_scenario_table(out: &mut String, dist: &FusionDistribution) {
    writeln!(
        out,
        "| scenario | 条数 | 旧口径符合 expected | 旧口径危险误配 | 旧口径 auto | 最高 confidence 分布 |"
    )
    .expect("写 String 不会失败");
    writeln!(out, "|---|---|---|---|---|---|").expect("写 String 不会失败");
    for (scenario, stats) in &dist.by_scenario {
        writeln!(
            out,
            "| {scenario} | {} | {} | {} | {} | {} |",
            stats.total,
            stats.pass,
            stats.dangerous,
            stats.auto_count,
            render_hist(&stats.max_confidence_hist)
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

/// 校准口径失败样例：可定位到夹具 id、场景、期望 vs 实际、信任证据与逐字段建议。
fn render_fusion_failures(out: &mut String, dist: &FusionDistribution) {
    let failures: Vec<(&str, &crate::fusion_calib::FusionFailure)> =
        [("train", &dist.train), ("holdout", &dist.holdout)]
            .into_iter()
            .flat_map(|(label, stats)| stats.failures.iter().map(move |f| (label, f)))
            .collect();
    writeln!(out, "### 融合校准失败样例（{}）", failures.len()).expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    if failures.is_empty() {
        writeln!(out, "无失败样例。").expect("写 String 不会失败");
        writeln!(out).expect("写 String 不会失败");
        return;
    }
    for (index, (split, f)) in failures.iter().enumerate() {
        writeln!(
            out,
            "#### {}. `{}`（{split} · scenario={}）",
            index + 1,
            f.id,
            f.scenario
        )
        .expect("写 String 不会失败");
        writeln!(out).expect("写 String 不会失败");
        writeln!(out, "- 决策：期望 `{}` → 校准实际 `{}`", f.expected, f.got)
            .expect("写 String 不会失败");
        writeln!(
            out,
            "- 证据：最高 confidence {} · 档位 `{}` · 胜出源最高 trust {} · 反对源最高 trust {} · 信任冲突 {} · 冲突场景 {}",
            f.max_confidence
                .map(|c| format!("{c:.1}"))
                .unwrap_or_else(|| "—".to_string()),
            f.tier,
            f.max_winner_trust
                .map(|t| format!("{t:.2}"))
                .unwrap_or_else(|| "—".to_string()),
            f.max_dissent_trust
                .map(|t| format!("{t:.2}"))
                .unwrap_or_else(|| "—".to_string()),
            f.trust_conflict,
            f.conflict,
        )
        .expect("写 String 不会失败");
        writeln!(out, "- 判据：auto 需 confidence ≥ {MIN_AUTO:.2} 且 support ≥ {FUSION_MIN_SUPPORT} 且 winner_trust ≥ {FUSION_MIN_WINNER_TRUST:.2} 且无信任冲突；否则 confidence ≥ {MIN_REVIEW:.2} 降级 review；整条取最保守建议。")
            .expect("写 String 不会失败");
        if !f.proposals.is_empty() {
            writeln!(out, "- 逐字段建议：").expect("写 String 不会失败");
            for p in &f.proposals {
                writeln!(
                    out,
                    "  - `{}` = {}（from {} · sources [{}] · alternatives [{}] · confidence {:.1} · tier {} · support {} · winner_trust {} · dissent_trust {} · trust_conflict {} → {}）",
                    p.field,
                    p.value,
                    p.from.as_deref().unwrap_or("—"),
                    p.sources.join(", "),
                    p.alternatives
                        .iter()
                        .map(|(s, v)| format!("{s}: {v}"))
                        .collect::<Vec<_>>()
                        .join("; "),
                    p.confidence,
                    p.tier,
                    p.support,
                    p.trust
                        .winner_trust
                        .map(|t| format!("{t:.2}"))
                        .unwrap_or_else(|| "—".to_string()),
                    p.trust
                        .dissent_trust
                        .map(|t| format!("{t:.2}"))
                        .unwrap_or_else(|| "—".to_string()),
                    p.trust.trust_conflict,
                    p.trust.calibrated_decision,
                )
                .expect("写 String 不会失败");
            }
        }
        writeln!(out).expect("写 String 不会失败");
    }
}

/// 融合门禁专用人读报告（`replay-gate --engine fusion` / `fusion-gate`）。
///
/// 与专辑级 replay 报告分开：融合夹具的 `expected.decision` 是探针值（恒 review），
/// 专辑级 replay 指标在融合夹具上没有意义，不能混在一份报告里误导读者。
/// 输出确定性：不含时间戳与输出路径。
pub fn render_fusion_report(
    dist: &FusionDistribution,
    fixture_dir: &Path,
    verdict: &GateVerdict,
) -> String {
    let mut out = String::new();
    writeln!(out, "# 多源融合门禁人读报告").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(out, "- 报告 schema：`{}`", dist.schema).expect("写 String 不会失败");
    writeln!(out, "- 夹具目录：`{}`", fixture_dir.display()).expect("写 String 不会失败");
    if verdict.passed {
        writeln!(out, "- 门禁判定：**通过**").expect("写 String 不会失败");
    } else {
        writeln!(out, "- 门禁判定：**失败**").expect("写 String 不会失败");
        writeln!(out, "- 失败原因：").expect("写 String 不会失败");
        for reason in &verdict.reasons {
            writeln!(out, "  - {reason}").expect("写 String 不会失败");
        }
    }
    writeln!(
        out,
        "- 总计：{} 条（train {} / holdout {}）· 校准通过 {} · 校准失败 {}",
        dist.items,
        dist.train.total,
        dist.holdout.total,
        dist.train.pass + dist.holdout.pass,
        dist.train.failures.len() + dist.holdout.failures.len()
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "- 阈值（唯一来源 `mt_eval::thresholds`）：auto 需 confidence ≥ {MIN_AUTO:.2} · support ≥ {FUSION_MIN_SUPPORT} · winner_trust ≥ {FUSION_MIN_WINNER_TRUST:.2} · 无信任冲突；review ≥ {MIN_REVIEW:.2}；门禁：train 校准失败 = 0 · 危险误配 = 0 · 冲突误采纳率 ≤ {FUSION_MAX_CONFLICT_MISADOPT:.3} · auto recall ≥ {MIN_AUTO_RECALL:.2} · 高置信档一致率 ≥ {FUSION_MIN_TIER_AGREEMENT:.2}"
    )
    .expect("写 String 不会失败");
    writeln!(out, "- 校准口径：`{}`", dist.caliber).expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");

    writeln!(out, "## 信任校准口径（门禁）").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    render_fusion_split_table(&mut out, dist);

    writeln!(out, "## 旧口径对照（只看 confidence，非门禁）").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(
        out,
        "- 全部建议 confidence 直方图：{}",
        render_hist(&dist.proposal_confidence_hist)
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "- 每条夹具最高 confidence 直方图：{}",
        render_hist(&dist.album_max_confidence_hist)
    )
    .expect("写 String 不会失败");
    writeln!(out, "- 融合置信度档位分布：{}", render_hist(&dist.by_tier))
        .expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    render_fusion_legacy_table(&mut out, dist);
    render_fusion_scenario_table(&mut out, dist);
    render_fusion_failures(&mut out, dist);
    out
}

fn render_field_f1(out: &mut String, label: &str, stats: &FieldF1Stats) {
    writeln!(
        out,
        "### {label}（参与统计 {} 条；其中独立字段真值 {} 条；自动采纳但无 ground truth {} 条）",
        stats.judged_items, stats.independent_items, stats.unjudged_items
    )
    .expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    // #366（评审 M-362-1）：字段级分母只允许两种「少算」解释——无 ground truth，
    // 或 id 对不上被跳过。后者在**正常加载路径恒为 0**：`load_dir` → `validate_set`
    // → `validate_album` 已保证 `expected.release_id` 必是某候选 `trim()` 后的值，
    // `got_release_id` 必来自候选，`by_id` 键与 `item.id` 都 `trim()` ⇒ 三个查找
    // 都不会落空。恒 0 的告警行没有观测面（#376 / R370-01）⇒ **只在 >0 时输出**。
    // 「trim 后才对齐」同理（#396 / R396-F5）：随仓夹具全是干净的 `release_id`，
    // 这一行恒为「0 条」，同样没有观测面 ⇒ 只在 >0 时输出（>0 即证明夹具里有带空白的
    // `release_id` 且已被计入分母，此时必须看得见）。
    if stats.id_unaligned_items > 0 {
        writeln!(
            out,
            "- 因 id 无法对齐而跳过 {} 条（有 expected.release_id 却定位不到夹具候选；正常加载路径恒 0）",
            stats.id_unaligned_items
        )
        .expect("写 String 不会失败");
    }
    if stats.id_trimmed_items > 0 {
        writeln!(
            out,
            "- id 带首尾空白、trim 后才对齐并计入分母 {} 条",
            stats.id_trimmed_items
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
    writeln!(out, "| 字段 | TP | FP | FN | precision | recall | F1 |").expect("写 String 不会失败");
    writeln!(out, "|---|---|---|---|---|---|---|").expect("写 String 不会失败");
    for name in FIELD_NAMES {
        let Some(score) = stats.field(name) else {
            continue;
        };
        writeln!(
            out,
            "| {name} | {} | {} | {} | {} | {} | {} |",
            score.tp,
            score.fp,
            score.fn_missed,
            fmt_ratio(score.precision),
            fmt_ratio(score.recall),
            fmt_ratio(score.f1),
        )
        .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

fn render_field_f1_section(out: &mut String, rep: &ReplayReport) {
    writeln!(out, "## 字段级 F1").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(
        out,
        "口径：只在「自动采纳（会写入）且 expected 给了 release_id」的条目上统计；\
         文本字段按 `mt_core::normalize` 归一后做 multiset 比对，`year` / `track_no` 按原值。\
         若夹具提供 `expected.fields`（每字段可接受值集合），该字段改用独立真值，\
         未列出的字段回落 expected release。\
         未自动采纳的条目（review / none）不进字段级分母——那是决策问题，见 auto recall / 失败样例。\
         字段级 F1 是 `docs/09-accuracy.md` §25.2 的监控项，不单独阻断门禁。"
    )
    .expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    render_field_f1(out, "train", &rep.train_stats.field_f1);
    render_field_f1(out, "holdout", &rep.holdout_stats.field_f1);
}

/// 判据：阈值 + 该 split 的 Wilson 下界 + 本条候选分数（全部来自报告里的真实数字）。
fn render_criterion(
    item: &ItemOutcome,
    split: &str,
    stats: &SplitStats,
    rep: &ReplayReport,
) -> String {
    let top = item
        .scores
        .first()
        .map(|s| format!("{:.3}（{}）", s.score, s.release_id))
        .unwrap_or_else(|| "—".to_string());
    let expected = item
        .scores
        .iter()
        .find(|s| s.is_expected)
        .map(|s| format!("{:.3}（{}）", s.score, s.release_id))
        .unwrap_or_else(|| "—".to_string());
    format!(
        "{split} 阈值 auto ≥ {:.2} / review ≥ {:.2} / margin ≥ {:.2}；\
         {split} auto precision Wilson 95% 下界 {}（{}/{}）；\
         本条候选分：top={top} · 期望候选={expected}；train auto recall 门槛 ≥ {:.2}",
        rep.thresholds.min_auto,
        rep.thresholds.min_review,
        rep.thresholds.margin,
        fmt_ratio(stats.auto_precision_wilson_lower_95),
        stats.auto_correct,
        stats.auto,
        MIN_AUTO_RECALL,
    )
}

fn render_failures(out: &mut String, rep: &ReplayReport) {
    let mut failures: Vec<(&str, &ItemOutcome, &SplitStats)> = Vec::new();
    for (label, stats) in [("train", &rep.train_stats), ("holdout", &rep.holdout_stats)] {
        for item in &stats.failures {
            failures.push((label, item, stats));
        }
    }
    writeln!(out, "## 失败样例（{}）", failures.len()).expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    if failures.is_empty() {
        writeln!(out, "无失败样例。").expect("写 String 不会失败");
        writeln!(out).expect("写 String 不会失败");
        return;
    }
    for (index, entry) in failures.iter().enumerate() {
        let (split, item, stats) = *entry;
        writeln!(
            out,
            "### {}. `{}`（{split} · hard_case={}）",
            index + 1,
            item.id,
            item.hard_case
        )
        .expect("写 String 不会失败");
        writeln!(out).expect("写 String 不会失败");
        let mut fields: Vec<String> = item.diff.iter().map(|d| format!("`{d}`")).collect();
        for diff in &item.field_diffs {
            fields.push(format!("`{}`", diff.field));
        }
        writeln!(out, "- 失败字段：{}", fields.join("、")).expect("写 String 不会失败");
        writeln!(
            out,
            "- 决策：期望 `{}` → 实际 `{}`",
            item.expected, item.got
        )
        .expect("写 String 不会失败");
        writeln!(
            out,
            "- 候选：期望 `{}` → 实际 `{}`",
            item.expected_release_id.as_deref().unwrap_or("（无）"),
            item.got_release_id.as_deref().unwrap_or("（未自动采纳）"),
        )
        .expect("写 String 不会失败");
        if !item.field_diffs.is_empty() {
            writeln!(out, "- 字段差异：").expect("写 String 不会失败");
            for diff in &item.field_diffs {
                writeln!(
                    out,
                    "  - `{}`：期望 {} / 实际 {}",
                    diff.field,
                    render_values(&diff.expected),
                    render_values(&diff.got),
                )
                .expect("写 String 不会失败");
            }
        }
        writeln!(out, "- 判据：{}", render_criterion(item, split, stats, rep))
            .expect("写 String 不会失败");
        writeln!(out).expect("写 String 不会失败");
    }
}

fn render_hard_cases(out: &mut String, rep: &ReplayReport) {
    writeln!(out, "## 硬例覆盖").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(out, "| hard_case | 条目数 |").expect("写 String 不会失败");
    writeln!(out, "|---|---|").expect("写 String 不会失败");
    for (hard_case, count) in &rep.hard_case_coverage {
        writeln!(out, "| {hard_case} | {count} |").expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
    if rep.missing_hard_cases.is_empty() {
        writeln!(out, "- 缺失必检类别：无").expect("写 String 不会失败");
    } else {
        writeln!(out, "- 缺失必检类别：{}", rep.missing_hard_cases.join(", "))
            .expect("写 String 不会失败");
    }
    writeln!(out).expect("写 String 不会失败");
}

/// 渲染人读报告（Markdown）。
pub fn render_human_report(
    rep: &ReplayReport,
    fixture_dir: &Path,
    verdict: &GateVerdict,
) -> String {
    let mut out = String::new();
    writeln!(out, "# 候选级 replay 人读报告").expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");
    writeln!(out, "- 报告 schema：`{}`", rep.schema).expect("写 String 不会失败");
    writeln!(out, "- 夹具目录：`{}`", fixture_dir.display()).expect("写 String 不会失败");
    if verdict.passed {
        writeln!(out, "- 门禁判定：**通过**").expect("写 String 不会失败");
    } else {
        writeln!(out, "- 门禁判定：**失败**").expect("写 String 不会失败");
        writeln!(out, "- 失败原因：").expect("写 String 不会失败");
        for reason in &verdict.reasons {
            writeln!(out, "  - {reason}").expect("写 String 不会失败");
        }
    }
    let failures = rep.train_stats.failures.len() + rep.holdout_stats.failures.len();
    writeln!(
        out,
        "- 总计：{} 条（train {} / holdout {}）· 通过 {} · 失败 {}",
        rep.total,
        rep.train,
        rep.holdout,
        rep.total - failures,
        failures
    )
    .expect("写 String 不会失败");
    writeln!(
        out,
        "- 阈值（唯一来源 `mt_eval::thresholds`）：auto ≥ {:.2} · review ≥ {:.2} · margin ≥ {:.2} · train auto recall ≥ {:.2}",
        rep.thresholds.min_auto,
        rep.thresholds.min_review,
        rep.thresholds.margin,
        MIN_AUTO_RECALL
    )
    .expect("写 String 不会失败");
    writeln!(out).expect("写 String 不会失败");

    render_overview(&mut out, rep);
    render_track_engine(&mut out, rep);
    render_fusion(&mut out, rep);
    render_field_f1_section(&mut out, rep);
    render_failures(&mut out, rep);
    render_hard_cases(&mut out, rep);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::replay::{SCHEMA, Thresholds};

    /// 构造一份最小报告：只为渲染人读报告（字段级 F1 部分由用例自己填）。
    fn minimal_report() -> ReplayReport {
        ReplayReport {
            schema: SCHEMA.to_string(),
            thresholds: Thresholds {
                min_auto: 0.80,
                min_review: 0.50,
                margin: 0.05,
            },
            total: 0,
            train: 0,
            holdout: 0,
            hard_case_coverage: BTreeMap::new(),
            missing_hard_cases: Vec::new(),
            train_stats: SplitStats::default(),
            holdout_stats: SplitStats::default(),
            track_engine: Default::default(),
            fusion: None,
            items: Vec::new(),
        }
    }

    fn render(rep: &ReplayReport) -> String {
        let verdict = GateVerdict {
            passed: true,
            reasons: Vec::new(),
        };
        render_human_report(rep, Path::new("."), &verdict)
    }

    /// [#376 / R370-01 + #396 / R396-F5] 两条「分母少算」诊断行都只在 **>0** 时输出。
    ///
    /// - 「因 id 无法对齐而跳过 N 条」在**正常加载路径恒为 0**（`load_dir` →
    ///   `validate_set` → `validate_album` 已保证 `expected.release_id` 必是某候选
    ///   `trim()` 后的值，`got_release_id` 必来自候选，`by_id` 键与 `item.id` 都
    ///   `trim()` ⇒ 三个查找都不会落空）；
    /// - 「id 带首尾空白、trim 后才对齐并计入分母 N 条」在**随仓夹具恒为 0**
    ///   （出厂 `release_id` 都不带空白）——恒 0 的告警行没有观测面（#396 / R396-F5），
    ///   与上一行同类。
    ///
    /// 两条真出现 >0 时都必须看得见，否则「分母少算」时读者什么都看不到。
    #[test]
    fn warning_lines_are_rendered_only_when_greater_than_zero() {
        let mut rep = minimal_report();
        rep.train_stats.field_f1.id_unaligned_items = 0;
        rep.train_stats.field_f1.id_trimmed_items = 0;
        let md = render(&rep);
        assert!(
            !md.lines()
                .any(|l| l.trim_start().starts_with("- 因 id 无法对齐而跳过")),
            "计数为 0 时不得输出「因 id 无法对齐而跳过 N 条」告警行（#376 / R370-01：\
             正常加载路径恒 0，恒 0 的告警行没有观测面）；按行级前缀断言，\
             正文里提到这几个字不算违规（#387 / R380-03），\
             缩进也不能把告警行藏过去（#396 / R396-L1：`trim_start` 后才比前缀）：\n{md}"
        );
        assert!(
            !md.lines()
                .any(|l| l.trim_start().starts_with("- id 带首尾空白、trim 后才对齐")),
            "计数为 0 时不得输出「id 带首尾空白、trim 后才对齐并计入分母 N 条」\
             （#396 / R396-F5：随仓夹具恒 0，恒 0 的告警行没有观测面）：\n{md}"
        );

        rep.train_stats.field_f1.id_unaligned_items = 1;
        rep.train_stats.field_f1.id_trimmed_items = 2;
        let md = render(&rep);
        assert!(
            md.contains("- 因 id 无法对齐而跳过 1 条"),
            "计数 >0 时必须输出告警行（否则真出现「分母少算」时读者看不到）：\n{md}"
        );
        assert!(
            md.contains("- id 带首尾空白、trim 后才对齐并计入分母 2 条"),
            "计数 >0 时必须输出告警行（#366 的可观测性要求不能因为只在 >0 输出而丢掉）：\n{md}"
        );
    }

    /// #1055 / R154：字段级 F1 标题必须显示独立字段真值条数（>0 与 0 都显示）。
    #[test]
    fn field_f1_header_shows_independent_items() {
        let mut rep = minimal_report();
        rep.train_stats.field_f1.independent_items = 3;
        let md = render(&rep);
        assert!(
            md.contains(
                "### train（参与统计 0 条；其中独立字段真值 3 条；自动采纳但无 ground truth 0 条）"
            ),
            "train 标题应显示独立真值 3 条：\n{md}"
        );
        assert!(
            md.contains(
                "### holdout（参与统计 0 条；其中独立字段真值 0 条；自动采纳但无 ground truth 0 条）"
            ),
            "holdout 标题应显示独立真值 0 条：\n{md}"
        );
    }
}
