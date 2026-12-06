//! 影子比对（#15 AC2 / #13 AC3）：同一批候选上并排跑两种引擎，只记录分歧、不写盘。
//!
//! 两种引擎的口径：
//!
//! - **逐曲独立**（现行线上口径）：每首曲子独立在候选池里找最像的那条，
//!   用的是 [`mt_core::recognize::recognize`]——与 `mt-server/src/matcher.rs`
//!   手动匹配同一条路径。
//! - **专辑级对齐**（v2 口径）：整张专辑一起分配，用的是
//!   [`mt_core::align::align`] + [`mt_core::candidates::score_album`] +
//!   [`mt_core::candidates::decide`]——与 `replay` 门禁同一条路径。
//!
//! 报告只回答三个问题（#15 验收 2 的原话）：**改变条数**、**现行错误数**、**样例**。
//!
//! 纯函数：不碰网络、数据库、文件系统；本模块自身不写盘（输出去哪由调用方决定）。
//!
//! 口径说明（两引擎的分不在同一量纲，报告只比「选了哪条」，不比分数大小）：
//!
//! - 逐曲独立的分来自 [`mt_core::recognize::score_pair`]（已知维度归一化总分）；
//! - 专辑级对齐的分来自 [`mt_core::score::score`] 的七维加权和（`align` 内部同源）。
//!
//! 错误的口径（与 `replay` 的「危险自动采纳」同义）：
//!
//! - `wrong` = 引擎自动采纳了**非期望 release** 的条目（静默写错，最严重）；
//! - `missed` = 引擎没给出选择（该首没有结果）；
//! - `ambiguous` = 引擎给出选择但分差不够，交人工——**不算错误**（人还会兜一道）。
//!
//! 因此「现行错误数」= `wrong + missed`（逐曲独立引擎口径），
//! 「v2 错误数」是同样口径下专辑级对齐引擎的数字，两者可直接比。

use mt_core::{
    Decision, ReleaseCandidate, TrackMeta, Weights, align, decide, recognize, score, score_album,
};

use crate::replay::{CandidateAlbum, MARGIN, MIN_AUTO, MIN_REVIEW};

/// 报告 schema 版本；字段变更时递增。
pub const SCHEMA: &str = "mt-eval/shadow/v1";

/// 识别引擎的采纳阈值与最小分差：与 `mt-server/src/matcher.rs` 同一份常量。
///
/// 逐曲独立这条腿必须用**线上那份**阈值，否则影子报告会拿另一套口径跟线上比，
/// 比出来的「改变条数」没有意义。
pub use mt_core::recognize::{MIN_MARGIN, MIN_SCORE};

/// 一条曲子在某个引擎下的选择。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShadowPick {
    /// 选中的 release；`None` = 该引擎没给出选择。
    pub release_id: Option<String>,
    /// 选中的曲目在该 release 里的下标；`None` = 没选中。
    pub track_index: Option<usize>,
    /// 选中曲目的标题（人读用）。
    pub title: Option<String>,
    /// 该引擎给这条的分数（与另一腿不同量纲，不可跨腿比较）。
    pub score: f32,
    /// 分差不够 → 引擎会交人工（不静默写错）。
    pub ambiguous: bool,
}

impl ShadowPick {
    fn none(ambiguous: bool) -> Self {
        Self {
            release_id: None,
            track_index: None,
            title: None,
            score: 0.0,
            ambiguous,
        }
    }

    /// 两个引擎是否选了同一条（release + 曲目下标）。
    fn same_as(&self, other: &Self) -> bool {
        self.release_id == other.release_id && self.track_index == other.track_index
    }
}

/// 一个改动样例（一条曲子的两种选择）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShadowSample {
    pub track_index: usize,
    pub title: Option<String>,
    pub legacy_release_id: Option<String>,
    pub legacy_track_index: Option<usize>,
    pub v2_release_id: Option<String>,
    pub v2_track_index: Option<usize>,
    pub legacy_score: f32,
    pub v2_score: f32,
}

/// 一张专辑的影子比对结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShadowItem {
    pub id: String,
    pub hard_case: String,
    /// holdout 沿用 `golden::is_holdout_id`：只报告，不阻断门禁。
    pub holdout: bool,
    /// 期望 release（夹具给的 `expected.release_id`）；`None` = 没有期望值。
    pub expected_release_id: Option<String>,
    /// 专辑级引擎的决策：auto | review | none。
    pub v2_decision: String,
    pub tracks: usize,
    /// 两个引擎选法不同的曲目数（改变条数）。
    pub changed: usize,
    /// 改变条数里「两边都做了决定」的部分：现行引擎自信地选了 A，
    /// 专辑级对齐自信地选了 B。
    ///
    /// 为什么单列：现行引擎在多源同分时会把大量条目判成歧义（交人工），
    /// 那部分「改动」只是同分候选之间的先后顺序，不是语义差异。
    /// 这个数字才是「换成专辑级对齐会真正改掉多少条自信结果」。
    pub changed_confident: usize,
    /// 逐曲独立引擎的错误数（wrong + missed）。
    pub legacy_errors: usize,
    /// 专辑级对齐引擎的错误数（wrong + missed）。
    pub v2_errors: usize,
    /// 逐曲独立引擎判歧义的曲目数（交人工，不算错误）。
    pub legacy_ambiguous: usize,
    /// 改动样例（最多 3 条，按曲目顺序）。
    pub samples: Vec<ShadowSample>,
}

/// 影子比对报告。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShadowReport {
    pub schema: String,
    pub albums: usize,
    pub tracks: usize,
    /// 改变条数：两个引擎选法不同的曲目总数。
    pub changed: usize,
    /// 改变条数里两边都做了决定的部分（自信改动）。
    pub changed_confident: usize,
    /// 现行错误数：逐曲独立引擎（现行线上口径）的错误数。
    pub legacy_errors: usize,
    /// 专辑级对齐引擎的错误数（同一口径）。
    pub v2_errors: usize,
    /// 逐曲独立引擎判歧义的曲目数。
    pub legacy_ambiguous: usize,
    /// 逐张专辑的结果（按 id 升序）。
    pub items: Vec<ShadowItem>,
}

/// 一条候选曲目 + 它属于哪个 release、在该 release 里的下标。
struct PoolEntry {
    meta: TrackMeta,
    release_id: String,
    index_in_release: usize,
}

/// 候选池：所有候选 release 的曲目摊平成一张池子。
///
/// 没有曲目表的 release 用它的专辑级元数据兜一条——线上路径遇到这种候选时
/// 走的也是「拿专辑元数据比」的分支，影子报告要跟线上同口径。
fn candidate_pool(cands: &[ReleaseCandidate]) -> Vec<PoolEntry> {
    let mut pool = Vec::new();
    for cand in cands {
        if cand.tracks.is_empty() {
            pool.push(PoolEntry {
                meta: TrackMeta {
                    title: cand.title.clone(),
                    artist: cand.artist.clone(),
                    album: cand.title.clone(),
                    duration_sec: 0,
                    track_no: None,
                    year: cand.year,
                    source_trust: cand.source_trust,
                },
                release_id: cand.release_id.clone(),
                index_in_release: 0,
            });
            continue;
        }
        for (idx, t) in cand.tracks.iter().enumerate() {
            pool.push(PoolEntry {
                meta: t.clone(),
                release_id: cand.release_id.clone(),
                index_in_release: idx,
            });
        }
    }
    pool
}

/// 逐曲独立引擎：这一首在候选池里独立找最像的那条。
fn legacy_pick(pool: &[PoolEntry], local: &TrackMeta, w: &Weights) -> ShadowPick {
    if pool.is_empty() {
        return ShadowPick::none(false);
    }
    let metas: Vec<TrackMeta> = pool.iter().map(|e| e.meta.clone()).collect();
    let rec = recognize(local, &metas, w, MIN_SCORE, MIN_MARGIN);
    let Some(pos) = rec.best else {
        return ShadowPick::none(rec.ambiguous);
    };
    let scored = &rec.ranked[pos];
    let entry = &pool[scored.index];
    ShadowPick {
        release_id: Some(entry.release_id.clone()),
        track_index: Some(entry.index_in_release),
        title: entry.meta.title.clone(),
        score: scored.score,
        ambiguous: rec.ambiguous,
    }
}

/// 专辑级引擎的结果：决策 + 选中的候选下标 + 逐曲配对。
struct V2Album {
    decision: &'static str,
    chosen: Option<usize>,
    pairs: Vec<Option<usize>>,
}

fn v2_album(local: &[TrackMeta], cands: &[ReleaseCandidate], w: &Weights) -> V2Album {
    let scores: Vec<mt_core::AlbumScore> = cands
        .iter()
        .enumerate()
        .map(|(i, cand)| score_album(i, local, cand, w))
        .collect();
    let decision = decide(&scores, MIN_AUTO, MIN_REVIEW, MARGIN);
    let chosen = match decision {
        Decision::Auto(i) => Some(i),
        // review 不带下标（decide 只说「第一名有歧义」）：取分数最高的那条，
        // 与 decide 内部同一套排序（分数降序，同分按输入序）一致。
        Decision::Review => scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total.total_cmp(&b.1.total))
            .map(|(i, _)| i),
        Decision::NoMatch => None,
    };
    let pairs = match chosen {
        Some(i) => {
            let cand = &cands[i];
            if cand.tracks.is_empty() {
                vec![None; local.len()]
            } else {
                align(local, &cand.tracks, w).pairs
            }
        }
        None => vec![None; local.len()],
    };
    V2Album {
        decision: match decision {
            Decision::Auto(_) => "auto",
            Decision::Review => "review",
            Decision::NoMatch => "none",
        },
        chosen,
        pairs,
    }
}

/// 逐曲的选择结果。
fn v2_pick(
    v2: &V2Album,
    cands: &[ReleaseCandidate],
    local: &[TrackMeta],
    i: usize,
    w: &Weights,
) -> ShadowPick {
    let Some(ci) = v2.chosen else {
        return ShadowPick::none(false);
    };
    let Some(j) = v2.pairs.get(i).copied().flatten() else {
        return ShadowPick::none(false);
    };
    let cand = &cands[ci];
    let Some(track) = cand.tracks.get(j) else {
        return ShadowPick::none(false);
    };
    ShadowPick {
        release_id: Some(cand.release_id.clone()),
        track_index: Some(j),
        title: track.title.clone(),
        score: score(&local[i], track, w).total,
        // 专辑级判 review ⇒ 整张专辑交人工，逐曲都不算「自动采纳」。
        ambiguous: v2.decision == "review",
    }
}

/// 一条曲子的错误分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    Wrong,
    Missed,
    Ambiguous,
}

impl Outcome {
    fn is_error(self) -> bool {
        matches!(self, Outcome::Wrong | Outcome::Missed)
    }
}

/// 某个引擎对一条曲子的判定。
///
/// 期望值有两种形态，判法不同：
///
/// - 有期望 release（`expected.release_id` 有值）：**必须选到它**。
///   没选到 = missed（这一首没有结果）；选到别的 = wrong（静默选错）。
/// - 没有期望 release（`expected.release_id` 为空 = 这张专辑本来就不该有匹配）：
///   **什么都不选才是对的**。选了什么 = wrong（不该采纳却采纳了）。
///
/// 判歧义（分差不够、交人工）一律不算错误：人还会兜一道，
/// 静默写错才是错误。口径与 `replay` 的「危险自动采纳」一致。
fn judge(pick: &ShadowPick, expected: Option<&str>, engine_ambiguous: bool) -> Outcome {
    if pick.ambiguous || engine_ambiguous {
        // 引擎自己说「不确定」→ 交人工，不算错误；没选更不是错。
        return Outcome::Ambiguous;
    }
    match expected {
        Some(exp) => match pick.release_id.as_deref() {
            None => Outcome::Missed,
            Some(got) if got == exp => Outcome::Ok,
            Some(_) => Outcome::Wrong,
        },
        None => match pick.release_id {
            None => Outcome::Ok,
            Some(_) => Outcome::Wrong,
        },
    }
}

/// 比对一张专辑。
pub fn compare_album(album: &CandidateAlbum, w: &Weights) -> ShadowItem {
    let local = album.to_local_meta();
    let cands: Vec<ReleaseCandidate> = album
        .candidates
        .iter()
        .map(crate::replay::FixtureCandidate::to_release)
        .collect();
    let pool = candidate_pool(&cands);
    let v2 = v2_album(&local, &cands, w);
    let expected = album.expected.release_id.as_deref();

    let mut changed = 0usize;
    let mut changed_confident = 0usize;
    let mut legacy_errors = 0usize;
    let mut v2_errors = 0usize;
    let mut legacy_ambiguous = 0usize;
    let mut samples = Vec::new();

    for (i, l) in local.iter().enumerate() {
        let lp = legacy_pick(&pool, l, w);
        let vp = v2_pick(&v2, &cands, &local, i, w);
        if !lp.same_as(&vp) {
            changed += 1;
            // 「自信改动」：两边都做了决定（现行引擎不判歧义、专辑级不判 review）。
            if !lp.ambiguous && v2.decision != "review" {
                changed_confident += 1;
            }
            if samples.len() < 3 {
                samples.push(ShadowSample {
                    track_index: i,
                    title: l.title.clone(),
                    legacy_release_id: lp.release_id.clone(),
                    legacy_track_index: lp.track_index,
                    v2_release_id: vp.release_id.clone(),
                    v2_track_index: vp.track_index,
                    legacy_score: lp.score,
                    v2_score: vp.score,
                });
            }
        }
        let lo = judge(&lp, expected, false);
        if lo == Outcome::Ambiguous {
            legacy_ambiguous += 1;
        }
        if lo.is_error() {
            legacy_errors += 1;
        }
        let vo = judge(&vp, expected, v2.decision == "review");
        if vo.is_error() {
            v2_errors += 1;
        }
    }

    ShadowItem {
        id: album.id.trim().to_string(),
        hard_case: album.hard_case.trim().to_string(),
        holdout: crate::golden::is_holdout_id(album.id.trim()),
        expected_release_id: album.expected.release_id.clone(),
        v2_decision: v2.decision.to_string(),
        tracks: local.len(),
        changed,
        changed_confident,
        legacy_errors,
        v2_errors,
        legacy_ambiguous,
        samples,
    }
}

/// 比对一批专辑，出报告。
///
/// 报告是确定性的：条目按 id 升序，样例按曲目顺序。
pub fn compare(albums: &[CandidateAlbum], w: &Weights) -> ShadowReport {
    let mut items: Vec<ShadowItem> = albums.iter().map(|a| compare_album(a, w)).collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    let tracks = items.iter().map(|i| i.tracks).sum();
    let changed = items.iter().map(|i| i.changed).sum();
    let changed_confident = items.iter().map(|i| i.changed_confident).sum();
    let legacy_errors = items.iter().map(|i| i.legacy_errors).sum();
    let v2_errors = items.iter().map(|i| i.v2_errors).sum();
    let legacy_ambiguous = items.iter().map(|i| i.legacy_ambiguous).sum();
    ShadowReport {
        schema: SCHEMA.to_string(),
        albums: items.len(),
        tracks,
        changed,
        changed_confident,
        legacy_errors,
        v2_errors,
        legacy_ambiguous,
        items,
    }
}

/// 用默认权重比对一批夹具（CLI 入口用；与 [`compare`] 同一条路径）。
pub fn compare_default(albums: &[CandidateAlbum]) -> ShadowReport {
    compare(albums, &Weights::default())
}
