// 由 crates/mt-api 生成，请勿手改。
// 变更方式：改 Rust DTO 后跑 `cargo test -p mt-api`

export type TrackDto = { id: number, library_id: number, rel_path: string, title: string | null, artist: string | null, album: string | null, track_no: number | null, disc_no: number | null, year: number | null, genre: string | null, duration_sec: number, 
/**
 * active | offline | gone
 */
status: string, tags_hash: string | null, 
/**
 * 最近一次记录来源的字段来自哪个源（file / musicbrainz / qq / user …）
 */
source: string | null, 
/**
 * pending | running | done | failed
 */
fp_status: string, 
/**
 * 数据目录里是否已存封面（covers/{id}.{ext}）；列表用它显示缩略图/「无封面」
 */
has_cover: boolean, 
/**
 * 封面 mtime（秒），用作图片 URL 的缓存版本号
 */
cover_ver: number, };

export type TrackPage = { items: Array<TrackDto>, total: number, offset: number, limit: number, };

export type FieldChangeDto = { 
/**
 * 如 `title` / `album_artist` / `extra:MOOD`
 */
field: string, from: string | null, to: string | null, };

export type ConfirmSourceDto = { "kind": "User" } | { "kind": "Policy", level: number, } | { "kind": "Import" };

export type PatchRequest = { track_id: number, changes: Array<FieldChangeDto>, source: ConfirmSourceDto, 
/**
 * 幂等键：重放同一请求不会重复写入
 */
request_id: string | null, 
/**
 * 自动写入时的置信度（0–1）。
 *
 * 分级自动化（L1 只补空 / L2 精度门控）按它判断能不能写。
 * **自动写入必须带上**：没有置信度就无法证明精度，自动流程一律不写。
 * 手动写入（`ConfirmSourceDto::User`）不需要——它绕过分级。
 */
confidence: number | null, };

export type WriteResultDto = { track_id: number, 
/**
 * noop | written | skipped
 */
outcome: string, version_id: number | null, fields: number, 
/**
 * 被跳过的字段与原因（被锁 / 精度不足 / 分级不允许）。
 * 不静默消失——设计 §20.6 要求跳过原因出现在报告里。
 *
 * 空时也照常序列化（不用 `skip_serializing_if`）：契约里它是必有字段，
 * 前端读 `skipped` 不用判空；ts-rs 也解析不了那个属性。
 */
skipped: Array<SkippedFieldDto>, };

export type SkippedFieldDto = { 
/**
 * 字段名（`title` / `album_artist` …）
 */
field: string, 
/**
 * 原因：`locked:<scope>`（被锁）、`policy:<level>`（分级不允许）、`low_confidence`
 */
reason: string, };

export type TrackMetaDto = { title: string | null, artist: string | null, album: string | null, duration_sec: number, track_no: number | null, year: number | null, source_trust: number, };

export type ScoreItemDto = { label: string, value: number, };

export type CandidateDto = { release_id: string, title: string, artist: string | null, year: number | null, track_count: number | null, score: number, breakdown: Array<ScoreItemDto>, tracks: Array<TrackMetaDto>, };

export type JobDto = { id: number, 
/**
 * scan | match | write | organize | import | export | fingerprint
 */
kind: string, 
/**
 * queued | running | paused | done | failed | cancelled
 */
status: string, progress: number, total: number, error: string | null, created_at: number, heartbeat_at: number, 
/**
 * 任务结果（JSON 字符串，扫描报告等）
 */
payload: string | null, 
/**
 * 当前在做什么（人话）：进度是数字，这条是消息
 */
message: string | null, };

export type SseEvent = { "type": "JobProgress", "data": { job_id: number, progress: number, total: number, message: string | null, } } | { "type": "JobDone", "data": { job_id: number, ok: boolean, error: string | null, } } | { "type": "ReviewAdded", "data": { count: number, } };

export type ReviewItemDto = { id: number, track_id: number, 
/**
 * low_score | ambiguous | conflict | encoding | external
 */
kind: string, reason: string | null, expected_loss: number, state: string, };

export type ReviewListDto = { items: Array<ReviewItemDto>, 
/**
 * 尚未处理的评审项总数
 */
open: number, 
/**
 * 噪声预算（5% 与 200 的较小者，下限 10）
 */
budget: number, 
/**
 * open > budget 时自动暂停自动化，需要人工清队列
 */
over_budget: boolean, };

export type ApiError = { 
/**
 * 0 成功 / 1 有失败 / 2 配置错 / 3 库离线（§30.5 语义）
 */
code: number, message: string, };

