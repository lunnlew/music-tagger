//! 识别 seam：本地曲目 × 远端候选 → 排序后的候选 + 逐项 breakdown + 决策。
//!
//! **纯函数**：不碰网络、数据库、文件系统、UI。数据源适配层负责把各家源
//! 的响应归一成 `TrackMeta`，这里只负责「怎么比、比完怎么排、该不该认」。
//!
//! 为什么要有这一层：识别逻辑之前散在三处——
//! - `mt-server::matcher` 自己算「已知维度归一化」与 margin 判定；
//! - `mt-server::routes::scrape` 走 AcoustID 置信度，阈值另有一套；
//! - `mt-sources::textsearch` 自己算标题/歌手/时长相似度，公式又是第三套。
//!
//! 三套口径的后果是同一个问题在不同入口得到不同答案（例如简繁混用时
//! 文本源链路判 1.0、七维链路判 0.0）。本模块先统一**手动匹配**使用的
//! 归一化、相似度、已知维度归一化与 margin；自动刮削的编排接入是后续 #3。

use crate::score::{ScoreBreakdown, TrackMeta, Weights, score};

/// 一条被识别引擎打过分的候选。
#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    /// 候选在输入数组里的下标（回指调用方的原始顺序）。
    pub index: usize,
    /// 归一化后的总分 0..=1。
    pub score: f32,
    /// 逐项得分（界面「为什么是它」用）。
    pub breakdown: ScoreBreakdown,
}

/// 采纳判定。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pick {
    /// 该采纳哪个（`scores` 里的下标）；`None` = 没有够格的。
    pub best: Option<usize>,
    /// 第一名与第二名的分差（只有一个候选时等于它的分数）。
    pub margin: f64,
    /// 分数够但分差不够 → 交给人工，不要自动写。
    pub ambiguous: bool,
}

/// 识别的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Recognition {
    /// 按分数降序排好的候选。
    pub ranked: Vec<Scored>,
    /// 该采纳哪个（`ranked` 里的下标）；`None` = 没有够格的。
    pub best: Option<usize>,
    /// 第一名与第二名的分差（只有一个候选时等于它的分数）。
    pub margin: f64,
    /// 分数够但分差不够 → 交给人工，不要自动写。
    pub ambiguous: bool,
}

/// 采纳阈值与最小分差。
///
/// 分差取 0.05：实测真实候选里「同名但不同版」的差距通常就是 0.03–0.10 这一档，
/// 0.05 能把它们拦住而不误伤确定匹配。
pub const MIN_SCORE: f64 = 0.6;
pub const MIN_MARGIN: f64 = 0.05;

/// 把七维加权和归一化到「已知维度」上。
///
/// 为什么必须归一化：打分公式里某维度任一侧缺值按 0.5（中性）计，
/// 于是「标题和艺术家都对上」的原始分只有 0.77——直接拿来比，全库的阈值
/// （0.6 采纳、0.85 默认勾选）全部失准。
///
/// 归一化规则：只把**两边都有值**的维度计入分母（信任度恒有值）。
/// 这样「凡是知道的都对上」≈ 1.0，与旧尺度可比；而时长/专辑/年份这些
/// 新信号只在双方都有值时才参与——有证据时更准，没证据时不瞎猜。
///
/// 「有值」的判定：字符串非空白（空串算没有）、时长大于 0、轨号/年份存在。
fn normalized_total(b: &ScoreBreakdown, w: &Weights) -> f32 {
    let dims: [(f32, f32, bool); 7] = [
        (w.title, b.title, b.known[0]),
        (w.artist, b.artist, b.known[1]),
        (w.album, b.album, b.known[2]),
        (w.duration, b.duration, b.known[3]),
        (w.track, b.track, b.known[4]),
        (w.trust, b.trust, b.known[5]),
        (w.year, b.year, b.known[6]),
    ];
    let mut num = 0.0f32;
    let mut den = 0.0f32;
    for (weight, value, known) in dims {
        if known {
            num += weight * value;
            den += weight;
        }
    }
    if den <= 0.0 {
        0.0
    } else {
        (num / den).clamp(0.0, 1.0)
    }
}

/// 一对曲目的打分：七维逐项 + 已知维度归一化。
pub fn score_pair(local: &TrackMeta, cand: &TrackMeta, w: &Weights) -> (f32, ScoreBreakdown) {
    let mut b = score(local, cand, w);
    b.total = normalized_total(&b, w);
    (b.total, b)
}

/// 采纳判定：**第一名领先第二名不够多就不认**。
///
/// 出处：Picard 的 `find_best_match_with_margin`、beets 的 `rec_gap_thresh`。
/// 它们的共同结论是：相似度阈值只能挡住「明显不像」，挡不住「两个都很像」——
/// 同名不同歌手、Live 与录音室版、同专辑的不同版次都是这种情况。
/// 那时猜第一名就是在赌，正确做法是标成「不确定」交给人工。
///
/// `scores` 必须**已按分数降序**。
pub fn pick_by_margin(scores: &[f32], min_score: f64, min_margin: f64) -> Pick {
    let Some(first) = scores.first() else {
        return Pick {
            best: None,
            margin: 0.0,
            ambiguous: false,
        };
    };
    let second = scores.get(1).copied().unwrap_or(0.0);
    let margin = *first as f64 - second as f64;
    if (*first as f64) < min_score {
        return Pick {
            best: None,
            margin,
            ambiguous: false,
        };
    }
    Pick {
        best: Some(0),
        margin,
        ambiguous: margin < min_margin,
    }
}

/// 识别：给一批候选打分、排序，并给出采纳判定。
///
/// `candidates` 的顺序由调用方决定（通常按数据源优先级）；本函数只负责
/// 打分与排序，不改候选内容，也**不做任何网络或存储**。
pub fn recognize(
    local: &TrackMeta,
    candidates: &[TrackMeta],
    w: &Weights,
    min_score: f64,
    min_margin: f64,
) -> Recognition {
    let mut ranked: Vec<Scored> = candidates
        .iter()
        .enumerate()
        .map(|(index, cand)| {
            let (score, breakdown) = score_pair(local, cand, w);
            Scored {
                index,
                score,
                breakdown,
            }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));

    let scores: Vec<f32> = ranked.iter().map(|s| s.score).collect();
    let pick = pick_by_margin(&scores, min_score, min_margin);

    Recognition {
        ranked,
        best: pick.best,
        margin: pick.margin,
        ambiguous: pick.ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> TrackMeta {
        TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 1.0,
        }
    }

    fn cand(title: &str, artist: &str) -> TrackMeta {
        cand_album(title, artist, "叶惠美")
    }

    fn cand_album(title: &str, artist: &str, album: &str) -> TrackMeta {
        TrackMeta {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.9,
        }
    }

    #[test]
    fn exact_match_is_adopted_with_margin() {
        let cands = vec![cand("晴天", "周杰伦"), cand("晴天", "完全不同的歌手")];
        let r = recognize(&local(), &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0));
        assert!(!r.ambiguous, "margin={}", r.margin);
        assert!(r.margin > 0.1, "margin={}", r.margin);
    }

    /// 简繁混用：本地简体、候选繁体，正确候选必须胜出。
    #[test]
    fn traditional_candidate_still_wins() {
        let mut l = local();
        l.title = Some("乐与怒".into());
        l.artist = Some("周杰伦".into());
        l.album = Some("乐与怒".into());
        let cands = vec![
            cand_album("樂與怒", "周杰倫", "樂與怒"),
            cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑"),
        ];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0), "简繁差异不该把正确候选判掉");
        assert!(r.ranked[0].score > 0.9, "score={}", r.ranked[0].score);
    }

    /// 全角/标点差异不该影响识别。
    #[test]
    fn fullwidth_and_punctuation_variants_match() {
        let cands = vec![cand("ＨＥＬＬＯ，World!", "BEYOND")];
        let mut l = local();
        l.title = Some("hello world".into());
        l.artist = Some("beyond".into());
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert!(r.ranked[0].score > 0.95, "score={}", r.ranked[0].score);
    }

    /// 两三个字的短标题：错一个字不该判成完全不同的歌。
    #[test]
    fn short_cjk_titles_tolerate_one_character() {
        let cands = vec![cand("雨天", "周杰伦")];
        let mut l = local();
        l.title = Some("晴天".into());
        l.album = None;
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert!(
            r.ranked[0].breakdown.title > 0.4,
            "短标题差一个字应有部分相似度，实际 {}",
            r.ranked[0].breakdown.title
        );
    }

    /// 空串是「没有值」，不是「一个空的值」：不能按 0 分惩罚，也不能进分母。
    #[test]
    fn empty_string_counts_as_missing() {
        let mut l = local();
        l.artist = Some(String::new());
        let cands = vec![cand("晴天", "周杰伦")];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(
            r.ranked[0].breakdown.artist, 0.5,
            "空串按缺值处理：中性 0.5"
        );
        assert!(r.ranked[0].score > 0.9, "score={}", r.ranked[0].score);
    }

    /// 同名不同版不该并列判歧义：现场版应明显低于录音室版。
    #[test]
    fn wrong_version_is_not_ambiguous_with_correct() {
        let mut live = cand("Song (Live)", "A");
        live.duration_sec = 269;
        let cands = vec![cand("Song", "A"), live];
        let mut l = local();
        l.title = Some("Song".into());
        l.artist = Some("A".into());
        l.album = Some("Album".into());
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert!(
            r.ranked[0].score > r.ranked[1].score,
            "正解应高于错误录音版本：{:?}",
            r.ranked.iter().map(|s| s.score).collect::<Vec<_>>()
        );
        // margin 仍可能很小（0.048）：交人工复核是对的，但不能把错版排第一。
    }

    /// 同一个候选来自两个数据源：分数完全相同 → 分差为 0 → 不猜。
    #[test]
    fn duplicate_candidates_are_ambiguous() {
        let cands = vec![cand("Song", "A"), cand("Song", "A")];
        let mut l = local();
        l.title = Some("Song".into());
        l.artist = Some("A".into());
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.margin, 0.0);
        assert!(r.ambiguous);
    }

    #[test]
    fn no_candidate_is_not_adopted() {
        let r = recognize(&local(), &[], &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, None);
        assert!(!r.ambiguous);
        assert_eq!(r.margin, 0.0);
    }

    // —— pick_by_margin：margin 与 min_score 的边界 ——

    /// min_margin 恰好相等：当前契约用严格小于（`margin < min_margin`），
    /// 所以「相等」不判歧义。0.75 与 0.5 在 f32 里精确可表示，差值恰为 0.25。
    #[test]
    fn min_margin_equal_is_not_ambiguous() {
        let p = pick_by_margin(&[0.75, 0.5], 0.6, 0.25);
        assert_eq!(p.margin, 0.25, "f32 可精确表示，差值应恰为 0.25");
        assert_eq!(p.best, Some(0));
        assert!(
            !p.ambiguous,
            "当前契约：margin == min_margin 不算歧义（严格小于才拦）"
        );
    }

    /// 略小于 min_margin：0.8f32 - 0.7500001f32 = 0.0499998927… < 0.05 → 歧义。
    #[test]
    fn min_margin_slightly_below_is_ambiguous() {
        let p = pick_by_margin(&[0.8, 0.750_000_1], 0.6, 0.05);
        assert!(p.margin > 0.049, "margin={}", p.margin);
        assert!(p.margin < 0.05, "margin={}", p.margin);
        assert_eq!(p.best, Some(0));
        assert!(
            p.ambiguous,
            "差一点点不够 0.05 也必须交人工：margin={}",
            p.margin
        );
    }

    /// 略大于 min_margin：0.8f32 实际是 0.8000000119…，与 0.75 的差为
    /// 0.0500000119… > 0.05 → 不歧义。钉住 f32→f64 后的真实比较方向。
    #[test]
    fn min_margin_slightly_above_is_not_ambiguous() {
        let p = pick_by_margin(&[0.8, 0.75], 0.6, 0.05);
        assert!(p.margin > 0.05, "margin={}", p.margin);
        assert!(
            (p.margin - 0.050_000_011_920_928_955).abs() < 1e-15,
            "margin={}",
            p.margin
        );
        assert_eq!(p.best, Some(0));
        assert!(!p.ambiguous);
    }

    /// top1 == top2 且 min_margin = 0：margin 闸门关闭，仍然采纳第一名。
    #[test]
    fn zero_margin_with_zero_threshold_is_adopted() {
        let p = pick_by_margin(&[0.9, 0.9], 0.6, 0.0);
        assert_eq!(p.margin, 0.0);
        assert_eq!(p.best, Some(0));
        assert!(!p.ambiguous, "min_margin=0 时 0 < 0 不成立，不应判歧义");
    }

    /// top1 == top2 且 min_margin > 0：分差为 0，必须交人工。
    #[test]
    fn zero_margin_with_positive_threshold_is_ambiguous() {
        let p = pick_by_margin(&[0.9, 0.9], 0.6, 0.05);
        assert_eq!(p.margin, 0.0);
        assert_eq!(p.best, Some(0), "歧义仍给出 best，由调用方决定是否写");
        assert!(p.ambiguous);
    }

    /// 全同分（3 个候选）与 top1=top2 同口径：margin 为 0。
    #[test]
    fn all_equal_scores_have_zero_margin() {
        let p = pick_by_margin(&[0.7, 0.7, 0.7], 0.6, 0.05);
        assert_eq!(p.margin, 0.0);
        assert!(p.ambiguous);
    }

    /// 只有一个候选（无 top2）：当前契约把第二名按 0 计，margin = 自身分数。
    #[test]
    fn single_candidate_margin_equals_its_score() {
        let p = pick_by_margin(&[0.75], 0.6, 0.05);
        assert_eq!(p.margin, 0.75, "无 top2 时第二名按 0 计");
        assert_eq!(p.best, Some(0));
        assert!(!p.ambiguous);
    }

    /// 单候选未过 min_score：best=None，但 margin 仍是自身分数（不清零）。
    #[test]
    fn single_candidate_below_min_score_keeps_its_margin() {
        let p = pick_by_margin(&[0.4], 0.5, 0.05);
        assert_eq!(p.best, None);
        assert!(!p.ambiguous);
        assert_eq!(p.margin, 0.4f32 as f64, "未采纳不等于 margin=0");
    }

    /// 空列表：没有候选，margin 0、不歧义。
    #[test]
    fn empty_scores_have_no_best_and_zero_margin() {
        let p = pick_by_margin(&[], 0.6, 0.05);
        assert_eq!(p.best, None);
        assert_eq!(p.margin, 0.0);
        assert!(!p.ambiguous);
    }

    /// NaN 最高分：**期望行为**是不采纳（`best == None`）并判歧义，交人工。
    ///
    /// 当前实现尚未满足期望行为——现状是 fail-open：`NaN < min_score` 与
    /// `NaN < min_margin` 恒为 false，于是 NaN 候选被直接采纳且不标歧义，
    /// 而这条链下游就是写入授权（`crates/mt-server/src/policy.rs`）。
    /// 口径待 **#412** 裁决（与 mt-eval 参考实现的分歧见 **#413**）；
    /// 先例 `crates/mt-server/src/tests.rs:1131`（「实现 bug 不是用例问题」
    /// + `#[ignore]`）+ OPEN issue **#343**。
    #[test]
    #[ignore = "当前实现尚未满足期望行为（NaN 最高分被 fail-open 采纳）；口径待 #412 裁决，实现分歧见 #413；先例 crates/mt-server/src/tests.rs:1131 + OPEN issue #343"]
    fn nan_top_score_must_not_be_adopted() {
        let p = pick_by_margin(&[f32::NAN, 0.9], 0.6, 0.05);
        assert_eq!(p.best, None, "期望：NaN 最高分不得被自动采纳");
        assert!(p.ambiguous, "期望：NaN 最高分必须判为歧义，交人工");
    }

    /// 第二名是 NaN：margin 无法计算，**期望行为**是判歧义（不得当成「不歧义」）。
    ///
    /// 当前实现尚未满足期望行为：margin 为 NaN，而 `NaN < min_margin` 恒 false，
    /// 于是照样采纳第一名。口径待 **#412** 裁决（分歧见 **#413**）；
    /// 先例 `crates/mt-server/src/tests.rs:1131` + OPEN issue **#343**。
    #[test]
    #[ignore = "当前实现尚未满足期望行为（NaN margin 未判歧义）；口径待 #412 裁决，实现分歧见 #413；先例 crates/mt-server/src/tests.rs:1131 + OPEN issue #343"]
    fn nan_second_score_must_be_ambiguous() {
        let p = pick_by_margin(&[0.9, f32::NAN], 0.6, 0.05);
        assert!(p.ambiguous, "期望：margin 为 NaN 时必须判歧义，交人工");
    }

    /// 负分不可能过 min_score=0.6；margin 仍是两者之差（正数）。
    #[test]
    fn negative_scores_never_pass_min_score() {
        let p = pick_by_margin(&[-0.2, -0.3], 0.6, 0.05);
        assert_eq!(p.best, None);
        assert!(!p.ambiguous);
        assert!(p.margin > 0.099, "margin={}", p.margin);
        assert!(p.margin < 0.101, "margin={}", p.margin);
    }

    /// 最高分恰好等于 min_score：判定用严格小于，因此等号通过。
    #[test]
    fn min_score_equal_is_adopted() {
        let p = pick_by_margin(&[0.5], 0.5, 0.05);
        assert_eq!(
            p.best,
            Some(0),
            "最高分 == min_score 应通过（严格小于才拒）"
        );
        assert_eq!(p.margin, 0.5);
        assert!(!p.ambiguous);
    }

    /// 最高分低于 min_score：不采纳，且不标歧义（歧义只对够格候选有意义）。
    #[test]
    fn min_score_below_is_rejected() {
        let p = pick_by_margin(&[0.49, 0.1], 0.5, 0.05);
        assert_eq!(p.best, None);
        assert!(!p.ambiguous);
        assert!((p.margin - 0.39).abs() < 1e-6, "margin={}", p.margin);
    }

    // —— 字段置信度：端点、越界夹取、未知字段（known 掩码）——

    fn breakdown(values: [f32; 7], known: [bool; 7]) -> ScoreBreakdown {
        ScoreBreakdown {
            title: values[0],
            artist: values[1],
            album: values[2],
            duration: values[3],
            track: values[4],
            trust: values[5],
            year: values[6],
            total: 0.0,
            known,
        }
    }

    /// 逐字段置信度 0 / 1 是合法端点：全 0 → 0，全 1 → 1。
    #[test]
    fn normalized_total_accepts_confidence_endpoints() {
        let w = Weights::default();
        let zeros = breakdown([0.0; 7], [true; 7]);
        let ones = breakdown([1.0; 7], [true; 7]);
        assert_eq!(normalized_total(&zeros, &w), 0.0);
        assert_eq!(normalized_total(&ones, &w), 1.0);
    }

    /// 越界置信度：单维不夹取，但归一化结果夹到 0..=1，不会把 >1/<0 外泄。
    #[test]
    fn normalized_total_clamps_out_of_range_confidence() {
        let w = Weights::default();
        let too_high = breakdown([2.0; 7], [true; 7]);
        let too_low = breakdown([-1.0; 7], [true; 7]);
        assert_eq!(normalized_total(&too_high, &w), 1.0);
        assert_eq!(normalized_total(&too_low, &w), 0.0);
    }

    /// 未知字段（known=false）不参与分子/分母：即使它带 1.0 的证据也不影响结果。
    #[test]
    fn normalized_total_ignores_unknown_field() {
        let w = Weights::default();
        let mut known = [false; 7];
        known[0] = true; // 只有 title 已知
        let mut values = [1.0; 7];
        values[0] = 0.5;
        let b = breakdown(values, known);
        assert_eq!(normalized_total(&b, &w), 0.5, "未知维度必须完全不计入");
    }

    /// 全部字段 unknown：分母为 0，返回 0 而不是 NaN/1。
    #[test]
    fn normalized_total_all_unknown_is_zero() {
        let w = Weights::default();
        let b = breakdown([1.0; 7], [false; 7]);
        assert_eq!(normalized_total(&b, &w), 0.0);
    }

    /// 源可信度（字段置信度）端点与越界：0/1 保留，越界夹取。
    #[test]
    fn score_pair_clamps_source_trust_to_unit_interval() {
        let l = local();
        let mut c = cand("晴天", "周杰伦");
        let w = Weights::default();

        c.source_trust = 0.0;
        let (_, zero) = score_pair(&l, &c, &w);
        assert_eq!(zero.trust, 0.0);

        c.source_trust = 1.0;
        let (_, one) = score_pair(&l, &c, &w);
        assert_eq!(one.trust, 1.0);

        c.source_trust = 2.0;
        let (_, high) = score_pair(&l, &c, &w);
        assert_eq!(high.trust, 1.0, "越界上沿应夹到 1");

        c.source_trust = -1.0;
        let (_, low) = score_pair(&l, &c, &w);
        assert_eq!(low.trust, 0.0, "越界下沿应夹到 0");
    }

    /// 本地缺 artist 时该维度 unknown：候选侧的中性 0.5 不能拖低归一化总分。
    #[test]
    fn score_pair_unknown_field_is_not_penalized() {
        let mut l = local();
        l.artist = None;
        let mut c = cand("晴天", "周杰伦");
        c.source_trust = 1.0;
        let (total, b) = score_pair(&l, &c, &Weights::default());
        assert!(!b.known[1], "本地缺 artist → 该字段 unknown");
        assert_eq!(b.artist, 0.5, "缺值在逐项分里只是中性占位");
        assert_eq!(
            total, 1.0,
            "unknown 维度不参与归一化，不应把总分压到 1 以下"
        );
    }

    /// NaN 源可信度 + **至少两个候选**：NaN 总分经 `total_cmp` 排到第一位，
    /// **期望行为**是不得自动采纳（`best == None`）且判歧义，交人工。
    ///
    /// **前提**：NaN 候选必须放在输入数组的**非首位**。只有 NaN 在首位时，
    /// 稳定排序退化后它仍在首位 ⇒ 排序比较根本没发生，「NaN 被排到第一」没被
    /// 钉住（评审实测：把 `total_cmp` 换成 `partial_cmp(...).unwrap_or(Equal)`
    /// 后 149 条非 ignored 用例仍全绿）。把 NaN 放第二位后，排序必须真的比较
    /// 一次，排序语义退化（`partial_cmp` 退化）会让下面的**前提断言**先红。
    ///
    /// 当前实现尚未满足期望行为：NaN 绕过 `min_score` 与 `min_margin`，
    /// 于是 NaN 候选被自动采纳且不标歧义（下游 `crates/mt-server/src/policy.rs`
    /// 的 `NaN < threshold` 恒 false ⇒ 走 `Action::Write`）。
    /// 口径待 **#412** 裁决（分歧见 **#413**）；
    /// 先例 `crates/mt-server/src/tests.rs:1131` + OPEN issue **#343**。
    #[test]
    #[ignore = "当前实现尚未满足期望行为（NaN 总分被 fail-open 自动采纳）；口径待 #412 裁决，实现分歧见 #413；先例 crates/mt-server/src/tests.rs:1131 + OPEN issue #343"]
    fn nan_source_trust_must_not_be_auto_adopted() {
        let mut bad = cand("晴天", "周杰伦");
        bad.source_trust = f32::NAN;
        let other = cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑");
        let r = recognize(
            &local(),
            // NaN 候选放在**第二位**：只有它在非首位时，排序比较才会真的发生，
            // 「NaN 排到第一」这个前提才被钉住（NaN 在首位时排序退化成不变序）。
            &[other, bad],
            &Weights::default(),
            MIN_SCORE,
            MIN_MARGIN,
        );
        assert!(
            r.ranked[0].score.is_nan(),
            "前提：两个候选且 NaN 不在首位 → 排序真的发生，NaN 总分应排到第一位"
        );
        assert_eq!(r.best, None, "期望：含 NaN 总分时不得自动采纳任何候选");
        assert!(r.ambiguous, "期望：含 NaN 总分时必须判歧义，交人工");
    }
}
