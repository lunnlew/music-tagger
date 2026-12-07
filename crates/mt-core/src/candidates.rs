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

    // 去掉括号内容：`晴天 (Live)` → `晴天`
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
pub fn score_album(
    index: usize,
    local: &[TrackMeta],
    cand: &ReleaseCandidate,
    w: &Weights,
) -> AlbumScore {
    let (total, pairs, min_pair) = if cand.tracks.is_empty() {
        let meta = TrackMeta {
            title: cand.title.clone(),
            artist: cand.artist.clone(),
            album: cand.title.clone(),
            duration_sec: 0,
            track_no: None,
            year: cand.year,
            source_trust: cand.source_trust,
        };
        // 用专辑首曲与候选元数据比较，只作粗排
        let b = score(local.first().unwrap_or(&TrackMeta::default()), &meta, w);
        (b.total, 0, None)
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
        (avg, pairs, min_pair)
    };

    // 轨数差异罚分：只有本地样本 ≥3 首时才有统计意义，避免小样本被误罚
    let track_count_penalty = match (cand.track_count, local.len()) {
        (Some(n), len) if len >= 3 => {
            let diff = (n as i64 - len as i64).unsigned_abs();
            (diff as f32 * 0.05).min(0.5)
        }
        _ => 0.0,
    };

    AlbumScore {
        index,
        total: (total - track_count_penalty).clamp(0.0, 1.0),
        pairs_matched: pairs,
        track_count_penalty,
        min_pair,
    }
}

/// 决策：一定分差内算歧义 → 人工；低于下限 → NoMatch。
///
/// 「最差一首」独立闸（#13 AC2 / #664）：平均分过 `min_auto` 但有一首轨的
/// 单曲分低于 [`MIN_TRACK_PAIR`] ⇒ **不自动采用，转人工复核**。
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
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: dur,
            track_no: Some(no),
            year: Some(2003),
            source_trust: 0.0,
        }
    }

    fn cand(id: &str, tracks: Vec<TrackMeta>) -> ReleaseCandidate {
        ReleaseCandidate {
            release_id: id.into(),
            title: Some("叶惠美".into()),
            artist: Some("周杰伦".into()),
            year: Some(2003),
            track_count: Some(tracks.len() as u32),
            source_trust: 0.9,
            tracks,
        }
    }

    #[test]
    fn query_variants_dedup_and_strip_parens() {
        let v = query_variants("叶惠美", Some("周杰伦"));
        assert!(v.iter().any(|(a, _)| a == "叶惠美"));
        let v2 = query_variants("叶惠美 (Deluxe)", Some("周杰伦"));
        assert!(v2.iter().any(|(a, _)| a == "叶惠美 (Deluxe)"));
        assert!(v2.iter().any(|(a, _)| a == "叶惠美"));
    }

    #[test]
    fn best_candidate_is_selected() {
        let local = vec![track("以父之名", 1, 342), track("晴天", 3, 269)];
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
        let local = vec![track("晴天", 1, 269)];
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
        let local = vec![track("晴天", 1, 269)];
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
            track("以父之名", 1, 342),
            track("晴天", 2, 269),
            track("东风破", 3, 320),
        ];
        let mut c = cand("c", local.clone());
        c.track_count = Some(20);
        let w = Weights::default();
        let s = score_album(0, &local, &c, &w);
        assert!(s.track_count_penalty > 0.0);
        // 小样本不罚
        let small = vec![track("晴天", 1, 269)];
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
        }
    }

    fn album4() -> Vec<TrackMeta> {
        vec![
            track("以父之名", 1, 342),
            track("懦夫", 2, 231),
            track("晴天", 3, 269),
            track("东风破", 4, 320),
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
            track("以父之名", 1, 342),
            track("懦夫", 2, 231),
            track("晴天", 3, 269),
            track("东风破", 4, 320),
            track("你听得到", 5, 300),
        ];
        let remote = vec![
            track("以父之名", 2, 342),
            track("东风破", 5, 320),
            track("你听得到", 6, 300),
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
        let local = vec![track("晴天", 1, 269)];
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
