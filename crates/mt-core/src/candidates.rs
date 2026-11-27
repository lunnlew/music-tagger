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

#[derive(Debug, Clone, PartialEq)]
pub struct AlbumScore {
    pub index: usize,
    pub total: f32,
    pub pairs_matched: usize,
    pub track_count_penalty: f32,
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
    let (total, pairs) = if cand.tracks.is_empty() {
        let meta = TrackMeta {
            disc_no: None,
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
        (b.total, 0)
    } else {
        let r = align(local, &cand.tracks, w);
        let pairs = r.pairs.iter().filter(|p| p.is_some()).count();
        // 归一化到 0..1：按本地曲目数取平均，便于与阈值比较
        let avg = r.total / (local.len().max(1) as f32);
        (avg, pairs)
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
    }
}

/// 决策：一定分差内算歧义 → 人工；低于下限 → NoMatch。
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
            disc_no: None,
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
}
