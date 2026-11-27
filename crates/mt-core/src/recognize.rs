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
    let mut pick = pick_by_margin(&scores, min_score, min_margin);

    // 选项 B（issue #6 裁决 / #17）：**证据维度不足 2 个**时强制复核。
    //
    // 典型场景：本地只有标题。此时归一化分母只剩 title+trust，标题相等就能
    // 拿到 ≈0.968 的高分（歌手完全不对也一样）；靠分数/分差拦不住。
    // 这里不改打分尺度，只在采纳判定上兜底：证据不足 → ambiguous → 交人工。
    // 两维及以上（如标题+艺术家）是常见正常情况，不触发。
    if let Some(best) = pick.best
        && evidence_dimensions(&ranked[best].breakdown.known) < 2
    {
        pick.ambiguous = true;
    }

    Recognition {
        ranked,
        best: pick.best,
        margin: pick.margin,
        ambiguous: pick.ambiguous,
    }
}

/// 证据维度数（不含恒为已知的源信任）。
fn evidence_dimensions(known: &[bool; 7]) -> usize {
    [known[0], known[1], known[2], known[3], known[4], known[6]]
        .iter()
        .filter(|k| **k)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> TrackMeta {
        TrackMeta {
            disc_no: None,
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
            disc_no: None,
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

    /// 选项 B（issue #6 裁决 / #17）：证据维度 <2（典型：本地只有标题）时
    /// 强制复核，打分尺度不变、best 仍保留，但不得自动采纳。
    #[test]
    fn single_evidence_dimension_is_forced_to_review() {
        let only_title = TrackMeta {
            title: Some("晴天".into()),
            artist: None,
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 0.9,
            ..Default::default()
        };
        let cands = vec![cand("晴天", "周杰伦")];
        let r = recognize(&only_title, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0), "分数仍够，best 保留供展示/复核");
        assert!(r.ambiguous, "证据维度 <2 必须强制复核");
    }

    /// 标题 + 艺术家两维证据是常见情况：不应被上面的兜底误伤。
    #[test]
    fn two_evidence_dimensions_can_auto_adopt() {
        let title_artist = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            ..Default::default()
        };
        let cands = vec![cand("晴天", "周杰伦")];
        let r = recognize(&title_artist, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0));
        assert!(!r.ambiguous, "标题+艺术家两维证据可自动采纳");
    }
}
