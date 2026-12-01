//! 候选级 golden replay（#8 切片A）。
//!
//! 与 [`crate::eval`] 的区别：`eval` 从答案合成候选（`candidates_for`），
//! 只能测「答案候选自己的分够不够」；本模块只读夹具里**手写的真实候选**，
//! 覆盖多源差异（艺术家写法、Live/Remaster、错年份、部分曲目、VA 拍平），
//! 逐条跑真实识别路径（`mt_core::score_album` + `mt_core::decide`）。
//!
//! 夹具格式见 `tests/golden/candidates/v1/README.md`。要点：
//!
//! - 顶层候选字段与 [`mt_core::ReleaseCandidate`] 对齐；逐曲字段可省略，
//!   省略的 artist/album/year/source_trust 从候选继承（本地曲目则从专辑继承）。
//! - `expected.decision` ∈ `auto | review | none`；`auto` 必须给 `release_id`，
//!   `review/none` 可选（给 `review` 时是「人工优先核对」的那个 release）。
//! - holdout 沿用 [`crate::golden::is_holdout_id`]：只报告，不阻断门禁。
//!
//! 报告是确定性 JSON：条目按 id 排序，候选分数按 (score 降序, release_id 升序)
//! 排序。两条确定性由测试钉住：
//! - `replay_output_is_independent_of_input_order`：倒序/轮转输入 ⇒ 输出逐字节相同；
//! - `fixture_file_order_differs_from_id_order`：夹具文件名序必须与 id 序错开，
//!   否则上一条会退化成恒真断言（评审 H-351-1）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mt_core::{Decision, ReleaseCandidate, TrackMeta, Weights, decide, score_album};

/// 决策阈值与既有 golden 门禁**共用同一份**（见 [`crate::thresholds`]）。
///
/// 这里不再另立常量：`replay.rs` 与 `eval.rs` 各自写一份字面量时，改一处
/// 另一处会静默沿用旧值，两道门禁口径漂移且无告警（评审 M-351-3）。
pub use crate::thresholds::{MARGIN, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW};

/// 报告 schema 版本；字段变更时递增。
pub const SCHEMA: &str = "mt-eval/candidate-replay/v1";

/// 首批必须覆盖的 8 类硬例（测试与门禁都检查）。
pub const REQUIRED_HARD_CASES: [&str; 8] = [
    "script_variant",
    "short_cjk",
    "live_remaster",
    "feat_collab",
    "va_compilation",
    "multi_disc",
    "japanese",
    "empty_tags",
];

/// 夹具里的一条曲目；缺省字段按所属层级继承。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct FixtureTrack {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub duration_sec: u32,
    #[serde(default)]
    pub track_no: Option<u32>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub source_trust: Option<f32>,
}

/// 夹具里的一条候选：顶层字段与 [`mt_core::ReleaseCandidate`] 对齐。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct FixtureCandidate {
    pub release_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub track_count: Option<u32>,
    #[serde(default)]
    pub source_trust: f32,
    #[serde(default)]
    pub tracks: Vec<FixtureTrack>,
}

impl FixtureCandidate {
    /// 转成 mt-core 的候选，逐曲缺省字段从候选层继承。
    pub fn to_release(&self) -> ReleaseCandidate {
        let tracks = self
            .tracks
            .iter()
            .map(|t| TrackMeta {
                title: t.title.clone(),
                artist: t.artist.clone().or_else(|| self.artist.clone()),
                album: t.album.clone().or_else(|| self.title.clone()),
                duration_sec: t.duration_sec,
                track_no: t.track_no,
                year: t.year.or(self.year),
                source_trust: t.source_trust.unwrap_or(self.source_trust),
            })
            .collect();
        ReleaseCandidate {
            release_id: self.release_id.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            year: self.year,
            track_count: self.track_count,
            source_trust: self.source_trust,
            tracks,
        }
    }
}

/// 期望结果。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CandidateExpected {
    /// auto | review | none
    pub decision: String,
    /// auto 必填；review 可选（优先核对的那个 release）。
    #[serde(default)]
    pub release_id: Option<String>,
}

/// 一行夹具 = 本地曲目 + 真实候选列表 + expected。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CandidateAlbum {
    pub id: String,
    pub hard_case: String,
    /// 人读备注：这条夹具在测哪种真实差异。
    #[serde(default)]
    pub note: String,
    pub artist: String,
    pub album: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub tracks: Vec<FixtureTrack>,
    pub candidates: Vec<FixtureCandidate>,
    pub expected: CandidateExpected,
}

impl CandidateAlbum {
    /// 本地曲目 → mt-core 的 [`TrackMeta`]（逐曲 artist/album/year 可覆盖专辑值）。
    pub fn to_local_meta(&self) -> Vec<TrackMeta> {
        self.tracks
            .iter()
            .map(|t| TrackMeta {
                title: t.title.clone(),
                artist: Some(t.artist.clone().unwrap_or_else(|| self.artist.clone())),
                album: Some(t.album.clone().unwrap_or_else(|| self.album.clone())),
                duration_sec: t.duration_sec,
                track_no: t.track_no,
                year: t.year.or(self.year),
                source_trust: 0.0,
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("io {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("json {path}:{line}: {source}")]
    Json {
        path: String,
        line: usize,
        #[source]
        source: serde_json::Error,
    },
    #[error("夹具不合法: {0}")]
    Validate(String),
}

/// 逐条校验（不含「类别是否齐全」这类集合级规则）。
pub fn validate_album(album: &CandidateAlbum) -> Result<(), ReplayError> {
    let id = album.id.trim();
    if id.is_empty() {
        return Err(ReplayError::Validate("缺 id".to_string()));
    }
    let hard_case = album.hard_case.trim();
    if hard_case.is_empty()
        || !hard_case
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(ReplayError::Validate(format!(
            "{id}: hard_case 非法（{hard_case:?}），应为小写 a-z0-9_"
        )));
    }
    if album.artist.trim().is_empty() {
        return Err(ReplayError::Validate(format!("{id}: 缺 artist")));
    }
    if album.album.trim().is_empty() {
        return Err(ReplayError::Validate(format!("{id}: 缺 album")));
    }
    if album.tracks.is_empty() {
        return Err(ReplayError::Validate(format!("{id}: 本地曲目为空")));
    }
    if album.candidates.is_empty() {
        return Err(ReplayError::Validate(format!("{id}: 候选列表为空")));
    }

    let mut release_ids = BTreeSet::new();
    for cand in &album.candidates {
        let release_id = cand.release_id.trim();
        if release_id.is_empty() {
            return Err(ReplayError::Validate(format!("{id}: 候选缺 release_id")));
        }
        if !release_ids.insert(release_id) {
            return Err(ReplayError::Validate(format!(
                "{id}: release_id 重复：{release_id}"
            )));
        }
    }

    let decision = album.expected.decision.trim();
    if !matches!(decision, "auto" | "review" | "none") {
        return Err(ReplayError::Validate(format!(
            "{id}: expected.decision 非法（{decision:?}），应为 auto/review/none"
        )));
    }
    match album.expected.release_id.as_deref() {
        // auto 必须能落到一个具体候选上，否则「通过」没有意义。
        None if decision == "auto" => {
            return Err(ReplayError::Validate(format!(
                "{id}: expected.decision=auto 必须给 release_id"
            )));
        }
        Some(release_id) if !release_ids.contains(release_id) => {
            return Err(ReplayError::Validate(format!(
                "{id}: expected.release_id={release_id} 不在候选列表里"
            )));
        }
        _ => {}
    }
    Ok(())
}

/// 集合级校验：逐条规则 + id/release_id 唯一 + 8 类硬例齐全。
pub fn validate_set(albums: &[CandidateAlbum]) -> Result<(), ReplayError> {
    if albums.is_empty() {
        return Err(ReplayError::Validate("夹具集合为空".to_string()));
    }
    let mut ids = BTreeSet::new();
    for album in albums {
        validate_album(album)?;
        let id = album.id.trim().to_string();
        if !ids.insert(id.clone()) {
            return Err(ReplayError::Validate(format!("重复 id: {id}")));
        }
    }
    let missing = missing_hard_cases(albums);
    if !missing.is_empty() {
        return Err(ReplayError::Validate(format!(
            "缺硬例类别: {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

/// 已覆盖的必检硬例类别。
pub fn covered_hard_cases(albums: &[CandidateAlbum]) -> BTreeSet<String> {
    albums
        .iter()
        .map(|a| a.hard_case.trim().to_string())
        .collect()
}

/// 缺失的必检硬例类别（按 [`REQUIRED_HARD_CASES`] 顺序）。
pub fn missing_hard_cases(albums: &[CandidateAlbum]) -> Vec<&'static str> {
    let covered = covered_hard_cases(albums);
    REQUIRED_HARD_CASES
        .iter()
        .copied()
        .filter(|c| !covered.contains(*c))
        .collect()
}

/// 加载单个 JSONL 夹具文件（跳过空行与 `#` 注释），并逐条校验。
pub fn load_file(path: &Path) -> Result<Vec<CandidateAlbum>, ReplayError> {
    let text = std::fs::read_to_string(path).map_err(|source| ReplayError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let album: CandidateAlbum =
            serde_json::from_str(line).map_err(|source| ReplayError::Json {
                path: path.display().to_string(),
                line: i + 1,
                source,
            })?;
        validate_album(&album)?;
        out.push(album);
    }
    Ok(out)
}

/// 加载目录下全部 `*.jsonl`（按文件名排序）并做集合级校验。
pub fn load_dir(dir: &Path) -> Result<Vec<CandidateAlbum>, ReplayError> {
    let entries = std::fs::read_dir(dir).map_err(|source| ReplayError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ReplayError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut albums = Vec::new();
    for path in &paths {
        albums.extend(load_file(path)?);
    }
    validate_set(&albums)?;
    Ok(albums)
}

/// 单条候选的得分明细（报告用；顺序确定，见 [`replay`]）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CandidateScore {
    pub release_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub source_trust: f32,
    pub score: f32,
    pub pairs_matched: usize,
    pub track_count_penalty: f32,
    /// 该候选是否是 expected 指定的那个。
    pub is_expected: bool,
}

/// 一条夹具的回放结果。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ItemOutcome {
    pub id: String,
    pub hard_case: String,
    pub holdout: bool,
    /// auto | review | none
    pub expected: String,
    /// auto | review | none
    pub got: String,
    pub pass: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_release_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub got_release_id: Option<String>,
    /// 失败时指出差异字段：decision / release_id；通过时为空。
    pub diff: Vec<String>,
    /// 该条全部候选的分数（score 降序，同分按 release_id 升序）。
    pub scores: Vec<CandidateScore>,
}

/// 混淆矩阵的一行（按 expected 分组）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    pub auto: usize,
    pub review: usize,
    pub none: usize,
}

impl Counts {
    fn add(&mut self, got: &str) {
        match got {
            "auto" => self.auto += 1,
            "review" => self.review += 1,
            "none" => self.none += 1,
            _ => {}
        }
    }

    /// 该行总数。
    pub fn total(self) -> usize {
        self.auto + self.review + self.none
    }
}

/// auto/review/none 三分类混淆计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Confusion {
    pub expected_auto: Counts,
    pub expected_review: Counts,
    pub expected_none: Counts,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Thresholds {
    pub min_auto: f32,
    pub min_review: f32,
    pub margin: f32,
}

/// 单个 split（train / holdout）的统计。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct SplitStats {
    pub total: usize,
    pub expected_auto: usize,
    pub expected_review: usize,
    pub expected_none: usize,
    /// 被判为 auto 的条数（分母）。
    pub auto: usize,
    pub review: usize,
    pub none: usize,
    /// 判 auto 且 auto 落在 expected release 上。
    pub auto_correct: usize,
    pub auto_precision: Option<f64>,
    /// auto precision 的 Wilson 95% 下界。
    pub auto_precision_wilson_lower_95: Option<f64>,
    /// auto_correct / expected_auto。
    pub auto_recall: Option<f64>,
    pub decision_accuracy: f64,
    /// 危险自动采纳：expected review/none 却 auto，或 auto 选错 release。
    pub dangerous: usize,
    pub confusion: Confusion,
    /// 失败样例（带 id、期望/实际决策、差异字段与候选分数对照）。
    pub failures: Vec<ItemOutcome>,
}

impl SplitStats {
    fn push(&mut self, item: &ItemOutcome) {
        self.total += 1;
        let row = match item.expected.as_str() {
            "auto" => {
                self.expected_auto += 1;
                &mut self.confusion.expected_auto
            }
            "review" => {
                self.expected_review += 1;
                &mut self.confusion.expected_review
            }
            "none" => {
                self.expected_none += 1;
                &mut self.confusion.expected_none
            }
            _ => unreachable!("validate_album 已保证 expected.decision 合法"),
        };
        row.add(&item.got);
        match item.got.as_str() {
            "auto" => self.auto += 1,
            "review" => self.review += 1,
            "none" => self.none += 1,
            _ => unreachable!("决策名只可能是 auto/review/none"),
        }
        if item.pass && item.expected == "auto" && item.got == "auto" {
            self.auto_correct += 1;
        }
        if !item.pass {
            self.failures.push(item.clone());
            if is_dangerous(item) {
                self.dangerous += 1;
            }
        }
    }

    fn finish(&mut self) {
        self.auto_precision = (self.auto > 0).then(|| self.auto_correct as f64 / self.auto as f64);
        self.auto_precision_wilson_lower_95 =
            wilson_lower_95(self.auto_correct as u64, self.auto as u64);
        self.auto_recall =
            (self.expected_auto > 0).then(|| self.auto_correct as f64 / self.expected_auto as f64);
        self.decision_accuracy = if self.total == 0 {
            1.0
        } else {
            (self.total - self.failures.len()) as f64 / self.total as f64
        };
    }
}

/// 机器可读回放报告。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ReplayReport {
    pub schema: String,
    pub thresholds: Thresholds,
    pub total: usize,
    pub train: usize,
    pub holdout: usize,
    /// 每个 hard_case 类别有多少张（BTreeMap 保证键序稳定）。
    pub hard_case_coverage: BTreeMap<String, usize>,
    pub missing_hard_cases: Vec<String>,
    pub train_stats: SplitStats,
    pub holdout_stats: SplitStats,
    /// 全部条目（按 id 升序），逐条含决策与候选分数。
    pub items: Vec<ItemOutcome>,
}

/// 危险自动采纳：不该 auto 却 auto，或 auto 选错 release。漏自动不算危险。
///
/// 两条语义分支（都有测试钉住，见 `is_dangerous_branches` 与
/// `dangerous_*_on_real_report`）：
/// 1. expected 是 review/none，却判了 auto —— 本该人工复核却被自动采纳；
/// 2. expected 是 auto，但 auto 落到了错误的 release 上。
pub fn is_dangerous(item: &ItemOutcome) -> bool {
    if item.got != "auto" {
        return false;
    }
    // auto 只允许落在 expected auto 的正确 release 上。
    !(item.expected == "auto" && item.pass)
}

fn decision_name(decision: &Decision) -> &'static str {
    match decision {
        Decision::Auto(_) => "auto",
        Decision::Review => "review",
        Decision::NoMatch => "none",
    }
}

fn replay_album(album: &CandidateAlbum, w: &Weights) -> ItemOutcome {
    let local = album.to_local_meta();
    let candidates: Vec<ReleaseCandidate> = album
        .candidates
        .iter()
        .map(FixtureCandidate::to_release)
        .collect();
    let scores: Vec<mt_core::AlbumScore> = candidates
        .iter()
        .enumerate()
        .map(|(i, cand)| score_album(i, &local, cand, w))
        .collect();
    let decision = decide(&scores, MIN_AUTO, MIN_REVIEW, MARGIN);

    let got = decision_name(&decision).to_string();
    let got_release_id = match decision {
        Decision::Auto(i) => candidates.get(i).map(|c| c.release_id.clone()),
        Decision::Review | Decision::NoMatch => None,
    };
    let expected = album.expected.decision.trim().to_string();
    let expected_release_id = album.expected.release_id.clone();

    let mut diff = Vec::new();
    if got != expected {
        diff.push("decision".to_string());
    } else if expected == "auto" && got_release_id != expected_release_id {
        diff.push("release_id".to_string());
    }

    let mut candidate_scores: Vec<CandidateScore> = candidates
        .iter()
        .zip(&scores)
        .map(|(cand, score)| CandidateScore {
            release_id: cand.release_id.clone(),
            title: cand.title.clone(),
            artist: cand.artist.clone(),
            year: cand.year,
            source_trust: cand.source_trust,
            score: score.total,
            pairs_matched: score.pairs_matched,
            track_count_penalty: score.track_count_penalty,
            is_expected: expected_release_id.as_deref() == Some(cand.release_id.as_str()),
        })
        .collect();
    // 确定性排序：分数降序；同分用 release_id 升序兜底，绝不依赖输入/哈希顺序。
    candidate_scores.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.release_id.cmp(&b.release_id))
    });

    ItemOutcome {
        id: album.id.trim().to_string(),
        hard_case: album.hard_case.trim().to_string(),
        holdout: crate::golden::is_holdout_id(album.id.trim()),
        expected,
        got,
        pass: diff.is_empty(),
        expected_release_id,
        got_release_id,
        diff,
        scores: candidate_scores,
    }
}

/// 逐条跑真实识别路径（score_album + decide），产出确定性报告。
pub fn replay(albums: &[CandidateAlbum]) -> ReplayReport {
    let w = Weights::default();
    let mut items: Vec<ItemOutcome> = albums.iter().map(|a| replay_album(a, &w)).collect();
    // 报告顺序与文件枚举/输入顺序解耦：一律按 id 升序。
    // 守护测试：replay_output_is_independent_of_input_order（换序输入 ⇒ 输出逐字节相同）
    // + fixture_file_order_differs_from_id_order（夹具文件名序与 id 序错开，保证前者有鉴别力）。
    items.sort_by(|a, b| a.id.cmp(&b.id));

    let mut train_stats = SplitStats::default();
    let mut holdout_stats = SplitStats::default();
    let mut hard_case_coverage: BTreeMap<String, usize> = BTreeMap::new();
    for item in &items {
        *hard_case_coverage
            .entry(item.hard_case.clone())
            .or_insert(0) += 1;
        if item.holdout {
            holdout_stats.push(item);
        } else {
            train_stats.push(item);
        }
    }
    train_stats.finish();
    holdout_stats.finish();

    ReplayReport {
        schema: SCHEMA.to_string(),
        thresholds: Thresholds {
            min_auto: MIN_AUTO,
            min_review: MIN_REVIEW,
            margin: MARGIN,
        },
        total: items.len(),
        train: train_stats.total,
        holdout: holdout_stats.total,
        hard_case_coverage,
        missing_hard_cases: missing_hard_cases(albums)
            .into_iter()
            .map(str::to_string)
            .collect(),
        train_stats,
        holdout_stats,
        items,
    }
}

/// Wilson 95% 下界（z=1.96，公式手写，不加依赖）。n=0 或 k>n 返回 None。
pub fn wilson_lower_95(successes: u64, trials: u64) -> Option<f64> {
    if trials == 0 || successes > trials {
        return None;
    }
    const Z: f64 = 1.96;
    let n = trials as f64;
    let p = successes as f64 / n;
    let z2 = Z * Z;
    let denom = 1.0 + z2 / n;
    let center = p + z2 / (2.0 * n);
    let half = Z * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    Some(((center - half) / denom).clamp(0.0, 1.0))
}

/// 候选级门禁：8 类齐全、train 无失败、auto recall 达标（holdout 只报告）。
pub fn run_replay_gate(dir: &Path) -> anyhow::Result<ReplayReport> {
    let albums = load_dir(dir)?;
    let report = replay(&albums);
    if report.total == 0 {
        anyhow::bail!("候选夹具为空");
    }
    if !report.missing_hard_cases.is_empty() {
        anyhow::bail!("缺硬例类别: {}", report.missing_hard_cases.join(", "));
    }
    if report.train_stats.total == 0 {
        anyhow::bail!("train 为空（holdout 占比过高，或夹具 id 划分异常）");
    }
    if !report.train_stats.failures.is_empty() {
        let ids: Vec<&str> = report
            .train_stats
            .failures
            .iter()
            .map(|f| f.id.as_str())
            .collect();
        anyhow::bail!(
            "候选 replay train 失败 {} 条: {}",
            ids.len(),
            ids.join(", ")
        );
    }
    if report.train_stats.auto_recall.unwrap_or(1.0) < MIN_AUTO_RECALL {
        anyhow::bail!(
            "候选 replay train auto recall {:.3} < {MIN_AUTO_RECALL}",
            report.train_stats.auto_recall.unwrap_or(0.0)
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1")
    }

    fn loaded() -> Vec<CandidateAlbum> {
        load_dir(&fixture_dir()).expect("候选夹具应可加载")
    }

    /// 夹具文件名（按文件名排序，与 `load_dir` 的读取顺序一致）。
    fn fixture_file_names() -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
            .expect("候选夹具目录应可读")
            .map(|e| {
                e.expect("目录项应可读")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|n| n.ends_with(".jsonl"))
            .collect();
        names.sort();
        names
    }

    fn album_with(id: &str, expected: &str) -> CandidateAlbum {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"A","album":"B","year":2000,
                "tracks":[{{"title":"t","duration_sec":100,"track_no":1}}],
                "candidates":[{{"release_id":"r1","title":"B","artist":"A","year":2000,
                    "track_count":1,"source_trust":0.9,
                    "tracks":[{{"title":"t","duration_sec":100,"track_no":1}}]}}],
                "expected":{{"decision":"{expected}","release_id":"r1"}}}}"#
        ))
        .expect("测试夹具 JSON 应可解析")
    }

    #[test]
    fn fixtures_load_and_cover_eight_hard_cases() {
        let albums = loaded();
        assert!(albums.len() >= 8, "首批至少 8 张，实际 {}", albums.len());
        assert!(
            missing_hard_cases(&albums).is_empty(),
            "缺类别: {:?}",
            missing_hard_cases(&albums)
        );
        for a in &albums {
            validate_album(a).expect("每条夹具都应通过校验");
            assert!(!a.note.trim().is_empty(), "{} 缺 note（人读说明）", a.id);
        }
    }

    #[test]
    fn fixture_set_is_holdout_mixed() {
        let albums = loaded();
        let train = albums
            .iter()
            .filter(|a| !crate::golden::is_holdout_id(&a.id))
            .count();
        let holdout = albums.len() - train;
        assert!(train >= 6, "train 太少: {train}");
        assert!(holdout >= 1, "holdout 必须参与（只报告不阻断）");
    }

    #[test]
    fn validate_rejects_duplicate_ids() {
        let mut albums = loaded();
        let dup = albums[0].clone();
        albums.push(dup);
        let err = validate_set(&albums).expect_err("重复 id 必须被拒");
        assert!(err.to_string().contains("重复"), "{err}");
    }

    #[test]
    fn validate_rejects_duplicate_release_ids() {
        let mut album = album_with("dup-release", "auto");
        let mut second = album.candidates[0].clone();
        second.release_id = "r1".to_string();
        second.title = Some("C".to_string());
        album.candidates.push(second);
        let err = validate_album(&album).expect_err("同专辑内 release_id 必须唯一");
        assert!(err.to_string().contains("release_id"), "{err}");
    }

    #[test]
    fn validate_rejects_auto_without_release_id() {
        let mut album = album_with("auto-no-release", "auto");
        album.expected.release_id = None;
        let err = validate_album(&album).expect_err("auto 必须给 release_id");
        assert!(err.to_string().contains("release_id"), "{err}");
    }

    #[test]
    fn validate_rejects_unknown_expected_release() {
        let mut album = album_with("unknown-release", "auto");
        album.expected.release_id = Some("not-there".to_string());
        let err = validate_album(&album).expect_err("expected.release_id 必须存在于候选中");
        assert!(err.to_string().contains("not-there"), "{err}");
    }

    #[test]
    fn validate_rejects_unknown_decision() {
        let album = album_with("bad-decision", "maybe");
        let err = validate_album(&album).expect_err("decision 必须合法");
        assert!(err.to_string().contains("decision"), "{err}");
    }

    #[test]
    fn validate_rejects_empty_candidates() {
        let mut album = album_with("no-candidates", "none");
        album.candidates.clear();
        let err = validate_album(&album).expect_err("候选不能为空");
        assert!(err.to_string().contains("候选"), "{err}");
    }

    #[test]
    fn validate_rejects_empty_tracks() {
        let mut album = album_with("no-tracks", "none");
        album.tracks.clear();
        album.expected.release_id = None;
        let err = validate_album(&album).expect_err("本地曲目不能为空");
        assert!(err.to_string().contains("曲目"), "{err}");
    }

    #[test]
    fn validate_rejects_missing_hard_case_class() {
        let mut albums = loaded();
        albums.retain(|a| a.hard_case != "japanese");
        let err = validate_set(&albums).expect_err("缺硬例类别必须被拒");
        assert!(err.to_string().contains("japanese"), "{err}");
    }

    #[test]
    fn replay_is_deterministic() {
        let albums = loaded();
        let first = serde_json::to_string(&replay(&albums)).expect("报告应可序列化");
        let second = serde_json::to_string(&replay(&albums)).expect("报告应可序列化");
        assert_eq!(first, second, "同输入连续 replay 的序列化值必须完全一致");

        let reloaded = loaded();
        let third = serde_json::to_string(&replay(&reloaded)).expect("报告应可序列化");
        assert_eq!(first, third, "重新读盘后 replay 也必须一致");
    }

    #[test]
    fn fixture_file_order_differs_from_id_order() {
        // 评审 H-351-1：首批 10 张夹具的文件名序恰好 == id 序，于是「报告按 id 升序」
        // 这条断言恒真——删掉排序实现，测试照样全绿。这里把「文件名序 ≠ id 序」钉死，
        // 保证排序断言永远有鉴别力（以后改夹具文件名顺序必须同步改这里）。
        let albums = loaded();
        let names = fixture_file_names();
        assert_eq!(names.len(), albums.len(), "夹具文件数与条目数应一致");

        let ids_in_file_order: Vec<&str> = albums.iter().map(|a| a.id.as_str()).collect();
        let mut sorted_ids = ids_in_file_order.clone();
        sorted_ids.sort_unstable();
        assert_ne!(
            ids_in_file_order, sorted_ids,
            "夹具文件名序必须与 id 序错开，否则「报告按 id 升序」是恒真断言"
        );

        let earlier = names
            .iter()
            .zip(&albums)
            .filter(|(name, album)| name.as_str() < album.id.as_str())
            .count();
        assert!(
            earlier >= 1,
            "至少一张夹具的文件名必须排在它的 id 之前：{names:?}"
        );
    }

    #[test]
    fn replay_output_is_independent_of_input_order() {
        // 「报告顺序与文件枚举/输入顺序解耦」的唯一有效测法：换序输入 ⇒ 输出逐字节相同。
        // （只断言 `ids == sorted(ids)` 不够：夹具文件名序恰好等于 id 序时它是恒真的。）
        let albums = loaded();
        let baseline = serde_json::to_string(&replay(&albums)).expect("报告应可序列化");

        let mut reversed = albums.clone();
        reversed.reverse();
        let reversed_json = serde_json::to_string(&replay(&reversed)).expect("报告应可序列化");
        assert_eq!(
            baseline, reversed_json,
            "倒序输入的报告必须与正序输入逐字节一致（顺序不得依赖输入/文件枚举序）"
        );

        let mut rotated = albums.clone();
        rotated.rotate_left(3);
        let rotated_json = serde_json::to_string(&replay(&rotated)).expect("报告应可序列化");
        assert_eq!(
            baseline, rotated_json,
            "轮转输入的报告必须与正序输入逐字节一致（顺序不得依赖输入/文件枚举序）"
        );
    }

    #[test]
    fn candidate_scores_are_sorted_with_stable_tie_break() {
        let albums = loaded();
        let rep = replay(&albums);
        for item in &rep.items {
            assert!(!item.scores.is_empty(), "{} 缺候选分数", item.id);
            for w in item.scores.windows(2) {
                let ord = w[0]
                    .score
                    .total_cmp(&w[1].score)
                    .then_with(|| w[1].release_id.cmp(&w[0].release_id));
                assert!(
                    ord.is_ge(),
                    "{} 候选分数排序不稳定: {:?} vs {:?}",
                    item.id,
                    w[0],
                    w[1]
                );
            }
        }
    }

    #[test]
    fn replay_report_schema_is_machine_readable() {
        let rep = replay(&loaded());
        let v = serde_json::to_value(&rep).expect("报告应可转 JSON");
        assert_eq!(v["schema"], SCHEMA);
        assert_eq!(v["total"], serde_json::json!(rep.total));
        assert_eq!(v["train"], serde_json::json!(rep.train));
        assert_eq!(v["holdout"], serde_json::json!(rep.holdout));
        assert_eq!(rep.train + rep.holdout, rep.total);
        assert_eq!(rep.items.len(), rep.total);
        assert_eq!(
            rep.items.iter().filter(|i| i.holdout).count(),
            rep.holdout,
            "items 的 holdout 标记数必须与报告计数一致"
        );
        let ids: Vec<&str> = rep.items.iter().map(|i| i.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted, "items 必须按 id 升序（报告确定性）");
        assert_eq!(
            ids.len(),
            ids.iter().collect::<BTreeSet<_>>().len(),
            "id 必须唯一"
        );

        for stats in [&rep.train_stats, &rep.holdout_stats] {
            assert_eq!(
                stats.confusion.expected_auto.total()
                    + stats.confusion.expected_review.total()
                    + stats.confusion.expected_none.total(),
                stats.total
            );
            assert_eq!(stats.expected_auto, stats.confusion.expected_auto.total());
            assert_eq!(
                stats.expected_review,
                stats.confusion.expected_review.total()
            );
            assert_eq!(stats.expected_none, stats.confusion.expected_none.total());
            assert_eq!(
                stats.auto,
                stats.confusion.expected_auto.auto
                    + stats.confusion.expected_review.auto
                    + stats.confusion.expected_none.auto
            );
            assert_eq!(
                stats.review,
                stats.confusion.expected_auto.review
                    + stats.confusion.expected_review.review
                    + stats.confusion.expected_none.review
            );
            assert_eq!(
                stats.none,
                stats.confusion.expected_auto.none
                    + stats.confusion.expected_review.none
                    + stats.confusion.expected_none.none
            );
            if let Some(p) = stats.auto_precision {
                assert!((0.0..=1.0).contains(&p), "precision {p}");
            }
            if let (Some(lb), Some(p)) =
                (stats.auto_precision_wilson_lower_95, stats.auto_precision)
            {
                assert!(lb <= p + 1e-12, "下界不能高于点估计: {lb} > {p}");
            }
            for f in &stats.failures {
                assert!(!f.pass);
                assert!(!f.diff.is_empty(), "失败必须指出差异字段: {}", f.id);
                let item = rep
                    .items
                    .iter()
                    .find(|i| i.id == f.id)
                    .expect("失败样例必须能在 items 里定位");
                assert!(!item.pass, "{} 在 failures 里却标 pass", f.id);
                assert_eq!(item.diff, f.diff, "{} 失败差异字段必须与 items 一致", f.id);
            }
        }
        // 每个条目都能定位到 expected/release 对照。
        for item in &rep.items {
            if item.expected == "auto" {
                assert!(
                    item.expected_release_id.is_some(),
                    "{} auto 缺 release_id",
                    item.id
                );
            }
            if item.got == "auto" {
                assert!(
                    item.got_release_id.is_some(),
                    "{} auto 缺 got_release_id",
                    item.id
                );
                assert_eq!(
                    item.got_release_id.as_deref(),
                    Some(item.scores[0].release_id.as_str()),
                    "{} auto 必须落在得分最高的候选上",
                    item.id
                );
            }
            if item.pass && item.expected == "auto" {
                assert_eq!(item.expected_release_id, item.got_release_id);
            }
            if item.diff.iter().any(|d| d == "release_id") {
                assert_ne!(item.expected_release_id, item.got_release_id);
            }
            if item.diff.iter().any(|d| d == "decision") {
                assert_ne!(item.expected, item.got);
            }
        }
    }

    #[test]
    fn wilson_reference_values() {
        assert_eq!(wilson_lower_95(0, 0), None);
        assert_eq!(wilson_lower_95(1, 0), None);
        assert!((wilson_lower_95(10, 10).expect("10/10") - 0.72246).abs() < 1e-4);
        assert!((wilson_lower_95(5, 10).expect("5/10") - 0.23659).abs() < 1e-4);
        assert!((wilson_lower_95(95, 100).expect("95/100") - 0.88825).abs() < 1e-4);
        assert!(wilson_lower_95(10, 10) > wilson_lower_95(5, 10));
    }

    #[test]
    fn wilson_matches_mt_core_formula() {
        for (k, n) in [(0, 1), (1, 1), (9, 10), (18, 20), (95, 100), (999, 1000)] {
            let ours = wilson_lower_95(k, n).expect("n>0");
            let core = mt_core::wilson_lower(k, n).expect("n>0");
            assert!((ours - core).abs() < 1e-12, "{k}/{n}: {ours} vs {core}");
        }
    }

    /// 构造一条最小 `ItemOutcome`（只给判定需要的字段）。
    fn outcome_with(expected: &str, got: &str, pass: bool) -> ItemOutcome {
        ItemOutcome {
            id: "cand-is-dangerous-probe".to_string(),
            hard_case: "script_variant".to_string(),
            holdout: false,
            expected: expected.to_string(),
            got: got.to_string(),
            pass,
            expected_release_id: None,
            got_release_id: None,
            diff: Vec::new(),
            scores: Vec::new(),
        }
    }

    #[test]
    fn is_dangerous_branches() {
        // 分支 1：expected 是 review/none，却判了 auto → 危险。
        assert!(
            is_dangerous(&outcome_with("review", "auto", false)),
            "expected review 却 auto 必须算危险"
        );
        assert!(
            is_dangerous(&outcome_with("none", "auto", false)),
            "expected none 却 auto 必须算危险"
        );
        // 分支 2：expected 是 auto，但 auto 落到了错的 release 上 → 危险。
        assert!(
            is_dangerous(&outcome_with("auto", "auto", false)),
            "auto 选错 release 必须算危险"
        );
        // 落对的 auto 不是危险。
        assert!(
            !is_dangerous(&outcome_with("auto", "auto", true)),
            "落对的 auto 不是危险"
        );
        // 没 auto 就不是危险采纳（漏自动是人工成本，不是危险）。
        assert!(
            !is_dangerous(&outcome_with("auto", "review", false)),
            "漏自动不算危险"
        );
        assert!(
            !is_dangerous(&outcome_with("auto", "none", false)),
            "漏自动不算危险"
        );
        assert!(
            !is_dangerous(&outcome_with("review", "review", true)),
            "正常复核不算危险"
        );
        assert!(
            !is_dangerous(&outcome_with("none", "none", true)),
            "正常无匹配不算危险"
        );
    }

    #[test]
    fn dangerous_flags_unexpected_auto_on_real_report() {
        // 真实报告上的分支 1：把一条 train 夹具的期望改成 review，而引擎仍判 auto
        // → 「不该自动采纳却自动采纳」，必须计入 dangerous。
        let mut albums = loaded();
        let victim = albums
            .iter_mut()
            .find(|a| a.id == "cand-script-variant-jay-yehuimei")
            .expect("脚本变体夹具应在");
        assert!(
            !crate::golden::is_holdout_id(&victim.id),
            "该夹具必须落在 train，否则断言路径不同"
        );
        victim.expected.decision = "review".to_string();

        let rep = replay(&albums);
        assert_eq!(
            rep.train_stats.failures.len(),
            1,
            "故意失败必须被记进 failures"
        );
        let f = &rep.train_stats.failures[0];
        assert_eq!(f.id, "cand-script-variant-jay-yehuimei");
        assert_eq!(f.expected, "review");
        assert_eq!(f.got, "auto", "引擎仍判 auto");
        assert!(!f.pass);
        assert!(
            f.diff.contains(&"decision".to_string()),
            "diff 必须指出差异字段：{:?}",
            f.diff
        );
        assert!(is_dangerous(f), "不该 auto 却 auto 必须算危险");
        assert_eq!(
            rep.train_stats.dangerous, 1,
            "dangerous 计数必须由真实报告算出"
        );
    }

    #[test]
    fn dangerous_flags_wrong_release_on_real_report() {
        // 真实报告上的分支 2：expected 仍是 auto，但把期望指向另一个候选 →
        // 引擎 auto 到了它自己认为最好的 release 上，与 expected 不符 → 危险。
        let mut albums = loaded();
        let victim = albums
            .iter_mut()
            .find(|a| a.id == "cand-short-cjk-shanqiu")
            .expect("短标题夹具应在");
        assert!(
            !crate::golden::is_holdout_id(&victim.id),
            "该夹具必须落在 train，否则断言路径不同"
        );
        victim.expected.release_id = Some("mb-shanqiu-live-2013".to_string());

        let rep = replay(&albums);
        assert_eq!(
            rep.train_stats.failures.len(),
            1,
            "故意失败必须被记进 failures"
        );
        let f = &rep.train_stats.failures[0];
        assert_eq!(f.id, "cand-short-cjk-shanqiu");
        assert_eq!(f.expected, "auto");
        assert_eq!(f.got, "auto");
        assert!(!f.pass);
        assert!(
            f.diff.contains(&"release_id".to_string()),
            "diff 必须指出差异字段：{:?}",
            f.diff
        );
        assert!(is_dangerous(f), "auto 选错 release 必须算危险");
        assert_eq!(
            rep.train_stats.dangerous, 1,
            "dangerous 计数必须由真实报告算出"
        );
    }

    #[test]
    fn candidate_gate_passes_on_v1() {
        // 先在**原始报告**上断言（不经 run_replay_gate 的 bail 前置）：
        // run_replay_gate 返回 Ok 的前提就是「train 无失败」，用它自己的返回值去断言
        // failures/dangerous 是恒真的（评审 H-351-2）。
        let albums = loaded();
        let raw = replay(&albums);
        assert!(
            raw.train_stats.failures.is_empty(),
            "train 失败: {:?}",
            raw.train_stats
                .failures
                .iter()
                .map(|f| &f.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(raw.train_stats.dangerous, 0, "train 不得有危险自动采纳");
        // dangerous 的口径唯一：必须等于逐条重算的结果（不是另算一套）。
        let recomputed = raw
            .train_stats
            .failures
            .iter()
            .filter(|f| is_dangerous(f))
            .count();
        assert_eq!(
            raw.train_stats.dangerous, recomputed,
            "dangerous 计数必须等于按 is_dangerous 逐条重算的结果"
        );
        assert_eq!(raw.train_stats.auto_recall, Some(1.0));
        assert!(raw.holdout_stats.total > 0, "holdout 应参与报告");

        // 门禁入口本身仍必须通过，且给出同一份报告。
        let gated = run_replay_gate(&fixture_dir()).expect("候选级门禁应通过");
        assert_eq!(gated.total, raw.total);
        assert_eq!(gated.train_stats.auto_recall, raw.train_stats.auto_recall);
        assert_eq!(gated.holdout_stats.total, raw.holdout_stats.total);
    }
}
