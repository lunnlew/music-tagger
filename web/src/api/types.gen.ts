// 由 crates/mt-api 生成，请勿手改。
// 变更方式：改 Rust DTO 后跑 `cargo test -p mt-api`

export type TrackDto = { id: number, library_id: number, rel_path: string, title: string | null, artist: string | null, album: string | null, track_no: number | null, disc_no: number | null, year: number | null, genre: string | null, duration_sec: number, 
/**
 * 音频文件字节数（扫描时写入 `track.file_size`；没测到时为 0）。
 * 单曲页「大小」用它，别拿 rel_path 猜。
 */
file_size: number, 
/**
 * active | offline | gone
 */
status: string, tags_hash: string | null, 
/**
 * **待写盘**（ADR-0001）：库里的标签值比音频文件新、尚未落到文件。
 * 由「接受建议」置位；「写入文件」成功后清除。
 */
pending_write: boolean, 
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
cover_ver: number, 
/**
 * 刮削提案状态（pending / failed / accepted / noop / dismissed / applying）。
 * 列表行状态用它，不再用「有标题且有艺术家」猜「已匹配」。
 */
scrape_status: string | null, };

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
 * 写入时的置信度（0–1）。
 *
 * 分级自动化（L1 只补空 / L2 精度门控）按它判断能不能写。
 * **自动写入与提案派生的交互式接受（`origin=review`/`scrape-batch`）必须带**：
 * 没有置信度就无法证明精度，一律不写；从提案派生的写入以后端提案行的
 * score 为准，请求值不能抬高机器证据。
 * 只有手工编辑字段（`ConfirmSourceDto::User` 且非提案来源）不受分级约束。
 */
confidence: number | null, 
/**
 * 候选分差 top1 − top2（自动刮削时才有）。
 *
 * 置信度回答「这个候选有多像」，margin 回答「它比第二名强多少」：
 * 0.99 分但第二候选 0.98 时，覆盖已有值仍然是在赌。写盘侧用它给
 * **覆盖**再加一道闸（`MIN_OVERWRITE_MARGIN`）；缺失时不加闸，
 * 手动/导入/旧请求的行为不变。
 */
margin?: number, 
/**
 * 谁发起的这次写入（审计用）：`match` / `review` / `encoding` / `import` /
 * `batch` / `scrape` / `write-file` / `revert:<版本 id>`。
 *
 * 与 `source` 不同：`source` 回答「按什么规则写的」（手动 / 分级 / 导入），
 * `origin` 回答「从哪个动作来的」。历史页靠它显示来源徽标，
 * 缺省 / `null` = 界面上手工填字段，历史里显示「手动编辑」。
 *
 * 0. None = 界面上手工改字段（历史显示「手动编辑」）
 *
 * 不标 `#[ts(optional)]`：契约里保持 `origin?: string | null`，
 * 前端「手工编辑」的调用点会显式写 `origin: null`（确认过来源，而不是漏传），
 * 省略与 `null` 在后端是同一件事（都落成 `None`）。
 */
origin: string | null, 
/**
 * 批量写入的分组 id（「全部接受」/ 自动写入批次）；单条写入为 None。
 */
batch_id?: string, };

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

export type LyricsCandidateDto = { id: bigint, track_name: string, artist_name: string, album_name: string | null, duration: number | null, instrumental: boolean, 
/**
 * 带时间轴的歌词（LRC）；没有就是 None。
 */
synced_lyrics: string | null, 
/**
 * 纯文本歌词；没有就是 None。
 */
plain_lyrics: string | null, };

export type LyricsSearchDto = { items: Array<LyricsCandidateDto>, };

export type LyricsApplyReq = { 
/**
 * 用户选中的歌词正文（优先带时间轴）。空串会被拒绝。
 */
lyrics: string, 
/**
 * 来源标记，默认 `lrclib`。
 */
source: string | null, 
/**
 * LRCLIB 候选 id（写进 extras `LyricsSource`，便于追溯）。
 */
candidate_id: bigint | null, };

export type ScoreItemDto = { label: string, value: number, };

export type FieldEvidenceDto = { field: string, agree: number, conflict: number, };

export type ScoreDimensionDto = { 
/**
 * 维度键：`title` / `artist` / `album` / `duration` / `track` / `trust` / `year`
 */
field: string, label: string, 
/**
 * 该维度的原始相似度 0..=1
 */
score: number, 
/**
 * 配置的权重（七维合计 1.0）
 */
weight: number, 
/**
 * 实际计入总分的贡献：未知维度为 0，其余维度权重归一化
 */
contribution: number, 
/**
 * 两侧是否都有值；false 时不参与总分
 */
known: boolean, 
/**
 * 该字段的独立来源证据；没有可比来源时为空数组
 */
evidence: Array<FieldEvidenceDto>, };

export type CandidateScoreBreakdownDto = { 
/**
 * 与该候选的 `score` 一致
 */
total: number, dimensions: Array<ScoreDimensionDto>, };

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

export type ApiError = { 
/**
 * 0 成功 / 1 有失败 / 2 配置错 / 3 库离线（§30.5 语义）
 */
code: number, message: string, };

