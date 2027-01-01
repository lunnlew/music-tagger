//! 候选召回与消歧（§7.2 / §7.4 / §25）。
//!
//! 流程：本地专辑 → 查询变体 → 源返回 release 候选 → 专辑级打分 → 决策
//! （Auto / Review / NoMatch）。决策阈值见 §7.3；歧义强制人工。

use crate::align::align;
use crate::score::{TrackMeta, Weights, score};

/// 一个 release 候选（可带完整曲目表；不带时只做元数据级比较）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ReleaseCandidate {
    pub release_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    /// 源可信度 0..=1
    pub source_trust: f32,
    pub tracks: Vec<TrackMeta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 自动采用（下标）
    Auto(usize),
    /// 需要人工复核
    Review,
    /// 没有足够好的候选
    NoMatch,
}

/// 单曲对齐分下限（#13 AC2 / #664）：「最差一首」的独立阈值。
///
/// 整张专辑的平均分再高，也不能把一首**几乎对不上**的轨带进「自动采用」——
/// 平均分天然会稀释个别错轨（4 首里 1 首 0.30、其余 3 首 0.99 ⇒ 平均仍有 0.82）。
/// 阈值取 `0.50`，与 `mt-eval` 的 `MIN_REVIEW` 同值：单曲连「需要人工复核」的
/// 分数线都不到时，整张专辑就不该自动落盘，转人工复核（Review）即可，
/// 不判 NoMatch —— 专辑整体仍是有效候选，只是需要人看一眼。
pub const MIN_TRACK_PAIR: f32 = 0.50;

#[derive(Debug, Clone, PartialEq)]
pub struct AlbumScore {
    pub index: usize,
    pub total: f32,
    pub pairs_matched: usize,
    pub track_count_penalty: f32,
    /// 已配对曲目里**最低**的单曲对齐分；无完整曲目表（元数据级粗排）时为 `None`。
    ///
    /// 单独记这一票而不是只记平均，是为了让「最差一首」可被观测、可被断言、
    /// 可被 [`decide`] 独立使用（见 [`MIN_TRACK_PAIR`]）。
    pub min_pair: Option<f32>,
    /// 本地轨里**一首都没配上**的条数（#13 AC2 / #678 R1）。
    ///
    /// [`AlbumScore::min_pair`] 只看**配对上**的轨；没配上的轨完全不参与，
    /// 而「时长差太远、被硬约束拒配」恰恰是最离谱的那种错 —— 平均分会把它稀释掉。
    /// 所以它要单独记一票，由 [`decide`] 独立使用。
    ///
    /// 只在**源里还剩着没用上的曲目**时计数：这时两侧的曲目表对不上，
    /// 说明至少有一首本地轨跟源里的任何一首都对不上（错轨）。
    /// 反之，源里的曲目全被用光（源轨数 == 配对数）时，多出来的本地轨
    /// 只是 bonus / 源没收的曲目，不算错轨 —— 否则正常专辑会被整片降成 Review。
    pub unmatched: usize,
}

/// 查询变体：原文、归一化后、去掉括号内容的版本（去重保序）。
pub fn query_variants(album: &str, artist: Option<&str>) -> Vec<(String, Option<String>)> {
    use crate::score::normalize;
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let push = |out: &mut Vec<(String, Option<String>)>, a: String, ar: Option<String>| {
        if !a.trim().is_empty() && !out.iter().any(|(x, y)| *x == a && *y == ar) {
            out.push((a, ar));
        }
    };
    let artist_owned = artist.map(|s| s.to_string());
    push(&mut out, album.to_string(), artist_owned.clone());
    push(&mut out, normalize(album), artist.map(normalize));

    // 去掉括号内容：`晚风 (Live)` → `晚风`
    let mut stripped = String::new();
    let mut depth = 0usize;
    for c in album.chars() {
        match c {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => stripped.push(c),
            _ => {}
        }
    }
    push(&mut out, stripped.trim().to_string(), artist_owned);
    out
}

/// 专辑级打分：有完整曲目表时用对齐，否则元数据级。
///
/// 当前与单曲路径共用 `Weights::default()`（§7.4 规则 2 的轨号 0.25 未启用：
/// 见 `docs/04-matching.md` §7.4 未实现原因）。
pub fn score_album(
    index: usize,
    local: &[TrackMeta],
    cand: &ReleaseCandidate,
    w: &Weights,
) -> AlbumScore {
    let (total, pairs, min_pair, unmatched) = if cand.tracks.is_empty() {
        let meta = TrackMeta {
            title: cand.title.clone(),
            artist: cand.artist.clone(),
            album: cand.title.clone(),
            duration_sec: 0,
            track_no: None,
            year: cand.year,
            source_trust: cand.source_trust,
            album_artist: None,
            disc_no: None,
        };
        // 用专辑首曲与候选元数据比较，只作粗排
        let b = score(local.first().unwrap_or(&TrackMeta::default()), &meta, w);
        (b.total, 0, None, 0)
    } else {
        let r = align(local, &cand.tracks, w);
        let pairs = r.pairs.iter().filter(|p| p.is_some()).count();
        // 归一化到 0..1：按本地曲目数取平均，便于与阈值比较
        let avg = r.total / (local.len().max(1) as f32);
        // 「最差一首」这一票（#13 AC2）：逐对重算单曲分，取最低的那个。
        // 不用平均 —— 平均正是会把个别错轨稀释掉的量。
        let min_pair = r
            .pairs
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.map(|j| score(&local[i], &cand.tracks[j], w).total))
            .reduce(|a, b| if b < a { b } else { a });
        // 「一首都没配上」这一票（#13 AC2 / #678 R1）：`min_pair` 只看配对上的轨，
        // 被时长硬约束拒配（差得离谱）的轨根本不在其中 —— 它照样会被平均分稀释。
        // 只有源里还剩着没被用上的曲目时才计数：两侧曲目表对不上 ⇒ 有一首是错轨；
        // 源里的曲目全用光时，多出来的本地轨只是 bonus / 源没收的曲目，不算错轨。
        let unmatched_local = r.pairs.iter().filter(|p| p.is_none()).count();
        let unmatched = if cand.tracks.len() > pairs {
            unmatched_local
        } else {
            0
        };
        (avg, pairs, min_pair, unmatched)
    };

    // 轨数差异罚分：只有本地样本 ≥3 首时才有统计意义，避免小样本被误罚
    let track_count_penalty = match (cand.track_count, local.len()) {
        (Some(n), len) if len >= 3 => {
            let diff = (n as i64 - len as i64).unsigned_abs();
            (diff as f32 * 0.05).min(0.5)
        }
        _ => 0.0,
    };

    // 设计 §3.3 硬规则：清单没写歌手 → 不自动采纳（封顶 0.69）。
    // 整张专辑全无歌手信息时才封顶；个别轨没写歌手（如 VA 合辑）不误伤。
    let cap = if local.iter().any(crate::score::has_artist) {
        1.0
    } else {
        crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST
    };
    AlbumScore {
        index,
        total: (total - track_count_penalty).clamp(0.0, cap),
        pairs_matched: pairs,
        track_count_penalty,
        min_pair,
        unmatched,
    }
}

/// 决策：一定分差内算歧义 → 人工；低于下限 → NoMatch。
///
/// 「最差一首」独立闸（#13 AC2 / #664）：平均分过 `min_auto` 但有一首轨的
/// 单曲分低于 [`MIN_TRACK_PAIR`] ⇒ **不自动采用，转人工复核**。
///
/// 「一首都没配上」独立闸（#13 AC2 / #678 R1）：有一首本地轨跟源里任何一首都对不上
/// （被时长硬约束拒配），而源里还剩着曲目 ⇒ 平均分会把它稀释掉 ⇒ 同样转人工复核。
pub fn decide(scores: &[AlbumScore], min_auto: f32, min_review: f32, margin: f32) -> Decision {
    if scores.is_empty() {
        return Decision::NoMatch;
    }
    let mut sorted: Vec<&AlbumScore> = scores.iter().collect();
    sorted.sort_by(|a, b| {
        b.total
            .partial_cmp(&a.total)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let top = sorted[0];

    if top.total < min_review {
        return Decision::NoMatch;
    }
    if top.total < min_auto {
        return Decision::Review;
    }
    if top.min_pair.is_some_and(|m| m < MIN_TRACK_PAIR) {
        return Decision::Review;
    }
    if top.unmatched > 0 {
        return Decision::Review;
    }
    if sorted.len() >= 2 && top.total - sorted[1].total < margin {
        return Decision::Review;
    }
    Decision::Auto(top.index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, no: u32, dur: u32) -> TrackMeta {
        TrackMeta {
            title: Some(title.into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: dur,
            track_no: Some(no),
            year: Some(2003),
            source_trust: 0.0,
            album_artist: None,
            disc_no: None,
        }
    }

    fn cand(id: &str, tracks: Vec<TrackMeta>) -> ReleaseCandidate {
        ReleaseCandidate {
            release_id: id.into(),
            title: Some("晨雾岭".into()),
            artist: Some("陆云舟".into()),
            year: Some(2003),
            track_count: Some(tracks.len() as u32),
            source_trust: 0.9,
            tracks,
        }
    }

    #[test]
    fn query_variants_dedup_and_strip_parens() {
        let v = query_variants("晨雾岭", Some("陆云舟"));
        assert!(v.iter().any(|(a, _)| a == "晨雾岭"));
        let v2 = query_variants("晨雾岭 (Deluxe)", Some("陆云舟"));
        assert!(v2.iter().any(|(a, _)| a == "晨雾岭 (Deluxe)"));
        assert!(v2.iter().any(|(a, _)| a == "晨雾岭"));
    }

    #[test]
    fn best_candidate_is_selected() {
        let local = vec![track("长夜将明", 1, 342), track("晚风", 3, 269)];
        let good = cand("good", local.clone());
        let bad = cand(
            "bad",
            vec![track("别的歌", 1, 100), track("别的歌2", 2, 120)],
        );
        let w = Weights::default();
        let scores = vec![
            score_album(0, &local, &bad, &w),
            score_album(1, &local, &good, &w),
        ];
        assert_eq!(decide(&scores, 0.8, 0.5, 0.05), Decision::Auto(1));
    }

    #[test]
    fn close_scores_force_review() {
        let local = vec![track("晚风", 1, 269)];
        let a = cand("a", local.clone());
        let b = cand("b", local.clone());
        let w = Weights::default();
        let scores = vec![
            score_album(0, &local, &a, &w),
            score_album(1, &local, &b, &w),
        ];
        assert_eq!(decide(&scores, 0.8, 0.5, 0.05), Decision::Review);
    }

    #[test]
    fn weak_candidates_are_no_match() {
        let local = vec![track("晚风", 1, 269)];
        let far = ReleaseCandidate {
            release_id: "x".into(),
            title: Some("完全无关".into()),
            artist: Some("别人".into()),
            year: Some(1999),
            track_count: Some(1),
            source_trust: 0.1,
            tracks: vec![track("无关", 1, 30)],
        };
        let w = Weights::default();
        let scores = vec![score_album(0, &local, &far, &w)];
        assert_eq!(decide(&scores, 0.8, 0.5, 0.05), Decision::NoMatch);
    }

    #[test]
    fn track_count_mismatch_penalized() {
        let local = vec![
            track("长夜将明", 1, 342),
            track("晚风", 2, 269),
            track("西窗烛", 3, 320),
        ];
        let mut c = cand("c", local.clone());
        c.track_count = Some(20);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);
        assert!(s.track_count_penalty > 0.0);
        // 小样本不罚
        let small = vec![track("晚风", 1, 269)];
        let mut c2 = cand("c2", small.clone());
        c2.track_count = Some(20);
        let s2 = score_album(0, &small, &c2, &w);
        assert_eq!(s2.track_count_penalty, 0.0);
    }

    /// 一首「几乎对不上」的轨（占位命名、缺 artist/album/year、轨号离得很远）
    /// 在真实库里很常见；它就是「最差一首」这一票要拦下来的东西。
    fn garbage_track(no: u32, dur: u32) -> TrackMeta {
        TrackMeta {
            title: Some("audio_03".into()),
            artist: None,
            album: None,
            duration_sec: dur,
            track_no: Some(no),
            year: None,
            source_trust: 0.9,
            album_artist: None,
            disc_no: None,
        }
    }

    fn album4() -> Vec<TrackMeta> {
        vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
            track("西窗烛", 4, 320),
        ]
    }

    #[test]
    fn one_wildly_wrong_track_is_not_auto_though_average_passes() {
        let local = album4();
        let mut remote = local.clone();
        // 第 3 首错得离谱：标题完全对不上、缺 artist/album/year、轨号 7（本地 3）
        remote[2] = garbage_track(7, 265);
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        // 平均分仍然过线 —— 这正是「平均掩盖个别错轨」的场景，也是本用例的前提
        assert!(s.total >= 0.80, "平均分应仍过 AUTO 线，实际 {}", s.total);
        // 但最差一首远低于独立阈值
        let min = s.min_pair.expect("有完整曲目表时必须给出 min_pair");
        assert!(min < MIN_TRACK_PAIR, "min_pair={min} 应低于阈值");
        // ⇒ 不自动采用，转人工复核
        assert_eq!(decide(&[s], 0.8, 0.5, 0.05), Decision::Review);
    }

    /// #678 R1 复现：本地 10 首 / 源 10 首，第 5 首标题对不上、时长差 ~800s
    /// ⇒ 时长硬约束拒配 ⇒ 这一首「一首都没配上」。
    /// 而平均分仍然过线（9/10 首很干净）⇒ 「最差一首」这一票拦不住它，
    /// 只能靠「一首都没配上」这一票拦住 ⇒ 不自动采用。
    #[test]
    fn unpaired_track_blocks_auto_even_when_average_passes() {
        let local = ten_tracks();
        let mut remote = local.clone();
        remote[4] = garbage_track(9, 1500); // 与其它所有源轨的时长都差 >10s
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert_eq!(s.pairs_matched, 9, "第 5 首对不上源里任何一首");
        assert!(
            s.total >= 0.8,
            "平均分仍过线（这正是「平均掩盖个别错轨」的前提），实际 {}",
            s.total
        );
        // 已配对的 9 首都很干净 ⇒ 「最差一首」这一票拦不住 ⇒ 只剩新的一票能拦
        assert!(
            s.min_pair.is_some_and(|m| m >= MIN_TRACK_PAIR),
            "已配对的轨都很干净，min_pair 不该低于阈值"
        );
        assert_eq!(decide(&[s], 0.8, 0.5, 0.05), Decision::Review);
    }

    /// #678 R2 反例 1：2–3 首的小专辑带错轨也必须转 Review。
    /// 守卫里若出现「至少 4 首才检查」这种形状缺口，小专辑的错轨就会溜回 Auto。
    #[test]
    fn three_track_album_with_one_wrong_track_is_review() {
        let local = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
        ];
        let mut remote = local.clone();
        remote[2] = garbage_track(7, 265); // 时长只差 4s ⇒ 仍配得上，但内容完全不对
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert_eq!(s.pairs_matched, 3);
        assert!(s.min_pair.is_some_and(|m| m < MIN_TRACK_PAIR));
        // 默认阈值下平均分本身就不够 ⇒ Review
        assert_eq!(
            decide(std::slice::from_ref(&s), 0.8, 0.5, 0.05),
            Decision::Review
        );
        // 把 min_auto 压到平均分之下 ⇒ 只剩「最差一首」这一票能拦 ⇒ 仍必须 Review
        // （若守卫里出现「pairs_matched >= 4 才检查」，这一条会变绿成 Auto）
        assert_eq!(decide(&[s], 0.6, 0.5, 0.05), Decision::Review);
    }

    /// #692 R1：多候选时，「最差一首」这一票仍必须拦下 top 的错轨。
    /// （守卫里若出现「只有一个候选才检查」（`scores.len() == 1 &&`），
    /// 本用例会让它变绿成 `Auto(0)` —— 用户的错轨专辑被自动采用。）
    #[test]
    fn top_candidate_worst_track_blocks_auto_even_with_second_candidate() {
        let local = album4();
        let mut remote = local.clone();
        remote[2] = garbage_track(7, 265);
        let dirty = cand("dirty", remote);
        let other = cand(
            "other",
            vec![track("别的歌", 1, 100), track("别的歌2", 2, 120)],
        );
        let w = Weights::default();
        let scores = vec![
            score_album(0, &local, &dirty, &w),
            score_album(1, &local, &other, &w),
        ];

        assert!(
            scores[0].total >= 0.8,
            "带错轨的候选平均分应仍过 AUTO 线，实际 {}",
            scores[0].total
        );
        assert!(
            scores[0].min_pair.is_some_and(|m| m < MIN_TRACK_PAIR),
            "top 的最差一首应低于独立阈值，实际 {:?}",
            scores[0].min_pair
        );
        assert!(
            scores[0].total - scores[1].total >= 0.05,
            "分差要够大，才不会撞上「分差过近 ⇒ 复核」那条：{} vs {}",
            scores[0].total,
            scores[1].total
        );
        assert_eq!(decide(&scores, 0.8, 0.5, 0.05), Decision::Review);
    }

    /// #692 R2：3 首小专辑 + 1 首「一首都没配上」的轨也必须转 Review。
    /// （守卫里若出现「至少 4 首才检查」（`top.pairs_matched >= 4 &&`），
    /// 本用例会让它变绿成 `Auto(0)`。）
    #[test]
    fn small_album_with_unpaired_track_blocks_auto() {
        let local = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
        ];
        let mut remote = local.clone();
        // 第 3 首时长差 1231s ⇒ 被时长硬约束拒配 ⇒ 一首都没配上
        remote[2] = garbage_track(7, 1500);
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert_eq!(s.pairs_matched, 2, "第 3 首对不上源里任何一首");
        assert_eq!(s.unmatched, 1, "源里还剩一首没用上 ⇒ 至少有一首是错轨");
        assert!(
            s.total >= 0.6,
            "两首干净轨把平均分拉到 0.6 之上（这正是「平均掩盖错轨」的前提），实际 {}",
            s.total
        );
        assert!(
            s.min_pair.is_some_and(|m| m >= MIN_TRACK_PAIR),
            "已配对的 2 首都很干净 ⇒ 只剩「一首都没配上」这一票能拦：{:?}",
            s.min_pair
        );
        // 把 min_auto 压到平均分之下 ⇒ 仍必须 Review
        assert_eq!(decide(&[s], 0.6, 0.5, 0.05), Decision::Review);
    }

    /// #678 R2 反例 2：多候选时，top 候选里「一首都没配上」的那首仍要拦住它。
    /// （守卫里若出现「只有一个候选才检查」，top 的错轨就会被放行。）
    #[test]
    fn top_candidate_with_unpaired_track_blocks_auto_even_with_second_candidate() {
        let local = ten_tracks();
        let mut remote = local.clone();
        remote[4] = garbage_track(9, 1500);
        let dirty = cand("dirty", remote);
        let other = cand(
            "other",
            vec![track("别的歌", 1, 100), track("别的歌2", 2, 120)],
        );
        let w = Weights::default();
        let scores = vec![
            score_album(0, &local, &dirty, &w),
            score_album(1, &local, &other, &w),
        ];

        assert!(
            scores[0].total > scores[1].total,
            "带错轨的候选应当仍是 top：{} vs {}",
            scores[0].total,
            scores[1].total
        );
        assert!(
            scores[0].total - scores[1].total >= 0.05,
            "分差要够大，才不会撞上「分差过近 ⇒ 复核」那条"
        );
        assert_eq!(decide(&scores, 0.8, 0.5, 0.05), Decision::Review);
    }

    /// 源里的曲目全被用光时，多出来的本地轨只是 bonus / 源没收的曲目，
    /// 不是错轨 ⇒ 不该把整张专辑降成 Review（#678 R1 的「别误杀」那半句）。
    #[test]
    fn extra_local_tracks_do_not_block_auto_when_source_tracks_are_all_used() {
        let local = ten_tracks();
        // 源只给 9 首（少最后那首）⇒ 源里的曲目会被用光，多出的本地轨是 bonus
        let mut remote = local.clone();
        remote.truncate(9);
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert_eq!(s.pairs_matched, 9);
        assert_eq!(s.unmatched, 0, "源里的曲目全用光了 ⇒ 多出的本地轨不算错轨");
    }

    /// 10 首本地轨：相邻两首的时长差 60s，保证「谁的时长都对不上其它人」。
    fn ten_tracks() -> Vec<TrackMeta> {
        (1..=10u32)
            .map(|i| track(&format!("曲目{i}"), i, 100 + 60 * i))
            .collect()
    }

    /// 设计 §3.3 硬规则：本地清单没写歌手（track artist 与 album_artist 都空）→
    /// 不自动采纳，分数封顶 0.69（LenoMusic 69 分档）。
    ///
    /// 缺歌手时 `score_pair` 的 artist 维按「未知」不参与归一化，于是错误歌手
    /// 的候选也能拿 1.0；这一票必须由判定层硬挡，不能只靠调整 min_auto。
    #[test]
    fn artistless_local_manifest_caps_score_and_blocks_auto() {
        let local: Vec<TrackMeta> = vec![TrackMeta {
            artist: None,
            album_artist: None,
            ..track("晚风", 3, 269)
        }];
        let exact = cand("c", local.clone());
        let w = Weights::default();
        let s = score_album(0, &local, &exact, &w);
        assert!(
            s.total <= crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST,
            "无歌手清单的专辑分必须封顶 0.69，实际 {}",
            s.total
        );
        assert!(s.total >= 0.50, "封顶后仍应是可复核候选，实际 {}", s.total);
        assert_eq!(
            decide(std::slice::from_ref(&s), 0.80, 0.50, 0.05),
            Decision::Review
        );
        assert_eq!(decide(&[s], 0.85, 0.50, 0.05), Decision::Review);
        // 对照：清单写了歌手时同样候选必须能 auto。
        let with_artist = cand("c2", vec![track("晚风", 3, 269)]);
        let local_with_artist = vec![track("晚风", 3, 269)];
        let s2 = score_album(0, &local_with_artist, &with_artist, &w);
        assert_eq!(decide(&[s2], 0.80, 0.50, 0.05), Decision::Auto(0));
    }

    #[test]
    fn blank_artist_counts_as_missing_but_album_artist_fallback_does_not() {
        let w = Weights::default();
        let blank = vec![TrackMeta {
            artist: Some("   ".into()),
            album_artist: None,
            ..track("晚风", 3, 269)
        }];
        let s = score_album(0, &blank, &cand("c", blank.clone()), &w);
        assert!(
            s.total <= crate::score::MAX_AUTO_SCORE_WITHOUT_ARTIST,
            "纯空白歌手等同没写歌手，实际 {}",
            s.total
        );
        let fallback = vec![TrackMeta {
            artist: None,
            album_artist: Some("陆云舟".into()),
            ..track("晚风", 3, 269)
        }];
        let s2 = score_album(0, &fallback, &cand("c2", fallback.clone()), &w);
        assert_eq!(decide(&[s2], 0.80, 0.50, 0.05), Decision::Auto(0));
    }

    #[test]
    fn album_with_every_track_matching_is_still_auto() {
        let local = album4();
        let c = cand("c", local.clone());
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert!(s.total >= 0.8, "total={}", s.total);
        let min = s.min_pair.expect("有完整曲目表时必须给出 min_pair");
        assert!(
            min >= MIN_TRACK_PAIR,
            "全部对上的专辑 min_pair={min} 不应低于阈值（阈值定太高会误杀）"
        );
        assert_eq!(decide(&[s], 0.8, 0.5, 0.05), Decision::Auto(0));
    }

    #[test]
    fn min_pair_is_the_worst_track_not_the_average() {
        let local = album4();
        let mut remote = local.clone();
        remote[2] = garbage_track(7, 265);
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        // 最差那首 = 第 3 轨的单曲分本身（把这个字段写成平均值就会红）
        let expected = score(&local[2], &c.tracks[2], &w).total;
        let min = s.min_pair.expect("有完整曲目表时必须给出 min_pair");
        assert!(
            (min - expected).abs() < 1e-6,
            "min_pair={min} 应等于最差轨的实际单曲分 {expected}"
        );
        // 且它明显低于专辑平均分（平均被 3 首高分轨拉高）
        assert!(
            min + 0.3 < s.total,
            "min_pair={min} 应显著低于平均分 {}",
            s.total
        );
    }

    #[test]
    fn album_score_reports_missing_tracks_and_penalty() {
        // 本地 5 首，源只给了 3 首（另 2 首缺轨），且轨号整体 +1
        let local = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
            track("西窗烛", 4, 320),
            track("你能听见", 5, 300),
        ];
        let remote = vec![
            track("长夜将明", 2, 342),
            track("西窗烛", 5, 320),
            track("你能听见", 6, 300),
        ];
        let c = cand("c", remote);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);

        assert_eq!(s.pairs_matched, 3, "只应对上 3 首");
        assert!(
            (s.track_count_penalty - 0.10).abs() < 1e-6,
            "缺 2 首应罚 0.10，实际 {}",
            s.track_count_penalty
        );
        // 已对上的 3 首本身都很干净（轨号只差 1 ⇒ 0.6 分支）；逐对分 = 2 首满配 + 轨号 0.6
        let min = s.min_pair.expect("有完整曲目表时必须给出 min_pair");
        assert!((min - 0.90).abs() < 1e-5, "min_pair={min}");
        // 但整张专辑被「缺 2 首」稀释后落到复核线以下 ⇒ NoMatch
        assert!(s.total < 0.5, "total={}", s.total);
        assert_eq!(decide(&[s], 0.8, 0.5, 0.05), Decision::NoMatch);
    }

    #[test]
    fn no_track_list_means_no_min_pair() {
        // 元数据级粗排没有逐曲对齐，就没有「最差一首」这一票
        let local = vec![track("晚风", 1, 269)];
        let mut c = cand("c", local.clone());
        c.tracks.clear();
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);
        assert_eq!(s.min_pair, None);
    }

    /// 大库性能基准（#13 AC4 / #664 R3）：**不接合并门禁**，加 `#[ignore]` 只手动跑。
    /// 取值与结论见 `docs/bench/album-align.md`。
    #[test]
    #[ignore = "benchmark: run manually with --ignored --nocapture"]
    fn bench_album_align_large_library() {
        use std::time::Instant;
        let w = Weights::default();
        for n in [10usize, 30, 100, 200, 1000] {
            let local: Vec<TrackMeta> = (0..n)
                .map(|i| track(&format!("t{i}"), (i % 30) as u32 + 1, 180 + (i % 60) as u32))
                .collect();
            let remote = local.clone();
            let t0 = Instant::now();
            let r = align(&local, &remote, &w);
            let dt = t0.elapsed();
            println!("align n={n}: {:?} pairs={}", dt, r.pairs.len());
        }
    }
}
