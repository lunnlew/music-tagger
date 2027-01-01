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

/// 简繁等价的下限（父单 #1 的验收：简繁等价 **≥ 0.95**）。
///
/// 为什么单独一个常量（#666）：这条口径此前**只写在 spec 与设计文档里**，
/// 代码侧唯一的断言是 `> 0.9`，把 0.9 放宽到 0.5 也没有用例会红。
/// 阈值集中在这里一处定义，用例只引用它 —— 两个测试各写一个数字时，
/// 改一边就会红另一边，没人分得清哪个才是真口径。
///
/// 实测：简体「风暴夜 / 陆云舟」对繁体候选「風暴夜 / 陸雲舟」= **0.994**；
/// 真·不同名的负向对照 = 0.354。两者都远离 0.95，说明这条边界是稳的。
pub const ZH_EQUIVALENCE_FLOOR: f64 = 0.95;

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
///
/// **非有限分数（NaN / ±∞）一律 fail-closed**：`best = None`、`ambiguous = true`
/// 交人工。原因：`NaN < min_score` 与 `NaN < min_margin` 恒为 `false`，不在这里
/// 拦住就会把不可信候选自动采纳，并沿写盘授权链走到 `Action::Write`（#412 选项 A）。
/// 非法分差不外泄：此时 `margin` 记 0.0。
pub fn pick_by_margin(scores: &[f32], min_score: f64, min_margin: f64) -> Pick {
    if scores.iter().any(|s| !s.is_finite()) {
        tracing::warn!(
            non_finite = scores.iter().filter(|s| !s.is_finite()).count(),
            "候选分数含 NaN/∞：本次采纳判定 fail-closed（best=None, ambiguous=true）"
        );
        return Pick {
            best: None,
            margin: 0.0,
            ambiguous: true,
        };
    }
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
///
/// **非有限输入 fail-closed（#412 选项 A）**：`source_trust` 为 NaN/∞ 的候选
/// 在打分前就被拒绝（`warn!` 记候选下标与值，便于定位上游）。只要本轮拒绝了
/// 任何候选，整次识别就返回 `best = None, ambiguous = true` —— 上游数据不可信时
/// 不赌「其余候选仍然可靠」，交人工复核。
pub fn recognize(
    local: &TrackMeta,
    candidates: &[TrackMeta],
    w: &Weights,
    min_score: f64,
    min_margin: f64,
) -> Recognition {
    let local_has_artist = crate::score::has_artist(local);
    let mut ranked: Vec<Scored> = Vec::with_capacity(candidates.len());
    let mut rejected = 0usize;
    for (index, cand) in candidates.iter().enumerate() {
        if !cand.source_trust.is_finite() {
            rejected += 1;
            tracing::warn!(
                candidate = index,
                source_trust = cand.source_trust,
                "候选 source_trust 非有限值：拒绝该候选，本轮不自动采纳"
            );
            continue;
        }
        let (score, breakdown) = score_pair(local, cand, w);
        // 设计 §3.3 硬规则：清单没写歌手 → 分数封顶 0.69，不自动采纳。
        let score = if local_has_artist {
            score
        } else {
            score.min(crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST)
        };
        ranked.push(Scored {
            index,
            score,
            breakdown,
        });
    }
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));

    let scores: Vec<f32> = ranked.iter().map(|s| s.score).collect();
    let pick = pick_by_margin(&scores, min_score, min_margin);

    if rejected > 0 || !local_has_artist {
        return Recognition {
            ranked,
            best: None,
            margin: pick.margin,
            ambiguous: true,
        };
    }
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
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        }
    }

    fn cand(title: &str, artist: &str) -> TrackMeta {
        cand_album(title, artist, "晨雾岭")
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
            album_artist: None,
            disc_no: None,
        }
    }

    /// 设计 §3.3 硬规则：本地清单没写歌手 → 逐曲 `recognize` 也不得自动采纳。
    /// `mt-server::matcher` 与 `routes::scrape` 都走这条路径，封顶必须在 mt-core 判定层。
    #[test]
    fn artistless_local_manifest_never_auto_adopts_track() {
        let l = TrackMeta {
            artist: None,
            album_artist: None,
            ..local()
        };
        let cands = vec![cand("晚风", "陆云舟")];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, None, "无歌手时不得自动采纳");
        assert!(r.ambiguous, "应转人工复核");
        assert!(
            r.ranked[0].score <= crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST,
            "逐曲分必须封顶 0.69，实际 {}",
            r.ranked[0].score
        );
        // album_artist 回退算「有歌手」，正常 auto。
        let l2 = TrackMeta {
            album_artist: Some("陆云舟".into()),
            ..l
        };
        let r2 = recognize(&l2, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r2.best, Some(0));
        assert!(!r2.ambiguous);
    }

    #[test]
    fn exact_match_is_adopted_with_margin() {
        let cands = vec![cand("晚风", "陆云舟"), cand("晚风", "完全不同的歌手")];
        let r = recognize(&local(), &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0));
        assert!(!r.ambiguous, "margin={}", r.margin);
        assert!(r.margin > 0.1, "margin={}", r.margin);
    }

    /// 简繁混用：本地简体、候选繁体，正确候选必须胜出。
    #[test]
    fn traditional_candidate_still_wins() {
        let mut l = local();
        l.title = Some("风暴夜".into());
        l.artist = Some("陆云舟".into());
        l.album = Some("风暴夜".into());
        let cands = vec![
            cand_album("風暴夜", "陸雲舟", "風暴夜"),
            cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑"),
        ];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0), "简繁差异不该把正确候选判掉");
        assert!(r.ranked[0].score > 0.9, "score={}", r.ranked[0].score);
    }

    /// #666 R2：常量本身也钉住值。
    ///
    /// 验证会话 R2 指出：两条行为用例都引用 [`ZH_EQUIVALENCE_FLOOR`]，所以把常量
    /// 改成 0.5 时它们**仍然全绿**（生产路径不读这个常量，改它不改变打分）——
    /// 也就是验收口径能被静默放宽而没人发现。这里补一行把值钉死。
    /// 与 `mt-eval/src/lib.rs` 里 `assert_eq!(thresholds::MIN_AUTO_RECALL, 0.95)` 同一写法。
    #[test]
    fn zh_equivalence_floor_is_pinned() {
        assert_eq!(
            ZH_EQUIVALENCE_FLOOR, 0.95,
            "父单 #1 的验收是「简繁等价 >= 0.95」；改这个值等于改验收口径，必须有意识地改这条断言"
        );
    }
    /// #666 R2：简繁等价的下限是 **≥ 0.95**，不是「> 0.9」。
    ///
    /// 父单 #1 的验收原文是「简繁等价 ≥ 0.95」，而在此之前全仓唯一的简繁分数断言是
    /// `traditional_candidate_still_wins` 里的 `> 0.9` —— 把那个阈值放宽到 0.5 仍全绿，
    /// 这条验收形同虚设。本用例把下限定到 0.95，实测 0.994。
    ///
    /// 阈值常量定义在 [`ZH_EQUIVALENCE_FLOOR`] 一处，用例只引用它，不各自写数字：
    /// 两个测试各写一个 0.95 的话，改一边就会红另一边，且没人知道哪个才是口径。
    #[test]
    fn simplified_traditional_equivalence_stays_above_floor() {
        let mut l = local();
        l.title = Some("风暴夜".into());
        l.artist = Some("陆云舟".into());
        l.album = Some("风暴夜".into());
        let cands = vec![
            cand_album("風暴夜", "陸雲舟", "風暴夜"),
            cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑"),
        ];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(r.best, Some(0), "简繁差异不该把正确候选判掉");
        assert!(
            f64::from(r.ranked[0].score) >= ZH_EQUIVALENCE_FLOOR,
            "简繁等价置信度必须 >= {}（父单 #1 验收），实际 {}",
            ZH_EQUIVALENCE_FLOOR,
            r.ranked[0].score
        );
    }

    /// #666 R2 负向对照：**不同名**的两首歌不能被判成等价。
    ///
    /// 没有这一条的话，把打分改成「恒等于 1.0」也能让上面那条用例全绿 ——
    /// 下限断言只挡「太低」，挡不住「太高」。这条把两端都钉住。
    #[test]
    fn different_songs_are_not_judged_equivalent() {
        let mut l = local();
        l.title = Some("风暴夜".into());
        l.artist = Some("陆云舟".into());
        l.album = Some("风暴夜".into());
        // 单候选也必须是 0.354（远低于下限）：证明低分不是因为被更强的候选挤下去
        let r = recognize(
            &l,
            &[cand_album("完全不同的歌", "完全不同歌手", "完全不同的专辑")],
            &Weights::default(),
            MIN_SCORE,
            MIN_MARGIN,
        );
        assert!(
            f64::from(r.ranked[0].score) < ZH_EQUIVALENCE_FLOOR,
            "真·不同名不该被判等价（>= {}），实际 {}",
            ZH_EQUIVALENCE_FLOOR,
            r.ranked[0].score
        );
    }

    /// 全角/标点差异不该影响识别。
    #[test]
    fn fullwidth_and_punctuation_variants_match() {
        let cands = vec![cand("ＨＥＬＬＯ，World!", "ECHOWAVE")];
        let mut l = local();
        l.title = Some("hello world".into());
        l.artist = Some("echowave".into());
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert!(r.ranked[0].score > 0.95, "score={}", r.ranked[0].score);
    }

    /// 两三个字的短标题：错一个字不该判成完全不同的歌。
    #[test]
    fn short_cjk_titles_tolerate_one_character() {
        let cands = vec![cand("晚雨", "陆云舟")];
        let mut l = local();
        l.title = Some("晚风".into());
        l.album = None;
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert!(
            r.ranked[0].breakdown.title > 0.4,
            "短标题差一个字应有部分相似度，实际 {}",
            r.ranked[0].breakdown.title
        );
    }

    /// 空串是「没有值」，不是「一个空的值」：不能按 0 分惩罚，也不能进分母。
    /// 但清单因此没有歌手信息 ⇒ 设计 §3.3 硬规则生效：总分封顶 0.69、不自动采纳。
    #[test]
    fn empty_string_counts_as_missing() {
        let mut l = local();
        l.artist = Some(String::new());
        let cands = vec![cand("晚风", "陆云舟")];
        let r = recognize(&l, &cands, &Weights::default(), MIN_SCORE, MIN_MARGIN);
        assert_eq!(
            r.ranked[0].breakdown.artist, 0.5,
            "空串按缺值处理：中性 0.5"
        );
        assert_eq!(
            r.ranked[0].score,
            crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST,
            "清单没写歌手 → 封顶 0.69"
        );
        assert_eq!(r.best, None, "清单没写歌手 → 不自动采纳");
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

    /// 非有限最高分（NaN / ±∞）：不采纳（`best == None`）并判歧义，交人工。
    /// `NaN < min_score` 与 `NaN < min_margin` 恒为 false，不显式拦住就会 fail-open
    /// 到写盘授权（`crates/mt-server/src/policy.rs`）。#412 选项 A。
    #[test]
    fn nan_top_score_must_not_be_adopted() {
        for s in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let p = pick_by_margin(&[s, 0.9], 0.6, 0.05);
            assert_eq!(p.best, None, "{s} 最高分不得被自动采纳");
            assert!(p.ambiguous, "{s} 最高分必须判为歧义，交人工");
            assert_eq!(p.margin, 0.0, "非法分差不外泄");
        }
    }

    /// 第二名是 NaN：margin 无法计算，判歧义（不得当成「不歧义」）。#412 选项 A。
    #[test]
    fn nan_second_score_must_be_ambiguous() {
        let p = pick_by_margin(&[0.9, f32::NAN], 0.6, 0.05);
        assert!(p.ambiguous, "期望：margin 为 NaN 时必须判歧义，交人工");
        assert_eq!(p.best, None, "含非有限分数时整轮 fail-closed");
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
        let mut c = cand("晚风", "陆云舟");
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
        let mut c = cand("晚风", "陆云舟");
        c.source_trust = 1.0;
        let (total, b) = score_pair(&l, &c, &Weights::default());
        assert!(!b.known[1], "本地缺 artist → 该字段 unknown");
        assert_eq!(b.artist, 0.5, "缺值在逐项分里只是中性占位");
        assert_eq!(
            total, 1.0,
            "unknown 维度不参与归一化，不应把总分压到 1 以下"
        );
    }

    /// 计算层对非有限 `source_trust` 的契约（#412 选项 A）：
    /// NaN 穿透 `clamp` 原样可见（判定层负责 fail-closed）；±∞ 被 `clamp` 夹成
    /// `1.0` / `0.0`，**计算层识别不出来**——所以上游 `recognize` 必须用
    /// `is_finite()` 拒绝所有非有限候选。这条用例把「∞ 在本层看不见」写成契约，
    /// 防止有人以为这里已经兜底而放松上游守卫。
    #[test]
    fn score_non_finite_trust_contract() {
        let mut c = cand("晚风", "陆云舟");

        c.source_trust = f32::NAN;
        let (nan_total, nan_b) = score_pair(&local(), &c, &Weights::default());
        assert!(nan_b.trust.is_nan(), "NaN 必须穿透 clamp 可见");
        assert!(nan_total.is_nan(), "NaN 必须传播到总分，供判定层识别");

        c.source_trust = f32::INFINITY;
        let (inf_total, inf_b) = score_pair(&local(), &c, &Weights::default());
        assert_eq!(inf_b.trust, 1.0, "∞ 被夹到 1.0，计算层识别不出来");
        assert_eq!(inf_total, 1.0);

        c.source_trust = f32::NEG_INFINITY;
        let (neg_total, neg_b) = score_pair(&local(), &c, &Weights::default());
        assert_eq!(neg_b.trust, 0.0, "-∞ 被夹到 0.0");
        assert!(
            (neg_total - 0.94).abs() < 1e-6,
            "-∞ 的总分仍是有限值：{neg_total}"
        );
    }

    /// 拒绝非有限候选后，`ranked[].index` 必须仍**回指调用方原数组**的下标，
    /// 而不是过滤后的序号：`mt-server/src/matcher.rs` 用 `cands.get(s.index)`
    /// 把分数贴回原候选，序号漂移会把分数配到被拒绝的候选上。
    ///
    /// 坏候选放在**首位**：若实现改成「先过滤再 enumerate」，合法候选的序号会
    /// 从 1 漂到 0，这条断言即红。NaN 与 ±∞ 都要覆盖——∞ 在计算层会被 clamp
    /// 成有限值，只能靠上游这一道 `is_finite()` 拒绝（见 `score_non_finite_trust_contract`）。
    #[test]
    fn rejected_candidate_keeps_original_index() {
        for trust in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad = cand("晚风", "陆云舟");
            bad.source_trust = trust;
            let good = cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑");
            let r = recognize(
                &local(),
                &[bad, good],
                &Weights::default(),
                MIN_SCORE,
                MIN_MARGIN,
            );
            assert_eq!(r.ranked.len(), 1, "{trust}: 只有合法候选进入排名");
            assert_eq!(
                r.ranked[0].index, 1,
                "{trust}: 合法候选是输入数组的第 2 个，序号必须仍是 1"
            );
            assert_eq!(r.best, None, "{trust}: 不得自动采纳");
            assert!(r.ambiguous, "{trust}: 必须判歧义");
        }
    }

    /// 非有限源可信度（NaN / ±∞）：候选在打分前被拒绝，整次识别 fail-closed（#412 选项 A）。
    ///
    /// 为什么整轮都交人工：上游返回不可信数据时排序前提已不成立，不能拿其余
    /// 候选的分数去赌「它们仍然可靠」。这里同时钉住「拒绝的候选不进入 ranked」
    /// 与「合法候选仍被正常打分」两件事。**±∞ 必须单独覆盖**：`score` 的 clamp 会把
    /// ∞ 变成合法的 1.0，若上游只拦 NaN，∞ 候选会被静默自动采纳。
    #[test]
    fn non_finite_source_trust_must_not_be_auto_adopted() {
        for trust in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad = cand("晚风", "陆云舟");
            bad.source_trust = trust;
            let other = cand_album("完全不同的歌", "完全不同的歌手", "完全不同的专辑");
            let r = recognize(
                &local(),
                &[other, bad],
                &Weights::default(),
                MIN_SCORE,
                MIN_MARGIN,
            );
            assert_eq!(
                r.ranked.len(),
                1,
                "{trust}: 非有限候选必须在打分前被拒绝，不进入排名"
            );
            assert!(
                r.ranked[0].score.is_finite(),
                "{trust}: 合法候选的分数必须仍是有限值"
            );
            assert_eq!(r.best, None, "{trust}: 不得自动采纳任何候选");
            assert!(r.ambiguous, "{trust}: 必须判歧义，交人工");
        }
    }
}
