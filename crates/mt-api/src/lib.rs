//! mt-api: 前后端唯一契约（spec/SPEC-m-api.md / T26）。
//!
//! 规则：
//! - DTO 独立于领域对象，不透出 DB 类型。
//! - TypeScript 类型由 ts-rs 生成，生成物进仓库，CI 校验无 diff。
//! - 写接口只收 `PatchRequest`（含来源），服务端据此构造 ConfirmedPatch。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 曲库列表行。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct TrackDto {
    pub id: i32,
    pub library_id: i32,
    pub rel_path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_no: Option<i32>,
    pub disc_no: Option<i32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub duration_sec: u32,
    /// 音频文件字节数（扫描时写入 `track.file_size`；没测到时为 0）。
    /// 单曲页「大小」用它，别拿 rel_path 猜。
    #[serde(default)]
    #[ts(type = "number")]
    pub file_size: i64,
    /// active | offline | gone
    pub status: String,
    pub tags_hash: Option<String>,
    /// **待写盘**（ADR-0001）：库里的标签值比音频文件新、尚未落到文件。
    /// 由「接受建议」置位；「写入文件」成功后清除。
    #[serde(default)]
    pub pending_write: bool,
    /// 最近一次记录来源的字段来自哪个源（file / musicbrainz / qq / user …）
    #[serde(default)]
    pub source: Option<String>,
    /// pending | running | done | failed
    pub fp_status: String,
    /// 数据目录里是否已存封面（covers/{id}.{ext}）；列表用它显示缩略图/「无封面」
    #[serde(default)]
    pub has_cover: bool,
    /// 封面 mtime（秒），用作图片 URL 的缓存版本号
    #[serde(default)]
    pub cover_ver: u32,
    /// 刮削提案状态（pending / failed / accepted / noop / dismissed / applying）。
    /// 列表行状态用它，不再用「有标题且有艺术家」猜「已匹配」。
    #[serde(default)]
    pub scrape_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct TrackPage {
    pub items: Vec<TrackDto>,
    pub total: i32,
    pub offset: i32,
    pub limit: i32,
}

/// 字段变更（与 mt_core::FieldChange 对应，但用字符串键以保证契约稳定）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FieldChangeDto {
    /// 如 `title` / `album_artist` / `extra:MOOD`
    pub field: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// 决策来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind")]
pub enum ConfirmSourceDto {
    User,
    Policy { level: u8 },
    Import,
}

/// 写请求：没有「直接改字段」的旁路（I10）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PatchRequest {
    pub track_id: i32,
    pub changes: Vec<FieldChangeDto>,
    pub source: ConfirmSourceDto,
    /// 幂等键：重放同一请求不会重复写入
    pub request_id: Option<String>,
    /// 写入时的置信度（0–1）。
    ///
    /// 分级自动化（L1 只补空 / L2 精度门控）按它判断能不能写。
    /// **自动写入与提案派生的交互式接受（`origin=review`/`scrape-batch`）必须带**：
    /// 没有置信度就无法证明精度，一律不写；从提案派生的写入以后端提案行的
    /// score 为准，请求值不能抬高机器证据。
    /// 只有手工编辑字段（`ConfirmSourceDto::User` 且非提案来源）不受分级约束。
    #[serde(default)]
    pub confidence: Option<f32>,
    /// 候选分差 top1 − top2（自动刮削时才有）。
    ///
    /// 置信度回答「这个候选有多像」，margin 回答「它比第二名强多少」：
    /// 0.99 分但第二候选 0.98 时，覆盖已有值仍然是在赌。写盘侧用它给
    /// **覆盖**再加一道闸（`MIN_OVERWRITE_MARGIN`）；缺失时不加闸，
    /// 手动/导入/旧请求的行为不变。
    #[serde(default)]
    #[ts(optional)]
    pub margin: Option<f64>,
    /// 谁发起的这次写入（审计用）：`match` / `review` / `encoding` / `import` /
    /// `batch` / `scrape` / `write-file` / `revert:<版本 id>`。
    ///
    /// 与 `source` 不同：`source` 回答「按什么规则写的」（手动 / 分级 / 导入），
    /// `origin` 回答「从哪个动作来的」。历史页靠它显示来源徽标，
    /// 缺省 / `null` = 界面上手工填字段，历史里显示「手动编辑」。
    ///
    /// 0. None = 界面上手工改字段（历史显示「手动编辑」）
    ///
    /// 不标 `#[ts(optional)]`：契约里保持 `origin?: string | null`，
    /// 前端「手工编辑」的调用点会显式写 `origin: null`（确认过来源，而不是漏传），
    /// 省略与 `null` 在后端是同一件事（都落成 `None`）。
    #[serde(default)]
    pub origin: Option<String>,
    /// 批量写入的分组 id（「全部接受」/ 自动写入批次）；单条写入为 None。
    #[serde(default)]
    #[ts(optional)]
    pub batch_id: Option<String>,
}

/// 在线歌词候选（LRCLIB；#1029）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct LyricsCandidateDto {
    pub id: i64,
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration: Option<f64>,
    pub instrumental: bool,
    /// 带时间轴的歌词（LRC）；没有就是 None。
    pub synced_lyrics: Option<String>,
    /// 纯文本歌词；没有就是 None。
    pub plain_lyrics: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct LyricsSearchDto {
    pub items: Vec<LyricsCandidateDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct LyricsApplyReq {
    /// 用户选中的歌词正文（优先带时间轴）。空串会被拒绝。
    pub lyrics: String,
    /// 来源标记，默认 `lrclib`。
    #[serde(default)]
    pub source: Option<String>,
    /// LRCLIB 候选 id（写进 extras `LyricsSource`，便于追溯）。
    #[serde(default)]
    pub candidate_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct WriteResultDto {
    pub track_id: i32,
    /// noop | written | skipped
    pub outcome: String,
    pub version_id: Option<i32>,
    pub fields: u32,
    /// 被跳过的字段与原因（被锁 / 精度不足 / 分级不允许）。
    /// 不静默消失——设计 §20.6 要求跳过原因出现在报告里。
    ///
    /// 空时也照常序列化（不用 `skip_serializing_if`）：契约里它是必有字段，
    /// 前端读 `skipped` 不用判空；ts-rs 也解析不了那个属性。
    #[serde(default)]
    pub skipped: Vec<SkippedFieldDto>,
}

/// 一个被跳过的字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SkippedFieldDto {
    /// 字段名（`title` / `album_artist` …）
    pub field: String,
    /// 原因：`locked:<scope>`（被锁）、`policy:<level>`（分级不允许）、`low_confidence`
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct TrackMetaDto {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_sec: u32,
    pub track_no: Option<i32>,
    pub year: Option<i32>,
    pub source_trust: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ScoreItemDto {
    pub label: String,
    pub value: f32,
}

/// 一个字段的独立来源证据（一致 / 冲突票数，issue #7）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FieldEvidenceDto {
    pub field: String,
    pub agree: u32,
    pub conflict: u32,
}

/// 一个候选某个维度的打分构成：相似度、权重、实际贡献与来源证据。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ScoreDimensionDto {
    /// 维度键：`title` / `artist` / `album` / `duration` / `track` / `trust` / `year`
    pub field: String,
    pub label: String,
    /// 该维度的原始相似度 0..=1
    pub score: f32,
    /// 配置的权重（七维合计 1.0）
    pub weight: f32,
    /// 实际计入总分的贡献：未知维度为 0，其余维度权重归一化
    pub contribution: f32,
    /// 两侧是否都有值；false 时不参与总分
    pub known: bool,
    /// 该字段的独立来源证据；没有可比来源时为空数组
    pub evidence: Vec<FieldEvidenceDto>,
}

/// 一个候选的分字段打分构成。没有构成（如指纹置信度）时接口给 null，不编造。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct CandidateScoreBreakdownDto {
    /// 与该候选的 `score` 一致
    pub total: f32,
    pub dimensions: Vec<ScoreDimensionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct CandidateDto {
    pub release_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    pub score: f32,
    pub breakdown: Vec<ScoreItemDto>,
    pub tracks: Vec<TrackMetaDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct JobDto {
    pub id: i32,
    /// scan | match | write | organize | import | export | fingerprint
    pub kind: String,
    /// queued | running | paused | done | failed | cancelled
    pub status: String,
    pub progress: i32,
    pub total: i32,
    pub error: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub heartbeat_at: Option<i64>,
    /// 任务结果（JSON 字符串，扫描报告等）
    #[serde(default)]
    pub payload: Option<String>,
    /// 当前在做什么（人话）：进度是数字，这条是消息
    #[serde(default)]
    pub message: Option<String>,
}

/// SSE 事件（进度流）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "data")]
pub enum SseEvent {
    JobProgress {
        job_id: i32,
        progress: i32,
        total: i32,
        message: Option<String>,
    },
    JobDone {
        job_id: i32,
        ok: bool,
        error: Option<String>,
    },
    ReviewAdded {
        count: i32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ApiError {
    /// 0 成功 / 1 有失败 / 2 配置错 / 3 库离线（§30.5 语义）
    pub code: u32,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ts_rs::TS;

    /// 生成 TS 契约；文件内容必须与仓库一致（CI 用 git diff 把关）。
    #[test]
    fn export_ts_bindings() {
        let mut out = String::from(
            "// 由 crates/mt-api 生成，请勿手改。\n// 变更方式：改 Rust DTO 后跑 `cargo test -p mt-api`\n\n",
        );
        for (_name, decl) in [
            ("TrackDto", TrackDto::decl()),
            ("TrackPage", TrackPage::decl()),
            ("FieldChangeDto", FieldChangeDto::decl()),
            ("ConfirmSourceDto", ConfirmSourceDto::decl()),
            ("PatchRequest", PatchRequest::decl()),
            ("WriteResultDto", WriteResultDto::decl()),
            ("SkippedFieldDto", SkippedFieldDto::decl()),
            ("TrackMetaDto", TrackMetaDto::decl()),
            ("LyricsCandidateDto", LyricsCandidateDto::decl()),
            ("LyricsSearchDto", LyricsSearchDto::decl()),
            ("LyricsApplyReq", LyricsApplyReq::decl()),
            ("ScoreItemDto", ScoreItemDto::decl()),
            ("FieldEvidenceDto", FieldEvidenceDto::decl()),
            ("ScoreDimensionDto", ScoreDimensionDto::decl()),
            (
                "CandidateScoreBreakdownDto",
                CandidateScoreBreakdownDto::decl(),
            ),
            ("CandidateDto", CandidateDto::decl()),
            ("JobDto", JobDto::decl()),
            ("SseEvent", SseEvent::decl()),
            ("ApiError", ApiError::decl()),
        ] {
            out.push_str(&format!("export {};\n\n", decl.trim_end_matches(';')));
        }
        let dir = std::path::Path::new("..")
            .join("..")
            .join("web")
            .join("src")
            .join("api");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("types.gen.ts"), out).unwrap();
    }
}
