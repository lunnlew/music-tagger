//! 金标回放：把 golden v1 灌进 score_album + decide，出混淆矩阵与错误归因（T44）。

use std::path::Path;

use crate::golden::{GoldenAlbum, is_holdout};
// 决策阈值与候选级 replay 门禁共用同一份（见 `crate::thresholds`），不另立字面量。
use crate::thresholds::{MARGIN, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW};
use mt_core::{ReleaseCandidate, TrackMeta, decide, score::Weights, score_album};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expected {
    Auto,
    Review,
    NoMatch,
}

fn expected_of(a: &GoldenAlbum) -> Expected {
    match a.expected.decision.as_str() {
        "review" => Expected::Review,
        "none" => Expected::NoMatch,
        _ => Expected::Auto,
    }
}

fn cand_tracks_of(album: &GoldenAlbum, source_trust: f32) -> Vec<TrackMeta> {
    album
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| TrackMeta {
            title: t.title.clone(),
            artist: Some(album.artist.clone()),
            album: Some(album.album.clone()),
            duration_sec: t.duration_sec,
            track_no: Some(i as u32 + 1),
            year: album.year,
            source_trust,
            disc_no: None,
            album_artist: None,
        })
        .collect()
}

/// 期望 release + 两个确定性干扰项（冒名合辑 / 现场版 1/3 曲目）。
pub fn candidates_for(album: &GoldenAlbum) -> Vec<ReleaseCandidate> {
    // 候选 0 必须“是” expected.release：金标标注的就是管线产出的 release
    let (artist, title, year, trust) = match &album.expected.release {
        Some(r) => (r.artist.clone(), r.album.clone(), r.year, r.source_trust),
        None => (album.artist.clone(), album.album.clone(), album.year, 0.9),
    };
    let good = cand_tracks_of(album, trust)
        .into_iter()
        .map(|mut t| {
            t.artist = Some(artist.clone());
            t.album = Some(title.clone());
            t.year = year;
            t
        })
        .collect::<Vec<_>>();
    let mut out = vec![ReleaseCandidate {
        release_id: format!("golden-{}", album.id),
        title: Some(title),
        artist: Some(artist),
        year,
        track_count: Some(album.tracks.len() as u32),
        source_trust: trust,
        tracks: good.clone(),
    }];
    // decoy 1：合辑冒名（艺术家错 + 年份错），明显更差
    out.push(ReleaseCandidate {
        release_id: format!("decoy-va-{}", album.id),
        title: Some(album.album.clone()),
        artist: Some("Various Artists".to_string()),
        year: Some(album.year.map(|y| y + 1).unwrap_or(2000)),
        track_count: Some(album.tracks.len() as u32),
        source_trust: 0.7,
        tracks: good
            .iter()
            .cloned()
            .map(|mut t| {
                t.artist = Some("Various Artists".to_string());
                t
            })
            .collect(),
    });
    // decoy 2：现场版（标题加后缀 + 只留 1/3 曲目）
    let keep = (good.len() / 3).max(1);
    let short: Vec<TrackMeta> = good[..keep]
        .iter()
        .cloned()
        .map(|mut t| {
            t.title = t.title.map(|x| format!("{x} (Live)"));
            t
        })
        .collect();
    out.push(ReleaseCandidate {
        release_id: format!("decoy-short-{}", album.id),
        title: Some(format!("{} (Live)", album.album)),
        artist: Some(album.artist.clone()),
        year: album.year,
        track_count: Some(short.len() as u32),
        source_trust: 0.6,
        tracks: short,
    });
    out
}

#[derive(Debug, Default, serde::Serialize)]
pub struct GateReport {
    pub total: usize,
    pub train: usize,
    pub holdout: usize,
    pub ok: usize,
    /// expected auto 里真正 Auto(0) 的数量
    pub auto_correct: usize,
    pub auto_expected: usize,
    pub auto_recall: f64,
    /// 错判明细（最多 top_n 条）
    pub failures: Vec<Failure>,
}

#[derive(Debug, serde::Serialize)]
pub struct Failure {
    pub id: String,
    pub fidelity: String,
    pub expected: String,
    pub got: String,
    /// 期望候选分 vs 最高分
    pub expected_score: f64,
    pub top_score: f64,
}

pub fn evaluate(albums: &[GoldenAlbum]) -> GateReport {
    let mut rep = GateReport::default();
    let w = Weights::default();
    for a in albums {
        rep.total += 1;
        if is_holdout(a) {
            rep.holdout += 1;
            continue;
        }
        rep.train += 1;
        let expected = expected_of(a);
        let local = crate::golden::to_local_meta(a);
        let cands = candidates_for(a);
        let scores: Vec<_> = cands
            .iter()
            .enumerate()
            .map(|(i, c)| score_album(i, &local, c, &w))
            .collect();
        let got = decide(&scores, MIN_AUTO, MIN_REVIEW, MARGIN);
        let got_name = match &got {
            mt_core::Decision::Auto(i) => format!("Auto({i})"),
            mt_core::Decision::Review => "Review".to_string(),
            mt_core::Decision::NoMatch => "NoMatch".to_string(),
        };
        let pass = matches!(
            (expected, &got),
            (Expected::Auto, mt_core::Decision::Auto(0))
                | (Expected::Review, mt_core::Decision::Review)
                | (Expected::NoMatch, mt_core::Decision::NoMatch)
        );
        if matches!(expected, Expected::Auto) {
            rep.auto_expected += 1;
            if matches!(&got, mt_core::Decision::Auto(0)) {
                rep.auto_correct += 1;
            }
        }
        if pass {
            rep.ok += 1;
        } else {
            rep.failures.push(Failure {
                id: a.id.clone(),
                fidelity: a.fidelity.clone(),
                expected: a.expected.decision.clone(),
                got: got_name,
                expected_score: scores.first().map(|s| s.total as f64).unwrap_or(0.0),
                top_score: scores.iter().map(|s| s.total).fold(0.0, f32::max) as f64,
            });
        }
    }
    rep.auto_recall = if rep.auto_expected > 0 {
        rep.auto_correct as f64 / rep.auto_expected as f64
    } else {
        1.0
    };
    // 排序：期望候选分越低（越离谱）的排前面，帮助人工归因
    rep.failures.sort_by(|a, b| {
        a.expected_score
            .partial_cmp(&b.expected_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rep
}

/// 单个 auto 阈值下的表现：自动化率 vs 准确率。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanRow {
    pub min_auto: f32,
    /// 被判为 Auto 的专辑数（自动采纳量 ≈ 速度）
    pub auto: usize,
    /// 期望 auto 且真的落在正确候选上
    pub auto_hit: usize,
    /// 判了 Auto 但选错候选，或本该 review/none 却自动采纳（危险错误）
    pub auto_wrong: usize,
    /// 期望 auto 却被降级为 review / no-match（漏自动，人工成本）
    pub missed_auto: usize,
    pub expect_auto: usize,
    /// auto_hit / expect_auto
    pub auto_recall: f64,
    /// auto_hit / auto（没有 auto 时为 null）
    pub auto_precision: Option<f64>,
}

/// 扫描 auto 阈值：为每个阈值输出「自动采纳量 / 命中 / 错判 / 漏自动」。
///
/// 这是「速度与准确」的度量尺：阈值越高 → auto 越少（需要更多人工复核，慢但更稳）；
/// 越低 → auto 越多（快）但错判风险上升。用于选阈值与回归对比。
pub fn scan(
    albums: &[GoldenAlbum],
    from: f32,
    to: f32,
    step: f32,
    review: f32,
    margin: f32,
) -> Vec<ScanRow> {
    let mut rows = Vec::new();
    if step <= 0.0 {
        return rows;
    }
    let steps = ((to - from) / step).round() as i32;
    for i in 0..=steps.max(0) {
        let t = from + step * i as f32;
        let w = Weights::default();
        let mut row = ScanRow {
            min_auto: t,
            auto: 0,
            auto_hit: 0,
            auto_wrong: 0,
            missed_auto: 0,
            expect_auto: 0,
            auto_recall: 0.0,
            auto_precision: None,
        };
        for a in albums.iter().filter(|a| !is_holdout(a)) {
            let expected = expected_of(a);
            if matches!(expected, Expected::Auto) {
                row.expect_auto += 1;
            }
            let local = crate::golden::to_local_meta(a);
            let cands = candidates_for(a);
            let scores: Vec<_> = cands
                .iter()
                .enumerate()
                .map(|(i, c)| score_album(i, &local, c, &w))
                .collect();
            match decide(&scores, t, review, margin) {
                mt_core::Decision::Auto(i) => {
                    row.auto += 1;
                    if matches!(expected, Expected::Auto) && i == 0 {
                        row.auto_hit += 1;
                    } else {
                        row.auto_wrong += 1;
                    }
                }
                _ => {
                    if matches!(expected, Expected::Auto) {
                        row.missed_auto += 1;
                    }
                }
            }
        }
        row.auto_recall = if row.expect_auto > 0 {
            row.auto_hit as f64 / row.expect_auto as f64
        } else {
            1.0
        };
        row.auto_precision = if row.auto > 0 {
            Some(row.auto_hit as f64 / row.auto as f64)
        } else {
            None
        };
        rows.push(row);
    }
    rows
}

/// 门禁入口：满足阈值返回 Ok(rep)，否则 Err（打印报告后由 main 处理退出码）。
/// known-good 算 auto recall；ambiguous 里的 review/auto 全部要求 0 失败。
pub fn run_gate(golden_dir: &Path) -> anyhow::Result<GateReport> {
    let kg_path = golden_dir.join("known-good.jsonl");
    let mut albums = crate::golden::load(&kg_path)?;
    let amb_path = golden_dir.join("ambiguous.jsonl");
    if amb_path.exists() {
        albums.extend(crate::golden::load(&amb_path)?);
    }
    let rep = evaluate(&albums);

    let min_recall = MIN_AUTO_RECALL;
    if rep.auto_recall < min_recall {
        anyhow::bail!(
            "auto recall {:.3} < {min_recall}（train {} / holdout {}，fail {}）",
            rep.auto_recall,
            rep.train,
            rep.holdout,
            rep.failures.len()
        );
    }
    if !rep.failures.is_empty() {
        anyhow::bail!(
            "门禁失败 {} 条（不得有任何歧义/近邻误判）",
            rep.failures.len()
        );
    }
    if rep.train == 0 {
        anyhow::bail!("golden 为空（train=0）");
    }
    Ok(rep)
}
