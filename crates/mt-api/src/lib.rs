//! mt-api: 前后端唯一契约（spec/SPEC-m-api.md / T26）。
//!
//! 规则：
//! - DTO 独立于领域对象，不透出 DB 类型。
//! - TypeScript 类型由 ts-rs 生成，生成物进仓库，CI 校验无 diff。
//! - 写接口只收 `PatchRequest`（含来源），服务端据此构造 ConfirmedPatch。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 曲库列表行。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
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
    /// active | offline | gone
    pub status: String,
    pub tags_hash: Option<String>,
    /// pending | running | done | failed
    pub fp_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct TrackPage {
    pub items: Vec<TrackDto>,
    pub total: i32,
    pub offset: i32,
    pub limit: i32,
}

/// 字段变更（与 mt_core::FieldChange 对应，但用字符串键以保证契约稳定）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct FieldChangeDto {
    /// 如 `title` / `album_artist` / `extra:MOOD`
    pub field: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// 决策来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
#[serde(tag = "kind")]
pub enum ConfirmSourceDto {
    User,
    Policy { level: u8 },
    Import,
}

/// 写请求：没有「直接改字段」的旁路（I10）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct PatchRequest {
    pub track_id: i32,
    pub changes: Vec<FieldChangeDto>,
    pub source: ConfirmSourceDto,
    /// 幂等键：重放同一请求不会重复写入
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct WriteResultDto {
    pub track_id: i32,
    /// noop | written
    pub outcome: String,
    pub version_id: Option<i32>,
    pub fields: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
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
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct ScoreItemDto {
    pub label: String,
    pub value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct CandidateDto {
    pub source: Option<String>,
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
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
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
}

/// SSE 事件（进度流）。
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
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
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
pub struct ReviewItemDto {
    pub id: i32,
    pub track_id: i32,
    /// low_score | ambiguous | conflict | encoding | external
    pub kind: String,
    pub reason: Option<String>,
    pub expected_loss: f64,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../web/src/api/types.gen.ts")]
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
        for (name, decl) in [
            ("TrackDto", TrackDto::decl()),
            ("TrackPage", TrackPage::decl()),
            ("FieldChangeDto", FieldChangeDto::decl()),
            ("ConfirmSourceDto", ConfirmSourceDto::decl()),
            ("PatchRequest", PatchRequest::decl()),
            ("WriteResultDto", WriteResultDto::decl()),
            ("TrackMetaDto", TrackMetaDto::decl()),
            ("ScoreItemDto", ScoreItemDto::decl()),
            ("CandidateDto", CandidateDto::decl()),
            ("JobDto", JobDto::decl()),
            ("SseEvent", SseEvent::decl()),
            ("ReviewItemDto", ReviewItemDto::decl()),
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