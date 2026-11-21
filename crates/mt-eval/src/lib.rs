//! mt-eval: golden set 评估（§25）。纯函数 + 确定性输出。

use mt_core::{decide, score_album, AlbumScore, Decision, ReleaseCandidate, TrackMeta, Weights};

pub const AUTO_MIN: f32 = 0.80;
pub const REVIEW_MIN: f32 = 0.50;
pub const AMBIGUITY_MARGIN: f32 = 0.05;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GoldenAlbum {
    pub id: String,
    /// 期望命中的 release_id；`None` 表示期望「没有匹配」
    pub expected_release_id: Option<String>,
    pub local_tracks: Vec<TrackMeta>,
    pub candidates: Vec<ReleaseCandidate>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind")]
pub enum Outcome {
    Auto {
        release_id: String,
        correct: bool,
        score: f32,
    },
    Review {
        top_score: f32,
        reason: String,
    },
    NoMatch {
        top_score: f32,
    },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AlbumResult {
    pub id: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Metrics {
    pub albums: u32,
    pub auto: u32,
    pub correct: u32,
    pub review: u32,
    pub no_match: u32,
    /// 自动采用里的正确率
    pub precision: f32,
    /// 全部专辑里「完全命中」的比例
    pub album_exact: f32,
    /// 自动采用占比
    pub coverage: f32,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EvalReport {
    pub set: String,
    pub albums: Vec<AlbumResult>,
    pub metrics: Metrics,
}

pub fn evaluate(set: &str, albums: &[GoldenAlbum], w: &Weights) -> EvalReport {
    let mut results: Vec<AlbumResult> = albums
        .iter()
        .map(|a| {
            let scores: Vec<AlbumScore> = a
                .candidates
                .iter()
                .enumerate()
                .map(|(i, c)| score_album(i, &a.local_tracks, c, w))
                .collect();
            let outcome = match decide(&scores, AUTO_MIN, REVIEW_MIN, AMBIGUITY_MARGIN) {
                Decision::Auto(i) => {
                    let release_id = a.candidates[i].release_id.clone();
                    let correct = a.expected_release_id.as_deref() == Some(release_id.as_str());
                    Outcome::Auto {
                        release_id,
                        correct,
                        score: scores[i].total,
                    }
                }
                Decision::Review => {
                    let top = scores
                        .iter()
                        .map(|s| s.total)
                        .fold(0.0f32, f32::max);
                    Outcome::Review {
                        top_score: top,
                        reason: if top < AUTO_MIN {
                            "低于自动阈值".into()
                        } else {
                            "与次优分差过小".into()
                        },
                    }
                }
                Decision::NoMatch => {
                    let top = scores
                        .iter()
                        .map(|s| s.total)
                        .fold(0.0f32, f32::max);
                    Outcome::NoMatch { top_score: top }
                }
            };
            AlbumResult {
                id: a.id.clone(),
                outcome,
            }
        })
        .collect();
    results.sort_by(|a, b| a.id.cmp(&b.id));

    let total = results.len() as u32;
    let mut auto = 0u32;
    let mut correct = 0u32;
    let mut review = 0u32;
    let mut no_match = 0u32;
    for r in &results {
        match &r.outcome {
            Outcome::Auto { correct: ok, .. } => {
                auto += 1;
                if *ok {
                    correct += 1;
                }
            }
            Outcome::Review { .. } => review += 1,
            Outcome::NoMatch { .. } => no_match += 1,
        }
    }
    let div = |n: u32, d: u32| if d == 0 { 0.0 } else { n as f32 / d as f32 };

    EvalReport {
        set: set.to_string(),
        albums: results,
        metrics: Metrics {
            albums: total,
            auto,
            correct,
            review,
            no_match,
            precision: div(correct, auto),
            album_exact: div(correct, total),
            coverage: div(auto, total),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(title: &str, no: u32, dur: u32) -> TrackMeta {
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

    fn album(id: &str, expected: Option<&str>, local: Vec<TrackMeta>, cands: Vec<ReleaseCandidate>) -> GoldenAlbum {
        GoldenAlbum {
            id: id.into(),
            expected_release_id: expected.map(str::to_string),
            local_tracks: local,
            candidates: cands,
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
    fn perfect_album_is_auto_and_correct() {
        let local = vec![t("晴天", 1, 269)];
        let albums = vec![album(
            "a",
            Some("r1"),
            local.clone(),
            vec![cand("r1", local.clone())],
        )];
        let r = evaluate("t", &albums, &Weights::default());
        assert_eq!(r.metrics.auto, 1);
        assert_eq!(r.metrics.correct, 1);
        assert!((r.metrics.precision - 1.0).abs() < 1e-6);
    }

    #[test]
    fn ambiguous_goes_to_review() {
        let local = vec![t("晴天", 1, 269)];
        let albums = vec![album(
            "a",
            Some("r1"),
            local.clone(),
            vec![cand("r1", local.clone()), cand("r2", local.clone())],
        )];
        let r = evaluate("t", &albums, &Weights::default());
        assert_eq!(r.metrics.review, 1);
        assert_eq!(r.metrics.auto, 0);
    }

    #[test]
    fn empty_candidates_is_no_match() {
        let albums = vec![album("a", None, vec![t("晴天", 1, 269)], vec![])];
        let r = evaluate("t", &albums, &Weights::default());
        assert_eq!(r.metrics.no_match, 1);
    }
}