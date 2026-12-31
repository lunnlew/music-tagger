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

use mt_core::{
    Decision, MIN_MARGIN, MIN_SCORE, ReleaseCandidate, TrackMeta, Weights, decide, recognize,
    score_album,
};

/// 决策阈值与既有 golden 门禁**共用同一份**（见 [`crate::thresholds`]）。
///
/// 这里不再另立常量：`replay.rs` 与 `eval.rs` 各自写一份字面量时，改一处
/// 另一处会静默沿用旧值，两道门禁口径漂移且无告警（评审 M-351-3）。
pub use crate::thresholds::{MARGIN, MIN_AUTO, MIN_AUTO_RECALL, MIN_REVIEW};

/// 报告 schema 版本；字段变更时递增。
///
/// 本版新增的 `field_f1` / `items[].field_diffs` 是**向后兼容的 additive 字段**
/// （老消费者忽略未知字段即可），因此版本号保持 v1、不改既有字段语义。
pub const SCHEMA: &str = "mt-eval/candidate-replay/v1";

/// 字段级 F1 统计的字段集合（人读报告按此顺序展示）。
///
/// 对齐 `docs/09-accuracy.md` §25.2 的「title / artist / album / track」：
/// `title` 指曲目标题，`track_no` 即其中的 track；`year` 是专辑年（识别字段之一）。
pub const FIELD_NAMES: [&str; 5] = ["title", "artist", "album", "track_no", "year"];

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
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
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
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct FixtureCandidate {
    pub release_id: String,
    /// 多源融合夹具用：该候选来自哪个源（如 `musicbrainz` / `netease`）。
    /// 老夹具没有该字段，默认 None，不改变既有 61 张夹具的 schema。
    #[serde(default)]
    pub source_id: Option<String>,
    /// 多源融合夹具用：源侧稳定 id（缺省时回落 `release_id`）。
    #[serde(default)]
    pub external_id: Option<String>,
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
                album_artist: None,
                disc_no: None,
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
    /// 可选：独立字段真值（#1053）。提供时字段级 F1 用这里的可接受值集合；
    /// 未列出的字段仍回落 expected release 的字段值。
    #[serde(default)]
    pub fields: Option<ExpectedFields>,
}

/// 独立字段真值里的一个可接受值：JSON 字符串或整数。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(untagged)]
pub enum ExpectedFieldValue {
    Text(String),
    Integer(i64),
}

impl ExpectedFieldValue {
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Integer(n) => n.to_string(),
        }
    }
}

/// 夹具的独立字段真值（#1053）：每个字段一组可接受值；未列出的字段回落 expected release。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedFields {
    #[serde(default, deserialize_with = "deserialize_expected_values")]
    pub title: Option<Vec<ExpectedFieldValue>>,
    #[serde(default, deserialize_with = "deserialize_expected_values")]
    pub artist: Option<Vec<ExpectedFieldValue>>,
    #[serde(default, deserialize_with = "deserialize_expected_values")]
    pub album: Option<Vec<ExpectedFieldValue>>,
    #[serde(default, deserialize_with = "deserialize_expected_values")]
    pub track_no: Option<Vec<ExpectedFieldValue>>,
    #[serde(default, deserialize_with = "deserialize_expected_values")]
    pub year: Option<Vec<ExpectedFieldValue>>,
}

/// 字段出现时必须是数组；显式 `null`/非数组在解析阶段拒绝（#1055 / R156）。
/// 缺省键由 `#[serde(default)]` 处理为 `None`（等同未列该字段）。
fn deserialize_expected_values<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<ExpectedFieldValue>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    <Vec<ExpectedFieldValue> as serde::Deserialize>::deserialize(deserializer).map(Some)
}

impl ExpectedFields {
    /// 列出的字段返回 `Some(该字段的可接受值)`；未列出的字段返回 `None`。
    pub fn field(&self, field: &str) -> Option<&[ExpectedFieldValue]> {
        match field {
            "title" => self.title.as_deref(),
            "artist" => self.artist.as_deref(),
            "album" => self.album.as_deref(),
            "track_no" => self.track_no.as_deref(),
            "year" => self.year.as_deref(),
            _ => None,
        }
    }

    pub fn values(&self, field: &str) -> &[ExpectedFieldValue] {
        self.field(field).unwrap_or(&[])
    }

    pub fn any_values(&self) -> bool {
        FIELD_NAMES.iter().any(|f| !self.values(f).is_empty())
    }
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
    /// 多源融合校准（#1031 第 4 片）：老夹具没有该字段，默认 None。
    #[serde(default)]
    pub fusion: Option<crate::fusion_calib::FusionFixture>,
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
                album_artist: None,
                disc_no: None,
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
    if let Some(fields) = &album.expected.fields {
        if !fields.any_values() {
            return Err(ReplayError::Validate(format!(
                "{id}: expected.fields 至少给一个字段值"
            )));
        }
        for field in FIELD_NAMES {
            let Some(values) = fields.field(field) else {
                continue;
            };
            if values.is_empty() {
                return Err(ReplayError::Validate(format!(
                    "{id}: expected.fields.{field} 为空数组（要么不列该字段，要么至少给一个可接受值）"
                )));
            }
            for value in values {
                if value.as_text().trim().is_empty() {
                    return Err(ReplayError::Validate(format!(
                        "{id}: expected.fields.{field} 含空值"
                    )));
                }
            }
        }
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
    /// 失败时逐字段的期望值 vs 实际值（ground truth = expected release，
    /// 实际 = 自动采纳的 release）。只有「自动采纳了错误 release」才有内容；
    /// 决策本身失败（没自动采纳）时无可比字段，保持为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_diffs: Vec<FieldDiff>,
    /// 该条全部候选的分数（score 降序，同分按 release_id 升序）。
    pub scores: Vec<CandidateScore>,
}

/// 一个字段的期望值 vs 实际值（只在有差异时记录；原始值不归一化，便于人读）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FieldDiff {
    /// 字段名（见 [`FIELD_NAMES`]）。
    pub field: String,
    /// 期望值（ground truth = expected release 的该字段；缺失时为空）。
    pub expected: Vec<String>,
    /// 实际值（自动采纳的 release 的该字段；缺失时为空）。
    pub got: Vec<String>,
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

/// 单个字段的 precision / recall / F1（multiset 口径，见 [`FieldF1Stats`]）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct FieldScore {
    pub tp: usize,
    pub fp: usize,
    /// 漏掉的期望值个数（JSON 字段名是 `fn`）。
    #[serde(rename = "fn")]
    pub fn_missed: usize,
    pub precision: Option<f64>,
    pub recall: Option<f64>,
    pub f1: Option<f64>,
}

impl FieldScore {
    fn finish(&mut self) {
        self.precision = if self.tp + self.fp > 0 {
            Some(self.tp as f64 / (self.tp + self.fp) as f64)
        } else if self.fn_missed > 0 {
            // 有期望值却一个都没预测出来：没有任何正确预测 → precision 记 0（不是「无定义」）。
            Some(0.0)
        } else {
            None
        };
        self.recall = if self.tp + self.fn_missed > 0 {
            Some(self.tp as f64 / (self.tp + self.fn_missed) as f64)
        } else {
            None
        };
        self.f1 = match (self.precision, self.recall) {
            (Some(p), Some(r)) if p + r > 0.0 => Some(2.0 * p * r / (p + r)),
            (Some(_), Some(_)) => Some(0.0),
            _ => None,
        };
    }
}

/// 字段级 F1：只在「自动采纳（会写入）且 expected 给了 release_id」的条目上统计。
///
/// **口径与缺口**（#8 的「字段级 F1」要求 vs 现有夹具结构）：
/// - 默认沿用 `expected.release_id`（指向某个候选）：ground truth = expected
///   release 的字段值，预测 = 引擎自动采纳的那个 release 的字段值。
/// - 夹具可在 `expected.fields` 提供「每个字段的可接受值集合（accept）」（#1053）：
///   该字段改用独立真值（逐字段覆盖；未列出的字段仍回落 expected release）；
///   使用独立真值的 judged 条目数记在 [`FieldF1Stats::independent_items`]。
/// - 分母是「会被写入的条目」：未自动采纳（review / none）的条目不进字段级分母——
///   决策问题已由 auto recall / failures 反映，混进来会把「正确拒判」当成字段错误。
/// - 字段值按 [`mt_core::normalize`] 归一后做 multiset 比对（与识别链路同一套口径）；
///   `year` / `track_no` 按原值比较。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FieldF1Stats {
    /// 参与统计的条目数（自动采纳且 ground truth 存在）。
    pub judged_items: usize,
    /// 自动采纳但没有 ground truth（expected 没给 release_id，无从判定字段）的条目数。
    pub unjudged_items: usize,
    /// 自动采纳、expected 给了 release_id，但两侧 id **trim 后仍对不上**夹具候选、
    /// 因而进不了字段级分母的条目数（#366）。
    ///
    /// 这条路径在 #366 之前完全静默（既不计 `judged_items` 也不计 `unjudged_items`），
    /// 人读报告里只会看到分母悄悄变小。现在它单独计数，并在人读报告里单列一行
    /// 「因 id 无法对齐而跳过 N 条」（**仅 >0 时输出**，见下）。
    ///
    /// **正常加载路径恒为 0**（#376 / R370-01）：`load_dir` → `validate_set` →
    /// `validate_album` 已保证 `expected.release_id` 必是某候选 `trim()` 后的值
    /// （`validate_album` 按 trim 后的集合比对），`got_release_id` 必来自候选，
    /// `by_id` 键与 `item.id` 都 `trim()` ⇒ 三个查找都不会落空。只有公共
    /// [`replay`] 被喂**未校验**的专辑时才可能非 0（防御性不变量，见
    /// `field_f1_counts_items_whose_ground_truth_release_cannot_be_located`）。
    /// 恒 0 的告警行没有观测面 ⇒ 人读报告里这行**仅 >0 时输出**。
    pub id_unaligned_items: usize,
    /// 只有把两侧 id `trim()` 之后才对上（夹具 `release_id` 带首尾空白）的条目数（#366）。
    ///
    /// 这些条目**已计入** `judged_items`；计数本身是可观测证据：>0 即说明夹具里
    /// 存在带空白的 `release_id`，且这些条目没有像 M-362-1 那样静默消失。
    /// 「两侧」指 expected 指向的候选（truth 侧）与引擎自动采纳的候选（pred 侧）
    /// ——两侧任一带空白都计入（聚合见 `judge_item_fields`）。
    pub id_trimmed_items: usize,
    /// 使用独立字段真值（`expected.fields`，至少一个字段）的 judged 条目数（#1053）。
    pub independent_items: usize,
    /// 字段 → 统计（键为 [`FIELD_NAMES`]，BTreeMap 保证键序稳定）。
    pub fields: BTreeMap<String, FieldScore>,
}

impl Default for FieldF1Stats {
    fn default() -> Self {
        Self {
            judged_items: 0,
            unjudged_items: 0,
            id_unaligned_items: 0,
            id_trimmed_items: 0,
            independent_items: 0,
            fields: FIELD_NAMES
                .iter()
                .map(|name| (name.to_string(), FieldScore::default()))
                .collect(),
        }
    }
}

impl FieldF1Stats {
    /// 某个字段的统计（正常报告里五个字段都在）。
    pub fn field(&self, name: &str) -> Option<&FieldScore> {
        self.fields.get(name)
    }

    fn add(&mut self, judgement: &FieldJudgement) {
        self.judged_items += 1;
        for (field, counts) in &judgement.counts {
            let score = self.fields.entry((*field).to_string()).or_default();
            score.tp += counts.0;
            score.fp += counts.1;
            score.fn_missed += counts.2;
        }
    }

    fn finish(&mut self) {
        for score in self.fields.values_mut() {
            score.finish();
        }
    }
}

/// 单条自动采纳条目的逐字段比对结果（内部用）。
struct FieldJudgement {
    /// 字段 → (TP, FP, FN)
    counts: BTreeMap<&'static str, (usize, usize, usize)>,
    diffs: Vec<FieldDiff>,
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
    /// 有 ground truth（expected.release_id）的条目数（album exact / coverage 的分母）。
    pub judged_albums: usize,
    /// 有建议（got != none）的条目数。
    pub covered_albums: usize,
    /// 精确 release 被自动选中的比例：auto_correct / judged_albums。
    pub album_exact: Option<f64>,
    /// 至少产出一条建议（auto 或 review）的比例：covered_albums / judged_albums。
    pub coverage: Option<f64>,
    pub decision_accuracy: f64,
    /// 危险自动采纳：expected review/none 却 auto，或 auto 选错 release。
    pub dangerous: usize,
    pub confusion: Confusion,
    /// 字段级 F1（口径见 [`FieldF1Stats`]；train / holdout 各自独立统计）。
    pub field_f1: FieldF1Stats,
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
        if item.expected_release_id.is_some() {
            self.judged_albums += 1;
            if item.got != "none" {
                self.covered_albums += 1;
            }
        }
        if !item.pass {
            self.failures.push(item.clone());
            if is_dangerous(item) {
                self.dangerous += 1;
            }
        }
    }

    fn finish(&mut self) {
        self.auto_precision =
            (self.auto > 0).then_some(self.auto_correct as f64 / self.auto as f64);
        self.auto_precision_wilson_lower_95 =
            wilson_lower_95(self.auto_correct as u64, self.auto as u64);
        self.auto_recall = (self.expected_auto > 0)
            .then_some(self.auto_correct as f64 / self.expected_auto as f64);
        self.album_exact = (self.judged_albums > 0)
            .then_some(self.auto_correct as f64 / self.judged_albums as f64);
        self.coverage = (self.judged_albums > 0)
            .then_some(self.covered_albums as f64 / self.judged_albums as f64);
        self.decision_accuracy = if self.total == 0 {
            1.0
        } else {
            (self.total - self.failures.len()) as f64 / self.total as f64
        };
        self.field_f1.finish();
    }
}

/// 逐曲引擎（线上 `recognize`）的统计（#1023）。
///
/// 与 `SplitStats` 分开：专辑级 `score_album + decide` 与逐曲 `recognize`
/// 是两套尺度，混在一个 precision 里会互相掩盖。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct TrackStats {
    /// 夹具里的本地曲目总数（coverage 分母）。
    pub total_tracks: usize,
    /// 参与统计的本地曲目数（有可对齐候选的）。
    pub tracks: usize,
    /// 逐曲判 auto（`best` 有值且不 ambiguous）的条数。
    pub auto: usize,
    /// 逐曲 auto 且选中 release 等于 expected。
    pub auto_correct: usize,
    pub auto_precision: Option<f64>,
    pub auto_precision_wilson_lower_95: Option<f64>,
    /// 有可对齐候选的曲目 / 全部本地曲目。
    pub coverage: Option<f64>,
}

impl TrackStats {
    fn finish(&mut self) {
        self.auto_precision =
            (self.auto > 0).then_some(self.auto_correct as f64 / self.auto as f64);
        self.auto_precision_wilson_lower_95 =
            wilson_lower_95(self.auto_correct as u64, self.auto as u64);
        self.coverage =
            (self.total_tracks > 0).then_some(self.tracks as f64 / self.total_tracks as f64);
    }
}

/// 逐曲引擎报告：engine 固定为 `recognize`，train/holdout 分开。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct TrackEngineReport {
    pub engine: String,
    pub train: TrackStats,
    pub holdout: TrackStats,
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
    /// #1023：同一批候选走线上逐曲 `recognize` 的另一套口径。
    pub track_engine: TrackEngineReport,
    /// #1031：多源融合建议的 confidence 分布（additive；老夹具无 fusion 字段时为 None，
    /// 序列化时省略，保证既有 v1 报告逐字节不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusion: Option<crate::fusion_calib::FusionDistribution>,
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
        field_diffs: Vec::new(),
        scores: candidate_scores,
    }
}

/// 从候选 release 里挑与本地曲目对应的那一首：轨号优先、标题兜底、再按位置。
fn pick_candidate_track<'a>(
    release: &'a ReleaseCandidate,
    local: &TrackMeta,
    index: usize,
) -> Option<&'a TrackMeta> {
    if let Some(no) = local.track_no
        && let Some(t) = release.tracks.iter().find(|t| t.track_no == Some(no))
    {
        return Some(t);
    }
    if let Some(title) = local.title.as_deref().map(mt_core::normalize)
        && let Some(t) = release
            .tracks
            .iter()
            .find(|t| t.title.as_deref().map(mt_core::normalize).as_deref() == Some(title.as_str()))
    {
        return Some(t);
    }
    release.tracks.get(index)
}

/// #1023：逐曲走线上 `recognize`，统计「按 release 取同轨候选」时的 auto precision。
///
/// 这不是源召回的回放（夹具没有录制源响应），而是同一批候选下**逐曲引擎**
/// 与专辑级 `score_album + decide` 的口径对照；报告与门禁分开，先让人看见差异。
fn replay_album_track(album: &CandidateAlbum, w: &Weights, stats: &mut TrackStats) {
    let local = album.to_local_meta();
    let releases: Vec<ReleaseCandidate> = album
        .candidates
        .iter()
        .map(FixtureCandidate::to_release)
        .collect();
    let expected = album.expected.release_id.as_deref().map(str::trim);
    stats.total_tracks += local.len();
    for (index, local_meta) in local.iter().enumerate() {
        let mut metas: Vec<TrackMeta> = Vec::new();
        let mut ids: Vec<&str> = Vec::new();
        for release in &releases {
            let Some(track) = pick_candidate_track(release, local_meta, index) else {
                continue;
            };
            metas.push(track.clone());
            ids.push(release.release_id.trim());
        }
        if metas.is_empty() {
            continue;
        }
        stats.tracks += 1;
        let rec = recognize(local_meta, &metas, w, MIN_SCORE, MIN_MARGIN);
        // 只有夹具给了 ground truth 的曲目才计入精度；review/none 无 release 的
        // 条目没有逐曲真值，计进去等于用「没答案」判错。
        let Some(expected) = expected else {
            continue;
        };
        if rec.ambiguous {
            continue;
        }
        let Some(best) = rec.best else {
            continue;
        };
        stats.auto += 1;
        if ids.get(best).copied() == Some(expected) {
            stats.auto_correct += 1;
        }
    }
}

/// 一个 release 候选在某字段上的原始值列表（空白值已剔除；不做归一化）。
fn field_raw_values(field: &str, release: &ReleaseCandidate) -> Vec<String> {
    let clean = |values: Vec<String>| -> Vec<String> {
        values
            .into_iter()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    };
    match field {
        "title" => clean(
            release
                .tracks
                .iter()
                .filter_map(|t| t.title.clone())
                .collect(),
        ),
        "artist" => clean(release.artist.iter().cloned().collect()),
        "album" => clean(release.title.iter().cloned().collect()),
        "track_no" => release
            .tracks
            .iter()
            .filter_map(|t| t.track_no)
            .map(|n| n.to_string())
            .collect(),
        "year" => release.year.map(|y| y.to_string()).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// 比较键：文本字段走识别链路的 `mt_core::normalize`，数字字段按原值。
fn field_key(field: &str, value: &str) -> String {
    match field {
        "track_no" | "year" => value.to_string(),
        _ => mt_core::normalize(value),
    }
}

/// multiset 交集大小：顺序无关，重复值按出现次数配对。
fn multiset_overlap(truth: &[String], pred: &[String]) -> usize {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for value in truth {
        *counts.entry(value.as_str()).or_insert(0) += 1;
    }
    let mut common = 0;
    for value in pred {
        if let Some(left) = counts.get_mut(value.as_str())
            && *left > 0
        {
            *left -= 1;
            common += 1;
        }
    }
    common
}

/// 逐字段比对：`truth` 是 expected release（或由 `expected.fields` 覆盖），
/// `pred` 是引擎自动采纳的 release。
fn judge_fields(
    truth: &ReleaseCandidate,
    pred: &ReleaseCandidate,
    independent: Option<&ExpectedFields>,
) -> FieldJudgement {
    let mut judgement = FieldJudgement {
        counts: BTreeMap::new(),
        diffs: Vec::new(),
    };
    for field in FIELD_NAMES {
        let truth_raw = match independent.and_then(|fields| {
            let values = fields.values(field);
            (!values.is_empty()).then(|| {
                values
                    .iter()
                    .map(|v| v.as_text().trim().to_string())
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
            })
        }) {
            Some(values) => values,
            None => field_raw_values(field, truth),
        };
        let pred_raw = field_raw_values(field, pred);
        let truth_keys: Vec<String> = truth_raw
            .iter()
            .map(|v| field_key(field, v))
            .filter(|k| !k.is_empty())
            .collect();
        let pred_keys: Vec<String> = pred_raw
            .iter()
            .map(|v| field_key(field, v))
            .filter(|k| !k.is_empty())
            .collect();
        let tp = multiset_overlap(&truth_keys, &pred_keys);
        let fn_missed = truth_keys.len() - tp;
        let fp = pred_keys.len() - tp;
        judgement.counts.insert(field, (tp, fp, fn_missed));
        if fp > 0 || fn_missed > 0 {
            judgement.diffs.push(FieldDiff {
                field: field.to_string(),
                expected: truth_raw,
                got: pred_raw,
            });
        }
    }
    judgement
}

/// 在夹具候选里按 `release_id` 定位一个 release；返回「命中的候选」+「是否靠 trim 才对齐」。
///
/// **两侧统一 `trim()` 后再比较**（#366 / M-362-1）：夹具是人写的 JSON，`release_id`
/// 带尾随空格时报告侧的 `expected_release_id` / `got_release_id` 也会带上同一份空白。
/// 只裁剪一侧就会「看起来对不上」——该条目既不算 judged 也不算 unjudged，静默掉出
/// 字段级分母。`trimmed` 标记用于把「这条是靠裁剪才对齐的」记进报告，不静默。
fn locate_release<'a>(
    album: &'a CandidateAlbum,
    release_id: &str,
) -> Option<(&'a FixtureCandidate, bool)> {
    let want = release_id.trim();
    album
        .candidates
        .iter()
        .find(|c| c.release_id.trim() == want)
        .map(|cand| {
            // 任一侧带首尾空白 ⇒ 必须裁剪才对得上（这是静默跳过风险的唯一来源）。
            (cand, cand.release_id != want || release_id != want)
        })
}

/// [`judge_item_fields`] 的对齐结果：字段比对 + 该条目是否靠 `trim()` 才对齐。
struct FieldAlignment {
    judgement: FieldJudgement,
    /// 两侧 id 只有 `trim()` 之后才对上（夹具 `release_id` 带首尾空白）。
    trimmed_to_align: bool,
    /// 该条目使用了独立字段真值（`expected.fields`）。
    independent: bool,
}

/// 从「夹具候选 + 报告条目」推导字段级比对；仅在自动采纳且能定位两个 release 时返回。
fn judge_item_fields(album: &CandidateAlbum, item: &ItemOutcome) -> Option<FieldAlignment> {
    if item.got != "auto" {
        return None;
    }
    let truth_id = item.expected_release_id.as_deref()?;
    let pred_id = item.got_release_id.as_deref()?;
    let (truth, truth_trimmed) = locate_release(album, truth_id)?;
    let (pred, pred_trimmed) = locate_release(album, pred_id)?;
    let independent = album.expected.fields.as_ref();
    Some(FieldAlignment {
        judgement: judge_fields(&truth.to_release(), &pred.to_release(), independent),
        // 两侧任一带首尾空白都算「靠 trim 才对齐」：truth 侧（expected 指向的候选）
        // 与 pred 侧（引擎自动采纳的候选）都要计入，否则白空格在 expected 那侧时会被漏计。
        trimmed_to_align: truth_trimmed || pred_trimmed,
        independent: independent.is_some(),
    })
}

/// 逐条跑真实识别路径（score_album + decide），产出确定性报告。
pub fn replay(albums: &[CandidateAlbum]) -> ReplayReport {
    let w = Weights::default();
    let mut items: Vec<ItemOutcome> = albums.iter().map(|a| replay_album(a, &w)).collect();
    // 报告顺序与文件枚举/输入顺序解耦：一律按 id 升序。
    // 守护测试：replay_output_is_independent_of_input_order（换序输入 ⇒ 输出逐字节相同）
    // + fixture_file_order_differs_from_id_order（夹具文件名序与 id 序错开，保证前者有鉴别力）。
    items.sort_by(|a, b| a.id.cmp(&b.id));

    // #1023：另一套口径——同一批候选逐曲走线上 `recognize`。
    let mut track_engine = TrackEngineReport {
        engine: "recognize".to_string(),
        train: TrackStats::default(),
        holdout: TrackStats::default(),
    };
    for album in albums {
        let stats = if crate::golden::is_holdout_id(album.id.trim()) {
            &mut track_engine.holdout
        } else {
            &mut track_engine.train
        };
        replay_album_track(album, &w, stats);
    }
    track_engine.train.finish();
    track_engine.holdout.finish();

    let mut train_stats = SplitStats::default();
    let mut holdout_stats = SplitStats::default();
    let mut hard_case_coverage: BTreeMap<String, usize> = BTreeMap::new();
    // id → 夹具：字段级比对需要候选的完整字段（ItemOutcome 只存分数，不存曲目表）。
    let by_id: BTreeMap<&str, &CandidateAlbum> = albums.iter().map(|a| (a.id.trim(), a)).collect();
    for item in &mut items {
        *hard_case_coverage
            .entry(item.hard_case.clone())
            .or_insert(0) += 1;
        let judgement = by_id
            .get(item.id.as_str())
            .and_then(|album| judge_item_fields(album, item));
        // 失败样例的逐字段差异必须在 push 之前写入（push 会把条目 clone 进 failures）。
        if let Some(alignment) = &judgement {
            item.field_diffs = alignment.judgement.diffs.clone();
        }
        let stats = if item.holdout {
            &mut holdout_stats
        } else {
            &mut train_stats
        };
        stats.push(item);
        match judgement {
            Some(alignment) => {
                if alignment.trimmed_to_align {
                    stats.field_f1.id_trimmed_items += 1;
                }
                if alignment.independent {
                    stats.field_f1.independent_items += 1;
                }
                stats.field_f1.add(&alignment.judgement);
            }
            None => {
                if item.got == "auto" {
                    if item.expected_release_id.is_none() {
                        stats.field_f1.unjudged_items += 1;
                    } else {
                        // 有 ground truth 却定位不到候选：绝不允许静默掉出分母（#366）。
                        stats.field_f1.id_unaligned_items += 1;
                    }
                }
            }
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
        track_engine,
        fusion: crate::fusion_calib::summarize(albums),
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

/// 门禁判定结果（机器可读；人读报告直接展示 `reasons`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateVerdict {
    pub passed: bool,
    /// 未通过时的全部原因（按检查顺序；通过时为空）。
    pub reasons: Vec<String>,
}

/// 候选级门禁判定（纯函数）：8 类齐全、train 无失败、auto recall 达标（holdout 只报告）。
///
/// 条件与顺序与既有门禁完全一致；单独抽出来的目的：CLI 可以**先把报告写出来**，
/// 再用同一份口径决定退出码（门禁失败时人读报告仍能定位失败样例）。
pub fn gate_verdict(report: &ReplayReport) -> GateVerdict {
    let mut reasons = Vec::new();
    if report.total == 0 {
        reasons.push("候选夹具为空".to_string());
    }
    if !report.missing_hard_cases.is_empty() {
        reasons.push(format!(
            "缺硬例类别: {}",
            report.missing_hard_cases.join(", ")
        ));
    }
    if report.train_stats.total == 0 {
        reasons.push("train 为空（holdout 占比过高，或夹具 id 划分异常）".to_string());
    }
    if !report.train_stats.failures.is_empty() {
        let ids: Vec<&str> = report
            .train_stats
            .failures
            .iter()
            .map(|f| f.id.as_str())
            .collect();
        reasons.push(format!(
            "候选 replay train 失败 {} 条: {}",
            ids.len(),
            ids.join(", ")
        ));
    }
    if report.train_stats.auto_recall.unwrap_or(1.0) < MIN_AUTO_RECALL {
        reasons.push(format!(
            "候选 replay train auto recall {:.3} < {MIN_AUTO_RECALL}",
            report.train_stats.auto_recall.unwrap_or(0.0)
        ));
    }
    GateVerdict {
        passed: reasons.is_empty(),
        reasons,
    }
}

/// 候选级门禁入口：判定不通过即返回 Err（阈值判定照旧，holdout 只报告）。
pub fn run_replay_gate(dir: &Path) -> anyhow::Result<ReplayReport> {
    let albums = load_dir(dir)?;
    let report = replay(&albums);
    let verdict = gate_verdict(&report);
    if !verdict.passed {
        anyhow::bail!("{}", verdict.reasons.join("; "));
    }
    Ok(report)
}

/// 逐曲 `recognize` 门禁的临时阈值（#1023）。
///
/// 这套夹具的 holdout auto 只有 49 条：0.95 的 Wilson 下界要 ~73 条全对才够。
/// 在这之前用 0.90 作为**逐曲口径**的过渡门槛，并把它写死在这里，避免
/// 「门禁看起来过了、其实没有阈值」。
pub const TRACK_MIN_PRECISION: f64 = 0.95;
pub const TRACK_MIN_WILSON: f64 = 0.90;
pub const TRACK_MIN_COVERAGE: f64 = 0.90;
pub const TRACK_MIN_HOLDOUT_AUTO: usize = 30;

/// #1023：逐曲 `recognize` 口径的门禁（holdout 参与并阻断）。
pub fn track_gate_verdict(report: &ReplayReport) -> GateVerdict {
    let mut reasons = Vec::new();
    let train = &report.track_engine.train;
    let holdout = &report.track_engine.holdout;
    if report.track_engine.engine != "recognize" {
        reasons.push(format!(
            "逐曲引擎不是 recognize（{}）",
            report.track_engine.engine
        ));
    }
    if train.total_tracks == 0 || train.tracks == 0 {
        reasons.push("逐曲 train 为空".to_string());
    } else if train.coverage.unwrap_or(0.0) < TRACK_MIN_COVERAGE {
        reasons.push(format!(
            "逐曲 train coverage {:.3} < {TRACK_MIN_COVERAGE}",
            train.coverage.unwrap_or(0.0)
        ));
    }
    if train.auto_precision.unwrap_or(0.0) < TRACK_MIN_PRECISION {
        reasons.push(format!(
            "逐曲 train auto precision {:.3} < {TRACK_MIN_PRECISION}",
            train.auto_precision.unwrap_or(0.0)
        ));
    }
    if holdout.auto < TRACK_MIN_HOLDOUT_AUTO {
        reasons.push(format!(
            "逐曲 holdout auto 样本 {} < {TRACK_MIN_HOLDOUT_AUTO}",
            holdout.auto
        ));
    }
    if holdout.auto_precision.unwrap_or(0.0) < TRACK_MIN_PRECISION {
        reasons.push(format!(
            "逐曲 holdout auto precision {:.3} < {TRACK_MIN_PRECISION}",
            holdout.auto_precision.unwrap_or(0.0)
        ));
    }
    if holdout.auto_precision_wilson_lower_95.unwrap_or(0.0) < TRACK_MIN_WILSON {
        reasons.push(format!(
            "逐曲 holdout Wilson 95% 下界 {:.3} < {TRACK_MIN_WILSON}",
            holdout.auto_precision_wilson_lower_95.unwrap_or(0.0)
        ));
    }
    GateVerdict {
        passed: reasons.is_empty(),
        reasons,
    }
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

    /// #1023：报告必须带逐曲 `recognize` 口径，且与专辑级统计分开。
    #[test]
    fn track_engine_reports_recognize_stats() {
        let rep = replay(&loaded());
        assert_eq!(rep.track_engine.engine, "recognize");
        assert!(
            rep.track_engine.train.tracks > 0,
            "train 应有逐曲统计：{:?}",
            rep.track_engine.train
        );
        assert!(
            rep.track_engine.train.auto > 0,
            "逐曲引擎应产出 auto 样本：{:?}",
            rep.track_engine.train
        );
        assert!(rep.track_engine.train.auto_precision.is_some());
        assert!(
            rep.track_engine.train.coverage.is_some(),
            "逐曲 coverage 应有定义：{:?}",
            rep.track_engine.train.coverage
        );
        assert!(
            rep.train_stats.album_exact.is_some(),
            "album exact 应有定义：{:?}",
            rep.train_stats.album_exact
        );
        assert!(
            rep.train_stats.coverage.is_some(),
            "coverage 应有定义：{:?}",
            rep.train_stats.coverage
        );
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

    /// #1023：逐曲门禁当前夹具应通过；阈值写死在常量里，避免「看起来有门禁」。
    #[test]
    fn track_gate_verdict_passes_current_fixtures() {
        let rep = replay(&loaded());
        let v = track_gate_verdict(&rep);
        assert!(v.passed, "逐曲门禁未通过：{:?}", v.reasons);
    }

    /// #762：钉住**清单本身**（长度 + 成员），而不只是「夹具覆盖了清单」。
    ///
    /// 为什么需要它：`missing_hard_cases` 以 `REQUIRED_HARD_CASES` 为准反向求差集，
    /// 所以删掉清单里的一项、并同步删掉对应夹具，差集照样为空 ——
    /// 「少了一类必检硬例」不会让任何用例转红。夹具覆盖与清单完整性是两件事。
    ///
    /// 用 `.as_slice()` 比较而不是直接比较两个定长数组：数组长度变了之后
    /// `[T; 7] == [T; 8]` 没有 `PartialEq` 实现，会退化成**编译错**；
    /// 而本用例要的是「清单被裁剪时**用例转红**」这条可复现的变异证据。
    #[test]
    fn required_hard_cases_are_pinned() {
        const EXPECTED: [&str; 8] = [
            "script_variant",
            "short_cjk",
            "live_remaster",
            "feat_collab",
            "va_compilation",
            "multi_disc",
            "japanese",
            "empty_tags",
        ];
        assert_eq!(REQUIRED_HARD_CASES.len(), 8, "必检硬例必须是 8 类");
        assert_eq!(
            REQUIRED_HARD_CASES.as_slice(),
            EXPECTED.as_slice(),
            "必检硬例清单被改动必须同步改本断言"
        );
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
        // 非法计数（k>n）两份实现必须同口径返回 None，不得一方给出 NaN（#412 / #413）。
        for (k, n) in [(1, 0), (101, 100), (u64::MAX, 1)] {
            assert_eq!(wilson_lower_95(k, n), None, "{k}/{n}: mt-eval 应返回 None");
            assert_eq!(
                mt_core::wilson_lower(k, n),
                None,
                "{k}/{n}: mt-core 应返回 None"
            );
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
            field_diffs: Vec::new(),
            scores: Vec::new(),
        }
    }

    /// 取一个落在 train 的候选 id（holdout 只报告，不进 train 统计）。
    fn train_id(prefix: &str) -> String {
        (0..)
            .map(|i| format!("{prefix}-{i}"))
            .find(|id| !crate::golden::is_holdout_id(id))
            .expect("总能找到落进 train 的 id")
    }

    /// 字段级 F1 探针：`r-pick` 与本地逐字段完全一致（引擎会 auto 到它），
    /// `r-truth` 是差异版（album 带 Deluxe、year 差一年、曲名带 Live 后缀）。
    ///
    /// `expected` 指向哪个候选，由 `expected_release` 决定：
    /// - 指向 `r-truth` → 引擎 auto 选错 release（失败样例，可手算字段 F1）；
    /// - 指向 `r-pick` → 引擎 auto 选对（字段全部命中）。
    fn field_probe(id: &str, expected_release: &str) -> CandidateAlbum {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,
                "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],
                "candidates":[
                  {{"release_id":"r-pick","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}},
                  {{"release_id":"r-truth","title":"Album (Deluxe)","artist":"Artist","year":2001,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One (Live)","duration_sec":100,"track_no":1}},{{"title":"Two (Live)","duration_sec":120,"track_no":2}}]}}
                ],
                "expected":{{"decision":"auto","release_id":"{expected_release}"}}}}"#
        ))
        .expect("字段级 F1 探针夹具应可解析")
    }

    fn with_fields(mut album: CandidateAlbum, fields: serde_json::Value) -> CandidateAlbum {
        album.expected.fields =
            Some(serde_json::from_value(fields).expect("expected.fields 应可解析"));
        album
    }

    #[test]
    fn field_f1_hand_computed_on_wrong_release() {
        // 手算基准（truth = expected 指向的 r-truth，预测 = 引擎自动采纳的 r-pick）：
        // - artist：两侧都是 "Artist" → TP 1 / FP 0 / FN 0
        // - album ："Album (Deluxe)" vs "Album" → TP 0 / FP 1 / FN 1
        // - year  ：2001 vs 2000 → TP 0 / FP 1 / FN 1
        // - title ：{One (Live), Two (Live)} vs {One, Two} → TP 0 / FP 2 / FN 2
        // - track_no：{1,2} vs {1,2} → TP 2 / FP 0 / FN 0
        let id = train_id("cand-field-f1-wrong");
        let rep = replay(&[field_probe(&id, "r-truth")]);
        assert_eq!(rep.train_stats.total, 1, "探针必须落在 train");
        let item = &rep.items[0];
        assert_eq!(
            item.got, "auto",
            "探针前提：引擎必须自动采纳（否则字段级口径不适用）：{:?}",
            item.scores
        );
        assert_eq!(item.got_release_id.as_deref(), Some("r-pick"));
        assert_eq!(item.expected_release_id.as_deref(), Some("r-truth"));
        assert_eq!(item.diff, vec!["release_id".to_string()]);

        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 1, "自动采纳且有 ground truth 的条目要计入");
        assert_eq!(f1.unjudged_items, 0);
        assert_eq!(
            f1.independent_items, 0,
            "没写 expected.fields 时不得算独立真值"
        );
        // #366：本探针（`field_probe`）的 id 不带空白 ⇒ 两个新增计数必须都是 0
        //（不改变既有口径）。出厂夹具上的同款断言见 `golden_fixtures_have_no_trimmed_or_unaligned_items`。
        assert_eq!(f1.id_unaligned_items, 0, "没有 id 被跳过");
        assert_eq!(f1.id_trimmed_items, 0, "没有条目需要靠 trim 对齐");
        assert_eq!(
            f1.fields.keys().cloned().collect::<Vec<_>>(),
            vec![
                "album".to_string(),
                "artist".to_string(),
                "title".to_string(),
                "track_no".to_string(),
                "year".to_string()
            ],
            "五个字段（BTreeMap 键序）必须都在报告里"
        );
        let field = |name: &str| f1.fields.get(name).expect("五字段都必须有统计");
        let counts = |name: &str| {
            let f = field(name);
            (f.tp, f.fp, f.fn_missed)
        };
        assert_eq!(counts("artist"), (1, 0, 0));
        assert_eq!(counts("album"), (0, 1, 1));
        assert_eq!(counts("year"), (0, 1, 1));
        assert_eq!(counts("title"), (0, 2, 2));
        assert_eq!(counts("track_no"), (2, 0, 0));

        let close = |a: Option<f64>, b: f64| {
            assert!((a.expect("应有比值") - b).abs() < 1e-9, "{:?} != {b}", a);
        };
        close(field("title").precision, 0.0);
        close(field("title").recall, 0.0);
        close(field("title").f1, 0.0);
        close(field("album").f1, 0.0);
        close(field("track_no").precision, 1.0);
        close(field("track_no").recall, 1.0);
        close(field("track_no").f1, 1.0);

        // 失败样例必须能定位「哪一字段、期望什么、实际什么」。
        let album_diff = item
            .field_diffs
            .iter()
            .find(|d| d.field == "album")
            .expect("album 差异必须在失败样例里");
        assert_eq!(album_diff.expected, vec!["Album (Deluxe)".to_string()]);
        assert_eq!(album_diff.got, vec!["Album".to_string()]);
        let title_diff = item
            .field_diffs
            .iter()
            .find(|d| d.field == "title")
            .expect("title 差异必须在失败样例里");
        assert_eq!(
            title_diff.expected,
            vec!["One (Live)".to_string(), "Two (Live)".to_string()]
        );
        assert_eq!(title_diff.got, vec!["One".to_string(), "Two".to_string()]);
    }

    #[test]
    fn field_f1_uses_independent_expected_fields() {
        let id = train_id("cand-field-f1-independent");
        let album = with_fields(
            field_probe(&id, "r-truth"),
            serde_json::json!({
                "title": ["One", "Two"],
                "artist": ["Artist"],
                "album": ["Album"],
                "track_no": [1, 2],
                "year": [2000]
            }),
        );
        let rep = replay(&[album]);
        let item = &rep.items[0];
        assert_eq!(item.got_release_id.as_deref(), Some("r-pick"));
        assert_eq!(item.expected_release_id.as_deref(), Some("r-truth"));
        assert!(
            item.field_diffs.is_empty(),
            "独立真值与预测一致时不应报字段差异：{:?}",
            item.field_diffs
        );
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 1);
        assert_eq!(f1.independent_items, 1);
        for name in FIELD_NAMES {
            let f = f1.field(name).expect("五字段都必须有统计");
            assert_eq!(f.f1, Some(1.0), "{name} 用独立真值应为 1.0");
        }
    }

    #[test]
    fn field_f1_independent_fields_can_flag_wrong_field() {
        let id = train_id("cand-field-f1-independent-wrong");
        let album = with_fields(
            field_probe(&id, "r-truth"),
            serde_json::json!({
                "title": ["One (Live)"],
                "artist": ["Artist"],
                "album": ["Album"],
                "track_no": [1, 2],
                "year": [2000]
            }),
        );
        let rep = replay(&[album]);
        let item = &rep.items[0];
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.independent_items, 1);
        let title = f1.field("title").expect("title 必须有统计");
        assert_eq!((title.tp, title.fp, title.fn_missed), (0, 2, 1));
        assert_eq!(title.f1, Some(0.0));
        for name in ["artist", "album", "track_no", "year"] {
            assert_eq!(
                f1.field(name).expect("字段必须有统计").f1,
                Some(1.0),
                "{name} 用独立真值且与预测一致"
            );
        }
        let title_diff = item
            .field_diffs
            .iter()
            .find(|d| d.field == "title")
            .expect("title 差异必须写入 field_diffs");
        assert_eq!(title_diff.expected, vec!["One (Live)".to_string()]);
        assert_eq!(title_diff.got, vec!["One".to_string(), "Two".to_string()]);
    }

    #[test]
    fn field_f1_partial_independent_fields_fall_back_to_expected_release() {
        let id = train_id("cand-field-f1-partial");
        let album = with_fields(
            field_probe(&id, "r-truth"),
            serde_json::json!({ "title": ["One", "Two"] }),
        );
        let rep = replay(&[album]);
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.independent_items, 1);
        // title 用独立真值命中预测；未列出的字段回落 expected release（r-truth）。
        assert_eq!(f1.field("title").expect("title").f1, Some(1.0));
        assert_eq!(f1.field("artist").expect("artist").f1, Some(1.0));
        assert_eq!(f1.field("track_no").expect("track_no").f1, Some(1.0));
        assert_eq!(f1.field("album").expect("album").f1, Some(0.0));
        assert_eq!(f1.field("year").expect("year").f1, Some(0.0));
    }

    #[test]
    fn field_f1_independent_fields_trim_and_normalize() {
        let id = train_id("cand-field-f1-normalize");
        let album = with_fields(
            field_probe(&id, "r-truth"),
            serde_json::json!({
                "title": [" one ", "TWO"],
                "artist": ["  artist "],
                "album": ["album"],
                "track_no": ["1", 2],
                "year": ["2000"]
            }),
        );
        let rep = replay(&[album]);
        assert_eq!(rep.train_stats.field_f1.independent_items, 1);
        for name in FIELD_NAMES {
            assert_eq!(
                rep.train_stats
                    .field_f1
                    .field(name)
                    .expect("字段必须有统计")
                    .f1,
                Some(1.0),
                "{name} 应 trim + normalize 后命中"
            );
        }
    }

    #[test]
    fn validate_rejects_invalid_expected_fields() {
        let id = train_id("cand-field-f1-invalid");
        let mut album = field_probe(&id, "r-truth");
        album.expected.fields =
            Some(serde_json::from_value(serde_json::json!({"title": []})).unwrap());
        assert!(
            validate_album(&album).is_err(),
            "空 expected.fields 应被拒绝"
        );

        album.expected.fields = Some(
            serde_json::from_value(serde_json::json!({"title": [], "artist": ["A"]})).unwrap(),
        );
        assert!(
            validate_album(&album).is_err(),
            "混合空数组（title 空、artist 有值）也应被拒绝，不能静默回落"
        );

        album.expected.fields =
            Some(serde_json::from_value(serde_json::json!({"year": ["  "]})).unwrap());
        assert!(validate_album(&album).is_err(), "空白真值应被拒绝");

        let unknown = r#"{"id":"cand-field-f1-unknown","hard_case":"script_variant","artist":"A","album":"B","year":2000,"tracks":[{"title":"t"}],"candidates":[{"release_id":"r1"}],"expected":{"decision":"auto","release_id":"r1","fields":{"bogus":["x"]}}}"#;
        let parsed: Result<CandidateAlbum, _> = serde_json::from_str(unknown);
        assert!(parsed.is_err(), "未知字段名应被拒绝");

        let with_null = r#"{"id":"cand-field-f1-null","hard_case":"script_variant","artist":"A","album":"B","year":2000,"tracks":[{"title":"t"}],"candidates":[{"release_id":"r1"}],"expected":{"decision":"auto","release_id":"r1","fields":{"title":null,"artist":["A"]}}}"#;
        assert!(
            serde_json::from_str::<CandidateAlbum>(with_null).is_err(),
            "显式 null 应被拒绝（缺省键才等同未列）"
        );
    }

    #[test]
    fn field_f1_is_perfect_when_auto_picks_expected_release() {
        let id = train_id("cand-field-f1-ok");
        let rep = replay(&[field_probe(&id, "r-pick")]);
        let item = &rep.items[0];
        assert!(item.pass, "expected 指向引擎会选中的候选就应通过");
        assert!(item.field_diffs.is_empty(), "通过条目不得有字段差异");

        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 1);
        assert_eq!(f1.fields.get("title").expect("title").tp, 2);
        for name in FIELD_NAMES {
            let f = f1.fields.get(name).expect("五字段都必须有统计");
            assert_eq!(f.precision, Some(1.0), "{name}");
            assert_eq!(f.recall, Some(1.0), "{name}");
            assert_eq!(f.f1, Some(1.0), "{name}");
        }
    }

    #[test]
    fn field_f1_excludes_items_not_auto_written() {
        // 两个同分候选 → 分差 0 < margin → Review；expected 是 auto → 决策失败。
        // 没有任何 release 被自动采纳/写入，字段级分母必须为 0（不是把 review 当成错字段）。
        let id = train_id("cand-field-f1-review");
        let album: CandidateAlbum = serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,
                "tracks":[{{"title":"One","duration_sec":100,"track_no":1}}],
                "candidates":[
                  {{"release_id":"r-a","title":"Album","artist":"Artist","year":2000,"track_count":1,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}}]}},
                  {{"release_id":"r-b","title":"Album","artist":"Artist","year":2000,"track_count":1,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}}]}}
                ],
                "expected":{{"decision":"auto","release_id":"r-a"}}}}"#
        ))
        .expect("探针夹具应可解析");
        let rep = replay(&[album]);
        assert_eq!(rep.items[0].got, "review", "同分必须判 Review");
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 0, "未自动采纳的条目不得进字段级分母");
        let title = f1.fields.get("title").expect("title");
        assert_eq!((title.tp, title.fp, title.fn_missed), (0, 0, 0));
        assert_eq!(title.f1, None, "无样本时 F1 是 null，不是 0");
    }

    /// [#366] 候选 `release_id` 带一个尾随空格、expected 指向同一个 release（不带空格）。
    ///
    /// 夹具校验按 trim 后的集合比对，所以这种夹具**合法**；但引擎 auto 后报告里的
    /// `got_release_id` 会带上那份空白——正是 M-362-1 的「静默跳过」场景。
    fn field_probe_with_trailing_space(id: &str) -> CandidateAlbum {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,
                "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],
                "candidates":[
                  {{"release_id":"r-pick ","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}}
                ],
                "expected":{{"decision":"auto","release_id":"r-pick"}}}}"#
        ))
        .expect("带空白 release_id 的探针夹具应可解析")
    }

    #[test]
    fn locate_release_trims_both_sides_and_flags_trim_needed() {
        let album = field_probe(&train_id("cand-locate-release"), "r-pick");
        let (hit, trimmed) = locate_release(&album, "r-pick").expect("无空白应命中");
        assert_eq!(hit.release_id, "r-pick");
        assert!(!trimmed, "两侧都没有空白时不该记为「靠 trim 对齐」");

        let (hit, trimmed) =
            locate_release(&album, " \tr-pick ").expect("两侧空白必须 trim 后才命中");
        assert_eq!(hit.release_id, "r-pick");
        assert!(trimmed, "带空白必须被标记出来（报告里要可观测）");

        assert!(
            locate_release(&album, "r-nope").is_none(),
            "对不上的 id 必须返回 None（由 id_unaligned_items 计数，不得静默）"
        );
    }

    #[test]
    fn field_f1_counts_item_whose_release_id_has_trailing_space() {
        let id = train_id("cand-field-f1-space");
        let album = field_probe_with_trailing_space(&id);
        validate_album(&album).expect("expected 按 trim 后比对，夹具必须合法");

        let rep = replay(&[album]);
        let item = &rep.items[0];
        assert_eq!(
            item.got, "auto",
            "前提：引擎必须自动采纳：{:?}",
            item.scores
        );
        assert_eq!(
            item.got_release_id.as_deref(),
            Some("r-pick "),
            "空白来自夹具候选 release_id，报告侧会原样带上"
        );

        let f1 = &rep.train_stats.field_f1;
        assert_eq!(
            f1.judged_items, 1,
            "带空白的 id 必须仍进字段级分母（M-362-1：不得静默跳过）"
        );
        assert_eq!(f1.id_trimmed_items, 1, "报告必须能看出这条靠 trim 才对齐");
        assert_eq!(f1.id_unaligned_items, 0, "能对齐就不是「跳过」");
        assert_eq!(
            f1.unjudged_items, 0,
            "expected 给了 release_id，不是「无 ground truth」"
        );
        assert_eq!(
            f1.fields.get("title").map(|f| f.tp),
            Some(2),
            "字段比对必须真的发生（不是只把条目算进分母）"
        );
        assert_eq!(f1.fields.get("title").and_then(|f| f.f1), Some(1.0));
        assert_eq!(f1.fields.get("track_no").and_then(|f| f.f1), Some(1.0));
    }

    /// [#376 / R370-02] 同一 split 里两条都带空白 ⇒ `id_trimmed_items` 必须计 **2**。
    ///
    /// 反向鉴别力：把 `id_trimmed_items += 1` 写成 `= 1`（计数塌陷）时本用例变红
    /// （left 1 / right 2）。出厂夹具（61 张：judged 43/9、trimmed 0）永远抓不到这种塌陷，
    /// 单条夹具的用例也抓不到——必须同 split 两条都带空白。
    #[test]
    fn field_f1_counts_every_trimmed_item_in_the_same_split() {
        let id_a = train_id("cand-field-f1-space-a");
        let id_b = train_id("cand-field-f1-space-b");
        let albums = vec![
            field_probe_with_trailing_space(&id_a),
            field_probe_with_trailing_space(&id_b),
        ];
        for album in &albums {
            validate_album(album).expect("expected 按 trim 后比对，夹具必须合法");
        }

        let rep = replay(&albums);
        assert_eq!(rep.train_stats.total, 2, "两条都应落在 train");
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 2, "两条都要进字段级分母");
        assert_eq!(
            f1.id_trimmed_items, 2,
            "同一 split 两条靠 trim 对齐必须计 2，不能塌成 1"
        );
        assert_eq!(f1.id_unaligned_items, 0, "两条都对齐上了");
    }

    /// [#376 / R370-03] 空白在 **expected 指向的候选一侧**时，聚合也必须计 1。
    ///
    /// 反向鉴别力：把 `trimmed_to_align: truth_trimmed || pred_trimmed` 改成只看
    /// `pred_trimmed` 时本用例变红（left 0 / right 1）。
    #[test]
    fn field_f1_counts_trimmed_when_truth_side_release_id_has_whitespace() {
        let id = train_id("cand-field-f1-truth-space");
        // expected 指向 r-truth，但 r-truth 候选的 release_id 带尾随空格；
        // 引擎 auto 到干净的 r-pick ⇒ 只有 truth 侧带空白。
        let album: CandidateAlbum = serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,
                "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],
                "candidates":[
                  {{"release_id":"r-pick","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}},
                  {{"release_id":"r-truth ","title":"Album (Deluxe)","artist":"Artist","year":2001,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One (Live)","duration_sec":100,"track_no":1}},{{"title":"Two (Live)","duration_sec":120,"track_no":2}}]}}
                ],
                "expected":{{"decision":"auto","release_id":"r-truth"}}}}"#
        ))
        .expect("truth 侧带空白的探针夹具应可解析");
        validate_album(&album).expect("expected 按 trim 后比对，夹具必须合法");

        let rep = replay(&[album]);
        let item = &rep.items[0];
        assert_eq!(
            item.got, "auto",
            "前提：引擎必须自动采纳：{:?}",
            item.scores
        );
        assert_eq!(
            item.got_release_id.as_deref(),
            Some("r-pick"),
            "前提：引擎 auto 到的是**干净**的候选（只有 truth 侧带空白）"
        );
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 1, "truth 侧带空白仍要进字段级分母");
        assert_eq!(
            f1.id_trimmed_items, 1,
            "空白在 expected 指向的候选一侧时也必须计 1"
        );
        assert_eq!(f1.id_unaligned_items, 0, "trim 后能对齐就不是「跳过」");
    }

    /// [#387 / R380-01] 反向探针：`expected` 指向**干净**候选，引擎 auto 到**带尾随空格**
    /// 候选 —— 与 [`field_probe_with_trailing_space`] 的关键差别是 truth / pred 落在
    /// **两个不同**候选上，所以只有 pred 侧需要 trim。
    ///
    /// 为什么必须这样构造：`field_probe_with_trailing_space` 里 expected 与预测命中同一个
    /// 候选（`r-pick `），`truth_trimmed` 也会为真 ⇒ 砍掉 `|| pred_trimmed` 仍会因 truth
    /// 侧识别出空白而计 1，**pred 分支没有鉴别力**（R380-01 的根因）。
    fn field_probe_with_trailing_space_on_pred_only(id: &str) -> CandidateAlbum {
        serde_json::from_str(&format!(
            r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,
                "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],
                "candidates":[
                  {{"release_id":"r-pick ","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}},
                  {{"release_id":"r-clean","title":"Album (Deluxe)","artist":"Artist","year":2001,"track_count":2,"source_trust":0.9,
                    "tracks":[{{"title":"One (Live)","duration_sec":100,"track_no":1}},{{"title":"Two (Live)","duration_sec":120,"track_no":2}}]}}
                ],
                "expected":{{"decision":"auto","release_id":"r-clean"}}}}"#
        ))
        .expect("pred 侧带空白的探针夹具应可解析")
    }

    /// [#387 / R380-01] `trimmed_to_align` 的 **pred 侧分支**必须有覆盖。
    ///
    /// 反向鉴别力：把 `trimmed_to_align: truth_trimmed || pred_trimmed` 砍成只留
    /// `truth_trimmed` 时本用例变红（`id_trimmed_items` left 0 / right 1）。
    #[test]
    fn field_f1_counts_trimmed_when_only_pred_side_release_id_has_whitespace() {
        let id = train_id("cand-field-f1-pred-space");
        let album = field_probe_with_trailing_space_on_pred_only(&id);
        validate_album(&album).expect("expected 按 trim 后比对，夹具必须合法");

        let rep = replay(&[album]);
        let item = &rep.items[0];
        // 先把前提钉死：没有这三条，「trimmed 计 1」可能来自别的分支而不是 pred 侧。
        assert_eq!(
            item.got, "auto",
            "前提：引擎必须自动采纳：{:?}",
            item.scores
        );
        assert_eq!(
            item.got_release_id.as_deref(),
            Some("r-pick "),
            "前提：引擎 auto 到的是带尾随空格的那个候选（pred 侧带空白）"
        );
        assert_eq!(
            item.expected_release_id.as_deref(),
            Some("r-clean"),
            "前提：expected 指向的是干净候选（truth 侧不带空白）"
        );

        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 1, "pred 侧带空白仍要进字段级分母");
        assert_eq!(
            f1.id_trimmed_items, 1,
            "只有 pred 侧带空白时也必须计 1（砍掉 `|| pred_trimmed` 本用例必须变红）"
        );
        assert_eq!(f1.id_unaligned_items, 0, "trim 后能对齐就不是「跳过」");
        assert_eq!(f1.unjudged_items, 0, "expected 给了 release_id");
    }

    /// [#376 / R370-04] 出厂夹具（`tests/golden/candidates/v1`）的 `release_id` 都不带
    /// 首尾空白 ⇒ 两个新计数在 train / holdout 上必须都是 0。
    ///
    /// 把这条钉在**真实夹具**上（而不是自造探针上）：出厂夹具（61 张）判了 43/9 条字段级分母，
    /// 是「既有夹具不变量」的真实落点。
    #[test]
    fn golden_fixtures_have_no_trimmed_or_unaligned_items() {
        let rep = replay(&loaded());
        for (label, stats) in [("train", &rep.train_stats), ("holdout", &rep.holdout_stats)] {
            assert_eq!(
                stats.field_f1.id_trimmed_items, 0,
                "{label}: 出厂夹具不该有带空白的 release_id"
            );
            assert_eq!(
                stats.field_f1.id_unaligned_items, 0,
                "{label}: 正常加载路径下 expected 必然对得上候选"
            );
        }
    }

    /// 出厂夹具在文档注释里承诺的计数（#427）。
    #[derive(Debug, PartialEq, Eq)]
    struct ShippedFixtureCounts {
        fixtures: usize,
        train_judged: usize,
        holdout_judged: usize,
        trimmed: usize,
    }

    /// 从一行 doc comment 里解析出厂夹具计数。
    ///
    /// 只接受两种既有句式（短句不写 `trimmed` 时按 0）：
    /// - `N 张：judged a/b、trimmed t`
    /// - `N 张）判了 a/b 条字段级分母`
    ///
    /// 解析失败返回 `Err(原因 + 出错行原文)`，不再裸 `expect`（R432-L4/L6：裸 expect 的
    /// 消息只有格式错因，既没有行原文也没有 `#427` 指针，改注释措辞的人只会看到一次
    /// 无上下文的格式 panic）；`#427` 指针与行号由调用方
    /// [`shipped_fixture_counts_in_doc_comments_track_real_fixtures`] 拼上。
    fn parse_shipped_fixture_counts(comment: &str) -> Result<ShippedFixtureCounts, String> {
        fn digits_then_rest(text: &str) -> (&str, &str) {
            let end = text
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(text.len());
            text.split_at(end)
        }
        // 每条失败原因都带出错行原文（见上）。
        let err = |why: String| format!("{why}；出错行原文：{comment}");

        let rest = comment
            .split_once("出厂夹具（")
            .ok_or_else(|| err("注释必须含「出厂夹具（」".to_string()))?
            .1;
        let (n, rest) = rest
            .split_once(" 张")
            .ok_or_else(|| err("张数后必须紧跟「 张」".to_string()))?;
        let fixtures = n
            .trim()
            .parse()
            .map_err(|_| err(format!("张数必须是数字（{n:?}）")))?;
        let rest = rest
            .strip_prefix("：judged ")
            .or_else(|| rest.strip_prefix("）判了 "))
            .ok_or_else(|| err("「N 张」后必须跟「：judged 」或「）判了 」".to_string()))?;
        let (train, rest) = rest
            .split_once('/')
            .ok_or_else(|| err("judged 计数必须是 a/b".to_string()))?;
        let train_judged = train
            .parse()
            .map_err(|_| err(format!("train judged 必须是数字（{train:?}）")))?;
        let (holdout, rest) = digits_then_rest(rest);
        let holdout_judged = holdout
            .parse()
            .map_err(|_| err(format!("holdout judged 必须是数字（{holdout:?}）")))?;
        let trimmed = if let Some(rest) = rest.strip_prefix("、trimmed ") {
            let (trimmed, rest) = digits_then_rest(rest);
            if !rest.starts_with('）') {
                return Err(err("trimmed 计数后必须紧跟「）」".to_string()));
            }
            trimmed
                .parse()
                .map_err(|_| err(format!("trimmed 必须是数字（{trimmed:?}）")))?
        } else if rest.starts_with(" 条字段级分母") {
            0
        } else {
            return Err(err(
                "judged 计数后必须是「、trimmed N）」或「 条字段级分母」".to_string(),
            ));
        };
        Ok(ShippedFixtureCounts {
            fixtures,
            train_judged,
            holdout_judged,
            trimmed,
        })
    }

    /// [#427] 两处「出厂夹具」doc comment（加上 CI eval-gate 注释）里的张数/计数必须等于
    /// 真实夹具集的回放结果。
    ///
    /// 夹具集 37→46（batch 4 / #417）时同步过这两行，46→61（batch 5 / #425）时漏了，
    /// 于是仍写着 46 张 / judged 32/6。本用例不抄第二份数字：直接从 `load_dir` + `replay`
    /// 重算，再和注释里写的数字比对——增删夹具、判定变化、出现 trimmed 都会转红。
    ///
    /// 两阶段 + 消息分叉（R432-L4 / R432-L6，评审实测：第三条同句式注释会以裸格式 panic
    /// 掉出「实际找到 N 处」，判定回退时消息又会把人引向「改注释」）：阶段一先只按锚点
    /// 过筛数行、不解析；阶段二才逐行 parse（每条 panic 带出错行原文与 `#427` 指针）；
    /// 数字不一致时按「张数 vs judged」分叉引导，见下方 `advice`。
    ///
    /// [R440-L1 测试说明] 本用例读取的两个源文件（本文件自身、CI workflow）都通过
    /// `env!("CARGO_MANIFEST_DIR")` 相对路径在**运行时**读取，读不到就带「需在完整仓库内跑」
    /// 明确 panic；不再用 `include_str!`，否则 `cargo package` / vendored-only 构建会在
    /// 编译期被这两个文件卡死。匹配逻辑与数值断言保持不变。
    #[test]
    fn shipped_fixture_counts_in_doc_comments_track_real_fixtures() {
        let albums = loaded();
        let rep = replay(&albums);
        let train = &rep.train_stats.field_f1;
        let holdout = &rep.holdout_stats.field_f1;
        let actual = ShippedFixtureCounts {
            fixtures: albums.len(),
            train_judged: train.judged_items,
            holdout_judged: holdout.judged_items,
            trimmed: train.id_trimmed_items + holdout.id_trimmed_items,
        };

        // 阶段一（R432-L6）：只按锚点过筛、先数行——多出的同句式行必须在这里红
        // （「实际找到 N 处」），不能掉进阶段二的格式解析；命中行随消息带行号与原文。
        //
        // [R440-L1] 运行时读本文件，不再用 `include_str!("replay.rs")`：后者把测试编译
        // 绑死在仓库里的这份源码上，`cargo package` / vendored-only 构建会编译期失败。
        let self_source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/replay.rs"),
        )
        .unwrap_or_else(|e| {
            panic!(
                "不在完整仓库检出中，无法读取 src/replay.rs（#427 / R440-L1）；该守卫需在完整仓库内跑：{e}"
            )
        });
        let mut documented: Vec<(usize, &str)> = Vec::new();
        for (i, line) in self_source.lines().enumerate() {
            let Some(comment) = line.trim_start().strip_prefix("/// ") else {
                continue;
            };
            if !comment.contains("出厂夹具（") || !comment.contains(" 张") {
                continue;
            }
            documented.push((i + 1, comment));
        }
        assert_eq!(
            documented.len(),
            2,
            "两处带计数的「出厂夹具」doc comment 都必须保留；实际找到 {} 处（#427）——多出的行要么是误增的同句式注释（删掉它），要么是原有锚点措辞被改（改回「出厂夹具（」+「 张」）。命中行：{}",
            documented.len(),
            documented
                .iter()
                .map(|(n, c)| format!("replay.rs:{n} {c}"))
                .collect::<Vec<_>>()
                .join(" ｜ ")
        );

        // 阶段二：逐行解析 + 与真实值比对；消息按「张数 vs judged」分叉（R432-L6）。
        for (line_no, comment) in &documented {
            let documented_counts = parse_shipped_fixture_counts(comment).unwrap_or_else(|why| {
                panic!("解析「出厂夹具」计数注释失败（#427）：{why}（replay.rs:{line_no}）")
            });
            if documented_counts == actual {
                continue;
            }
            let advice = if documented_counts.fixtures != actual.fixtures {
                format!(
                    "张数不一致（注释 {} vs 实际 {}）⇒ 先核对夹具集增删是否预期（tests/golden/candidates/v1），确认后同步这行注释的全部数字、README 批次计数与 .github/workflows/ci.yml 的张数",
                    documented_counts.fixtures, actual.fixtures
                )
            } else if documented_counts.train_judged != actual.train_judged
                || documented_counts.holdout_judged != actual.holdout_judged
            {
                "张数一致但 judged 计数不一致 ⇒ 多半是引擎判定/回退变了（auto→review 会把条目打出字段级分母）：先查引擎判定（cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1 看失败样例，对照 README「承重信号与变异实证」核对 mt-core 改动），不要先改这行注释来消音"
                    .to_string()
            } else {
                "张数与 judged 都一致、只有 trimmed 不一致 ⇒ 夹具里出现（/消除）了带首尾空白的 release_id：先定位是哪张夹具的 id 变了（确认不是误加空白），再同步 trimmed 计数"
                    .to_string()
            };
            panic!(
                "注释里的出厂夹具计数与真实夹具集不一致（#427）：注释（replay.rs:{line_no}）{documented_counts:?} vs 实际 {actual:?}。{advice}"
            );
        }

        // [#433 / guard-pins-values-not-sites] 两处注释不仅要数值对，还必须**各守其位**：
        // 此前只比数值时，把「塌陷」那处（field_f1 计数塌陷探针的 doc comment）改成
        // 与「判了」那处（golden fixtures 不变量）完全相同的句式，数值仍全对 ⇒ 守卫全绿，
        // 但「永远抓不到这种塌陷」的反向鉴别力语义被抹掉。现在额外钉住句式/位置的一一
        // 对应：恰好一处用「：judged …、trimmed …」并带「永远抓不到这种塌陷」，恰好一处
        // 用「判了 … 条字段级分母」，且两处不在同一行；重复/互换/丢失标记都必须红。
        let collapse_marker = "永远抓不到这种塌陷";
        let hit_lines = documented
            .iter()
            .map(|(n, c)| format!("replay.rs:{n} {c}"))
            .collect::<Vec<_>>()
            .join(" ｜ ");
        let collapse_sites: Vec<&(usize, &str)> = documented
            .iter()
            .filter(|(_, c)| {
                c.contains(collapse_marker) && c.contains("：judged ") && c.contains("、trimmed ")
            })
            .collect();
        let judged_sites: Vec<&(usize, &str)> = documented
            .iter()
            .filter(|(_, c)| c.contains("判了 ") && c.contains("条字段级分母"))
            .collect();
        assert_eq!(
            (collapse_sites.len(), judged_sites.len()),
            (1, 1),
            "两处「出厂夹具」计数注释必须各守其位、句式互不相同（#433）：恰好 1 处用「：judged …、trimmed …」并带「{collapse_marker}」（field_f1 计数塌陷探针），恰好 1 处用「判了 … 条字段级分母」（golden fixtures 不变量）。把一处改成另一处的同款句式时数值仍全对、但语义被抹掉，本断言正是为此。实际：塌陷句式 {} 处 / 判了句式 {} 处。命中行：{}",
            collapse_sites.len(),
            judged_sites.len(),
            hit_lines,
        );
        assert_ne!(
            collapse_sites[0].0, judged_sites[0].0,
            "两处计数注释必须落在不同行（#433）：塌陷句式在 replay.rs:{}，判了句式在 replay.rs:{}",
            collapse_sites[0].0, judged_sites[0].0,
        );

        // [#427 / R432-L5] 第三处写死张数的地方：CI 的 eval-gate 注释（ci.yml 里同一句
        // 「tests/golden/candidates/v1，N 张」）。锚点消失与数字漂移都必须红，不能静默跳过。
        // 锚点短语 = `CI_FIXTURE_ANCHOR`，数字在锚点后的「，N 张）」里。
        const CI_FIXTURE_ANCHOR: &str = "候选级 golden（tests/golden/candidates/v1";
        // [R440-L1] 同上：运行时读 ci.yml，避免 `include_str!` 把测试编译绑死在仓库文件上。
        let ci_source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"),
        )
        .unwrap_or_else(|e| {
            panic!(
                "不在完整仓库检出中，无法读取 .github/workflows/ci.yml（#427 / R440-L1）；该守卫需在完整仓库内跑：{e}"
            )
        });
        let anchored: Vec<(usize, &str)> = ci_source
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(CI_FIXTURE_ANCHOR))
            .map(|(i, line)| (i + 1, line))
            .collect();
        assert_eq!(
            anchored.len(),
            1,
            "ci.yml 里夹具张数注释的锚点短语「{CI_FIXTURE_ANCHOR}…」必须恰好出现 1 处（#427 / R432-L5），实际找到 {} 处——锚点消失＝该注释被删/改写：把 eval-gate 步骤上方的注释恢复成「# {CI_FIXTURE_ANCHOR}，N 张）：…」句式（N 为真实夹具数），增删夹具时同步 N；若确需改措辞，必须同步改本守卫的锚点，不允许静默失去覆盖。命中行：{}",
            anchored.len(),
            anchored
                .iter()
                .map(|(n, line)| format!("ci.yml:{n} {line}"))
                .collect::<Vec<_>>()
                .join(" ｜ ")
        );
        let (ci_line_no, ci_line) = anchored[0];
        let ci_fixtures = match ci_line
            .split_once(&format!("{CI_FIXTURE_ANCHOR}，"))
            .and_then(|(_, rest)| rest.split_once(" 张）"))
            .and_then(|(n, _)| n.trim().parse::<usize>().ok())
        {
            Some(n) => n,
            None => panic!(
                "ci.yml:{ci_line_no} 的锚点行解析不出张数（#427 / R432-L5，句式应为「# {CI_FIXTURE_ANCHOR}，N 张）：…」）：{ci_line}"
            ),
        };
        assert_eq!(
            ci_fixtures, actual.fixtures,
            "ci.yml:{ci_line_no} 注释里的夹具张数与真实夹具集不一致（#427 / R432-L5）：注释 {ci_fixtures} 张 vs 实际 {} 张。修法：先确认真实张数（`cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1` 的 total，或夹具目录的 *.jsonl 数），再把这处注释的数字改成真实值；夹具增删时与 replay.rs 两处 doc comment、README 批次计数一起改，不要把真实夹具数改回注释里的旧数字来消音",
            actual.fixtures
        );
    }

    #[test]
    fn field_f1_counts_items_whose_ground_truth_release_cannot_be_located() {
        // 不经过 `load_dir` 的校验，直接喂一条 expected 指向不存在候选的专辑：
        // 模拟「有 expected.release_id 却定位不到候选」的跳过路径。
        // 这条路径在 #366 之前既不计 judged 也不计 unjudged —— 完全静默。
        let id = train_id("cand-field-f1-unaligned");
        let mut album = field_probe(&id, "r-pick");
        album.expected.release_id = Some("r-not-in-candidates".to_string());
        assert!(
            validate_album(&album).is_err(),
            "正常加载路径会拒绝这种夹具；本测试只钉住统计侧不得静默"
        );

        let rep = replay(&[album]);
        assert_eq!(rep.items[0].got, "auto", "前提：引擎必须自动采纳");
        let f1 = &rep.train_stats.field_f1;
        assert_eq!(f1.judged_items, 0, "定位不到 ground truth 不能进分母");
        assert_eq!(
            f1.unjudged_items, 0,
            "expected 给了 release_id，不是「无 ground truth」"
        );
        assert_eq!(
            f1.id_unaligned_items, 1,
            "id 对不上的跳过必须单独计数，不得静默掉出分母"
        );
        assert_eq!(f1.id_trimmed_items, 0);
    }

    #[test]
    fn gate_verdict_passes_on_clean_fixtures() {
        let rep = replay(&loaded());
        let verdict = gate_verdict(&rep);
        assert!(verdict.passed, "干净夹具必须通过: {:?}", verdict.reasons);
        assert!(verdict.reasons.is_empty());
        assert!(run_replay_gate(&fixture_dir()).is_ok());
    }

    #[test]
    fn gate_verdict_names_failing_items() {
        let mut albums = loaded();
        let victim = albums
            .iter_mut()
            .find(|a| a.id == "cand-short-cjk-shanqiu")
            .expect("短标题夹具应在");
        victim.expected.release_id = Some("mb-shanqiu-live-2013".to_string());

        let rep = replay(&albums);
        let verdict = gate_verdict(&rep);
        assert!(!verdict.passed);
        let joined = verdict.reasons.join("; ");
        assert!(joined.contains("train 失败"), "{joined}");
        assert!(joined.contains("cand-short-cjk-shanqiu"), "{joined}");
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
