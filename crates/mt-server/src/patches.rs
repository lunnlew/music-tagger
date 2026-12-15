//! 写入链路（唯一写入口）：接受建议 → 只写数据库；写入文件 → 刷库值进音频文件。
//!
//! ADR-0001 把原来「接受即写文件」的一条路径拆成两条：
//!
//! - `accept_proposal`（**接受建议**，GLOSSARY）：只更新 `tag` 表 + 落一条
//!   **标签级**历史版本（`tag_version.snapshot` 为 NULL）+ 置**待写盘**位
//!   （`tag.pending_write = 1`）。**绝不碰音频文件。**
//! - `write_tags_to_file`（**写入文件**）：把数据库的标签真值刷进音频文件
//!   （复用 mt-tagger 的原子替换 + 快照），成功后回读同步 `tag` 表 + 落
//!   **文件级**历史版本（snapshot 非空）+ 清待写盘位。
//!
//! 铁律：
//! - 两条路径都要过写入闸门，但口径不同：「接受建议」走 `write_admission`
//!   （锁 / 分级 / 置信度，Q19）；「写入文件」是**批量刷盘**，按 Q14/ADR-0002 的
//!   批量口径走 `write_file_locks`（业务锁生效，被锁的曲目/字段跳过并回报原因）；
//! - 每次写盘成功必落一条 tag_version（I6）；回退也产生新版本（I8）；
//! - request_id 幂等重放返回同一结果；
//! - 写文件时文件不存在返回 404 语义，不创建空文件。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use mt_api::{ConfirmSourceDto, PatchRequest, WriteResultDto};
use mt_core::{CommitId, ConfirmedPatch, Field, FieldChange, TagPatch, TrackId};

#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    #[error("数据库: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("标签读写: {0}")]
    Tagger(String),
    #[error("曲目不存在")]
    TrackNotFound,
    #[error("文件不存在或库根未注册")]
    FileMissing,
    #[error("未知字段: {0}")]
    BadField(String),
    /// 字段值不合法（如曲序给了 "three"）：只写库路径在 apply 补丁时发现。
    #[error("字段 {0} 的值不合法: {1}")]
    BadValue(String, String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("版本链: {0}")]
    Repo(#[from] mt_db::RepoError),
}

pub fn parse_field(name: &str) -> Option<Field> {
    // 映射只有一份：mt-core 的 Field::from_key。
    // 之前这里手写了一遍，与别处迟早对不上。
    Field::from_key(name)
}

/// `scrape_proposal` 的处置状态（**实际存在的**取值集合）。
///
/// 以前各处的过滤写的是 `'applied'`——那个状态在新语义下**不可达**
/// （「写入文件」那条路径还没把它标出来），过滤条件因此静默失准。
/// 各状态的含义：
/// - `pending`：有建议，等用户复核；
/// - `applying`：自动流程/批量接受正在处理；
/// - `accepted`：已接受（值已写进库，等「写入文件」落盘；ADR-0001）；
/// - `dismissed`：已忽略（用户驳回）；
/// - `noop`：刮过但没有可写差异；
/// - `failed`：刮削失败（还会重试，不算已处理）。
pub const PROPOSAL_STATUSES: &[&str] = &[
    "pending",
    "applying",
    "accepted",
    "dismissed",
    "noop",
    "failed",
];

/// 「已处理」的状态子集：有建议或已写入的都算处理过。
///
/// `failed` 不算——它还要重试，曲目仍属于「没匹配上」。
pub const PROPOSAL_STATUS_HANDLED: &[&str] =
    &["pending", "applying", "accepted", "dismissed", "noop"];

/// 把状态集合拼成 SQL 的 `IN (...)` 字面量。
///
/// 状态全是上面的常量，拼出来没有注入风险；这样各处的过滤条件
/// 只能有一份来源，不会再出现「某处还写着不可达的 applied」。
pub fn proposal_status_in(statuses: &[&str]) -> String {
    statuses
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 「从未匹配」判据（**单一来源**）：没有处置记录，也没有 AcoustID 命中。
///
/// `alias` 是 `track` 表的别名（调用方传 `t`）。带这个词的接口有两处：
/// 侧栏计数（`routes/library.rs`）与列表筛选（`routes/tracks.rs`）——
/// 以前各写一份，列表那份还指着已废弃的 `preference 'scrape.prop.*'`
/// （全仓无写入方），于是「徽标 0 条、点进去有行」（#1001）。
///
/// `failed` 不算已处理（还要重试），口径由 `PROPOSAL_STATUS_HANDLED` 定。
pub(crate) fn never_matched_sql(alias: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = {alias}.id \
         AND sp.status IN ({})) \
         AND NOT EXISTS (SELECT 1 FROM acoustid_cache c WHERE c.track_id = {alias}.id \
         AND c.status = 'hit')",
        proposal_status_in(PROPOSAL_STATUS_HANDLED)
    )
}

fn source_of(s: &ConfirmSourceDto) -> (mt_core::ConfirmSource, &'static str) {
    match s {
        ConfirmSourceDto::User => (mt_core::ConfirmSource::User, "user"),
        ConfirmSourceDto::Policy { level } => {
            (mt_core::ConfirmSource::Policy { level: *level }, "policy")
        }
        ConfirmSourceDto::Import => (mt_core::ConfirmSource::Import, "import"),
    }
}

fn pref_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![key],
        |r| r.get(0),
    )
    .ok()
}

fn pref_set(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![key, value],
    )?;
    Ok(())
}

/// 曲目文件的绝对路径。**不碰文件系统**——只有数据库查询和字符串拼接。
///
/// 这条约束是硬性的：调用方大多握着全局 `db` 锁（`st.db.lock()`），一旦这里做
/// `Path::exists()`，库根在网络盘上、盘离线时单首就阻塞 60~70 秒，那把锁是所有
/// 写接口共用的，整台服务随之失去响应（2026-12-11 线上实测：曲目页每打开一首都会
/// 走这条路径问候「内嵌封面」，点两下「下一首」之后连 `/api/libraries` 都超时，
/// 界面退化成「第 — / — 首」+ 按钮点不动）。
///
/// 口径：`root_id` 有值就用那个根；没有就用该库**第一个**活跃根（与旧兜底的
/// 「都不存在时退回第一个根」一致）；再没有才用 `music_dir`。
/// 历史行的 `root_id` 由后台 worker 回填（`routes::infra::backfill_track_roots`）；
/// 「到底哪个根上真的有这个文件」这种需要探测的判断只允许出现在那种后台 worker 里。
pub(crate) fn resolve_path(
    conn: &Connection,
    track_id: i64,
    music_dir: Option<&Path>,
) -> Option<PathBuf> {
    let (library_id, root_id, rel): (i64, Option<i64>, String) = conn
        .query_row(
            "SELECT library_id, root_id, rel_path FROM track WHERE id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    // 曲目属于哪个根，就按哪个根拼（多根库只取第一个根会让非首根的曲目
    // 全部读到错误路径：封面/补标签/指纹/写盘都报「找不到文件」）。
    if let Some(rid) = root_id
        && let Ok(path) = conn.query_row(
            "SELECT path FROM library_root WHERE id=?1 AND is_active=1",
            params![rid],
            |r| r.get::<_, String>(0),
        )
    {
        return Some(PathBuf::from(path).join(&rel));
    }
    // 兼容旧数据（root_id 为空）：按 id 顺序取第一个活跃根，**不探测存在性**。
    if let Ok(path) = conn.query_row(
        "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
        params![library_id],
        |r| r.get::<_, String>(0),
    ) {
        return Some(PathBuf::from(path).join(&rel));
    }
    // 库根优先；其次服务启动参数里的 music_dir
    music_dir.map(|d| d.join(&rel))
}

/// 写入准入的判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// 允许写入这些字段
    Allow,
    /// 全部跳过，原因如 `locked:library`
    Blocked(String),
}

/// 当前生效的自动化等级（全局 `automation_level` 或曲目所属库的显式设置，
/// 每库优先），不含请求封顶。批量接受路径用它声明 `Policy`，避免固定 L1
/// 把用户在设置里选的 L2/L3 压回「只补空」（#47）。
pub fn requested_automation_level(conn: &Connection, track_id: i64) -> u8 {
    let per_lib: Option<u8> = conn
        .query_row(
            "SELECT library_id FROM track WHERE id=?1",
            params![track_id],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .and_then(|library_id| crate::libraries::level_of(conn, library_id))
        .and_then(|v| crate::libraries::level_value(&v));
    let global: u8 = pref_get(conn, "automation_level")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    per_lib.unwrap_or(global).min(3)
}

/// 批量接受（`api_scrape_apply_all`）构造 `PatchRequest` 的**唯一 seam**。
///
/// #47 之前调用点写死 `Policy { level: 1 }`，把用户在设置里选的 L2/L3 压回
/// 「只补空」；#193 的自证型测试只把算出来的级别再喂回 `effective_automation_level`，
/// 调用点回退到硬编码也发现不了。把这个构造函数放在写入链一侧，让批量路径与测试
/// 都只能从这里取级别：请求里的 `source` 就是「当前生效配置」，不再有第二份口径。
/// 本函数只读数据库、不写任何东西，也没有行为变更。
pub(crate) fn batch_accept_patch_request(
    conn: &Connection,
    track_id: i64,
    changes: Vec<mt_api::FieldChangeDto>,
    score: f64,
    margin: Option<f64>,
) -> mt_api::PatchRequest {
    mt_api::PatchRequest {
        track_id: track_id as i32,
        changes,
        source: mt_api::ConfirmSourceDto::Policy {
            level: requested_automation_level(conn, track_id),
        },
        request_id: Some(format!("scrape-all-{track_id}")),
        confidence: Some(score as f32),
        margin,
        // 批量自动接受：调用方还会显式传 `scrape`，这里留空不抢它的位置。
        origin: None,
        batch_id: None,
    }
}

/// 带批次 id 的批量接受请求（「全部接受」任务用；单条/自动写入不分组）。
pub(crate) fn batch_accept_patch_request_with_batch(
    conn: &Connection,
    track_id: i64,
    changes: Vec<mt_api::FieldChangeDto>,
    score: f64,
    margin: Option<f64>,
    batch_id: String,
) -> mt_api::PatchRequest {
    let mut req = batch_accept_patch_request(conn, track_id, changes, score, margin);
    req.batch_id = Some(batch_id);
    req
}

/// 生效的自动化等级：请求声明的等级与**当前库设置的等级**取小。
///
/// 等级来源优先级：曲目所属库显式设置的级别 > 全局 `automation_level`。
/// 以前只读全局值，于是「每库自动化级别」被写入并回显、却**从不参与判定**——
/// 用户在这个库设了 L0（只建议），实际照写。
///
/// 全局与每库都只能让自动化更保守，不能更激进：请求声明的等级永远封顶。
fn effective_automation_level(
    conn: &Connection,
    source: &mt_api::ConfirmSourceDto,
    track_id: i64,
) -> crate::policy::Level {
    let requested = match source {
        mt_api::ConfirmSourceDto::Policy { level } => *level,
        _ => 1,
    };
    let base = requested_automation_level(conn, track_id);
    let eff = requested.min(base).min(3);
    match eff {
        0 => crate::policy::Level::L0,
        1 => crate::policy::Level::L1,
        2 => crate::policy::Level::L2,
        _ => crate::policy::Level::L3,
    }
}

/// 写入准入检查的上下文（ADR-0002 的 effect 判定需要知道动作与目标字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteCheck<'a> {
    pub op: crate::locks::Op,
    /// 字段级锁只对同名字段生效；整首级判定传 None。
    pub field: Option<&'a str>,
    /// 目标是已有非空值（nooverwrite 只拦这种覆盖）。
    pub overwrite: bool,
}

impl Default for WriteCheck<'_> {
    fn default() -> Self {
        Self {
            op: crate::locks::Op::WriteField,
            field: None,
            overwrite: false,
        }
    }
}

/// 写入准入闸门（SPEC-write-guard / ADR-0002）。
///
/// 语义：
/// - **锁**按 (kind, effect, scope) 判定：业务锁只挡自动来源的字段写入，
///   engine/selfprotect 挡一切；移动/侧车锁对手动也生效（Q14 只豁免字段编辑）；
/// - 锁命中就整首跳过，回报 `locked:<scope>`；
/// - **分级**只对 Policy 来源生效：L0 不写，精度不够转建议；
/// - 自动写入必须带 `confidence`。带不了就证明不了精度，保守起见不写。
pub fn write_admission(
    conn: &Connection,
    track_id: i64,
    source: &mt_api::ConfirmSourceDto,
    confidence: Option<f32>,
    effective_level: crate::policy::Level,
) -> Admission {
    write_admission_for(
        conn,
        track_id,
        source,
        confidence,
        effective_level,
        WriteCheck::default(),
    )
}

/// 带动作上下文的准入判定；两条写入路径与整理归档都走这里。
pub fn write_admission_for(
    conn: &Connection,
    track_id: i64,
    source: &mt_api::ConfirmSourceDto,
    confidence: Option<f32>,
    effective_level: crate::policy::Level,
    check: WriteCheck<'_>,
) -> Admission {
    // 手动只有「用户显式编辑字段」这一种；Import 与 Policy 同属自动来源。
    let manual = matches!(source, mt_api::ConfirmSourceDto::User);
    if let Some(library_id) = conn
        .query_row(
            "SELECT library_id FROM track WHERE id=?1",
            params![track_id],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        && let Ok(reason) = crate::locks::blocked_for_track(
            conn,
            track_id,
            library_id,
            manual,
            check.op,
            check.field,
            check.overwrite,
        )
        && let Some(reason) = reason
    {
        return Admission::Blocked(reason);
    }

    if !matches!(source, mt_api::ConfirmSourceDto::Policy { .. }) {
        return Admission::Allow;
    }

    // 分级：L0 只读不写
    if effective_level == crate::policy::Level::L0 {
        return Admission::Blocked("policy:L0".to_string());
    }

    // 自动写入必须声明置信度
    if confidence.is_none() {
        return Admission::Blocked("no_confidence".to_string());
    }

    Admission::Allow
}

/// 目标字段当前是否为空（L1 只补空字段）。
fn field_is_empty(field: &mt_core::Field, tags: &mt_core::TagSet) -> bool {
    use mt_core::Field;
    match field {
        Field::Title => tags.title.is_none(),
        Field::Artist => tags.artist.is_none(),
        Field::AlbumArtist => tags.album_artist.is_none(),
        Field::Album => tags.album.is_none(),
        Field::TrackNo => tags.track_no.is_none(),
        Field::DiscNo => tags.disc_no.is_none(),
        Field::Year => tags.year.is_none(),
        Field::Genre => tags.genre.is_none(),
        Field::Composer => tags.composer.is_none(),
        Field::Lyricist => tags.lyricist.is_none(),
        Field::Comment => tags.comment.is_none(),
        Field::Lyrics => tags.lyrics.is_none(),
        Field::Extra(key) => tags.extras.get(key).is_none_or(|v| v.trim().is_empty()),
    }
}

/// 曲目的文件类型标签（与抽检落库同一份映射：`flac` / `mp3` / `other`）。
///
/// 写盘准入的分档熔断与抽检落库必须用同一份映射，否则「统计按 flac 记、
/// 闸门按 wav 查」会让按档熔断永远不生效。
fn track_file_type(conn: &Connection, track_id: i64) -> String {
    let rel: String = conn
        .query_row(
            "SELECT rel_path FROM track WHERE id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let ext = std::path::Path::new(&rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "flac" => "flac",
        "mp3" => "mp3",
        _ => "other",
    }
    .to_string()
}

/// 自动写入的**总门槛**：分级阈值之外再加一道。
///
/// 以前只有分级里的固定阈值，把 L3 调松就等于放宽了所有级别。
/// 现在可以在设置里单独调这条底线（policy.min_confidence，默认 0.90）。
pub fn confidence_floor() -> f32 {
    crate::config::cached("policy.min_confidence")
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| (0.0..=1.0).contains(v))
        .unwrap_or(0.90)
}

/// 覆盖已有值所需的最小候选分差（top1 − top2）。
///
/// 只对**覆盖**生效：填空白字段没有可毁的旧值，分差再小也值得填（错了还能回退，
/// 代价只是复核一次）。覆盖不同——置信度 0.99 但第二候选 0.98 时写下去，
/// 就是把一个可能正确的值换成五五开的值。
///
/// `margin` 缺失（手动 / 导入 / 旧请求）时**不加这道闸**：没有分差信息不等于分差为 0，
/// 用 0 去判会把所有旧路径静默降级成「只建议」。
pub const MIN_OVERWRITE_MARGIN: f64 = 0.10;

/// 提案 payload 里的「逐字段证据」（#7 AC2）。
///
/// 识别侧在生成提案时就算出了七维 known 掩码与逐字段相似度
/// （`routes::scrape` 的 `to_payload`），随提案落在 `scrape_proposal.payload`。
/// 决策快照把它们**原样**搬进来，半年后仍能回答「当时标题那一维有多像、
/// 哪几维根本没有可比信息」。
///
/// 旧 payload 没有这两个键 → 返回 `null`（不是全 `false` / 全 `0`）：
/// 「没有信号」与「这一维完全不像」是两件事，补 0 等于伪造证据。
///
/// 候选分差 `margin` 也出自**同一份 payload**（#9 AC3 / #715 第 3 条）：同一次写入的
/// 证据必须同源。`review` 路径的 patch 由前端拼装，**不带 margin**，只从 request 取
/// 会让快照里的 margin 恒为 `null`，而 known / field_confidence 却有值——
/// 同一份审计记录一半取自 payload、一半取自 request，事后没法判断哪个才是当时的证据。
fn proposal_field_evidence(
    conn: &Connection,
    track_id: i32,
) -> (serde_json::Value, serde_json::Value) {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();
    let Some(v) = payload.and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok()) else {
        return (serde_json::Value::Null, serde_json::Value::Null);
    };
    let pick = |key: &str| v.get(key).cloned().unwrap_or(serde_json::Value::Null);
    (pick("known"), pick("field_confidence"))
}

/// 提案 payload 里的候选分差（top1 − top2），`None` = 没有分差信息。
///
/// 与 `known` / `field_confidence` 是同一份 payload 的同一份证据。**只有在确认这次
/// 写入是从提案派生时才可以调用它**（#781：手工编辑 / `match` 写入调用它就会把库里
/// 残存的提案分差写成自己的审计证据，用户可见的 `/api/tracks/:id/versions` 会因此
/// 从 `null` 变成别人的 `0.12`）。
fn proposal_margin(conn: &Connection, track_id: i32) -> Option<f64> {
    let payload: String = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&payload).ok()?;
    // 旧 payload 没有 margin（或写成 null）⇒ `None`，不假装是 0（与 `known` 同一口径）。
    v.get("margin").and_then(|m| m.as_f64())
}

/// 提案 payload 里的「不确定」标记（top1−top2 < MIN_MARGIN）。
///
/// 与 `margin` / `known` / `field_confidence` 是同一份 payload 的同一份证据。
/// 旧 payload 没有这个键 ⇒ `false`（保持旧行为，不凭空把老建议全部拦下）。
fn proposal_ambiguous(conn: &Connection, track_id: i32) -> bool {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();
    payload
        .and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok())
        .and_then(|v| v.get("ambiguous").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// 哪些写入来源「从提案派生」——只有它们才带提案里的逐字段证据（#7 AC2 / #9 AC1）。
///
/// 手工编辑（origin=None）没有建议可依据；`match` 之类写在匹配候选上，
/// 把别人的提案证据记进快照 / 拿别人的分数做闸门都等于伪造审计。
const EVIDENCE_ORIGINS: [&str; 3] = ["scrape", "review", "scrape-batch"];

/// 提案的七个维度里，哪一个对应可写的标签字段。
///
/// `duration` / `trust` 不是可写字段；`album_artist` / `genre` 等不在提案维度里
/// ⇒ 返回 `None`，调用方退回整体置信度（**没有分数 ≠ 分数为 0**）。
fn proposal_score_key(field: &str) -> Option<&'static str> {
    Some(match field {
        "title" => "title",
        "artist" => "artist",
        "album" => "album",
        // 提案里这一维叫 `track`，字段键叫 `track_no`（见 `mt_core::Field::key`）。
        "track_no" => "track",
        "year" => "year",
        _ => return None,
    })
}

/// #9 AC1「L2/L3 覆盖按字段置信度」：整体分够，不代表**这一维**够像。
///
/// 覆盖是减法。整首 0.97 但「专辑」这一维只有 0.62 时写下去，换来的是一个
/// 五五开的专辑名——比不写更糟；而现有闸门只看整体 `confidence`，于是这种
/// 覆盖一路放行。识别侧本来就算过逐维相似度（随提案落在 `payload.field_confidence`），
/// 这里把它接进覆盖判定。
///
/// 四条边界，缺一条都会把好路径一起打死：
/// - 只拦**覆盖**：填空白字段没有可毁的旧值，这一维多不像都值得填。
/// - 只拦**有分数**的字段：老提案没有 `field_confidence` ⇒ 不加闸（没有信号不是 0 分）。
/// - 冲突字段让位：`policy:conflict_pending` 比「这一维不够像」更根本，
///   先让人裁决哪个源对，而不是让他去调分数。
/// - **只处理已经放行的覆盖**（#727 R5）：调用方必须先跑分级/总门槛/按档降级，
///   再拿它的 `kept` 进这里。逐维闸是「放行之后再问一句像不像」，不是第一道闸；
///   反过来排，L1 的覆盖会被记成「这一维不够像」，用户去调分数，而真正该做的是提级别。
fn split_by_field_confidence(
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    level: crate::policy::Level,
    confidence_floor: f32,
    field_confidence: &serde_json::Value,
    conflicted_fields: &[String],
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    // L0 根本不写：理由要留给 `policy:L0`，别用「这一维不够像」顶替。
    if level == crate::policy::Level::L0 || !field_confidence.is_object() {
        return (changes, Vec::new());
    }
    // 与总闸同源：L1/L2 吃全局地板，L3 只由分级门槛把关（`level_floor`）。
    let threshold =
        level_floor(level, confidence_floor).max(crate::policy::confidence_threshold(level));
    let mut kept = Vec::with_capacity(changes.len());
    let mut skipped = Vec::new();
    for ch in changes {
        let key = ch.field.key();
        let overwrite = !field_is_empty(&ch.field, current);
        let conflicted = conflicted_fields.iter().any(|f| f.as_str() == key.as_str());
        let score = proposal_score_key(&key)
            .and_then(|k| field_confidence.get(k))
            .and_then(|s| s.as_f64())
            .map(|s| s as f32);
        match score {
            Some(s) if overwrite && !conflicted && s < threshold => skipped.push((
                ch,
                format!("policy:field_low_confidence:{s:.2}<{threshold:.2}"),
            )),
            _ => kept.push(ch),
        }
    }
    (kept, skipped)
}

/// 决策审计内容（§19.11）：当时凭什么这么写。
///
/// 记下来的东西：级别、置信度、**候选分差 margin**、**当时的门槛**
/// （分级门槛 + 全局地板，见 `threshold_snapshot`）、**逐字段证据**
/// （known 掩码 + 相似度，来自提案 payload，见 `proposal_field_evidence`，
/// `review` 路径的 margin 也回落到同一份 payload）、
/// **来源冲突字段**、来源、改了哪些字段、是否被抽检。
/// 没记的：无（`batch_id` 由「全部接受」填入；单条写入为 null）。
#[allow(clippy::too_many_arguments)]
pub fn decision_json(
    conn: &Connection,
    req: &mt_api::PatchRequest,
    level: crate::policy::Level,
    fields: usize,
    origin: Option<&str>,
    conflicted_fields: &[String],
    written_fields: &std::collections::HashSet<mt_core::Field>,
    skipped_reasons: &[mt_api::SkippedFieldDto],
) -> serde_json::Value {
    let requested_level = match &req.source {
        mt_api::ConfirmSourceDto::Policy { level } => Some(*level),
        _ => None,
    };
    let effective = match level {
        crate::policy::Level::L0 => 0,
        crate::policy::Level::L1 => 1,
        crate::policy::Level::L2 => 2,
        crate::policy::Level::L3 => 3,
    };
    // 来源标签用**生效级别**：全局设置会把请求的级别压低（请求 L2、全局 L1 → 实际 L1），
    // 标签写请求级别会跟 level 字段自相矛盾。
    let source = match &req.source {
        mt_api::ConfirmSourceDto::User => "user".to_string(),
        mt_api::ConfirmSourceDto::Policy { .. } => format!("policy-L{effective}"),
        mt_api::ConfirmSourceDto::Import => "import".to_string(),
    };
    let changes: Vec<serde_json::Value> = req
        .changes
        .iter()
        // 只记**真正写入**的字段：被分级/锁/字段闸门跳过的字段留在 skipped 里，
        // 不能再出现在 changes 里，否则审计自相矛盾（#1027）。
        .filter(|c| parse_field(&c.field).is_some_and(|field| written_fields.contains(&field)))
        .map(|c| {
            serde_json::json!({
                "field": c.field,
                "from": c.from,
                "to": c.to,
            })
        })
        .collect();
    let _ = conn;
    // #7 AC2：逐字段证据随提案一起进决策快照。只挂在**从提案派生的写入**上
    // （名单见 `EVIDENCE_ORIGINS`）：手工编辑没有建议可依据；`match` 之类写在
    // 匹配候选上，把别人的提案证据记进快照等于伪造审计。
    let from_proposal = origin.is_some_and(|o| EVIDENCE_ORIGINS.contains(&o));
    let circuit = match crate::automation::circuit_state(conn) {
        mt_core::CircuitState::Auto => "auto",
        mt_core::CircuitState::Probation => "probation",
        mt_core::CircuitState::Suspended => "suspended",
    };
    let (known, field_confidence) = if from_proposal {
        proposal_field_evidence(conn, req.track_id)
    } else {
        (serde_json::Value::Null, serde_json::Value::Null)
    };
    // 分差与上面两份证据**同一来源判定**（#781）：手工编辑 / 非提案来源不得从库里
    // 残存的提案 payload 捡一个分差冒充当时的证据。写成独立取值又单独放行过（缺断言时
    // 活了整整一轮），所以这里只认 `from_proposal` 这一处开关。
    let payload_margin = if from_proposal {
        proposal_margin(conn, req.track_id)
    } else {
        None
    };
    serde_json::json!({
        "policy_version": POLICY_VERSION,
        "level": effective,
        "level_label": format!("L{effective}"),
        "requested_level": requested_level,
        // 与 threshold / floor 同一把尺子（#754 R3）：f32 原值落 JSON 会写成
        // `0.949999988079071`，同一份快照里两种精度，审计读起来别扭。
        "confidence": req.confidence.map(threshold_snapshot),
        // #9 AC3：**当时的门槛**也要记下来。只记分数记不下「为什么这条 0.86 写了」——
        // 门槛是常量、会随版本变（`policy-v3` 加过 margin 闸，`policy-v5` 加过按档降级），
        // 半年后拿今天的常量去解释昨天的快照就是事后改判据。两个字段都取生效级别的取值：
        // `threshold` 是分级门槛，`floor` 是全局地板（L3 不吃地板 ⇒ 0）。
        "threshold": threshold_snapshot(crate::policy::confidence_threshold(level)),
        "floor": threshold_snapshot(level_floor(level, confidence_floor())),
        // 候选分差（top1 − top2）：回答「它比第二名强多少」。
        // 旧请求/手动写入没有这个信号时为 null，不假装是 0。
        // 请求里带了就按请求（写入侧闸门用的是这个值，快照必须与闸门同源）；
        // 请求没带（`review` 路径，前端 patch 不拼 margin）则回落到提案 payload ——
        // 与 known / field_confidence 同一份证据，不再一半取自 payload、一半取自 request。
        "margin": req.margin.or(payload_margin),
        // 写入时的熔断状态（#1027）：半年后要知道当时是正常、试探期还是已熔断。
        "circuit": circuit,
        // 七维 known 掩码与逐字段相似度（#7 AC2）：未知维是 null，不是 0。
        "known": known,
        "field_confidence": field_confidence,
        // 多源冲突未解决的字段（#7 AC2「来源一致/冲突」的信号侧）：
        // 空数组 = 写作时没有未解决冲突，不是「没检查」。
        "conflicts": conflicted_fields,
        "source": source,
        // 谁发起的这次写入：None = 界面上手工改（老行为），
        // 其余是 revert:123 / batch / name-to-tag / scrape
        "origin": origin,
        "batch_id": req.batch_id,
        "fields": fields,
        "changes": changes,
        // 被门控跳过的字段与原因（#1027）：与 changes 互补，事后能看出「为什么没写」。
        "skipped_reasons": skipped_reasons
            .iter()
            .map(|s| serde_json::json!({"field": s.field, "reason": s.reason}))
            .collect::<Vec<_>>(),
        "sampled": false,
        "at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs()).unwrap_or(0),
    })
}

/// 策略版本号：改了分级/阈值规则就 +1，方便日后追溯「当时是按哪版规则写的」。
///
/// `policy-v5`：按档熔断——某档（源 × 置信度段 × 文件类型）抽检失准时，
/// 只把这一档的自动写入降级为建议（#10 AC3 选项 A「按档降级」）。
/// `policy-v4`：多源冲突未解决时，自动写入不覆盖已有字段（#99）。
/// `policy-v3`：覆盖已有值新增「候选分差 ≥ `MIN_OVERWRITE_MARGIN`」闸门（#9 AC1 / #7）。
pub const POLICY_VERSION: &str = "policy-v5";

/// 不同来源的写入门控可信度（#1027）。
///
/// 文本源（QQ / 网易云）没有指纹背书：允许补空，但**不允许自动覆盖**已有值
/// （`policy::decide` 的 `< 0.5` 闸）。其余来源保持 0.9；指纹 1.0。
pub fn source_trust_for(source_name: Option<&str>) -> f32 {
    match source_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("acoustid") => 1.0,
        Some("qq" | "netease") => 0.45,
        Some("discogs") => 0.85,
        Some("nfo") => 0.9,
        Some("mt.json") => 1.0,
        // 未知来源 / 历史调用没有源名：保持旧行为，不因缺信息而误拦。
        _ => 0.9,
    }
}

/// 逐字段的精度判定：只保留允许写的字段。
///
/// 返回 (保留的变更, 被跳过的字段+原因)。
/// `band_degraded` 是「按档熔断」判据（该档失准时的 Wilson 下界，#10 AC3 选项 A）：
/// 有值时整档降级为建议，与逐字段的置信度/分级判定无关。
#[allow(clippy::too_many_arguments)]
fn filter_by_policy(
    conn: &Connection,
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    confidence: Option<f32>,
    level: crate::policy::Level,
    margin: Option<f64>,
    conflicted_fields: &[String],
    band_degraded: Option<f64>,
    source_trust: f32,
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    // 熔断期间不允许任何自动写入：这里以前硬编码 Auto，
    // 于是「熔断即降级」这条规则永远不会生效（状态机再准也白搭）
    let circuit = crate::automation::circuit_state(conn);
    filter_by_policy_with_circuit_conflicts(
        changes,
        current,
        confidence,
        level,
        circuit,
        confidence_floor(),
        margin,
        conflicted_fields,
        band_degraded,
        source_trust,
    )
}

/// 全局地板 `policy.min_confidence` 对某个级别实际生效的取值。
///
/// L3 的门槛（0.85）天生低于地板默认值（0.90）。以前地板一律先于分级生效，
/// 于是 L3 恒等于 L2——设置页写着「覆盖门槛更松（≥85%）」，用户选了却永远
/// 走不到 0.85~0.90 这一段（#9 AC1「L3 不被全局地板吃掉」）。
///
/// 所以 L3 只由分级门槛把关；其余级别照旧吃地板：默认 0.90 与 L1/L2 相同，
/// 调高则 L1/L2 一起收紧——那正是这条底线存在的意义。
fn level_floor(level: crate::policy::Level, floor: f32) -> f32 {
    match level {
        crate::policy::Level::L3 => 0.0,
        _ => floor,
    }
}

/// 决策快照里的门槛值：抹掉浮点尾巴，同时**不丢配置精度**的 `f64`。
///
/// `f32` 的 0.90 直接落进 JSON 会写成 `0.8999999761581421`，审计读起来像坏数据，
/// 所以要抹尾。但**不能抹到固定位数**：`policy.min_confidence` 是 `Kind::Text`
/// （没有小数位校验），API 直接写配置可以写 `0.9123456`，
/// 抹到六位就记成 `0.912346`、抹到两位就记成 `0.91`——两种都与真实闸门自相矛盾，
/// 正好违背「快照要能自证门槛」的初衷（#748 R2 / #754 R2）。
///
/// `f32::to_string` 给的是**最短可往返**表示（0.90 → `"0.9"`、0.925 → `"0.925"`），
/// 既吃掉二进制尾巴、又不截断用户设的值，所以走它而不再固定乘除。
fn threshold_snapshot(v: f32) -> f64 {
    v.to_string().parse::<f64>().unwrap_or(f64::from(v))
}

/// 逐字段精度判定的纯逻辑（熔断状态由调用方给，方便单测）。
///
/// 生产路径走 `filter_by_policy_with_circuit_conflicts`（多带一份冲突名单）；
/// 这个包装只给不关心冲突的单测用，冲突名单按空处理。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn filter_by_policy_with_circuit(
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    confidence: Option<f32>,
    level: crate::policy::Level,
    circuit: mt_core::CircuitState,
    floor: f32,
    margin: Option<f64>,
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    filter_by_policy_with_circuit_conflicts(
        changes,
        current,
        confidence,
        level,
        circuit,
        floor,
        margin,
        &[],
        None,
        0.9,
    )
}

/// 带多源冲突名单的逐字段判定（#99）。
///
/// `conflicted_fields` 里的字段只拦**覆盖已有值**：冲突说明两个源说法不同，
/// 该由人决定，而不是按票数/优先级自动写下去；填空题没有可毁的旧值，照旧放行。
#[allow(clippy::too_many_arguments)]
fn filter_by_policy_with_circuit_conflicts(
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    confidence: Option<f32>,
    level: crate::policy::Level,
    circuit: mt_core::CircuitState,
    floor: f32,
    margin: Option<f64>,
    conflicted_fields: &[String],
    band_degraded: Option<f64>,
    source_trust: f32,
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    // 按档熔断（#10 AC3 选项 A）：这一档（源 × 置信度段 × 文件类型）的抽检
    // Wilson 下界已跌破阈值时，**整档**降级为建议；其余档与全局状态照常。
    // 理由带上具体下界，用户能分清「这档被降级」和「置信度不够」。
    if let Some(lb) = band_degraded {
        let reason = format!("policy:band_degraded:{lb:.3}");
        return (
            Vec::new(),
            changes.into_iter().map(|ch| (ch, reason.clone())).collect(),
        );
    }
    let conf = confidence.unwrap_or(0.0);
    // 总门槛由调用方传入（不许低于它，不是把分数抬到门槛——抬高等于放行低分）。
    // 但 L3 不吃这条地板，否则它永远是 L2（见 `level_floor`）。
    let floor = level_floor(level, floor);
    let mut kept = Vec::with_capacity(changes.len());
    let mut skipped = Vec::new();
    for ch in changes {
        let empty = field_is_empty(&ch.field, current);
        // 总门槛先判：低于它直接转建议（与分级无关）
        if conf < floor {
            skipped.push((ch, format!("policy:below_floor:{floor:.2}")));
            continue;
        }
        let action = crate::policy::decide(&crate::policy::PolicyInput {
            level,
            confidence: conf,
            field_empty: empty,
            circuit,
            locked: false,
            source_trust,
        });
        match action {
            crate::policy::Action::Write => {
                // 冲突闸放在分差闸之前：两者都拦覆盖，但「两个源说法不同」比
                // 「只赢了一点」更根本——先让用户知道该字段需要裁决，而不是调分差。
                if !empty
                    && conflicted_fields
                        .iter()
                        .any(|f| f.as_str() == ch.field.key().as_str())
                {
                    skipped.push((ch, "policy:conflict_pending".to_string()));
                    continue;
                }
                // 覆盖闸门放在「已经决定要写」之后：分差不够撤销的只是这次覆盖，
                // 不是分级判定（L1 的「只补空」等原因要照旧说准）。
                if let (false, Some(m)) = (empty, margin)
                    && m < MIN_OVERWRITE_MARGIN
                {
                    skipped.push((
                        ch,
                        format!("policy:low_margin:{m:.2}<{MIN_OVERWRITE_MARGIN:.2}"),
                    ));
                    continue;
                }
                kept.push(ch);
            }
            crate::policy::Action::Suggest | crate::policy::Action::Blocked => {
                // 理由要说准：「精度不够」和「L1 只许补空」是两回事，
                // 混成一句话会让人以为调高置信度就能解决。
                // 门槛取自 policy 的**唯一一份**映射（以前这里自己抄了一份，
                // 而且与 policy::decide 的 L2/L3 正好相反，跳过原因因此是错的）。
                let threshold = crate::policy::confidence_threshold(level);
                let reason = if conf < threshold {
                    "low_confidence".to_string()
                } else if !empty && level == crate::policy::Level::L1 {
                    "policy:L1_fill_only".to_string()
                } else if !empty && source_trust < 0.5 {
                    "policy:low_trust".to_string()
                } else if !empty {
                    "policy:overwrite_not_allowed".to_string()
                } else {
                    format!("policy:{:?}", level)
                };
                skipped.push((ch, reason));
            }
        }
    }
    (kept, skipped)
}

/// 记一条「因准入被跳过」的审计。
///
/// `op_log.op` 用 `write_skipped`，`detail` 里放原因与字段——
/// 这样 `/api/logs` 能查到「谁在什么时候想改哪首、因为什么被挡下」。
fn log_skip(conn: &Connection, track_id: i64, reason: &str, fields: &[String]) {
    let detail = serde_json::json!({
        "reason": reason,
        "fields": fields,
    })
    .to_string();
    let _ = conn.execute(
        "INSERT INTO op_log (track_id, op, detail) VALUES (?1, 'write_skipped', ?2)",
        params![track_id, detail],
    );
}

/// 这个字符串是不是写入侧产生的 gate 码（而不是来源标签）。
///
/// 两处判断共用：① 顶层 `reason` 里现在放的是不是已经是 gate 码 —— 是的话就不再把它
/// 挪到 `source_reason`（挪的会是上一次的 gate 码，把真正的来源标签挤掉）；
/// ② 复核队列展示（`routes::scrape::reason_of`）判断顶层码要不要优先于字段级旧码（#827）。
/// **两处必须共用这一份判据**：各自抄一份的话，新增门控码时界面会一半认一半不认。
pub(crate) fn is_gate_code(s: &str) -> bool {
    s.starts_with("policy:") || s == "low_confidence" || s == "no_confidence"
}

/// 把被分级/精度拦下的字段写进复核队列（`scrape_proposal`，status='pending'）。
///
/// 表以 track_id 为主键，所以一首歌一条记录；已有 pending 记录时**合并**提案，
/// 不覆盖用户还没处理的内容。
///
/// `proposed` 里带**待写的值**——复核页要能显示「建议把 X 改成 Y」，
/// 只记字段名没有意义。
///
/// `source_name` 是产生这条建议的源（与写盘闸门 / 抽检落库查的是同一个字符串）。
/// 必须一起写进提案 payload：批量接受从 `$.proposals[].source` 取源名做按档降级，
/// 自动化提案若不带它，重试时 `source_name=None`，失准档的自动写入会静默放行（#474-4）。
fn queue_for_review(
    conn: &Connection,
    track_id: i64,
    proposed: &[(FieldChange, String)],
    confidence: Option<f32>,
    source_name: Option<&str>,
) {
    // 读现有提案（可能是上一次自动流程留下的）。**必须包含 `applying`**：
    // 批量接受时行已被抢占成 applying，此时读不到就会把原 proposals 与
    // 顶层 margin 一起覆盖掉——下一轮既看不到原建议，也失去候选分差。
    let existing: Option<String> = conn
        .query_row(
            "SELECT payload FROM scrape_proposal
             WHERE track_id=?1 AND status IN ('pending','applying')
             ORDER BY updated_at DESC LIMIT 1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();

    // 保留 payload 的**其它顶层字段**（margin / top_score / second_score / ambiguous …）：
    // 只换 proposals 会把「候选分差」抹掉，下一轮再 apply 就没有 margin、
    // 覆盖闸静默失效。旧 payload 不是对象时退回空对象。
    let mut root: serde_json::Map<String, serde_json::Value> = existing
        .as_deref()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut proposals: Vec<serde_json::Value> = root
        .get("proposals")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();

    // #823 / #461 残余 1：同字段已有提案时**不重复加**（这条规则不变），但这次命中的
    // gate 原因必须留下来。丢掉它的后果很具体：自动写入要写的字段**一定**来自
    // payload 里的 proposals，所以「同字段已有提案」正是真实路径的常态 ——
    // `policy:low_margin:...` / `policy:conflict_pending` 于是几乎永远到不了用户眼前，
    // 复核队列里只剩一条来源标签（「文本召回」），用户看不到「为什么没自动覆盖」。
    let mut gate_reason: Option<String> = None;
    for (ch, reason) in proposed {
        let field = ch.field.key();
        let existing = proposals
            .iter()
            .position(|p| p.get("field").and_then(|f| f.as_str()) == Some(field.as_str()));
        if let Some(pos) = existing {
            // 已有提案是自动化写的：它的 `reason` 本来就是 gate 码，更新成这次的
            // —— 停在上一轮的旧码上等于告诉用户一个错的原因。
            if proposals[pos].get("origin").and_then(|v| v.as_str()) == Some("automation") {
                proposals[pos]["reason"] = serde_json::json!(reason);
            } else if gate_reason.is_none() {
                // 刮削来源的提案：它的 `reason` 是源备注，**不能覆盖**。
                // 记到 payload 顶层 —— `reason_of`（routes/scrape.rs）的兜底读的就是顶层
                // `reason`，所以这条路不需要改它也能到界面。
                gate_reason = Some(reason.clone());
            }
            continue;
        }
        let mut proposal = serde_json::json!({
            "field": field,
            "from": ch.from,
            "to": ch.to,
            "reason": reason,
            "score": confidence,
            // 让前端知道这条是「分级不许写」而不是「源返回的候选」
            "origin": "automation",
        });
        // 带上源名，批量重试时按档降级与分层抽检都还认得出这条属于哪一档（#474-4）。
        if let Some(source) = source_name {
            proposal["source"] = serde_json::json!(source);
        }
        proposals.push(proposal);
    }

    root.insert("proposals".to_string(), serde_json::Value::Array(proposals));
    // 顶层 gate 码（#823）：来源标签不能丢 —— 第一次写 gate 码时把原值挪到
    // `source_reason`。已经写着 gate 码时不挪（否则会把真正的来源标签挤掉）。
    if let Some(reason) = gate_reason {
        if let Some(prev) = root
            .get("reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty() && !is_gate_code(s))
            .map(str::to_string)
        {
            root.entry("source_reason".to_string())
                .or_insert_with(|| serde_json::json!(prev));
        }
        root.insert("reason".to_string(), serde_json::json!(reason));
    }
    let payload = serde_json::Value::Object(root).to_string();
    let _ = conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, score, payload, reason, updated_at)
         VALUES (?1, 'pending', ?2, ?3, ?4, unixepoch())
         ON CONFLICT(track_id) DO UPDATE SET
           payload = excluded.payload,
           reason = excluded.reason,
           updated_at = excluded.updated_at
         -- 'applying' 也要能写：批量接受时行已被抢占成 applying，
         -- 原来只允许 'pending' → 建议被静默丢弃（一个字节没写却记 applied）
         WHERE scrape_proposal.status IN ('pending', 'applying')",
        params![
            track_id,
            confidence.unwrap_or(0.0) as f64,
            payload,
            format!("automation:{}", proposed.len())
        ],
    );
}

/// 幂等：同一 request_id 直接返回上次结果（两条路径共用）。
fn replay_cached(conn: &Connection, request_id: Option<&str>) -> Option<WriteResultDto> {
    let rid = request_id?;
    let saved = pref_get(conn, &format!("req:{rid}"))?;
    serde_json::from_str(&saved).ok()
}

/// 把结果写进幂等缓存。
fn cache_result(conn: &Connection, request_id: Option<&str>, dto: &WriteResultDto) {
    if let Some(rid) = request_id {
        let _ = pref_set(
            conn,
            &format!("req:{rid}"),
            &serde_json::to_string(dto).unwrap_or_default(),
        );
    }
}

fn noop_dto(track_id: i32) -> WriteResultDto {
    WriteResultDto {
        track_id,
        outcome: "noop".into(),
        version_id: None,
        fields: 0,
        skipped: Vec::new(),
    }
}

fn skipped_dto(track_id: i32, skipped: Vec<mt_api::SkippedFieldDto>) -> WriteResultDto {
    WriteResultDto {
        track_id,
        outcome: "skipped".to_string(),
        version_id: None,
        fields: 0,
        skipped,
    }
}

/// 解析请求里的字段变更（字段名映射只有一份：mt_core::Field::from_key）。
fn parse_changes(req: &PatchRequest) -> Result<Vec<FieldChange>, PatchError> {
    let mut changes = Vec::with_capacity(req.changes.len());
    for c in &req.changes {
        let field = parse_field(&c.field).ok_or_else(|| PatchError::BadField(c.field.clone()))?;
        changes.push(FieldChange {
            field,
            from: c.from.clone(),
            to: c.to.clone(),
        });
    }
    Ok(changes)
}

/// `from` 里带值就说明这次是覆盖（L1/nooverwrite 都要看得见）。
fn from_is_nonempty(from: Option<&str>) -> bool {
    from.is_some_and(|v| !v.trim().is_empty())
}

/// 两条路径共用的「闸门 + 过滤」前置。
///
/// 语义（SPEC-write-guard / SPEC-field-lock / ADR-0002 / Q14）：
/// - 闸门按 (kind, effect, scope) 判定；业务锁只拦自动来源的字段写入，
///   **手动编辑放行**；engine/selfprotect 拦所有来源。
/// - 字段级锁逐字段判定：命中字段单独跳过并留审计，其余字段照写；
///   nooverwrite 只在覆盖非空值时生效。
/// - 分级/精度拦下的字段转复核队列（`scrape_proposal`），不静默丢弃。
///
/// 返回 (允许写入的变更, 被跳过的字段+原因)。
fn gate_and_filter(
    conn: &Connection,
    req: &PatchRequest,
    track_id: i64,
    conflicted_fields: &[String],
    source_name: Option<&str>,
    origin: Option<&str>,
) -> Result<(Vec<FieldChange>, Vec<mt_api::SkippedFieldDto>), PatchError> {
    let changes = parse_changes(req)?;
    let patch = TagPatch { changes };
    if patch.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let effective_level = effective_automation_level(conn, &req.source, track_id);
    // 按档熔断（#10 AC3 选项 A「按档降级」）：这一档（源 × 置信度段 × 文件类型）
    // 抽检失准时，**只有这一档**的自动写入降级为建议，其余档与全局熔断状态都不动。
    // 档键与抽检落库必须同源：`source_name` 就是下面抽检记录写进 `origin` 的那个源名，
    // 而不是这里另算一个（以前一边记 `file`/`policy-L2`、一边查 `policy-L2`，两边永远对不上）。
    let band_degraded = match &req.source {
        mt_api::ConfirmSourceDto::Policy { .. } => source_name.and_then(|source| {
            req.confidence.and_then(|conf| {
                crate::automation::degraded_lb(conn, source, conf, &track_file_type(conn, track_id))
            })
        }),
        _ => None,
    };
    match write_admission(conn, track_id, &req.source, req.confidence, effective_level) {
        Admission::Allow => {}
        Admission::Blocked(reason) => {
            // 全部跳过：库不动、版本不记，但**原因要报出来**（不静默消失）。
            let skipped: Vec<mt_api::SkippedFieldDto> = req
                .changes
                .iter()
                .map(|c| mt_api::SkippedFieldDto {
                    field: c.field.clone(),
                    reason: reason.clone(),
                })
                .collect();
            tracing::info!(
                track_id,
                reason = %reason,
                fields = skipped.len(),
                "patch: 被准入闸门拦下，未写入"
            );
            // 审计：因锁/分级被跳过也是一次「发生过的事」。
            log_skip(
                conn,
                track_id,
                &reason,
                &skipped.iter().map(|s| s.field.clone()).collect::<Vec<_>>(),
            );
            return Ok((Vec::new(), skipped));
        }
    }

    // —— 字段级锁（SPEC-field-lock / Q14）——
    // 业务锁只挡自动来源；engine/selfprotect 对手动也生效。
    // 基线用 tag 表行（DB 真值）：版本链可能落后于 tag 行。
    let current: mt_core::TagSet =
        mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id))
            .ok()
            .flatten()
            .unwrap_or_default();
    let manual = matches!(req.source, mt_api::ConfirmSourceDto::User);
    let field_locks = crate::locks::field_lock_rows(conn, track_id).unwrap_or_default();
    let (unlocked, locked_changes): (Vec<FieldChange>, Vec<FieldChange>) =
        patch.changes.into_iter().partition(|ch| {
            let field = ch.field.key();
            let overwrite =
                from_is_nonempty(ch.from.as_deref()) || !field_is_empty(&ch.field, &current);
            !field_locks.iter().any(|l| {
                crate::locks::blocking_reason(
                    l,
                    manual,
                    crate::locks::Op::WriteField,
                    Some(field.as_str()),
                    overwrite,
                )
                .is_some()
            })
        });
    let locked_skipped: Vec<(FieldChange, String)> = locked_changes
        .into_iter()
        .map(|ch| (ch, "locked:field".to_string()))
        .collect();

    // 逐字段的精度判定：只保留允许写的字段。
    // 基线用 tag 表行（DB 真值）：扫描为推断值写 tag 行但不建版本，
    // 版本链可能落后于 tag 行——分级判定要看到最新的库值。
    let (kept, policy_skipped) = if matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. }) {
        // #9 AC1：覆盖还得看**这一维自己**的相似度（提案 payload 的 `field_confidence`）。
        // 只对从提案派生的写入生效——别的来源拿不到「这次写入所依据的提案」，
        // 用库里残留的旧提案分数当闸门，等于拿别人的证据做决定。
        //
        // ⚠️ 来源必须用 `write_origin`（调用方实参优先），不能只看 `req.origin`：
        // 真正的自动写回由 `batch_accept_patch_request` 构造，`origin: None`，
        // 来源是 `routes::scrape` 的实参 `Some("scrape")`。只看请求字段的话，
        // 这道闸在生产上永远不触发（2026-12-07 验证判决抓到的阻塞）。
        let evidence_origin = write_origin(req, origin);
        let from_proposal = evidence_origin
            .as_deref()
            .is_some_and(|o| EVIDENCE_ORIGINS.contains(&o));
        // 「不确定」是识别层给出的明确结论：top1 与 top2 的分差不足以区分。
        // 自动/批量接受必须把它留在复核队列，不能因为「字段是空的」就写掉——
        // 空字段写错也是错，而且用户根本没机会看到两个候选。
        // 人工逐条接受（User）不走这里：用户已经看到并显式选择了这一条。
        if from_proposal && proposal_ambiguous(conn, req.track_id) {
            let skipped = unlocked
                .into_iter()
                .map(|ch| (ch, "policy:ambiguous".to_string()))
                .collect();
            (Vec::new(), skipped)
        } else {
            let field_confidence = if from_proposal {
                proposal_field_evidence(conn, req.track_id).1
            } else {
                serde_json::Value::Null
            };
            // 顺序＝理由的优先级（#727 R5 / #9 AC1）：分级、总门槛、按档降级、
            // 冲突与分差回答「这次写入该不该发生」；逐维相似度回答「这一维像不像」。
            // 先跑前者，逐维闸只给**已经放行**的覆盖再加门槛 —— 反过来的话，
            // L1 的覆盖会带着「这一维的相似度不足」进复核队列，用户去调分数，
            // 而真正该做的是提级别；整档降级 `policy:band_degraded` 也会被逐维理由盖住。
            let (by_policy, mut skipped) = filter_by_policy(
                conn,
                unlocked,
                &current,
                req.confidence,
                effective_level,
                req.margin,
                conflicted_fields,
                band_degraded,
                source_trust_for(source_name),
            );
            let (kept, field_skipped) = split_by_field_confidence(
                by_policy,
                &current,
                effective_level,
                confidence_floor(),
                &field_confidence,
                conflicted_fields,
            );
            skipped.extend(field_skipped);
            (kept, skipped)
        }
    } else {
        (unlocked, Vec::new())
    };

    // 因字段锁跳过的：记审计，但**不进复核队列**——
    // 用户说「不要改它」就是不要改，再提建议是噪音。
    if !locked_skipped.is_empty() {
        tracing::info!(
            track_id,
            fields = locked_skipped.len(),
            "patch: 字段级锁命中，跳过这些字段"
        );
        log_skip(
            conn,
            track_id,
            "locked:field",
            &locked_skipped
                .iter()
                .map(|(ch, _)| ch.field.key())
                .collect::<Vec<_>>(),
        );
    }

    // 被分级/精度拦下的字段**转入复核队列**（设计 §19.2）。
    if !policy_skipped.is_empty() {
        queue_for_review(conn, track_id, &policy_skipped, req.confidence, source_name);
    }

    let skipped: Vec<mt_api::SkippedFieldDto> = locked_skipped
        .into_iter()
        .chain(policy_skipped)
        .map(|(ch, reason)| mt_api::SkippedFieldDto {
            field: ch.field.key(),
            reason,
        })
        .collect();
    Ok((kept, skipped))
}

/// **接受建议**（GLOSSARY / ADR-0001）：用户确认采纳一条建议的值。
///
/// 只把值写进**数据库**（`tag` 表），绝不碰音频文件：
/// 1. 更新 `tag` 表与 `track.tags_hash`（曲库列表/详情立刻能读到新值）；
/// 2. 落一条**标签级**历史版本（`tag_version.snapshot` 为 NULL，I6）；
/// 3. 把该曲目标记为**待写盘**（`tag.pending_write = 1`——库值领先于文件）；
/// 4. 记 `commit`（actor 按来源）。
///
/// ①②③④ 在**同一个事务**里完成（I6）：中途崩溃不能留下「tag 行已改、
/// 但没有 tag_version」的库值——那既不可回退也不可对账。
///
/// 要落到文件须经 `write_tags_to_file`（独立、显式的后续动作）。
pub fn accept_proposal(
    conn: &Connection,
    req: &PatchRequest,
    origin: Option<&str>,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal_with_conflicts(conn, req, origin, &[], None)
}

/// 写入来源的最终取值：调用方显式给的优先，否则取请求自带的 `origin`。
///
/// 调用方显式传值的是服务端自己知道来源的路径（`batch` / `scrape` /
/// `name-to-tag` / `write-file` / `revert:<id>`），这些必须压过请求里的值——
/// 界面无权把一次批量动作标成「手动编辑」。
///
/// 请求自带的 `origin` 解决另一件事：界面发起的写请求（匹配写入 / 复核接受 /
/// 编码修复 / 批量刮削）以前什么来源都不带，历史页只能统一显示「手动编辑」，
/// 用户看不出这条版本是点哪个按钮来的（#498 验收 3）。
fn write_origin(req: &PatchRequest, origin: Option<&str>) -> Option<String> {
    match origin {
        Some(o) => Some(o.to_string()),
        None => req.origin.clone().filter(|o| !o.trim().is_empty()),
    }
}

/// 抽检样本的数据源：调用方给的「产生这条建议的源」优先，其次字段来源，最后来源标签。
///
/// 写盘样本和建议样本必须走**同一份**取值：分档键是 `<源>|<置信度段>|<文件类型>`，
/// 两处取法一不一致，熔断期间的建议就会落到别的档，精度曲线跟着断成两截。
fn sample_source(conn: &Connection, req: &PatchRequest, source_name: Option<&str>) -> String {
    match source_name {
        Some(s) => s.to_string(),
        None => conn
            .query_row(
                "SELECT source FROM tag_field_source WHERE track_id=?1 ORDER BY field LIMIT 1",
                params![req.track_id],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_else(|_| source_of(&req.source).1.to_string()),
    }
}

/// 熔断期间被降级成建议的自动提案，按同一套分层规则进抽检池（#9 AC2 / #633 选项 1）。
///
/// **为什么必须在这里记**：`note_auto_write` 的唯一调用点在「真的写了盘」之后，
/// 而熔断期间 `policy::decide` 把所有等级一律降成 `Suggest` ⇒ 永远走不到那一行 ⇒
/// `audit_sample` 断流 ⇒ `precision_stat` 冻结 ⇒ 恢复判据（Wilson 下界）恒不达标，
/// 默认配置下只能靠关掉熔断开关「绕过」安全阀（#633 的链条）。
///
/// 只在「熔断 + Policy 来源 + 一个字都没写」时记：不放松安全阀（这里连一个字节都不写，
/// 只是让「机器判断得准不准」这个信息继续累积），抽检比例、分层与硬上限全沿用写盘那套。
fn sample_suggestion(
    conn: &Connection,
    req: &PatchRequest,
    track_id: i64,
    source_name: Option<&str>,
) {
    if !matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. })
        || crate::automation::circuit_state(conn) != mt_core::CircuitState::Suspended
    {
        return;
    }
    let source = sample_source(conn, req, source_name);
    let file_type = track_file_type(conn, track_id);
    let _ = crate::automation::note_auto_write(
        conn,
        track_id,
        None,
        "suggest",
        &source,
        req.confidence,
        &file_type,
    );
}

/// **接受建议**的冲突门控版本（#99）：多源冲突未解决时，自动写入不得覆盖已有字段。
///
/// `conflicted_fields` 由调用方从提案 payload 的 `alternatives` 重算
/// （`routes::scrape::conflict_fields`，与 API 视图同一归一化口径）：归一化后
/// 同值只是「两个源同意」的证据，不算冲突。命中的字段如果**覆盖已有值**就跳过、
/// 留在复核队列；填空不受影响——冲突只说明两个源说法不同，并不否定「这里原本没有值」。
///
/// `source_name` 是**产生这次建议的数据源**（musicbrainz / discogs / nfo …）。
/// 批量自动接受由调用方可从提案 payload 取到；它同时用于两处，且必须是同一个字符串：
/// - 抽检记录的分档键（`<源>|<置信度段>|<文件类型>`）；
/// - 写盘闸门的「按档熔断」查表（#10 AC3 选项 A）。
///
/// 口径不一致（例如一边记 `file`、一边查 `policy-L2`）会让按档降级永不生效。
/// 取不到源名的路径（手动接受 / 导入 / 旧调用）传 `None`：不参与按档降级，
/// 抽检仍按旧的字段来源口径记录。
///
/// 手动接受（`ConfirmSourceDto::User`）不过分级过滤，用户仍可显式采纳冲突值。
///
/// **覆盖面（#642，2026-12-07 维护者裁决「选项 A：先补文档 + 加守卫」）**：
/// 按档降级在生产里**只有一条路径**真的触发 —— 批量刮削自动接受
/// （`routes/scrape.rs` 把提案的源名传进来）。其余写回路径都拿不到源名
/// （手动接受 / 批量文本动作 / 名字写标签 / 导入 / `POST /api/patches`），
/// 因此**一律不参与**按档降级。
///
/// ⚠️ 已知盲区（选项 A 明确「这一轮只文档化、不修」）：`POST /api/patches` 的
/// `source` 由**客户端自报**（`ConfirmSourceDto` 能从请求体反序列化），它会走
/// 自动来源的分级判定，却因为没有源名而不受按档降级约束。要修它是 #642 的
/// 选项 B —— 那会改变对外 API 的写入准入语义，须由人拍板。
///
/// 改动覆盖面（给某条路径补上源名、或放宽降级判据）＝ 一次**行为变更**：
/// 必须同时改 `docs/automation/gates.md` §2.1 与 `crates/mt-server/src/tests.rs`
/// 里的两条 `band_degradation_does_not_cover_*` 用例，否则它们会假绿。
pub(crate) fn accept_proposal_with_conflicts(
    conn: &Connection,
    req: &PatchRequest,
    origin: Option<&str>,
    conflicted_fields: &[String],
    source_name: Option<&str>,
) -> Result<WriteResultDto, PatchError> {
    if let Some(cached) = replay_cached(conn, req.request_id.as_deref()) {
        return Ok(cached);
    }

    // 空变更集：什么都不用写，也不产生版本（避免「什么都没改」的噪音版本）
    if req.changes.is_empty() {
        return Ok(noop_dto(req.track_id));
    }

    let track_id = req.track_id as i64;
    // 曲目必须存在：只写库同样不许给不存在的曲目凭空建行
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM track WHERE id=?1", params![track_id], |r| {
            r.get(0)
        })
        .ok();
    if exists.is_none() {
        return Err(PatchError::TrackNotFound);
    }
    let (kept, skipped) =
        gate_and_filter(conn, req, track_id, conflicted_fields, source_name, origin)?;
    if kept.is_empty() {
        if !skipped.is_empty() {
            tracing::info!(
                track_id,
                skipped = skipped.len(),
                "patch: 所有字段都被闸门/字段锁/分级拦下，未写入"
            );
            // 全被分级/精度拦下时留一条审计（沿用旧写入路径的行为，保持不变）
            if skipped.iter().any(|s| s.reason.starts_with("policy")) {
                log_skip(
                    conn,
                    track_id,
                    "policy",
                    &skipped.iter().map(|s| s.field.clone()).collect::<Vec<_>>(),
                );
            }
            sample_suggestion(conn, req, track_id, source_name);
            return Ok(skipped_dto(req.track_id, skipped));
        }
        return Ok(noop_dto(req.track_id));
    }
    // 字段来源只记真正写过的字段：先在 kept 被 patch 接管前存下字段集合。
    let kept_fields: std::collections::HashSet<Field> =
        kept.iter().map(|ch| ch.field.clone()).collect();
    let patch = TagPatch { changes: kept };

    let (_, actor) = source_of(&req.source);

    // —— 只写库（ADR-0001）：把补丁应用到 DB 真值上 ——
    let base: mt_core::TagSet =
        mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id))?
            .unwrap_or_default();
    let after = mt_core::apply(&base, &patch).map_err(|e| match e {
        mt_core::ApplyError::BadNumber(f, v) => PatchError::BadValue(f, v),
    })?;
    // 无变化写入不产生版本、不置待写盘（§4「无变化不触盘」口径）
    if after == base {
        return Ok(noop_dto(req.track_id));
    }

    let library_id: Option<i64> = conn
        .query_row(
            "SELECT library_id FROM track WHERE id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();
    // 来源：调用方显式给的（batch / scrape / revert…）压过请求自带的值。
    // 请求自带值来自界面按钮（#498 验收 3），缺省即「界面手工改字段」。
    let origin_owned = write_origin(req, origin);
    let reason = origin_owned.as_deref().unwrap_or("api-patch");

    // —— 落库：**一个事务**（I6）——
    // tag 行、tag_version、待写盘位必须同生共死：
    // 中途崩溃留下「tag 行已改但没有版本」的库值，既不可回退也不可对账。
    //
    // 为什么不用 mt_db::save_version_with_snapshot：它自带事务（`BEGIN DEFERRED`），
    // 嵌在事务里会报「cannot start a transaction within a transaction」。
    // 同一事务的要求是 I6 定死的，所以这里把三步写在同一个事务里。
    let version_id: i64 = {
        let tx = conn.unchecked_transaction()?;
        // commit_log 与版本行同事务：审计断链比库值断链更难查
        let commit: CommitId = mt_db::create_commit(&tx, library_id, actor, Some(reason))?;
        let json = mt_db::tags_json(&after)?;
        let hash = mt_db::stable_hash(&json);
        let extras = serde_json::to_string(&after.extras).unwrap_or_else(|_| "{}".into());
        // ① tag 表（列表/详情立刻能读到新值）
        mt_db::repo::upsert_tag_row(&tx, track_id, &after, &extras, &hash)?;
        // ② 标签级历史版本：snapshot = NULL（零成本可撤销，I6）
        tx.execute(
            "INSERT INTO tag_version (track_id, commit_id, tags_hash, tags_json, snapshot)
             VALUES (?1, ?2, ?3, ?4, NULL)",
            params![track_id, commit.get(), hash, json],
        )?;
        let version_id = tx.last_insert_rowid();
        // ③ 派生搜索键 + track.tags_hash（列表/搜索立刻能读到新值）
        let keys = mt_core::search_keys(&after);
        tx.execute(
            "UPDATE track SET title_norm=?2, artist_norm=?3, album_norm=?4,
                title_py=?5, artist_py=?6, album_py=?7, tags_hash=?8 WHERE id=?1",
            params![
                track_id,
                keys.title_norm,
                keys.artist_norm,
                keys.album_norm,
                keys.title_py,
                keys.artist_py,
                keys.album_py,
                hash
            ],
        )?;
        // ④ 待写盘：库值领先于文件（ADR-0001）
        mt_db::repo::set_pending_write(&tx, TrackId(track_id), true)?;
        tx.commit()?;
        version_id
    };

    // 字段级来源：人工确认的字段置信度记 1.0，策略/导入分别标注。
    let (src_label, conf) = match &req.source {
        mt_api::ConfirmSourceDto::User => ("user".to_string(), 1.0),
        mt_api::ConfirmSourceDto::Policy { level } => (format!("policy-L{level}"), 0.9),
        mt_api::ConfirmSourceDto::Import => ("import".to_string(), 0.8),
    };
    // 字段级来源只记**真正写过的字段**：gate_and_filter 已经给出 kept/skipped，
    // 遍历 req.changes 会把 gate 跳过的 extra 也记成 canonical 来源，
    // 详情面板因此给没写入的值显示假「字段来源」徽标（issue #247）。
    for ch in &req.changes {
        // DTO 字段是字符串，kept 里是枚举；用同一份 Field::from_key 映射比较。
        if !parse_field(&ch.field).is_some_and(|field| kept_fields.contains(&field)) {
            continue;
        }
        // `extra:` 前缀是内部字段名（Discogs 等候选写成 `extra:label`），
        // 而详情面板按裸 key 查字段来源——写库前归一化，否则徽标丢失。
        let field = ch.field.strip_prefix("extra:").unwrap_or(&ch.field);
        let _ = mt_db::repo::record_field_source(conn, track_id, field, &src_label, conf);
    }

    // 决策审计：只写库的接受同样要能回答「当时凭什么这么写」。
    // 版本 id 已在上面的事务里拿到（不必再「取最后一条」——那会取错行）。
    let decision = decision_json(
        conn,
        req,
        effective_automation_level(conn, &req.source, track_id),
        patch.changes.len(),
        origin_owned.as_deref(),
        conflicted_fields,
        &kept_fields,
        &skipped,
    );
    let _ = conn.execute(
        "UPDATE tag_version SET decision_json=?1 WHERE id=?2",
        params![decision.to_string(), version_id],
    );
    tracing::info!(target: "mt_server::patches", track_id = req.track_id,
        fields = patch.changes.len(), version_id, source = ?req.source,
        "accept: 已接受（只写库，待写盘）");
    // Q24：自动流程的接受进分层抽检池（源 × 置信度段 × 文件类型）。
    if matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. }) {
        // 文件类型与写盘准入同一份映射（`track_file_type`）：统计与闸门必须同键。
        let file_type = track_file_type(conn, track_id);
        // 数据源优先用调用方给的「产生这条建议的源」（与写盘闸门查的是同一个字符串）；
        // 旧调用没有这个信息时退回字段来源，再退回来源标签，保证每个样本都有可分的源维度。
        let source = sample_source(conn, req, source_name);
        let sampled = crate::automation::note_auto_write(
            conn,
            track_id,
            Some(version_id),
            "policy",
            &source,
            req.confidence,
            &file_type,
        )
        .unwrap_or(false);
        if sampled {
            let _ = conn.execute(
                "UPDATE tag_version SET decision_json=json_set(
                    ifnull(decision_json,'{}'), '$.sampled', json('true'))
                 WHERE id=?1",
                params![version_id],
            );
        }
    }

    let dto = WriteResultDto {
        track_id: req.track_id,
        outcome: "written".to_string(),
        version_id: Some(version_id as i32),
        fields: patch.changes.len() as u32,
        skipped,
    };
    cache_result(conn, req.request_id.as_deref(), &dto);
    Ok(dto)
}

/// 目标标签集：DB 的标签，但 DB 为空的字段用**文件里的值**补上。
///
/// 为什么不能直接 `diff(文件, DB)`：`diff` 对「文件有值、DB 无值」的字段产出
/// `to: None` 的变更——写进文件就是把该标签**清空**。而 DB 的 `tag` 行可能是稀疏的
/// （`set_pending_write` 在没有 tag 行时会先建一行空的），所以这不是理论风险。
///
/// 规则（红线）：写入文件只写「DB 里有值」的字段；DB 里没有的字段**保持文件原值**。
/// 显式清空某个字段请走单曲页的字段编辑（只写库），不要靠「DB 空 = 文件也空」实现。
fn merge_target(file: &mt_core::TagSet, db: &mt_core::TagSet) -> mt_core::TagSet {
    let mut target = db.clone();
    macro_rules! keep_file {
        ($f:ident) => {
            if target.$f.is_none() {
                target.$f = file.$f.clone();
            }
        };
    }
    keep_file!(title);
    keep_file!(artist);
    keep_file!(album_artist);
    keep_file!(album);
    keep_file!(track_no);
    keep_file!(disc_no);
    keep_file!(year);
    keep_file!(genre);
    keep_file!(composer);
    keep_file!(lyricist);
    keep_file!(comment);
    keep_file!(lyrics);
    // extras 按并集比较：DB 没有的键同样要保留文件原值，
    // 否则「文件里有、DB 里没有」的扩展项也会被当成清除。
    for (k, v) in &file.extras {
        target.extras.entry(k.clone()).or_insert_with(|| v.clone());
    }
    target
}

/// 取某个字段的当前值（统一成字符串，与 `FieldChange` 的 from/to 一致）。
fn field_value(tags: &mt_core::TagSet, field: &mt_core::Field) -> Option<String> {
    match field {
        mt_core::Field::Title => tags.title.clone(),
        mt_core::Field::Artist => tags.artist.clone(),
        mt_core::Field::AlbumArtist => tags.album_artist.clone(),
        mt_core::Field::Album => tags.album.clone(),
        mt_core::Field::TrackNo => tags.track_no.map(|v| v.to_string()),
        mt_core::Field::DiscNo => tags.disc_no.map(|v| v.to_string()),
        mt_core::Field::Year => tags.year.map(|v| v.to_string()),
        mt_core::Field::Genre => tags.genre.clone(),
        mt_core::Field::Composer => tags.composer.clone(),
        mt_core::Field::Lyricist => tags.lyricist.clone(),
        mt_core::Field::Comment => tags.comment.clone(),
        mt_core::Field::Lyrics => tags.lyrics.clone(),
        mt_core::Field::Extra(k) => tags.extras.get(k).cloned(),
    }
}

/// 把某个字段设成给定值（`None` = 清空）。
fn set_field_value(tags: &mut mt_core::TagSet, field: &mt_core::Field, value: Option<String>) {
    match field {
        mt_core::Field::Title => tags.title = value,
        mt_core::Field::Artist => tags.artist = value,
        mt_core::Field::AlbumArtist => tags.album_artist = value,
        mt_core::Field::Album => tags.album = value,
        mt_core::Field::TrackNo => tags.track_no = value.and_then(|v| v.parse().ok()),
        mt_core::Field::DiscNo => tags.disc_no = value.and_then(|v| v.parse().ok()),
        mt_core::Field::Year => tags.year = value.and_then(|v| v.parse().ok()),
        mt_core::Field::Genre => tags.genre = value,
        mt_core::Field::Composer => tags.composer = value,
        mt_core::Field::Lyricist => tags.lyricist = value,
        mt_core::Field::Comment => tags.comment = value,
        mt_core::Field::Lyrics => tags.lyrics = value,
        mt_core::Field::Extra(k) => match value {
            Some(v) => {
                tags.extras.insert(k.clone(), v);
            }
            None => {
                tags.extras.remove(k);
            }
        },
    }
}

/// 写后回写数据库时的合并：写过的字段取**文件里的真值**，
/// 没写成的字段（被锁跳过）保留**库里的值**。
///
/// 不这样合并的后果：被锁跳过的字段会被文件旧值悄悄抹掉——
/// 用户加锁正是为了保住那个值，锁却变成了「让机器覆盖它」的手段。
fn merge_after_write(
    db: &mt_core::TagSet,
    after: &mt_core::TagSet,
    written: &[FieldChange],
) -> mt_core::TagSet {
    let mut merged = db.clone();
    for ch in written {
        let value = field_value(after, &ch.field);
        set_field_value(&mut merged, &ch.field, value);
    }
    merged
}

/// 锁判定结果：整首被拦下 + 逐字段被拦下。
#[derive(Debug, Clone, Default)]
pub struct WriteLocks {
    /// 整首被拦下（库/目录/专辑/曲目级的只读锁）：曲目跳过，回报 `locked:<scope>`
    pub track_block: Option<String>,
    /// 逐字段被拦下（字段名 + 原因）
    pub field_blocks: Vec<(String, String)>,
}

/// 记一条字段级拦截（同字段只记一次）。
fn push_field_block(out: &mut WriteLocks, field: &str, reason: &str) {
    if !out.field_blocks.iter().any(|(f, _)| f == field) {
        out.field_blocks
            .push((field.to_string(), reason.to_string()));
    }
}

/// 「写入文件」的锁判定（**批量口径**：业务锁生效）。
///
/// Q14/ADR-0002 的分界线是**动作的形状**，不是谁点的：
/// - 手动改**单个字段**（单曲页改一个字段）→ 业务锁放行；
/// - 批量/机器驱动的写入（写入文件批量刷盘、批量接受、整理归档、自动流程）
///   → 业务锁生效，曲目/字段被跳过并给出原因。
///
/// 「写入文件」是批量刷盘，所以按 `manual = false` 判定：engine/selfprotect 拦一切，
/// business 也拦（用户加锁正是为了「别让机器改我的文件」）。
///
/// 作用域五档（库/目录/专辑/曲目/字段）都在继承链上生效：
/// - `readonly`：整首跳过（字段级则只跳该字段）；
/// - `nooverwrite`：只拦「覆盖非空值」的字段（文件里本来就有值）；
/// - `nomove`/`nosidecar`：与字段写入无关，不管。
pub fn write_file_locks(conn: &Connection, track_id: i64, changes: &[FieldChange]) -> WriteLocks {
    let mut out = WriteLocks::default();
    let Some(library_id) = crate::locks::library_of(conn, track_id) else {
        return out;
    };
    let rows = crate::locks::effective_locks(conn, track_id, library_id).unwrap_or_default();
    // 被锁住的字段名（字段级锁）：只管这几个字段，其余字段照写
    let locked_fields: Vec<String> = crate::locks::field_locks(conn, track_id)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, f)| f)
        .collect();
    for l in &rows {
        let Some(scope) = crate::locks::LockScope::parse(&l.scope) else {
            continue;
        };
        let effect =
            crate::locks::Effect::parse(&l.effect).unwrap_or(crate::locks::Effect::Readonly);
        match scope {
            crate::locks::LockScope::Field => {
                // 字段级锁：只管这一个字段（blocking_reason 内部会比对字段名）
                for ch in changes {
                    let key = ch.field.key();
                    if !locked_fields.iter().any(|f| f == &key) {
                        continue;
                    }
                    let overwrite = from_is_nonempty(ch.from.as_deref());
                    if crate::locks::blocking_reason(
                        l,
                        false,
                        crate::locks::Op::WriteField,
                        Some(key.as_str()),
                        overwrite,
                    )
                    .is_some()
                    {
                        push_field_block(&mut out, &key, "locked:field");
                    }
                }
            }
            _ => {
                // 整首级锁（库/目录/专辑/曲目）
                if effect == crate::locks::Effect::Readonly {
                    if crate::locks::blocking_reason(
                        l,
                        false,
                        crate::locks::Op::WriteField,
                        None,
                        false,
                    )
                    .is_some()
                    {
                        out.track_block = Some(format!("locked:{}", scope.as_str()));
                        break;
                    }
                } else if effect == crate::locks::Effect::NoOverwrite {
                    // 禁覆盖：只拦「覆盖非空值」的字段（文件里本来就有值）
                    for ch in changes {
                        let key = ch.field.key();
                        if !from_is_nonempty(ch.from.as_deref()) {
                            continue;
                        }
                        if crate::locks::blocking_reason(
                            l,
                            false,
                            crate::locks::Op::WriteField,
                            Some(key.as_str()),
                            true,
                        )
                        .is_some()
                        {
                            push_field_block(&mut out, &key, &format!("locked:{}", scope.as_str()));
                        }
                    }
                }
            }
        }
    }
    out
}

/// 「写入文件」的写入计划：目标标签集 + 待写字段 + 锁判定。
///
/// 预演与执行**共用这一份计算**（docs/08-quality.md §13）：
/// 预演说「要写」的地方，执行就真会写；预演说「锁住跳过」的地方，执行就跳过。
#[derive(Debug, Clone, Default)]
pub struct WritePlan {
    /// 文件路径（解析出来的实际文件）
    pub path: PathBuf,
    /// 数据库标签（`tag` 行真值）
    pub db: mt_core::TagSet,
    /// 全部字段变更（文件当前值 → 目标值，含被锁的）
    pub changes: Vec<FieldChange>,
    /// 可写的字段变更
    pub writable: Vec<FieldChange>,
    /// 被锁跳过的字段（字段名 + 原因）
    pub locked: Vec<(String, String)>,
    /// 整首被拦下的原因（库/目录/专辑/曲目级的只读锁）
    pub track_block: Option<String>,
}

/// 写入计划算不出来时的原因（预演与执行共用同一套语义）。
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("曲目不存在")]
    TrackNotFound,
    #[error("文件不存在或库根未注册")]
    FileMissing,
    #[error("读取标签失败: {0}")]
    Read(String),
    #[error("数据库: {0}")]
    Db(#[from] mt_db::RepoError),
}

/// 算「写入文件」的计划：读文件 → 读库 → 目标标签集 → 锁判定。
///
/// 不写任何东西（纯读），所以预演可以放心地同步调用。
pub fn plan_write_file(
    conn: &Connection,
    track_id: i64,
    music_dir: Option<&Path>,
) -> Result<WritePlan, PlanError> {
    let path = resolve_path(conn, track_id, music_dir).ok_or(PlanError::TrackNotFound)?;
    if !path.exists() {
        return Err(PlanError::FileMissing);
    }
    // 无标签的文件（ReadError::NoTag）按「当前无标签」处理：
    // 把库值整个刷进去正是这种文件最需要的事；解析失败等其它错误照常报错。
    let file_tags: mt_core::TagSet = match mt_tagger::read::read_file(&path) {
        Ok(r) => r.tags,
        Err(mt_tagger::read::ReadError::NoTag) => mt_core::TagSet::default(),
        Err(e) => return Err(PlanError::Read(e.to_string())),
    };
    let db_tags: mt_core::TagSet =
        mt_db::repo::current_tags_from_tag_row(conn, TrackId(track_id))?.unwrap_or_default();
    // 目标标签集：只写「DB 里有值」的字段，DB 没值的字段保持文件原值（F1）
    let target = merge_target(&file_tags, &db_tags);
    let all = mt_core::diff(&file_tags, &target).changes;
    // 锁判定：批量口径，业务锁生效（F2）
    let locks = write_file_locks(conn, track_id, &all);
    let mut plan = WritePlan {
        path,
        db: db_tags,
        changes: all,
        writable: Vec::new(),
        locked: Vec::new(),
        track_block: locks.track_block,
    };
    if plan.track_block.is_some() {
        // 整首被锁：没有可写字段（原因由 track_block 带出去）
        return Ok(plan);
    }
    for ch in plan.changes.clone() {
        let key = ch.field.key();
        match locks.field_blocks.iter().find(|(f, _)| *f == key) {
            Some((_, reason)) => plan.locked.push((key, reason.clone())),
            None => plan.writable.push(ch),
        }
    }
    Ok(plan)
}

/// **写入文件**（GLOSSARY）：把数据库的标签真值刷进音频文件。
///
/// 独立、显式的动作（ADR-0001）：复用 mt-tagger 的原子替换 + 写前快照
/// （`write_tags_inner`），成功后：
/// 1. 回读文件标签并同步 `tag` 表；
/// 2. 落一条**文件级**历史版本（`snapshot` 非空，I6）；
/// 3. 清掉**待写盘**标记（库与文件重新一致）。
///
/// 库与文件已经一致时是 noop（顺手清掉残留的待写盘标记）。
/// `origin` 记进 commit reason（如 `write-file` / `batch`），便于审计区分。
///
/// 两条铁律：
/// - **只写「DB 里有值」的字段**（红线，详见 `merge_target`）：DB 里没有的字段
///   保持文件原值，绝不生成 `to: None` 的变更；
/// - **锁按批量口径判定**（Q14/ADR-0002）：业务锁对批量刷盘生效，
///   被锁的曲目/字段跳过并回报原因（`locked:track` / `locked:field` …）。
pub fn write_tags_to_file(
    conn: &Connection,
    data_dir: &Path,
    music_dir: Option<&Path>,
    track_id: i64,
    origin: Option<&str>,
    request_id: Option<&str>,
) -> Result<WriteResultDto, PatchError> {
    if let Some(cached) = replay_cached(conn, request_id) {
        return Ok(cached);
    }

    // —— 写入计划（预演与执行**同一份计算**）——
    // 目标标签集（F1）、待写字段、锁判定（F2）都在这里算好，
    // 预演接口用的是同一个函数，所以「预演说要写」执行就真会写。
    let plan = plan_write_file(conn, track_id, music_dir).map_err(|e| match e {
        PlanError::TrackNotFound => PatchError::TrackNotFound,
        PlanError::FileMissing => PatchError::FileMissing,
        PlanError::Read(m) => PatchError::Tagger(m),
        PlanError::Db(e) => PatchError::Repo(e),
    })?;

    // —— 锁（批量口径）：整首被锁 → 整首跳过，回报原因 ——
    if let Some(reason) = &plan.track_block {
        tracing::info!(track_id, reason = %reason, "write-file: 被锁跳过");
        log_skip(conn, track_id, reason, &[]);
        let skipped: Vec<mt_api::SkippedFieldDto> = plan
            .changes
            .iter()
            .map(|ch| mt_api::SkippedFieldDto {
                field: ch.field.key(),
                reason: reason.clone(),
            })
            .collect();
        if skipped.is_empty() {
            // 本来就没东西可写：锁不改变任何事实
            return Ok(noop_dto(track_id as i32));
        }
        return Ok(skipped_dto(track_id as i32, skipped));
    }

    // —— 字段级锁：命中的字段单独跳过并留审计，其余字段照写 ——
    if !plan.locked.is_empty() {
        tracing::info!(
            track_id,
            fields = plan.locked.len(),
            "write-file: 字段级锁命中，跳过这些字段"
        );
        log_skip(
            conn,
            track_id,
            "locked:field",
            &plan
                .locked
                .iter()
                .map(|(f, _)| f.clone())
                .collect::<Vec<_>>(),
        );
    }
    if plan.writable.is_empty() {
        // 库与文件一致（或差异全被字段锁挡住）：没有要写的字段；
        // 库与文件一致时顺手清掉残留的待写盘标记。
        if plan.locked.is_empty() {
            let _ = mt_db::repo::set_pending_write(conn, TrackId(track_id), false);
            return Ok(noop_dto(track_id as i32));
        }
        let skipped: Vec<mt_api::SkippedFieldDto> = plan
            .locked
            .iter()
            .map(|(field, reason)| mt_api::SkippedFieldDto {
                field: field.clone(),
                reason: reason.clone(),
            })
            .collect();
        return Ok(skipped_dto(track_id as i32, skipped));
    }
    let patch = TagPatch {
        changes: plan.writable.clone(),
    };
    let source = ConfirmSourceDto::User;
    let confirmed = ConfirmedPatch::new(patch, source_of(&source).0);

    let jdir = data_dir.join("journal");
    let sdir = data_dir.join("snapshots");
    let _ = std::fs::create_dir_all(&jdir);
    let _ = std::fs::create_dir_all(&sdir);
    let ctx = mt_tagger::write::WriteContext {
        journal: mt_tagger::journal::Journal::new(&jdir).ok(),
        snapshot_dir: Some(sdir),
    };

    let outcome = mt_tagger::write::write_tags_inner(
        &plan.path,
        &confirmed,
        mt_tagger::write::WriteOptions::default(),
        &ctx,
    )
    .map_err(|e| PatchError::Tagger(e.to_string()))?;

    let dto = match outcome {
        mt_tagger::write::WriteOutcome::Noop => {
            // 库与文件一致：清待写盘，不产生版本（无写入不落版本，I6 口径）
            let _ = mt_db::repo::set_pending_write(conn, TrackId(track_id), false);
            noop_dto(track_id as i32)
        }
        mt_tagger::write::WriteOutcome::Written { fields } => {
            // 写后回读，版本记录以文件真实状态为准
            let after: mt_core::TagSet = mt_tagger::read::read_file(&plan.path)
                .map_err(|e| PatchError::Tagger(e.to_string()))?
                .tags;
            // 回写数据库：写过的字段取**文件里的真值**；
            // 被锁跳过的字段保留**库里的值**——否则用户加锁保住的字段
            // 会被文件旧值悄悄抹掉（锁反而成了覆盖的手段）。
            let merged = merge_after_write(&plan.db, &after, &plan.writable);
            let library_id: Option<i64> = conn
                .query_row(
                    "SELECT library_id FROM track WHERE id=?1",
                    params![track_id],
                    |r| r.get(0),
                )
                .ok();
            let reason = origin.unwrap_or("write-file");
            // 待写盘：被锁跳过的字段仍然有偏差 → 保留「待写盘」，不许假装一致
            let still_ahead = plan.locked.iter().any(|(field, _)| {
                let Some(f) = mt_core::Field::from_key(field) else {
                    return false;
                };
                field_value(&plan.db, &f) != field_value(&after, &f)
            });
            // 决策审计：写文件同样记「当时凭什么写」。
            let audit_req = PatchRequest {
                track_id: track_id as i32,
                changes: Vec::new(),
                source,
                request_id: None,
                confidence: None,
                margin: None,
                origin: None,
                batch_id: None,
            };
            let effective_level = effective_automation_level(conn, &source, track_id);
            // 写入来源：`write_tags_to_file` 的调用方给的值（write-file / revert:…）
            // 已经带在参数上；请求里不再重复一份，避免两处口径。
            let decision = decision_json(
                conn,
                &audit_req,
                effective_level,
                fields,
                origin,
                &[],
                &std::collections::HashSet::new(),
                &[],
            );

            // —— 落库：**一个事务**（I6 / #1002）——
            // 文件已经被原子替换，不可能再回滚；这一步若拆成多条独立提交，
            // 任一失败都会留下「文件已改、库没记账」或「tag 行已改、版本链没有」。
            // 以前这里就是那样：用户看到「写入失败」，而文件其实已经改了。
            // 与 `accept_proposal` 同一口径，也不再经 `save_version_with_snapshot`
            // （它自带事务，嵌进来会报「cannot start a transaction within a transaction」）。
            let version_id: i64 = {
                let tx = conn.unchecked_transaction()?;
                let commit: CommitId = mt_db::create_commit(&tx, library_id, "user", Some(reason))?;
                let json = mt_db::tags_json(&merged)?;
                let hash = mt_db::stable_hash(&json);
                let extras = serde_json::to_string(&merged.extras).unwrap_or_else(|_| "{}".into());
                // ① tag 表（列表/详情立刻能读到新值）
                mt_db::repo::upsert_tag_row(&tx, track_id, &merged, &extras, &hash)?;
                // ② 文件级历史版本：snapshot 非空（写文件留了快照/journal，ADR-0001）
                tx.execute(
                    "INSERT INTO tag_version (track_id, commit_id, tags_hash, tags_json, snapshot)
                     VALUES (?1, ?2, ?3, ?4, 'file')",
                    params![track_id, commit.get(), hash, json],
                )?;
                let version_id = tx.last_insert_rowid();
                // ③ 派生搜索键 + track.tags_hash（列表/搜索/徽标立刻跟随）
                let keys = mt_core::search_keys(&merged);
                tx.execute(
                    "UPDATE track SET title_norm=?2, artist_norm=?3, album_norm=?4,
                        title_py=?5, artist_py=?6, album_py=?7, tags_hash=?8 WHERE id=?1",
                    params![
                        track_id,
                        keys.title_norm,
                        keys.artist_norm,
                        keys.album_norm,
                        keys.title_py,
                        keys.artist_py,
                        keys.album_py,
                        hash
                    ],
                )?;
                // ④ 待写盘位（被锁字段仍有偏差时为 true）
                mt_db::repo::set_pending_write(&tx, TrackId(track_id), still_ahead)?;
                // ⑤ 决策审计与版本行同生共死（以前是 `let _ =` 尽力而为）
                tx.execute(
                    "UPDATE tag_version SET decision_json=?1 WHERE id=?2",
                    params![decision.to_string(), version_id],
                )?;
                tx.commit()?;
                version_id
            };
            tracing::info!(target: "mt_server::patches", track_id, fields,
                version_id, pending = still_ahead, "write-file: 已写入文件");
            WriteResultDto {
                track_id: track_id as i32,
                outcome: "written".to_string(),
                version_id: Some(version_id as i32),
                fields: fields as u32,
                skipped: Vec::new(),
            }
        }
    };

    if let Some(rid) = request_id {
        cache_result(conn, Some(rid), &dto);
    }
    Ok(dto)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 测试兼容垫片：旧用例里的「写入」现在就是**接受建议**（只写库，ADR-0001）。
    /// 文件路径参数保留是为了让旧用例少改（接受路径不再需要它们）。
    fn accept_for_test(
        conn: &Connection,
        _data_dir: &Path,
        _music_dir: Option<&Path>,
        req: &PatchRequest,
    ) -> Result<WriteResultDto, PatchError> {
        accept_proposal(conn, req, None)
    }

    fn silence_wav(path: &Path) {
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-patch-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        silence_wav(&dir.join("root/a.wav"));
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        Env { dir, conn }
    }

    fn req(track_id: i32, changes: Vec<(&str, Option<&str>)>) -> PatchRequest {
        PatchRequest {
            track_id,
            changes: changes
                .into_iter()
                .map(|(f, to)| mt_api::FieldChangeDto {
                    field: f.to_string(),
                    from: None,
                    to: to.map(|s| s.to_string()),
                })
                .collect(),
            source: ConfirmSourceDto::User,
            request_id: None,
            // 手动写入：不需要置信度（绕过分级）
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        }
    }

    /// ADR-0001 核心：**接受建议只写库**。
    ///
    /// 断言：文件 mtime 与内容不变、`tag` 表已更新、`pending_write=1`、
    /// 落的是**标签级**版本（snapshot=NULL）、幂等重放不重复。
    #[test]
    fn accept_writes_db_only_and_marks_pending() {
        let e = env("accept-db");
        let mtime_before = std::fs::metadata(e.dir.join("root/a.wav"))
            .unwrap()
            .modified()
            .unwrap();
        let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

        let mut r = req(
            1,
            vec![
                ("title", Some("晴天")),
                ("artist", Some("周杰伦")),
                ("year", Some("2003")),
            ],
        );
        r.request_id = Some("rid-1".to_string());
        let dto = accept_proposal(&e.conn, &r, None).unwrap();
        assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
        assert_eq!(dto.fields, 3);
        assert!(dto.version_id.is_some());

        // ① 音频文件一个字节都没变
        assert_eq!(
            std::fs::read(e.dir.join("root/a.wav")).unwrap(),
            bytes_before,
            "接受建议不得改动音频文件"
        );
        let mtime_after = std::fs::metadata(e.dir.join("root/a.wav"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(mtime_before, mtime_after, "文件 mtime 不得变化");

        // ② tag 表已更新
        let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(tags.title.as_deref(), Some("晴天"));
        assert_eq!(tags.artist.as_deref(), Some("周杰伦"));

        // ③ 待写盘置位
        assert!(
            mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
            "接受后必须标待写盘"
        );

        // ④ 标签级版本：恰好一条，snapshot 为 NULL
        let (n, snap): (i64, Option<String>) = e
            .conn
            .query_row(
                "SELECT count(*), max(snapshot) FROM tag_version WHERE track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, 1);
        assert!(snap.is_none(), "只写库的版本是标签级（snapshot=NULL）");

        // 幂等重放：不新增版本
        let replay = accept_proposal(&e.conn, &r, None).unwrap();
        assert_eq!(replay.version_id, dto.version_id);
        let n2: i64 = e
            .conn
            .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n2, 1, "重放不得重复写版本");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 回归（issue #228 / #255）：Discogs/额外候选字段写成 `extra:label`、
    /// `extra:catalog_no`、`extra:track_total`，而详情面板按裸 key 查字段来源。
    /// 接受建议后 `tag_field_source` 必须存归一化字段名 **和完整的
    /// (source, confidence)**：空 source 或 NULL confidence 会丢徽标（issue #255）。
    /// 被闸门跳过的 extra 字段不得留下 canonical 来源行（issue #247）。
    #[test]
    fn accept_normalizes_extra_prefix_in_field_source() {
        let e = env("accept-extra-prefix-source");
        // 工程锁连手动编辑也拦：`extra:barcode` 是本批的 gate-skipped 字段。
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('engine','readonly','field',?1,'sys')",
                params![crate::locks::field_key(1, "extra:barcode")],
            )
            .unwrap();

        let r = req(
            1,
            vec![
                ("extra:label", Some("环球唱片")),
                ("extra:catalog_no", Some("PCS-7088")),
                ("extra:track_total", Some("12")),
                ("extra:barcode", Some("9787000000000")),
            ],
        );
        let dto = accept_proposal(&e.conn, &r, None).unwrap();
        assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
        assert_eq!(dto.fields, 3, "只应写入三个 accepted 字段");
        assert_eq!(dto.skipped.len(), 1, "另一个 extra 字段应被闸门跳过");
        assert_eq!(dto.skipped[0].field, "extra:barcode");
        assert_eq!(dto.skipped[0].reason, "locked:field");

        let sources = mt_db::repo::field_sources(&e.conn, 1).unwrap();
        // 全元组断言：field / source / confidence 任一不对都失败——
        // 旧测试只断言 field == "label"，空 source / NULL confidence 也能过（issue #255）。
        let tuples: Vec<(&str, &str, Option<f64>)> = sources
            .iter()
            .map(|row| (row.0.as_str(), row.1.as_str(), row.2))
            .collect();
        assert_eq!(
            tuples,
            vec![
                ("catalog_no", "user", Some(1.0)),
                ("label", "user", Some(1.0)),
                ("track_total", "user", Some(1.0)),
            ],
            "extra 前缀必须归一化，且 (field, source, confidence) 必须完整：{tuples:?}"
        );
        assert!(
            !sources
                .iter()
                .any(|row| row.0 == "barcode" || row.0 == "extra:barcode"),
            "gate-skipped extra 不得留下 canonical 来源行：{sources:?}"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 回归（issue #247）：混合请求里被闸门跳过的 extra 字段不能留下字段来源。
    /// 只写 kept 的标签，来源记录也必须只覆盖真正写过的字段。
    #[test]
    fn accept_records_field_source_only_for_written_extra_fields() {
        let e = env("accept-extra-source-kept-only");
        // 工程锁连手动编辑也拦：`extra:catalog_no` 是本批的 gate-skipped 字段。
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('engine','readonly','field',?1,'sys')",
                params![crate::locks::field_key(1, "extra:catalog_no")],
            )
            .unwrap();

        let r = req(
            1,
            vec![
                ("extra:label", Some("环球唱片")),
                ("extra:catalog_no", Some("PCS-7088")),
            ],
        );
        let dto = accept_proposal(&e.conn, &r, None).unwrap();
        assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
        assert_eq!(dto.fields, 1, "只应写入一个 accepted 字段");
        assert_eq!(dto.skipped.len(), 1, "另一个 extra 字段应被闸门跳过");
        assert_eq!(dto.skipped[0].field, "extra:catalog_no");
        assert_eq!(dto.skipped[0].reason, "locked:field");

        let sources = mt_db::repo::field_sources(&e.conn, 1).unwrap();
        let accepted = sources
            .iter()
            .find(|row| row.0 == "label")
            .expect("accepted extra 必须有字段来源");
        assert_eq!(
            (accepted.0.as_str(), accepted.1.as_str(), accepted.2),
            ("label", "user", Some(1.0)),
            "accepted 行的字段/来源/置信度必须正确"
        );
        assert!(
            !sources
                .iter()
                .any(|row| row.0 == "catalog_no" || row.0 == "extra:catalog_no"),
            "gate-skipped extra 不得留下 canonical 来源行：{sources:?}"
        );
        assert_eq!(sources.len(), 1, "只应记录真正写过的字段：{sources:?}");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **写入文件**：把库里已接受的值刷进音频文件；成功后清待写盘、
    /// 落一条**文件级**版本（snapshot 非空，I6）。
    #[test]
    fn write_tags_to_file_flushes_db_and_clears_pending() {
        let e = env("write-file");
        // 先接受（只写库）
        let r = req(1, vec![("title", Some("晴天")), ("artist", Some("周杰伦"))]);
        accept_proposal(&e.conn, &r, None).unwrap();
        assert!(mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap());
        let before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

        let dto = write_tags_to_file(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            1,
            Some("write-file"),
            Some("wf-1"),
        )
        .unwrap();
        assert_eq!(dto.outcome, "written", "写文件成功：{:?}", dto.skipped);
        assert!(dto.version_id.is_some());

        // ① 文件真的变了
        let after = std::fs::read(e.dir.join("root/a.wav")).unwrap();
        assert_ne!(before, after, "写文件必须改动音频文件");
        let tags = mt_tagger::read::read_file(e.dir.join("root/a.wav"))
            .unwrap()
            .tags;
        assert_eq!(tags.title.as_deref(), Some("晴天"));
        assert_eq!(tags.artist.as_deref(), Some("周杰伦"));

        // ② 待写盘已清
        assert!(
            !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
            "写文件成功后必须清待写盘"
        );

        // ③ 版本：接受 1 条（标签级）+ 写文件 1 条（文件级），append-only
        let (n, file_level): (i64, i64) = e
            .conn
            .query_row(
                "SELECT count(*), count(snapshot) FROM tag_version WHERE track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, 2, "接受 + 写文件各一条版本（I6）");
        assert_eq!(file_level, 1, "只有写文件落文件级版本（snapshot 非空）");

        // ④ 一次写盘 = **一个** commit，且版本行带决策审计（#1002）：
        // 这四步（commit / tag 行 / 版本 / 待写盘）现在同一个事务，缺一步就整笔回退。
        let commits: i64 = e
            .conn
            .query_row(
                "SELECT count(*) FROM commit_log WHERE reason='write-file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(commits, 1, "一次写盘只能落一个 commit");
        let decision: Option<String> = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=1 AND snapshot='file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            decision.as_deref().is_some_and(|d| !d.is_empty()),
            "写文件版本必须带决策审计（以前是 `let _ =` 尽力而为）"
        );

        // 幂等重放：返回同一结果、不新增版本
        let replay = write_tags_to_file(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            1,
            Some("write-file"),
            Some("wf-1"),
        )
        .unwrap();
        assert_eq!(replay.version_id, dto.version_id);
        let n2: i64 = e
            .conn
            .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n2, 2, "重放不得重复写版本");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 库与文件已经一致时，「写入文件」是 noop，并顺手清掉残留的待写盘标记。
    #[test]
    fn write_tags_to_file_is_noop_when_db_matches_file() {
        let e = env("wf-noop");
        // 文件先有标题，DB 与文件一致但 pending 位残留在 1
        let r = req(1, vec![("title", Some("同步的标题"))]);
        accept_proposal(&e.conn, &r, None).unwrap();
        // 手动把 pending 位留在 1、把文件改成与库一致（模拟用户手工对齐）
        let title: String = e
            .conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |x| x.get(0))
            .unwrap();
        let cp = mt_core::ConfirmedPatch::new(
            mt_core::TagPatch {
                changes: vec![mt_core::FieldChange {
                    field: mt_core::Field::Title,
                    from: None,
                    to: Some(title),
                }],
            },
            mt_core::ConfirmSource::User,
        );
        mt_tagger::write_tags(
            &e.dir.join("root/a.wav"),
            &cp,
            mt_tagger::write::WriteOptions::default(),
        )
        .unwrap();

        let dto = write_tags_to_file(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            1,
            None,
            None,
        )
        .unwrap();
        assert_eq!(dto.outcome, "noop");
        assert!(
            !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
            "库与文件一致后待写盘应被清掉"
        );
        let n: i64 = e
            .conn
            .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "无写入不落版本（I6 口径：只算成功写盘）");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// F1 回归（红线）：**写入文件不得抹掉文件里有、数据库里没有的标签**。
    ///
    /// 曾经的 bug：写入文件用 `diff(file_tags, db_tags)` 组补丁，对「文件有值、
    /// DB 无值」的字段产出 `to: None` —— 写进文件就是把该标签清空。
    /// DB 的 tag 行稀疏时必然发生（扫描没读到标签、set_pending_write 建空行）。
    /// 现在：只写 DB 里有的字段，DB 没有的字段保持文件原值。
    #[test]
    fn write_tags_to_file_keeps_fields_absent_in_db() {
        let e = env("wf-sparse-db");
        // 文件先带上标题与艺术家
        let cp = mt_core::ConfirmedPatch::new(
            mt_core::TagPatch {
                changes: vec![
                    mt_core::FieldChange {
                        field: mt_core::Field::Title,
                        from: None,
                        to: Some("文件里的标题".to_string()),
                    },
                    mt_core::FieldChange {
                        field: mt_core::Field::Artist,
                        from: None,
                        to: Some("文件里的艺术家".to_string()),
                    },
                ],
            },
            mt_core::ConfirmSource::User,
        );
        mt_tagger::write_tags(
            &e.dir.join("root/a.wav"),
            &cp,
            mt_tagger::write::WriteOptions::default(),
        )
        .unwrap();
        // DB 里只有 title（稀疏：artist 没有值），并且待写盘
        e.conn
            .execute(
                "INSERT INTO tag (track_id, title) VALUES (1, '库里的标题')",
                [],
            )
            .unwrap();
        e.conn
            .execute("UPDATE tag SET pending_write = 1 WHERE track_id = 1", [])
            .unwrap();

        let dto = write_tags_to_file(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            1,
            None,
            None,
        )
        .unwrap();
        assert_eq!(dto.outcome, "written", "应该写入：文件标题与库标题不同");

        // 读回文件：库里的 title 写进去了，但 artist 必须还在（DB 没有 ≠ 文件要清空）
        let tags = mt_tagger::read::read_file(e.dir.join("root/a.wav"))
            .unwrap()
            .tags;
        assert_eq!(
            tags.title.as_deref(),
            Some("库里的标题"),
            "DB 里的 title 应写进文件"
        );
        assert_eq!(
            tags.artist.as_deref(),
            Some("文件里的艺术家"),
            "DB 里没有的字段不得被清空（F1 红线）"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn empty_patch_is_noop_and_bad_field_rejected() {
        let e = env("noop");
        let dto = accept_for_test(&e.conn, &e.dir.join("data"), None, &req(1, vec![])).unwrap();
        assert_eq!(dto.outcome, "noop");
        assert_eq!(dto.fields, 0);

        let bad = req(1, vec![("no_such_field", Some("x"))]);
        assert!(matches!(
            accept_for_test(&e.conn, &e.dir.join("data"), None, &bad),
            Err(PatchError::BadField(_))
        ));
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn missing_track_is_rejected() {
        let e = env("missing");
        assert!(matches!(
            accept_for_test(
                &e.conn,
                &e.dir.join("data"),
                None,
                &req(999, vec![("title", Some("x"))])
            ),
            Err(PatchError::TrackNotFound)
        ));
        let _ = std::fs::remove_dir_all(e.dir);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod write_guard_tests {
    use super::*;
    use mt_api::{ConfirmSourceDto, FieldChangeDto};

    /// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
    fn accept_for_test(
        conn: &Connection,
        _data_dir: &Path,
        _music_dir: Option<&Path>,
        req: &PatchRequest,
    ) -> Result<WriteResultDto, PatchError> {
        accept_proposal(conn, req, None)
    }

    /// 造一个带标签的 wav（与 tests 模块里的同名助手等价，这里独立一份避免跨模块耦合）。
    fn silence_wav(path: &Path) {
        use std::io::Write;
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-guard-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        silence_wav(&dir.join("root/a.wav"));
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        Env { dir, conn }
    }

    fn add_lock(conn: &rusqlite::Connection, scope: &str, key: Option<&str>) {
        conn.execute(
            "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business',?1,?2,'u')",
            params![scope, key],
        )
        .unwrap();
    }

    fn lock_with(
        conn: &rusqlite::Connection,
        kind: &str,
        effect: &str,
        scope: &str,
        key: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES (?1,?2,?3,?4,'u')",
            params![kind, effect, scope, key],
        )
        .unwrap();
    }

    /// ADR-0002：四种 effect 在整套写入准入门上各自拦什么。
    #[test]
    fn effects_gate_admission() {
        let e = env("effects");
        let policy = ConfirmSourceDto::Policy { level: 2 };
        // readonly：自动写入全拦
        lock_with(&e.conn, "business", "readonly", "track", Some("1"));
        assert!(matches!(
            write_admission(&e.conn, 1, &policy, Some(0.99), crate::policy::Level::L2),
            Admission::Blocked(_)
        ));
        e.conn.execute("DELETE FROM lock", []).unwrap();
        // nooverwrite：不带覆盖上下文放行；带覆盖拦下
        lock_with(&e.conn, "business", "nooverwrite", "field", Some("1:title"));
        let fill = WriteCheck {
            field: Some("title"),
            overwrite: false,
            ..Default::default()
        };
        let cover = WriteCheck {
            field: Some("title"),
            overwrite: true,
            ..Default::default()
        };
        assert_eq!(
            write_admission_for(
                &e.conn,
                1,
                &policy,
                Some(0.99),
                crate::policy::Level::L2,
                fill
            ),
            Admission::Allow
        );
        assert_eq!(
            write_admission_for(
                &e.conn,
                1,
                &policy,
                Some(0.99),
                crate::policy::Level::L2,
                cover
            ),
            Admission::Blocked("locked:field".into())
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        // nomove / nosidecar 不影响字段写入，但拦对应动作
        lock_with(&e.conn, "business", "nomove", "track", Some("1"));
        let mv = WriteCheck {
            op: crate::locks::Op::Move,
            ..Default::default()
        };
        assert_eq!(
            write_admission_for(
                &e.conn,
                1,
                &ConfirmSourceDto::User,
                None,
                crate::policy::Level::L0,
                mv
            ),
            Admission::Blocked("locked:track".into())
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "business", "nosidecar", "library", Some("1"));
        let sc = WriteCheck {
            op: crate::locks::Op::Sidecar,
            ..Default::default()
        };
        assert_eq!(
            write_admission_for(
                &e.conn,
                1,
                &ConfirmSourceDto::User,
                None,
                crate::policy::Level::L0,
                sc
            ),
            Admission::Blocked("locked:library".into())
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// Q14：业务锁不挡手动写入，engine/selfprotect 挡。
    #[test]
    fn manual_write_bypasses_business_but_not_engine_locks() {
        let e = env("manual-effects");
        lock_with(&e.conn, "business", "readonly", "track", Some("1"));
        assert_eq!(
            write_admission(
                &e.conn,
                1,
                &ConfirmSourceDto::User,
                None,
                crate::policy::Level::L0
            ),
            Admission::Allow,
            "业务锁不挡手动"
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "engine", "readonly", "track", Some("1"));
        assert_eq!(
            write_admission(
                &e.conn,
                1,
                &ConfirmSourceDto::User,
                None,
                crate::policy::Level::L0
            ),
            Admission::Blocked("locked:track".into()),
            "工程锁挡手动"
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "selfprotect", "readonly", "library", Some("1"));
        assert_eq!(
            write_admission(
                &e.conn,
                1,
                &ConfirmSourceDto::User,
                None,
                crate::policy::Level::L0
            ),
            Admission::Blocked("locked:library".into()),
            "自保锁挡手动"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    fn policy_req(confidence: Option<f32>) -> PatchRequest {
        PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("自动改的".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: None,
            confidence,
            margin: None,
            origin: None,
            batch_id: None,
        }
    }

    /// #10 AC3 选项 A（人工裁决「按档降级」）：某档（源 × 置信度段 × 文件类型）
    /// 抽检失准时，**只有这一档**的自动写入降级为建议；其它档照写。
    ///
    /// 档键的「源」就是 `accept_proposal_with_conflicts` 收到的 `source_name`
    /// （批量自动接受从提案 payload 取），与抽检落库写进 `origin` 的是同一个字符串。
    /// 这里按该键种统计行，并换一个源名/段/类型各验一次——闸门若另算一个源名
    /// （例如 `policy-L1`），第一条断言就会失败。
    #[test]
    fn degraded_band_downgrades_only_that_stratum() {
        let e = env("band-degraded");
        e.conn
            .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
            .unwrap();
        // 30 条样本、10 条正确 → Wilson 下界约 0.19，远低于 0.95
        e.conn
            .execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
                [],
            )
            .unwrap();

        let req = policy_req(Some(0.96)); // 档 = 0.95-0.99，与统计行同档同类型
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
        assert!(kept.is_empty(), "失准档的自动写入必须全部降级为建议");
        assert_eq!(skipped.len(), 1, "只改了 title 一个字段");
        assert!(
            skipped[0].reason.starts_with("policy:band_degraded:"),
            "跳过原因要说清是「按档降级」而不是置信度不够：{}",
            skipped[0].reason
        );
        assert!(
            skipped[0].reason.contains("0.19"),
            "原因里要带该档的 Wilson 下界，便于用户分辨档位：{}",
            skipped[0].reason
        );

        // 换一个源名：同一段/类型下没有统计行 = 未失准，照写。
        // 这条同时钉住「闸门查的就是调用方给的源名」，而不是某个内部标签。
        let (kept, skipped) = gate_and_filter(&e.conn, &req, 1, &[], Some("qq"), None).unwrap();
        assert_eq!(kept.len(), 1, "别的数据源不受影响");
        assert!(skipped.is_empty());

        // 没给源名的旧路径（手动接受 / 导入）不参与按档降级。
        let (kept, skipped) = gate_and_filter(&e.conn, &req, 1, &[], None, None).unwrap();
        assert_eq!(kept.len(), 1, "取不到源名时按档降级不生效（全局熔断照旧）");
        assert!(skipped.is_empty());

        // 同一条统计行不影响**别的置信度段**：0.995 落在 ge0.99，没有样本 = 未失准。
        let mut other_band = policy_req(Some(0.995));
        other_band.changes[0].to = Some("另一个来源的标题".into());
        let (kept, skipped) =
            gate_and_filter(&e.conn, &other_band, 1, &[], Some("musicbrainz"), None).unwrap();
        assert_eq!(kept.len(), 1, "未失准的档照旧自动写入");
        assert!(skipped.is_empty(), "未失准的档不该有跳过原因");

        // 也不影响**别的文件类型**：同段同源、换成 mp3。
        e.conn
            .execute("UPDATE track SET rel_path='a.mp3' WHERE id=1", [])
            .unwrap();
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
        assert_eq!(kept.len(), 1, "flac 档失准不该拦下 mp3 档");
        assert!(skipped.is_empty());
    }

    /// 按档熔断的样本门槛与全局熔断同一份（`BreakCfg::default().min_samples = 30`）：
    /// 29 条样本不下结论（照写），第 30 条才降级。
    #[test]
    fn degraded_band_requires_min_samples() {
        let e = env("band-min-samples");
        // 全局自动化级别默认 L1；这里要测「L3 的 0.86 本来能写」，先把级别调到 3。
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level', '3')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [],
            )
            .unwrap();
        // L3 门槛 0.85、地板对 L3 不生效 → 0.86 本来能写；档 = lt0.90。
        let mut req = policy_req(Some(0.86));
        req.source = ConfirmSourceDto::Policy { level: 3 };
        e.conn
            .execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|lt0.90|other', 29, 0, unixepoch())",
                [],
            )
            .unwrap();
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
        assert_eq!(kept.len(), 1, "29 条样本不足以下「这一档不行」的结论");
        assert!(skipped.is_empty());

        // 第 30 条样本（仍然全错）→ 达到门槛且下界 < 0.95 → 降级
        e.conn
            .execute(
                "UPDATE precision_stat SET sample_count = 30
                 WHERE source_name = 'musicbrainz|lt0.90|other'",
                [],
            )
            .unwrap();
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
        assert!(kept.is_empty(), "样本够了且下界跌破阈值就必须降级");
        assert!(
            skipped[0].reason.starts_with("policy:band_degraded:"),
            "{}",
            skipped[0].reason
        );
    }

    /// 阈值边界：样本够但 Wilson 下界 **≥ 0.95** 时不降级（200/200 → 0.981）。
    #[test]
    fn degraded_band_respects_wilson_floor() {
        let e = env("band-floor");
        e.conn
            .execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|ge0.99|other', 200, 200, unixepoch())",
                [],
            )
            .unwrap();
        let (kept, skipped) = gate_and_filter(
            &e.conn,
            &policy_req(Some(0.995)),
            1,
            &[],
            Some("musicbrainz"),
            None,
        )
        .unwrap();
        assert_eq!(kept.len(), 1, "下界 0.981 ≥ 0.95，这一档仍然可信");
        assert!(skipped.is_empty());
    }

    /// #474-4：自动化提案（被分级/按档降级拦下后进复核队列）必须带上产生它的源名。
    /// 批量接受从 `$.proposals[].source` 取源名做按档降级；提案不带 source 时重试
    /// `source_name=None`，失准档的自动写入会被静默放行——这是写入闸门上的真实风险。
    #[test]
    fn queued_automation_proposal_keeps_source_for_band_degraded_retry() {
        let e = env("band-retry-source");
        e.conn
            .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
                [],
            )
            .unwrap();

        // 第一次（真刮削提案带 musicbrainz）：失准档 → 全跳过并进复核队列
        let req = policy_req(Some(0.96));
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
        assert!(kept.is_empty(), "失准档第一次必须拦下");
        assert!(
            skipped[0].reason.starts_with("policy:band_degraded:"),
            "{}",
            skipped[0].reason
        );

        // 队列里的自动化提案必须带 source，否则批量重试取不到源名
        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let root: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let first = root["proposals"][0].clone();
        assert_eq!(
            first["source"].as_str(),
            Some("musicbrainz"),
            "自动化提案必须带上产生它的源名，否则重试时按档降级失效：{payload}"
        );
        assert_eq!(first["origin"].as_str(), Some("automation"));

        // 模拟批量重试：用队列提案里的 source 再判一次，仍须被同一档降级
        let source = first["source"].as_str().map(str::to_string);
        let (kept2, skipped2) =
            gate_and_filter(&e.conn, &req, 1, &[], source.as_deref(), None).unwrap();
        assert!(kept2.is_empty(), "重试仍须被失准档拦下");
        assert!(skipped2[0].reason.starts_with("policy:band_degraded:"));
    }

    /// 业务锁：被锁的曲目，自动写回必须被跳过。
    #[test]
    fn locked_track_blocks_automatic_write() {
        let e = env("locked");
        add_lock(&e.conn, "track", Some("1"));
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::Policy { level: 1 },
            Some(0.99),
            crate::policy::Level::L1,
        );
        assert_eq!(a, Admission::Blocked("locked:track".into()), "被锁应被拦下");
    }

    /// 库级锁覆盖曲目级。
    #[test]
    fn library_lock_blocks_any_track() {
        let e = env("liblock");
        // 库级锁按 library_id 匹配：target_key 存库 id
        add_lock(&e.conn, "library", Some("1"));
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::Policy { level: 1 },
            Some(0.99),
            crate::policy::Level::L1,
        );
        assert_eq!(a, Admission::Blocked("locked:library".into()));
    }

    /// 手动写入（用户自己改）不被锁与分级挡住。
    #[test]
    fn manual_write_is_always_allowed() {
        let e = env("manual");
        add_lock(&e.conn, "track", Some("1"));
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0,
        );
        assert_eq!(a, Admission::Allow, "手动写入应放行");
    }

    /// CSV 导入是用户显式给的值 → 放行（不被 L1「只补空」挡住）。
    #[test]
    fn import_is_allowed() {
        let e = env("import");
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::Import,
            Some(1.0),
            crate::policy::Level::L1,
        );
        assert_eq!(a, Admission::Allow);
    }

    /// L0（只读）下自动写回必须被拦下。
    #[test]
    fn level_l0_blocks_automatic_write() {
        let e = env("l0");
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::Policy { level: 0 },
            Some(0.99),
            crate::policy::Level::L0,
        );
        assert_eq!(a, Admission::Blocked("policy:L0".into()));
    }

    /// 自动写入没带置信度 → 不写（证明不了精度就别写）。
    #[test]
    fn automatic_write_without_confidence_is_blocked() {
        let e = env("noconf");
        let a = write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::Policy { level: 1 },
            None,
            crate::policy::Level::L1,
        );
        assert_eq!(a, Admission::Blocked("no_confidence".into()));
    }

    /// 每库级别以前只写不读：这个库设了 L0（只建议），实际照写。
    #[test]
    fn per_library_level_takes_effect() {
        let e = env("lib-level");
        // 全局放开到 L3
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let track_id: i64 = e
            .conn
            .query_row("SELECT id FROM track LIMIT 1", [], |r| r.get(0))
            .unwrap();

        // 没设每库级别 → 跟全局（L3）
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
            crate::policy::Level::L3,
            "没设每库级别时应跟全局"
        );

        // 这个库显式设成 L0 → 只建议
        crate::libraries::set_level(&e.conn, 1, "L0").unwrap();
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
            crate::policy::Level::L0,
            "每库级别必须真的参与判定"
        );

        // 设成 L2 → 覆盖已有字段的级别
        crate::libraries::set_level(&e.conn, 1, "L2").unwrap();
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
            crate::policy::Level::L2,
            "每库级别应覆盖全局"
        );

        // 留空 = 跟随全局
        crate::libraries::set_level(&e.conn, 1, "").unwrap();
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
            crate::policy::Level::L3,
            "留空应回到全局"
        );

        // 请求声明的等级永远封顶：每库 L3 也只能按请求的来
        crate::libraries::set_level(&e.conn, 1, "L3").unwrap();
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 1 }, track_id),
            crate::policy::Level::L1,
            "请求声明的等级应封顶"
        );
    }

    /// #47：批量接受声明的级别必须取「当前生效级别」，不能写死 L1。
    /// 表内同时锁定 L0 / Suspended / readOnly 三道闸门：配置 → 请求级别 →
    /// 生效级别 → 准入结果，任何一环回退都会让对应新行变红。
    /// Probation 与 Auto 的差别只在「不许覆盖」（见 `policy::decide`）：
    /// 该行的字段是空的（`from: None`），所以补空仍放行，这条钉的是状态传播值。
    /// 覆盖被拒的路径由 `probation_only_fills_empty_fields` 守护，
    /// 真正的全量降级传播由 Suspended 行守护（它必须被闸门拦下）。
    #[test]
    fn batch_accept_source_uses_effective_level_table() {
        let e = env("batch-accept-source-level");
        let track_id: i64 = e
            .conn
            .query_row("SELECT id FROM track LIMIT 1", [], |r| r.get(0))
            .unwrap();

        // (场景, 全局, 每库, 熔断状态, readOnly 锁, 期望级别, 期望保留数, 期望首个跳过原因)
        for (
            case,
            global,
            per_lib,
            circuit,
            readonly_lock,
            expected_level,
            expected_kept,
            expected_reason,
        ) in [
            ("global L1", "1", "", "Auto", false, 1u8, 1, None),
            ("global L2", "2", "", "Auto", false, 2, 1, None),
            ("global L3", "3", "", "Auto", false, 3, 1, None),
            ("global L0", "0", "", "Auto", false, 0, 0, Some("policy:L0")),
            (
                "per-lib L0",
                "3",
                "L0",
                "Auto",
                false,
                0,
                0,
                Some("policy:L0"),
            ),
            ("per-lib L3", "1", "L3", "Auto", false, 3, 1, None),
            ("Probation", "3", "", "Probation", false, 3, 1, None),
            (
                "Suspended",
                "3",
                "",
                "Suspended",
                false,
                3,
                0,
                Some("policy:L3"),
            ),
            (
                "readOnly",
                "3",
                "",
                "Auto",
                true,
                3,
                0,
                Some("locked:track"),
            ),
        ] {
            // 每行独立：清掉上一行的锁、熔断状态与复核队列。
            e.conn.execute("DELETE FROM lock", []).unwrap();
            e.conn
                .execute("DELETE FROM preference WHERE key='circuit.state'", [])
                .unwrap();
            e.conn
                .execute(
                    "DELETE FROM scrape_proposal WHERE track_id=?1",
                    params![track_id],
                )
                .unwrap();
            e.conn
                .execute(
                    "INSERT INTO preference (key, value) VALUES ('automation_level',?1)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![global],
                )
                .unwrap();
            crate::libraries::set_level(&e.conn, 1, per_lib).unwrap();
            e.conn
                .execute(
                    "INSERT INTO preference (key, value) VALUES ('circuit.state',?1)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![circuit],
                )
                .unwrap();
            let expected_circuit = match circuit {
                "Probation" => mt_core::CircuitState::Probation,
                "Suspended" => mt_core::CircuitState::Suspended,
                _ => mt_core::CircuitState::Auto,
            };
            assert_eq!(
                crate::automation::circuit_state(&e.conn),
                expected_circuit,
                "{case}: 熔断状态应传播到写入闸门"
            );
            if readonly_lock {
                lock_with(&e.conn, "business", "readonly", "track", Some("1"));
            }

            let level = requested_automation_level(&e.conn, track_id);
            assert_eq!(level, expected_level, "{case}: 批量接受应声明当前生效级别");
            // 生效级别再把请求封顶：批量路径传的就是 base，结果应等于 base。
            let source = ConfirmSourceDto::Policy { level };
            let eff = effective_automation_level(&e.conn, &source, track_id);
            let eff_num = match eff {
                crate::policy::Level::L0 => 0,
                crate::policy::Level::L1 => 1,
                crate::policy::Level::L2 => 2,
                crate::policy::Level::L3 => 3,
            };
            assert_eq!(eff_num, expected_level, "{case}: 生效级别应与配置一致");

            // 用批量路径同款 PatchRequest 真走一次闸门，确认新配置级别没有绕过
            // L0 / Suspended / readOnly 三道既有规则。
            let req = PatchRequest {
                track_id: track_id as i32,
                changes: vec![FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some(format!("{case}-title")),
                }],
                source,
                request_id: None,
                confidence: Some(0.99),
                margin: None,
                origin: None,
                batch_id: None,
            };
            let (kept, skipped) =
                gate_and_filter(&e.conn, &req, track_id, &[], None, None).unwrap();
            assert_eq!(kept.len(), expected_kept, "{case}: 闸门保留字段数");
            match expected_reason {
                Some(reason) => assert_eq!(
                    skipped.first().map(|s| s.reason.as_str()),
                    Some(reason),
                    "{case}: 闸门跳过原因"
                ),
                None => assert!(skipped.is_empty(), "{case}: 不该有跳过字段"),
            }
        }
    }

    /// #193 / SR-193-1：真跑 `api_scrape_apply_all`，从 tag_version.decision_json
    /// 读回「实际到达 accept_proposal 的 PatchRequest.source.level」。
    /// 不再自证：调用点若在 seam 之后再写死 `Policy { level: 1 }`，这里必然失败。
    #[tokio::test]
    async fn batch_accept_request_carries_configured_level_e2e() {
        use axum::extract::State;
        use std::sync::{Arc, Mutex};

        // 生产读取方把空串当作「未设置」；scrape 的 RAII guard 恢复时也可能留下空串。
        // 非空值会禁用 apply-all worker，本测试必须拒绝。
        let no_workers = std::env::var("MT_NO_WORKERS").unwrap_or_default();
        assert!(
            no_workers.is_empty(),
            "本测试需要 apply-all 后台任务真实运行（MT_NO_WORKERS 未设置或空串）"
        );

        fn seed_track(conn: &Connection, id: i64, title: Option<&str>) {
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
                 VALUES (?1, 1, ?2, ?2, unixepoch())",
                params![id, format!("track-{id}.wav")],
            )
            .unwrap();
            let tags = mt_core::TagSet {
                title: title.map(str::to_string),
                ..Default::default()
            };
            let json = mt_db::tags_json(&tags).unwrap();
            mt_db::repo::upsert_tag_row(conn, id, &tags, "{}", &mt_db::stable_hash(&json)).unwrap();
        }

        fn seed_proposal(
            conn: &Connection,
            track_id: i64,
            score: f64,
            to: &str,
            from: Option<&str>,
            margin: Option<f64>,
        ) {
            let mut prop =
                serde_json::json!({ "field": "title", "to": to, "source": "musicbrainz" });
            if let Some(f) = from {
                prop["from"] = serde_json::json!(f);
            }
            // #461 残余 3：候选分差是 payload 顶层字段（`proposal_margin` 只读顶层），
            // 这里必须真的放进 payload，才能证明「payload.margin → 请求 → 快照」整条链路。
            let mut payload = serde_json::json!({ "proposals": [prop] });
            if let Some(m) = margin {
                payload["margin"] = serde_json::json!(m);
            }
            let payload = payload.to_string();
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, unixepoch())",
                params![track_id, score, payload],
            )
            .unwrap();
        }

        fn wait_done(conn: &Connection) {
            let start = std::time::Instant::now();
            loop {
                let status: String = conn
                    .query_row(
                        "SELECT status FROM job WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                if status == "done" || status == "failed" {
                    return;
                }
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(10),
                    "apply-all 后台任务超时（status={status}）"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }

        fn decision_of(conn: &Connection, track_id: i64) -> serde_json::Value {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT decision_json FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 1",
                    params![track_id],
                    |r| r.get(0),
                )
                .ok();
            serde_json::from_str(&raw.expect("写入应留下决策记录")).unwrap()
        }

        let mut seen = Vec::new();
        for (global, expected_level, overwrite_status, writes_at_086) in [
            ("1", 1u8, "pending", false),
            ("2", 2u8, "accepted", false),
            ("3", 3u8, "accepted", true),
        ] {
            let e = env(&format!("batch-accept-e2e-L{global}"));
            let fill_id = 100 + expected_level as i64;
            let overwrite_id = 200 + expected_level as i64;
            // 每档一个互不相同的分差，避免「值恰好等于默认值」蒙混过关。
            let case_margin = 0.40 + expected_level as f64 / 100.0;
            seed_track(&e.conn, fill_id, None); // 空标题：L1 也能补空写入 → 一定留下决策记录
            seed_track(&e.conn, overwrite_id, Some("旧标题")); // 已有值：L1 只补空，应跳过
            seed_proposal(
                &e.conn,
                fill_id,
                0.99,
                &format!("补空-L{global}"),
                None,
                Some(case_margin),
            );
            seed_proposal(
                &e.conn,
                overwrite_id,
                0.95,
                &format!("覆盖-L{global}"),
                Some("旧标题"),
                Some(case_margin),
            );
            e.conn
                .execute(
                    "INSERT INTO preference (key, value) VALUES ('automation_level',?1)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![global],
                )
                .unwrap();
            crate::libraries::set_level(&e.conn, 1, "").unwrap();

            // 用文件库构造 AppState：handler 的后台线程与 cover 收尾都读同一个库。
            let db_path = e.dir.join("data/t.db");
            let db = Arc::new(Mutex::new(mt_db::open_migrated(&db_path).unwrap()));
            let st = crate::AppState {
                data_dir: e.dir.join("data"),
                db_path,
                music_dir: None,
                read_only: false,
                db: db.clone(),
                auth: Arc::new(crate::auth::Auth::new(None, None, true)),
                jobs: crate::jobs::JobHub::new(db),
                cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
            };

            let resp = crate::routes::scrape::api_scrape_apply_all(State(st)).await;
            assert_eq!(resp.status(), axum::http::StatusCode::OK);
            wait_done(&e.conn);

            // 关键断言：决策审计里记下的 requested_level 就是请求 source 的级别，
            // 它由真实 handler 构造的请求一路带到 accept_proposal。
            let d = decision_of(&e.conn, fill_id);
            assert_eq!(
                d["requested_level"], expected_level,
                "到达 accept_proposal 的 source.level 必须是配置生效级别"
            );
            assert_eq!(d["level"], expected_level, "生效级别");
            assert_eq!(d["source"], format!("policy-L{expected_level}"));
            assert_eq!(d["origin"], "scrape");
            assert!(
                d["batch_id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("scrape-apply-")),
                "「全部接受」的决策快照应带批次 id：{d}"
            );
            // #461 残余 3（端到端）：`payload.margin → 请求 → tag_version.decision_json`。
            // 只断言「写了」不够：把决策快照的 `.or(payload_margin)` 回落去掉、或让请求
            // 带上错的分差（`proposal_margin` 返回 0.0）时这里必须红。
            // 边界（R43）：「只把 `proposal_margin` 换成 `None`」时本断言仍绿 —— 快照有
            // payload 回落补值；请求这一跳由 apply_all 的分差闸 e2e 覆盖。
            assert!(
                (d["margin"].as_f64().unwrap_or(-1.0) - case_margin).abs() < 1e-9,
                "决策快照应记录提案 payload 的候选分差 margin={case_margin}：{d}"
            );

            // L1/L2/L3 写入差异：同一分数覆盖已有值，L1 只补空 → 留 pending；
            // L2/L3 写入 → accepted，且决策记录带同样的请求级别。
            let status: String = e
                .conn
                .query_row(
                    "SELECT status FROM scrape_proposal WHERE track_id=?1",
                    params![overwrite_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(status, overwrite_status, "L{global} 覆盖写入结果");
            if expected_level > 1 {
                let od = decision_of(&e.conn, overwrite_id);
                assert_eq!(od["requested_level"], expected_level);
                // 覆盖路径同样要带同一个分差：两份证据同源（payload 顶层）。
                assert!(
                    (od["margin"].as_f64().unwrap_or(-1.0) - case_margin).abs() < 1e-9,
                    "覆盖写入的决策快照也应记录 margin={case_margin}：{od}"
                );
            } else {
                let versions: i64 = e
                    .conn
                    .query_row(
                        "SELECT count(*) FROM tag_version WHERE track_id=?1",
                        params![overwrite_id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(versions, 0, "L1 不许覆盖已有值");
            }

            // 低分覆盖 0.86（floor 显式 0.85）：只有 L3 能写；级别取自上面
            // 真实链路观测到的值，而不是测试自己算出来的。
            let observed = d["requested_level"].as_u64().unwrap_or(0) as u8;
            let policy_level = match observed {
                0 => crate::policy::Level::L0,
                1 => crate::policy::Level::L1,
                2 => crate::policy::Level::L2,
                _ => crate::policy::Level::L3,
            };
            let (kept, skipped) = filter_by_policy_with_circuit(
                vec![FieldChange {
                    field: mt_core::Field::Title,
                    from: Some("旧标题".into()),
                    to: Some("低分标题".into()),
                }],
                &mt_core::TagSet {
                    title: Some("旧标题".into()),
                    ..Default::default()
                },
                Some(0.86),
                policy_level,
                mt_core::CircuitState::Auto,
                0.85,
                None,
            );
            assert_eq!(
                kept.len() == 1,
                writes_at_086,
                "L{global} 在 0.86 的写入判定"
            );
            assert_eq!(skipped.len() + kept.len(), 1);
            seen.push((expected_level, status, kept.len() == 1));
        }
        assert_eq!(
            seen,
            vec![
                (1, "pending".to_string(), false),
                (2, "accepted".to_string(), false),
                (3, "accepted".to_string(), true),
            ],
            "L1/L2/L3 必须写出可区分的结果"
        );
    }

    /// 决策审计：写盘后版本行里要能回答「当时凭什么这么写」。
    #[test]
    fn decision_is_recorded_with_the_version() {
        let e = env("decision");
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 2 },
                request_id: Some("decision-1".into()),
                confidence: Some(0.93),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");

        let decision: Option<String> = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok();
        let d: serde_json::Value =
            serde_json::from_str(&decision.expect("版本行应带决策记录")).unwrap();
        // 全局默认 L1 → 请求的 L2 被压到 L1（生效级别以全局为准）
        assert_eq!(d["source"], "policy-L1");
        assert_eq!(d["level"], 1);
        assert_eq!(d["requested_level"], 2, "请求级别要单独留着");
        assert!((d["confidence"].as_f64().unwrap_or(0.0) - 0.93).abs() < 1e-6);
        assert_eq!(d["policy_version"], POLICY_VERSION);
        assert_eq!(d["fields"], 1);
        assert_eq!(d["changes"][0]["field"], "title");
        assert_eq!(d["changes"][0]["to"], "新标题");
        assert_eq!(d["sampled"], false, "没被抽中时 sampled 应为 false");
    }

    /// 决策快照要带上候选分差：半年后能回答「当时只赢多少」。
    #[test]
    fn decision_records_candidate_margin() {
        let e = env("decision-margin");
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("decision-margin-1".into()),
                confidence: Some(0.93),
                margin: Some(0.37),
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let decision: String = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let d: serde_json::Value = serde_json::from_str(&decision).unwrap();
        assert!(
            (d["margin"].as_f64().unwrap_or(-1.0) - 0.37).abs() < 1e-9,
            "决策快照应记录 margin：{d}"
        );
        assert_eq!(d["circuit"], "auto", "决策快照应记录写入时的熔断状态：{d}");
    }

    /// 决策快照的 `changes` 只记真正写入的字段：被 L1 跳过的覆盖不能出现，
    /// 否则审计里会出现「changes 说有、实际没写」的自相矛盾（#1027）。
    #[test]
    fn decision_changes_only_contain_written_fields() {
        let e = env("decision-changes-written");
        // 先造一个已有标题，让下面的覆盖被 L1 拦下。
        accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            None,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("旧标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("seed-title".into()),
                confidence: None,
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            None,
            &PatchRequest {
                track_id: 1,
                changes: vec![
                    mt_api::FieldChangeDto {
                        field: "title".into(),
                        from: Some("旧标题".into()),
                        to: Some("新标题".into()),
                    },
                    mt_api::FieldChangeDto {
                        field: "album".into(),
                        from: None,
                        to: Some("专辑".into()),
                    },
                ],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("decision-changes-1".into()),
                confidence: Some(0.99),
                margin: Some(0.50),
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written", "album 补空应写入：{:?}", r.skipped);
        assert!(
            r.skipped.iter().any(|s| s.field == "title"),
            "L1 应跳过 title 覆盖：{:?}",
            r.skipped
        );
        let d = last_decision(&e.conn);
        assert_eq!(d["fields"], 1, "只写了一个字段：{d}");
        let changes = d["changes"].as_array().expect("changes 应是数组");
        assert_eq!(changes.len(), 1, "被跳过的 title 不得进 changes：{d}");
        assert_eq!(changes[0]["field"], "album");
        let skipped = d["skipped_reasons"]
            .as_array()
            .expect("skipped_reasons 应是数组");
        assert!(
            skipped
                .iter()
                .any(|s| s["field"] == "title" && s["reason"] == "policy:L1_fill_only"),
            "被跳过的字段与原因要进审计：{d}"
        );
    }

    /// 最后一版写入的决策快照（决策审计用例共用）。
    fn last_decision(conn: &Connection) -> serde_json::Value {
        let raw: Option<String> = conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok();
        let raw = raw.expect("版本行应带决策记录");
        serde_json::from_str(&raw).expect("决策快照必须是 JSON")
    }

    /// #9 AC3 R1：决策快照要带上**当时的门槛**。
    ///
    /// 只记分数记不下「为什么这条 0.86 写了」：门槛是常量、会随版本变
    /// （`policy-v3` 加 margin 闸、`policy-v5` 加按档降级）。半年后拿今天的常量
    /// 去解释昨天的快照，等于事后改判据，所以门槛必须随决策一起落库。
    #[test]
    fn decision_records_the_effective_threshold_and_floor() {
        // 这条断言的是**默认**地板 0.90，而地板走进程级配置缓存：
        // 与临时改地板的用例（#754 R1）互相串行，否则会读到别人设的值。
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;
        // 默认全局 L1：请求 L2 被压到 L1 ⇒ 分级门槛 0.90、地板 0.90
        let l1 = env("decision-threshold-l1");
        let r = accept_for_test(
            &l1.conn,
            &l1.dir.join("data"),
            Some(&l1.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 2 },
                request_id: Some("decision-threshold-1".into()),
                confidence: Some(0.93),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = last_decision(&l1.conn);
        assert_eq!(d["level"], 1, "全局 L1 会把请求的 L2 压到 L1：{d}");
        assert_eq!(d["threshold"], 0.90, "L1 的分级门槛：{d}");
        assert_eq!(d["floor"], 0.90, "L1 吃默认地板 0.90：{d}");

        // 全局 L3：门槛 0.85，且不吃地板（#9 AC1 第三句）⇒ 快照里的 floor 是 0
        let l3 = env("decision-threshold-l3");
        l3.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')",
                [],
            )
            .unwrap();
        let r3 = accept_for_test(
            &l3.conn,
            &l3.dir.join("data"),
            Some(&l3.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("decision-threshold-3".into()),
                confidence: Some(0.86),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r3.outcome, "written", "0.86 在 L3 门槛（0.85）之上");
        let d3 = last_decision(&l3.conn);
        assert_eq!(d3["level"], 3);
        assert_eq!(d3["threshold"], 0.85, "L3 的分级门槛：{d3}");
        assert_eq!(
            d3["floor"], 0.0,
            "L3 不吃全局地板（否则 L3 恒等于 L2）：{d3}"
        );
    }

    /// #748 R1：快照里的门槛必须是**生效级别**的，不是请求级别的。
    ///
    /// `decision_json` 里 `threshold` 取的是生效级别的手里那把尺子。全局设置会把
    /// 请求的级别压低（请求 L3、全局 L1 → 实际 L1），此时两级的门槛不同
    /// （0.85 vs 0.90），取错那一份就会在快照里写下「按 0.85 判的」——
    /// 而闸门实际按 0.90 拦。验证会话的反例（把 `threshold` 改成
    /// `requested_level` 的门槛）在 648 条用例里存活，缺的就是这一条。
    #[test]
    fn decision_snapshot_records_effective_threshold_not_requested() {
        // 与临时改地板的用例（#754 R1）共用进程级配置缓存 ⇒ 串行。
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;
        let e = env("decision-threshold-requested");
        // 默认全局 L1；请求 L3 ⇒ 生效级别 L1。0.95 两道门槛都过，所以能写下去——
        // 若落在 0.85~0.90 之间，这条用例就分不清是「门槛 0.85 放行」还是「0.90 拦下」。
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("decision-threshold-requested-1".into()),
                confidence: Some(0.95),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = last_decision(&e.conn);
        assert_eq!(d["level"], 1, "全局 L1 把请求的 L3 压到 L1：{d}");
        assert_eq!(d["requested_level"], 3, "请求级别要单独留着（审计用）：{d}");
        assert_eq!(
            d["threshold"], 0.90,
            "门槛要取生效级别 L1 的 0.90，不能取请求级别 L3 的 0.85：{d}"
        );
        assert_eq!(d["floor"], 0.90, "地板同理取生效级别：{d}");
    }

    /// #748 R2：地板是**可配置**的，快照不能把它抹到两位小数。
    ///
    /// `threshold_snapshot` 存在的理由只是吃掉 `f32` 的尾巴
    /// （0.90 会落成 0.8999999761581421）。抹到两位会把用户设的 0.925 记成
    /// 0.93——快照与真实闸门自相矛盾，正好违背「快照要能自证门槛」的初衷。
    #[test]
    fn threshold_snapshot_keeps_configurable_floor_lossless() {
        // f32 的尾巴必须吃掉，否则审计读起来像坏数据
        assert_eq!(
            threshold_snapshot(0.90_f32),
            0.90,
            "0.90 落 JSON 不能是 0.8999999761581421"
        );
        assert_eq!(threshold_snapshot(0.85_f32), 0.85);
        // 用户可设的非两位地板必须原样记下
        assert_eq!(
            threshold_snapshot(0.925_f32),
            0.925,
            "地板设成 0.925 时快照必须记 0.925（抹两位会记成 0.93）"
        );
        assert_eq!(threshold_snapshot(0.9005_f32), 0.9005);
        // 六位以上也不能截断（#754 R2）：API 直接写配置可以写 7 位小数，
        // 固定乘 1e6 会记成 0.912346，与真实闸门自相矛盾。
        // 期望值写**独立常量**（不从被测表达式抄），否则断言只证明了实现等于自己。
        assert_eq!(
            threshold_snapshot(0.9123456_f32),
            0.9123456_f64,
            "7 位小数地板必须原样记下"
        );
        assert_ne!(threshold_snapshot(0.9123456_f32), 0.912346);
        // 同一份函数也决定快照里的 floor：L1 取配置地板原值，L3 恒 0（#9 AC1）
        assert_eq!(level_floor(crate::policy::Level::L1, 0.925), 0.925);
        assert_eq!(level_floor(crate::policy::Level::L2, 0.925), 0.925);
        assert_eq!(level_floor(crate::policy::Level::L3, 0.925), 0.0);
    }

    /// #754 R1：`floor` 必须真的**读配置**（`confidence_floor()`），不是常量 0.90。
    ///
    /// 验证会话的反例是存活的：把 `decision_json` 里的
    /// `level_floor(level, confidence_floor())` 换成 `level_floor(level, 0.90)`，
    /// 用户可见行为变了（配置地板 ≠0.90 时快照与真实闸门自相矛盾），
    /// 而 `patches::` 全部用例仍绿 —— 纯函数用例钉不到这条接线。
    ///
    /// 所以这里用**非默认地板 0.9125** 真走一次写入，把
    /// 「配置 → 进程级缓存 → 闸门 → 快照」整条链钉住，并用 L3 行证明
    /// 「L3 不吃地板」这条边界也会随配置变化（#9 AC1）。
    ///
    /// ⚠️ `config::reload` 写的是**进程级**缓存：必须拿锁 + Drop 守卫恢复，
    /// 否则会污染并行用例（同 `tests::RestoreQueueMaxCache` 的理由）。
    #[test]
    fn decision_floor_follows_the_configured_min_confidence() {
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;

        let e = env("decision-floor-configured");
        crate::config::save(&e.conn, "policy.min_confidence", Some("0.9125")).unwrap();
        crate::config::reload(&e.conn);
        assert_eq!(confidence_floor(), 0.9125, "前置：配置地板应已生效");

        // L1（只补空）：分级门槛 0.90、地板 0.9125 ⇒ 快照要分别记这两个数
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("配置地板标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("decision-floor-configured-1".into()),
                confidence: Some(0.95),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = last_decision(&e.conn);
        assert_eq!(d["level"], 1, "默认全局 L1：{d}");
        assert_eq!(
            d["floor"], 0.9125,
            "L1 的地板必须取配置值 0.9125，写死 0.90 就与真实闸门矛盾：{d}"
        );
        assert_eq!(d["threshold"], 0.90, "分级门槛仍是 L1 的 0.90：{d}");
        assert_eq!(d["confidence"], 0.95, "快照里的置信度抹尾后仍是 0.95：{d}");

        // 同一份配置下把全局级别调到 L3：L3 不吃地板 ⇒ 快照 floor 必须是 0
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let r3 = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("L3 标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("decision-floor-configured-2".into()),
                confidence: Some(0.95),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r3.outcome, "written", "L3 覆盖应放行");
        let d3 = last_decision(&e.conn);
        assert_eq!(d3["level"], 3, "全局 L3 时请求 L3 应生效：{d3}");
        assert_eq!(
            d3["floor"], 0.0,
            "L3 不吃全局地板（#9 AC1），配成 0.9125 也一样：{d3}"
        );
        assert_eq!(d3["threshold"], 0.85, "L3 的分级门槛 0.85：{d3}");
    }

    /// #754 R1（闸门侧）：配置地板不只进快照，**还真的拦写入**。
    ///
    /// 验证会话的反例（存活）：把 `filter_by_policy` 里喂给 `level_floor` 的
    /// `confidence_floor()` 换成常量 0.90，全套仍绿 —— 那时快照记 0.9125、闸门却按
    /// 0.90 放行，正是 R1 要消除的「快照与闸门自相矛盾」，只是换到了闸门那一侧。
    /// 快照用例钉不到这条：它只读落库结果，读不到闸门用的是哪把尺子。
    #[test]
    fn configured_floor_actually_blocks_writes_below_it() {
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;

        let e = env("floor-blocks-configured");
        // 地板是**进程级**缓存：窗口内任何以 (0.90, 地板) 这一段的置信度写入的用例
        // 都会被误拦。取 0.9125 —— 全仓没有用例落在 (0.90, 0.9125)：
        // 实测 0.95 会打红两条 0.93 的用例，0.925 会打红 `apply_all_band_degraded_*` 的 0.92。
        crate::config::save(&e.conn, "policy.min_confidence", Some("0.9125")).unwrap();
        crate::config::reload(&e.conn);
        assert_eq!(confidence_floor(), 0.9125, "前置：配置地板应已生效");

        let req = |conf: f32, id: &str| PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("地板标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some(id.to_string()),
            confidence: Some(conf),
            margin: None,
            origin: None,
            batch_id: None,
        };

        // 0.91 过了 L1 的分级门槛（0.90）、低于配置地板（0.9125）⇒ 必须被拦
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req(0.91, "floor-blocks-1"), 1, &[], None, None).unwrap();
        assert!(kept.is_empty(), "低于配置地板不该写：{skipped:?}");
        assert!(
            skipped
                .first()
                .is_some_and(|s| s.reason.starts_with("policy:below_floor")),
            "理由要说清是被地板拦的：{skipped:?}"
        );

        // 对照：0.96 过门槛 ⇒ 放行。差异只来自配置地板，不是别的闸门
        let (kept2, skipped2) =
            gate_and_filter(&e.conn, &req(0.96, "floor-blocks-2"), 1, &[], None, None).unwrap();
        assert_eq!(kept2.len(), 1, "高于地板应放行：{skipped2:?}");
        assert!(skipped2.is_empty(), "{skipped2:?}");
    }

    /// #7 AC2：决策快照要带上提案里的逐字段证据（known 掩码 + 相似度），
    /// 且未知维记 `null` —— 不能补 0（0 是「完全不像」，不是「没信号」）。
    #[test]
    fn decision_records_field_evidence_from_proposal_payload() {
        let e = env("decision-field-evidence");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.93, ?1, 0)",
                params![serde_json::json!({
                    "known": {"title": true, "artist": true, "album": false, "duration": false,
                              "track": false, "trust": true, "year": false},
                    "field_confidence": {"title": 0.97, "artist": 0.91, "album": null,
                                         "duration": null, "track": null, "trust": 0.5, "year": null},
                })
                .to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("decision-evidence-1".into()),
                confidence: Some(0.93),
                margin: Some(0.12),
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert_eq!(d["known"]["title"], true, "known 掩码应原样进快照：{d}");
        assert_eq!(
            d["known"]["album"], false,
            "没有可比信息的维必须是 false：{d}"
        );
        assert!(
            (d["field_confidence"]["title"].as_f64().unwrap_or(-1.0) - 0.97).abs() < 1e-6,
            "逐字段相似度应原样进快照：{d}"
        );
        assert!(
            d["field_confidence"]["album"].is_null(),
            "未知维必须记 null，补 0 等于伪造证据：{d}"
        );
    }

    /// #9 AC3 / #715 第 3 条：`review` 路径的 patch 不带 margin，
    /// 快照里的候选分差要回落到提案 payload —— 否则同一份记录一半取自 payload
    /// （known / field_confidence）、一半取自 request（margin 恒 null）。
    #[test]
    fn review_accept_snapshot_takes_margin_from_proposal_payload() {
        let e = env("review-margin-from-payload");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.93, ?1, 0)",
                params![
                    serde_json::json!({
                        "margin": 0.12,
                        "known": {"title": true},
                        "field_confidence": {"title": 0.97},
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("复核页接受的标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("review-margin-1".into()),
                confidence: Some(0.93),
                // 前端 patch 不拼 margin：这里是复现真实现场的关键
                margin: None,
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(
            (d["margin"].as_f64().unwrap_or(-1.0) - 0.12).abs() < 1e-9,
            "review 路径的快照 margin 必须回落到提案 payload：{d}"
        );
    }

    /// 请求自己带了 margin 时以请求为准（写入侧闸门用的就是这个值，快照要与闸门同源）。
    #[test]
    fn request_margin_wins_over_proposal_payload() {
        let e = env("request-margin-wins");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.93, ?1, 0)",
                params![serde_json::json!({"margin": 0.12}).to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("批量接受的标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("request-margin-wins-1".into()),
                confidence: Some(0.93),
                margin: Some(0.37),
                origin: Some("scrape-batch".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(
            (d["margin"].as_f64().unwrap_or(-1.0) - 0.37).abs() < 1e-9,
            "请求带了 margin 时不得被 payload 覆盖：{d}"
        );
    }

    /// payload 里没有 margin（旧 payload）时仍然是 null：没有分差信息不等于分差为 0。
    #[test]
    fn review_accept_snapshot_margin_stays_null_without_payload_margin() {
        let e = env("review-margin-absent");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.93, ?1, 0)",
                params![serde_json::json!({"proposals": []}).to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("旧提案的标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("review-margin-absent-1".into()),
                confidence: Some(0.93),
                margin: None,
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(
            d["margin"].is_null(),
            "没有分差信息必须记 null，补 0 等于伪造证据：{d}"
        );
    }

    /// 手工编辑（origin=None）不该挂上别人的提案证据：快照里三个键都应是 null。
    #[test]
    fn decision_keeps_field_evidence_null_for_manual_edit() {
        let e = env("decision-field-evidence-manual");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'pending', 0.93, ?1, 0)",
                params![
                    serde_json::json!({
                        "known": {"title": true},
                        "field_confidence": {"title": 0.97},
                        // 库里有残留的提案分差：手工编辑不得把它捡来当自己的证据（#781）。
                        "margin": 0.12,
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("手工标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("decision-evidence-manual-1".into()),
                confidence: None,
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(d["known"].is_null(), "手工编辑不挂提案证据：{d}");
        assert!(d["field_confidence"].is_null(), "手工编辑不挂提案证据：{d}");
        assert!(
            d["margin"].is_null(),
            "手工编辑不挂提案分差（库里有残留的 0.12）：{d}"
        );
    }

    /// 旧 payload 没有这两个键：按建议写时也只能记 null，不能补成 false/0。
    #[test]
    fn decision_keeps_field_evidence_null_for_legacy_payload() {
        let e = env("decision-field-evidence-legacy");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.93, ?1, 0)",
                params![serde_json::json!({"proposals": []}).to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("旧 payload 标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("decision-evidence-legacy-1".into()),
                confidence: Some(0.93),
                margin: None,
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(d["known"].is_null(), "旧 payload 没有 known 就记 null：{d}");
        assert!(
            d["field_confidence"].is_null(),
            "旧 payload 没有逐字段相似度就记 null：{d}"
        );
    }

    /// 从匹配候选写（origin=match）不是从提案派生的写入：不该挂提案证据。
    #[test]
    fn decision_keeps_field_evidence_null_for_unrelated_origin() {
        let e = env("decision-field-evidence-match");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'pending', 0.93, ?1, 0)",
                params![
                    serde_json::json!({
                        "known": {"title": true},
                        "field_confidence": {"title": 0.97},
                        // 同 #781：匹配写入也不得继承库里的提案分差。
                        "margin": 0.12,
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("匹配写入标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("decision-evidence-match-1".into()),
                confidence: Some(0.93),
                margin: None,
                origin: Some("match".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert!(
            d["known"].is_null(),
            "match 写入不是从提案派生的，不该挂提案证据：{d}"
        );
        assert!(
            d["margin"].is_null(),
            "match 写入不挂提案分差（库里有残留的 0.12）：{d}"
        );
    }

    /// 所有**非提案派生**的生产写入来源都不得继承库里残存的提案分差（#781）。
    ///
    /// 上一条只钉了 `origin=None`（手工编辑）与 `match`，而生产上真实的非提案来源还有
    /// 四条：批量文本动作（`routes/batch.rs` 传 `batch`）、名字写标签（`routes/nametag.rs`
    /// 传 `name-to-tag`）、单首回退（`routes/tracks.rs` 传 `revert:<id>`）、CSV 导入
    /// （`io.rs` 在请求里自报 `import`）。它们同样会经过这里：把「只有名单内才读 payload」
    /// 改成一个漏项更少的黑名单（例如「除 match 外都读」），上一条用例仍全绿，而用户
    /// 在 `/api/tracks/:id/versions` 里看到的 `decision.margin` 会从 `null` 变成别人的值。
    ///
    /// 两种残留取值都试：`0.12` 是常规分差；`0.03` 低于覆盖闸门（`MIN_OVERWRITE_MARGIN`），
    /// 正是最容易被「只泄漏低分差」的写法放过去的那一档。
    #[test]
    fn decision_keeps_margin_null_for_every_non_proposal_origin() {
        struct Case {
            /// 调用方实参（生产入口就是这样传的，`req.origin` 反而常是 `None`）。
            origin_arg: Option<&'static str>,
            /// 请求体自报的来源（与 `origin_arg` 二选一，`write_origin` 让实参优先）。
            req_origin: Option<&'static str>,
            stale_margin: f64,
        }
        let cases = [
            Case {
                origin_arg: Some("batch"),
                req_origin: None,
                stale_margin: 0.12,
            },
            Case {
                origin_arg: Some("name-to-tag"),
                req_origin: None,
                stale_margin: 0.12,
            },
            Case {
                origin_arg: Some("revert:7"),
                req_origin: None,
                stale_margin: 0.12,
            },
            Case {
                origin_arg: None,
                req_origin: Some("import"),
                stale_margin: 0.12,
            },
            // 名单外的新来源（将来加一条写回路径忘了进 EVIDENCE_ORIGINS 时，这里会红）。
            Case {
                origin_arg: Some("dedupe"),
                req_origin: None,
                stale_margin: 0.12,
            },
            Case {
                origin_arg: Some("batch"),
                req_origin: None,
                stale_margin: 0.03,
            },
            Case {
                origin_arg: None,
                req_origin: Some("import"),
                stale_margin: 0.03,
            },
        ];
        for (i, c) in cases.iter().enumerate() {
            let e = env(&format!("decision-margin-origin-{i}"));
            e.conn
                .execute(
                    "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                     VALUES (1, 'pending', 0.93, ?1, 0)",
                    params![
                        serde_json::json!({
                            "known": {"title": true},
                            "field_confidence": {"title": 0.97},
                            "margin": c.stale_margin,
                        })
                        .to_string()
                    ],
                )
                .unwrap();
            let r = accept_proposal(
                &e.conn,
                &PatchRequest {
                    track_id: 1,
                    changes: vec![mt_api::FieldChangeDto {
                        field: "title".into(),
                        from: None,
                        to: Some(format!("来源 {} 写标题", i)),
                    }],
                    source: ConfirmSourceDto::User,
                    request_id: Some(format!("decision-margin-origin-{i}")),
                    confidence: Some(0.93),
                    margin: None,
                    origin: c.req_origin.map(|o| o.to_string()),
                    batch_id: None,
                },
                c.origin_arg,
            )
            .unwrap();
            assert_eq!(r.outcome, "written", "用例 {i} 应写入成功");
            let d = latest_decision(&e.conn);
            assert!(
                d["margin"].is_null(),
                "来源 {:?}/{:?} 不是提案派生，不该挂残留的 {}：{d}",
                c.origin_arg,
                c.req_origin,
                c.stale_margin
            );
        }
    }
    /// 决策快照要记下「多源冲突未解决」的字段（#7 AC2 的来源冲突信号）。
    #[test]
    fn decision_records_unresolved_conflict_fields() {
        let e = env("decision-conflicts");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: None,
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-conflicts-1".into()),
            confidence: Some(0.95),
            margin: None,
            origin: None,
            batch_id: None,
        };
        let r = accept_proposal_with_conflicts(
            &e.conn,
            &req,
            Some("scrape"),
            &["album".to_string()],
            Some("qq"),
        )
        .unwrap();
        assert_eq!(r.outcome, "written");
        let d = latest_decision(&e.conn);
        assert_eq!(
            d["conflicts"][0], "album",
            "未解决的冲突字段应进决策快照：{d}"
        );
    }

    /// 取该曲目最近一条版本的决策快照（三个新用例共用）。
    fn latest_decision(conn: &Connection) -> serde_json::Value {
        let raw: String = conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .expect("写入应留下决策记录");
        serde_json::from_str(&raw).unwrap()
    }

    /// 分差不足的覆盖在**真实接受路径**上被拦下：不写库、进复核队列，
    /// 且留在队列里的提案 payload 仍带 margin（否则下一轮就没有分差了）。
    #[test]
    fn low_margin_overwrite_is_queued_with_margin_preserved() {
        let e = env("low-margin-e2e");
        // 先手动写一个已有标题（覆盖场景的前提）
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("已有标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("manual-seed".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_proposal(&e.conn, &manual, None).unwrap();
        // 覆盖场景要 L2 才可能发生（L1 只补空，原因会是 policy:L1_fill_only）
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();

        // 队列里已有一条待确认提案（带 margin）。**状态用生产路径的 `applying`**：
        // 批量接受会先把行抢占成 applying，再调 accept_proposal；
        // 只按 'pending' 读的话这里读不到，payload 会被整体替换、margin 丢失。
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.99, ?1, unixepoch())",
                params![r#"{"margin":0.03,"top_score":0.99,"proposals":[]}"#],
            )
            .unwrap();

        let req = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: Some("已有标题".into()),
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("low-margin-1".into()),
            confidence: Some(0.99),
            margin: Some(0.03),
            origin: None,
            batch_id: None,
        };
        let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
        assert_eq!(out.outcome, "skipped", "分差不足不许覆盖");
        assert!(
            out.skipped
                .iter()
                .any(|s| s.reason.starts_with("policy:low_margin")),
            "跳过原因应指出分差：{:?}",
            out.skipped
        );

        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .expect("分差不足的覆盖应进复核队列");
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(p["proposals"][0]["reason"], "policy:low_margin:0.03<0.10");
        assert_eq!(
            p["margin"], 0.03,
            "合并提案时不能丢掉 payload 顶层的 margin"
        );
        assert_eq!(p["top_score"], 0.99, "其它顶层字段也要原样保留");
    }

    /// #1017：`ambiguous=true` 的提案在 Policy 来源下必须整体转复核；
    /// 人工逐条接受（User）仍可写——用户已经看到两个候选并显式选了这一条。
    #[test]
    fn ambiguous_proposal_is_not_auto_written_but_manual_accept_works() {
        let e = env("ambiguous-gate");
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.99, ?1, unixepoch())",
                params![
                    r#"{"ambiguous":true,"top_score":0.99,"second_score":0.98,"proposals":[{"field":"title","from":null,"to":"晴天","source":"qq"}]}"#
                ],
            )
            .unwrap();

        let policy = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("晴天".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("ambiguous-policy".into()),
            confidence: Some(0.99),
            margin: Some(0.01),
            origin: None,
            batch_id: None,
        };
        let out = accept_proposal(&e.conn, &policy, Some("scrape")).unwrap();
        assert_eq!(out.outcome, "skipped", "歧义提案不许自动写");
        assert!(
            out.skipped.iter().any(|s| s.reason == "policy:ambiguous"),
            "跳过原因应指出歧义：{:?}",
            out.skipped
        );
        let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, mt_core::TrackId(1))
            .ok()
            .flatten()
            .unwrap_or_default();
        assert_eq!(tags.title, None, "被拦下时库值必须保持不变");

        let manual = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("晴天".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("ambiguous-manual".into()),
            confidence: None,
            margin: None,
            origin: Some("review".into()),
            batch_id: None,
        };
        let out = accept_proposal(&e.conn, &manual, Some("review")).unwrap();
        assert_eq!(out.outcome, "written", "人工逐条接受不受歧义闸影响");
        let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, mt_core::TrackId(1))
            .ok()
            .flatten()
            .unwrap_or_default();
        assert_eq!(tags.title.as_deref(), Some("晴天"));
    }

    /// #1027：文本源（QQ/网易云）没有指纹背书，不能自动覆盖已有值；补空仍可写。
    #[test]
    fn low_trust_source_cannot_auto_overwrite_but_can_fill() {
        let e = env("low-trust");
        accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            None,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("旧标题".into()),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some("seed-title".into()),
                confidence: None,
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let req = PatchRequest {
            track_id: 1,
            changes: vec![
                mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: Some("旧标题".into()),
                    to: Some("新标题".into()),
                },
                mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: None,
                    to: Some("专辑".into()),
                },
            ],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("low-trust-1".into()),
            confidence: Some(0.99),
            margin: Some(0.50),
            origin: None,
            batch_id: None,
        };
        let out =
            accept_proposal_with_conflicts(&e.conn, &req, Some("scrape"), &[], Some("qq")).unwrap();
        assert_eq!(
            out.outcome, "written",
            "album 补空应写入：{:?}",
            out.skipped
        );
        assert!(
            out.skipped
                .iter()
                .any(|s| s.field == "title" && s.reason == "policy:low_trust"),
            "低可信来源的覆盖应被拦下并说明原因：{:?}",
            out.skipped
        );
        let album: Option<String> = e
            .conn
            .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album.as_deref(), Some("专辑"), "补空不受低可信闸影响");
    }

    /// #1027：来源可信度映射是显式的，不再一律 0.9。
    #[test]
    fn source_trust_mapping_is_explicit() {
        assert_eq!(source_trust_for(Some("acoustid")), 1.0);
        assert_eq!(source_trust_for(Some("qq")), 0.45);
        assert_eq!(source_trust_for(Some("netease")), 0.45);
        assert_eq!(source_trust_for(Some("musicbrainz")), 0.9);
        assert_eq!(source_trust_for(None), 0.9, "缺源名保持旧行为");
    }

    /// #823 / #461 残余 1：同字段已有**刮削来源**提案时，这次命中的 gate 原因要能
    /// 到用户眼前。
    ///
    /// 真实路径上「同字段已有提案」是常态（自动写入的字段一定来自 payload 的
    /// proposals），所以改之前 `policy:low_margin:...` 几乎永远不会出现在复核队列里：
    /// `queue_for_review` 直接 `continue`，界面只剩一条来源标签（「文本召回」）。
    ///
    /// 变异方向：把「已有提案」分支改回无条件 `continue` ⇒ 顶层 `reason` 仍是
    /// 「文本召回」，`reason_of` 返回来源标签，本用例红。
    #[test]
    fn gate_reason_reaches_review_queue_when_field_already_proposed() {
        let e = env("gate-reason-existing");
        // 已有标题（覆盖场景的前提）+ L2（L1 只补空，根本走不到分差闸）
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("已有标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("manual-seed".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_proposal(&e.conn, &manual, None).unwrap();
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','2')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        // 队列里已有一条**刮削来源**提案：没有 `origin` 键，`reason` 是源备注，
        // 顶层 `reason` 是来源标签。状态用生产路径的 `applying`（批量接受先抢占）。
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.99, ?1, unixepoch())",
                params![
                    r#"{"reason":"文本召回","margin":0.03,"top_score":0.99,"proposals":[{"field":"title","from":"已有标题","to":"源给的标题","reason":"文本召回：相似度 0.81"}]}"#
                ],
            )
            .unwrap();

        let req = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: Some("已有标题".into()),
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("gate-reason-1".into()),
            confidence: Some(0.99),
            margin: Some(0.03),
            origin: None,
            batch_id: None,
        };
        let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
        assert_eq!(out.outcome, "skipped", "分差不足不许覆盖");

        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .expect("分差不足的覆盖应进复核队列");
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let props = p["proposals"].as_array().cloned().unwrap_or_default();

        // 1) 复核队列接口给出的 reason = 这次的 gate 码（reason_of 的兜底就是顶层 reason）
        assert_eq!(
            crate::routes::scrape::reason_of(&p, &props),
            "policy:low_margin:0.03<0.10",
            "用户要看到「为什么没自动覆盖」，不是来源标签：{p}"
        );
        // 2) 来源标签没丢：挪到 source_reason
        assert_eq!(
            p["source_reason"], "文本召回",
            "顶层来源标签不能被 gate 码顶掉：{p}"
        );
        // 3) 原提案的源备注不被覆盖，也不新增第二条提案
        assert_eq!(
            props.len(),
            1,
            "同字段不得新增第二条提案（否则复核页会看到重复项）：{p}"
        );
        assert_eq!(
            p["proposals"][0]["reason"], "文本召回：相似度 0.81",
            "刮削来源的 reason 是源备注，不能被 gate 码覆盖：{p}"
        );
    }

    /// #823 / #461 残余 1 的另一半：已有提案是**自动化来源**时，它的 `reason`
    /// 本来就是 gate 码 —— 必须更新成这次的，不能停在上一轮的旧码上。
    ///
    /// 变异方向：把更新分支删掉（继续 `continue`）⇒ `reason` 仍是
    /// `policy:L1_fill_only`，本用例红。
    #[test]
    fn stale_automation_reason_is_refreshed_to_the_current_gate() {
        let e = env("gate-reason-refresh");
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("已有标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("manual-seed".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_proposal(&e.conn, &manual, None).unwrap();
        // 上一轮自动化留下的提案：reason 是旧的 gate 码（L1 只补空）
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.99, ?1, unixepoch())",
                params![
                    r#"{"reason":"文本召回","proposals":[{"field":"title","from":"已有标题","to":"旧建议","reason":"policy:L1_fill_only","origin":"automation"}]}"#
                ],
            )
            .unwrap();

        // 这一轮被总门槛拦下（置信度低于地板）—— 与上一轮是**不同的** gate
        let req = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: Some("已有标题".into()),
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("gate-refresh-1".into()),
            confidence: Some(0.5),
            margin: None,
            origin: None,
            batch_id: None,
        };
        let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
        assert_eq!(out.outcome, "skipped", "低于地板不许写");

        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let reason = p["proposals"][0]["reason"].as_str().unwrap_or_default();
        assert_ne!(
            reason, "policy:L1_fill_only",
            "不能停在上一轮的旧 gate 码上：{p}"
        );
        assert!(
            reason.starts_with("policy:below_floor"),
            "要更新成这一轮真正的 gate 码：{p}"
        );
        assert_eq!(
            p["proposals"].as_array().map(|a| a.len()),
            Some(1),
            "同字段不得新增第二条提案：{p}"
        );
    }

    /// 批量接受 seam 必须把提案的分差带进请求，否则写入侧永远看不到 margin。
    #[test]
    fn batch_accept_request_carries_margin() {
        let e = env("batch-margin");
        let req = batch_accept_patch_request(&e.conn, 1, Vec::new(), 0.97, Some(0.12));
        assert_eq!(req.margin, Some(0.12));
        assert_eq!(req.confidence, Some(0.97_f32));
        assert_eq!(
            req.source,
            ConfirmSourceDto::Policy { level: 1 },
            "级别仍按当前生效配置（默认 L1），margin 不影响分级"
        );
    }

    /// 总门槛：置信度低于它就一律不自动写（L3 例外，见下一条）。
    ///
    /// 方向很重要：门槛是「不许低于」，**不是**把分数抬到门槛——
    /// 抬高等于把低分放行（实现时踩过这个坑）。
    #[test]
    fn confidence_floor_blocks_low_scores() {
        let tags = mt_core::TagSet::default();
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("T".into()),
        }];
        // L2 门槛 0.90 + 总门槛 0.95 → 0.92 分：低于总门槛 → 不写
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.92),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.95,
            None,
        );
        assert!(kept.is_empty(), "低于总门槛不该写");
        assert!(
            skipped[0].1.starts_with("policy:below_floor"),
            "理由要说清是总门槛：{}",
            skipped[0].1
        );
        // 0.97 分：过门槛 → 照常写
        let (kept2, _) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.97),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.95,
            None,
        );
        assert_eq!(kept2.len(), 1);
        // 默认门槛是 0.90（进程级配置缓存：与临时改地板的用例串行）
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;
        assert_eq!(confidence_floor(), 0.90);
    }

    /// #9 AC1：L3 不许被全局地板吃掉。
    ///
    /// 地板默认 0.90 高于 L3 门槛 0.85；若地板先于分级生效，L3 在实际写入里
    /// 恒等于 L2，用户在设置页选「L3 批量写（≥85%）」等于没选。
    /// 这条用**真实默认地板**（0.90）钉住 0.85~0.90 这一段归 L3。
    #[test]
    fn l3_is_not_clamped_by_the_global_floor() {
        // 读的是默认地板，而它是进程级缓存 ⇒ 与临时改地板的用例串行。
        let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
        let _restore = crate::tests::RestoreQueueMaxCache;
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        let floor = confidence_floor();
        assert_eq!(floor, 0.90, "这条测的就是默认地板");

        // L3 + 0.86：低于地板、高于 L3 门槛 → 该写（覆盖非空字段）
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.86),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            floor,
            None,
        );
        assert_eq!(kept.len(), 1, "L3 在 0.86 该写，不该被 0.90 的地板吃掉");
        assert!(skipped.is_empty());

        // 同一分数换 L2：地板更严，理由仍是总门槛
        let (kept_l2, skipped_l2) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.86),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            floor,
            None,
        );
        assert!(kept_l2.is_empty(), "L2 在 0.86 不该写");
        assert!(
            skipped_l2[0].1.starts_with("policy:below_floor"),
            "L2 的理由应是总门槛：{}",
            skipped_l2[0].1
        );

        // L3 自己的门槛仍然生效：0.84 → 精度不足
        let (kept_low, skipped_low) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.84),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            floor,
            None,
        );
        assert!(kept_low.is_empty(), "L3 自己的门槛（0.85）不能一起被豁免");
        assert_eq!(skipped_low[0].1, "low_confidence");
    }

    /// #9 AC1：**L1 也要吃全局地板**（`level_floor` 的 L1 分支此前无人钉）。
    ///
    /// 以前全部 L1 用例传的 `floor` 都是 0.0，于是把 `level_floor` 改成「只有 L3 例外」
    /// 以外的写法（例如 `_ => 0.0`，把地板整体取消）全套仍绿。这里用 0.95 的地板 +
    /// 0.92 的分数量出 L1 与 L3 的差别：**空字段**（L1 本来允许补空）也必须被地板拦下，
    /// 否则「只补空」会绕过用户在设置页调高的那条底线。
    #[test]
    fn l1_does_not_bypass_the_global_floor() {
        let tags = mt_core::TagSet::default(); // 空字段：L1 允许写的那一类
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("T".into()),
        }];
        // 0.92 够得着 L1 的分级门槛（0.90），但够不着 0.95 的地板 ⇒ 不写
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.92),
            crate::policy::Level::L1,
            mt_core::CircuitState::Auto,
            0.95,
            None,
        );
        assert!(kept.is_empty(), "L1 也要吃全局地板，不能只补空就放行");
        assert_eq!(
            skipped[0].1, "policy:below_floor:0.95",
            "理由要说清是总门槛（不是精度不够，也不是 L1 只补空）"
        );
        // 同分同地板换 L3：L3 不吃地板 ⇒ 该写（这条同时钉住例外只给 L3）
        let (kept_l3, skipped_l3) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.92),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            0.95,
            None,
        );
        assert_eq!(kept_l3.len(), 1, "L3 豁免地板这条不能被顺手删掉");
        assert!(skipped_l3.is_empty());
    }

    /// 熔断期间**任何**自动写入都必须降级为建议。
    ///
    /// 以前 filter_by_policy 里把 circuit 硬编码成 Auto，
    /// 于是状态机算得再准也拦不住写入。
    #[test]
    fn suspended_circuit_blocks_automatic_writes() {
        let e = env("circuit");
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        // 全局放到 L3、置信度满分、字段为空——正常情况下必写
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("circuit-1".into()),
                confidence: Some(0.99),
                margin: None,
                origin: None,
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "skipped", "熔断期间不许自动写");
        assert_eq!(r.fields, 0);
        let title: Option<String> = e
            .conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
            .ok();
        assert!(title.is_none(), "标签不该被写入");
    }

    /// #9 AC2（#633 选项 1「熔断期间继续抽样自动产出的建议」）：
    /// 熔断期间一个字都不写进音频文件，但**自动提案本身仍要进抽检池**。
    ///
    /// 为什么这条必须走生产入口：`suspended_circuit_blocks_automatic_writes` 只证明
    /// 「不写」，而验收说的是「熔断后能恢复」。恢复要靠 `precision_stat` 继续有新样本，
    /// 样本的唯一入口是抽检批次——所以这里断言批次里真的多了一条 `suggest` 样本，
    /// 且源名/置信度/「没有版本」都对。把 `sample_suggestion(...)` 那行删掉，这条必红。
    #[test]
    fn suspended_circuit_still_samples_the_suggestion() {
        let e = env("circuit-suggest");
        // 熔断：与上一条用例同一套前置（这组前置在 Auto 下是「必写」的，见上一条）。
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let r = accept_proposal_with_conflicts(
            &e.conn,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("circuit-suggest-1".into()),
                confidence: Some(0.99),
                margin: None,
                origin: None,
                batch_id: None,
            },
            // 批量自动接受的原样来源：调用方实参 `scrape` + 产生建议的源名。
            Some("scrape"),
            &[],
            Some("musicbrainz"),
        )
        .unwrap();
        assert_eq!(r.outcome, "skipped", "熔断期间仍然不许自动写");

        let raw: String = e
            .conn
            .query_row(
                "SELECT value FROM preference WHERE key='audit.batch'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
        assert_eq!(batch.len(), 1, "熔断期间的建议必须进抽检批次：{raw}");
        assert_eq!(
            batch[0].origin, "suggest",
            "样本口径要能区分「建议」与「写入」"
        );
        assert_eq!(batch[0].source, "musicbrainz", "源名不能退化成 policy");
        assert_eq!(batch[0].confidence, 0.99);
        assert!(
            batch[0].version_id.is_none(),
            "建议没有写盘，就不该有版本号"
        );

        // 对照组：非熔断（Auto）时同一条提案是「写盘」样本，不是建议样本。
        // 否则「多加一条 suggest」可能只是把写盘样本也标错了口径。
        let e2 = env("circuit-suggest-auto");
        e2.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let ok = accept_proposal_with_conflicts(
            &e2.conn,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("circuit-suggest-2".into()),
                confidence: Some(0.99),
                margin: None,
                origin: None,
                batch_id: None,
            },
            Some("scrape"),
            &[],
            Some("musicbrainz"),
        )
        .unwrap();
        assert_eq!(ok.outcome, "written", "Auto 下这条本来就该写");
        let raw2: String = e2
            .conn
            .query_row(
                "SELECT value FROM preference WHERE key='audit.batch'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let batch2: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw2).unwrap_or_default();
        assert_eq!(batch2.len(), 1);
        assert_eq!(batch2[0].origin, "policy", "写盘样本仍是 policy 口径");
        assert!(batch2[0].version_id.is_some(), "写盘样本要带版本号");
    }

    /// 「**只在熔断期间**抽建议样本」这条守卫（#736 R1 / #9 AC2）。
    ///
    /// `sample_suggestion` 的第一道条件是「熔断中」。删掉它之后，`Auto`/`Probation` 下
    /// 因为**置信度不够**被拦下的提案也会进抽检池 ⇒ `precision_stat` 里混进
    /// 「本来就没打算写」的样本 ⇒ 精度口径被稀释，用户看到的熔断阈值变得没法判断。
    ///
    /// 所以这一条必须同时钉住两头：Auto 下**不产**样本、Suspended 下**产一条**
    /// `suggest` 样本。只有前半截时，删掉守卫照样全绿。
    #[test]
    fn only_the_suspended_circuit_samples_suggestions() {
        // —— Auto：低置信度提案被闸门拦下，但它「本来就没打算写」，不进抽检池 ——
        let e = env("suggest-only-auto");
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let blocked = accept_proposal_with_conflicts(
            &e.conn,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("suggest-only-auto-1".into()),
                // 0.5 低于 L3 自己的门槛 0.85：这条一定被拦下。
                confidence: Some(0.5),
                margin: None,
                origin: None,
                batch_id: None,
            },
            Some("scrape"),
            &[],
            Some("musicbrainz"),
        )
        .unwrap();
        assert_eq!(blocked.outcome, "skipped", "置信度不够本来就该被拦下");
        let raw: String = e
            .conn
            .query_row(
                "SELECT value FROM preference WHERE key='audit.batch'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
        assert!(
            batch.is_empty(),
            "Auto 下被闸门拦下的提案不进抽检池（它本来就没打算写）：{raw}"
        );

        // —— Suspended：同一条提案被熔断降级成建议，**要**进抽检池 ——
        let e2 = env("suggest-only-suspended");
        e2.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        e2.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','3')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let r = accept_proposal_with_conflicts(
            &e2.conn,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some("新标题".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("suggest-only-suspended-1".into()),
                confidence: Some(0.5),
                margin: None,
                origin: None,
                batch_id: None,
            },
            Some("scrape"),
            &[],
            Some("musicbrainz"),
        )
        .unwrap();
        assert_eq!(r.outcome, "skipped", "熔断期间仍然不许自动写");
        let raw2: String = e2
            .conn
            .query_row(
                "SELECT value FROM preference WHERE key='audit.batch'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let batch2: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw2).unwrap_or_default();
        assert_eq!(batch2.len(), 1, "熔断期间的建议必须进抽检池：{raw2}");
        assert_eq!(
            batch2[0].origin, "suggest",
            "样本口径要能区分「建议」与「写入」"
        );
        assert!(
            batch2[0].version_id.is_none(),
            "建议没有写盘，就不该有版本号"
        );
    }

    /// 生效等级取小：全局更保守时要听全局的。
    #[test]
    fn effective_level_takes_the_smaller_one() {
        let e = env("level");
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, 0),
            crate::policy::Level::L1,
            "全局更保守时要听全局的"
        );
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','0')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        assert_eq!(
            effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, 0),
            crate::policy::Level::L0,
            "全局 L0 时请求不能放宽"
        );
    }

    /// L1 只补空字段：目标字段已有值时跳过，并给出原因。
    #[test]
    fn level_l1_only_fills_empty_fields() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L1,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert!(kept.is_empty(), "L1 不许覆盖已有值");
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].1, "policy:L1_fill_only");
    }

    /// L1 可以补空字段。
    #[test]
    fn level_l1_fills_empty_field() {
        let tags = mt_core::TagSet::default();
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L1,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert_eq!(kept.len(), 1, "空字段应可写");
        assert!(skipped.is_empty());
    }

    /// 覆盖已有值时的候选分差闸门：分差不够就不覆盖，转建议。
    ///
    /// 置信度回答「有多像」，margin 回答「比第二名强多少」。0.99 分但只赢
    /// 0.05 时覆盖，等于用五五开的值换掉一个可能正确的值。
    #[test]
    fn overwrite_with_low_margin_is_skipped() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            Some(0.05),
        );
        assert!(kept.is_empty(), "分差不足时不许覆盖");
        assert_eq!(skipped.len(), 1);
        assert!(
            skipped[0].1.starts_with("policy:low_margin"),
            "原因要指出是分差问题，不是置信度：{}",
            skipped[0].1
        );
    }

    /// 分差够了照常覆盖；**没有**分差信息（手动/导入/旧请求）时不加闸。
    #[test]
    fn overwrite_margin_gate_only_fires_below_threshold() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = || {
            vec![FieldChange {
                field: mt_core::Field::Title,
                from: Some("已有标题".into()),
                to: Some("新标题".into()),
            }]
        };
        let (kept, _) = filter_by_policy_with_circuit(
            changes(),
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            Some(MIN_OVERWRITE_MARGIN),
        );
        assert_eq!(
            kept.len(),
            1,
            "刚好到门槛应放行（与 policy 的严格小于口径一致）"
        );

        let (kept_none, _) = filter_by_policy_with_circuit(
            changes(),
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert_eq!(kept_none.len(), 1, "没有 margin 的旧请求保持原行为");
    }

    /// 填空白字段不看分差：没有旧值可毁，分差再小也值得填。
    #[test]
    fn empty_field_ignores_margin_gate() {
        let tags = mt_core::TagSet::default();
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            Some(0.0),
        );
        assert_eq!(kept.len(), 1, "空字段的分差为 0 也应允许填入");
        assert!(skipped.is_empty());
    }

    /// #9 AC1「L2/L3 覆盖按字段置信度」：整首 0.97，但「专辑」这一维只有 0.62 时，
    /// **不许覆盖**已有专辑——把可能正确的值换成五五开的值，比不写更糟。
    ///
    /// 走完整 `accept_proposal` 调用点（不是直接调纯函数）：把 `gate_and_filter`
    /// 里那段接线删掉，本用例立刻红。
    #[test]
    fn overwrite_gated_by_the_fields_own_confidence() {
        let e = env("field-conf-gate");
        // 生效级别 = 请求级别 ∩ 库设置级别（默认 L1）⇒ 不设这一项，
        // L1「只补空」会先把覆盖拦掉，测的就不是逐维闸门了。
        pref_set(&e.conn, "automation_level", "2").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.97, ?1, 0)",
                params![
                    serde_json::json!({
                        "known": {"title": true, "artist": true, "album": true, "duration": true,
                                  "track": true, "trust": true, "year": true},
                        "field_confidence": {"title": 0.97, "artist": 0.95, "album": 0.62,
                                             "duration": 0.99, "track": 0.98, "trust": 0.9,
                                             "year": 0.96},
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: Some("旧专辑".into()),
                    to: Some("新专辑".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 2 },
                request_id: Some("field-conf-1".into()),
                confidence: Some(0.97),
                margin: Some(0.50),
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_ne!(
            r.outcome, "written",
            "整体 0.97 也不代表这一维够像，不许覆盖：{:?}",
            r.skipped
        );
        let reason = r
            .skipped
            .iter()
            .find(|s| s.field == "album")
            .map(|s| s.reason.clone())
            .unwrap_or_default();
        assert!(
            reason.starts_with("policy:field_low_confidence:0.62"),
            "理由要指出是这一维的分数不够，而不是整体置信度：{reason}"
        );
        let album: String = e
            .conn
            .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album, "旧专辑", "被拦下的覆盖不许动库里的值");
    }

    /// 对照：这一维自己够像（0.95 ≥ L2 的 0.90）时照常覆盖，
    /// 证明上面的拦截来自逐维分数，而不是把覆盖一律打死。
    #[test]
    fn overwrite_passes_when_the_field_score_is_high() {
        let e = env("field-conf-pass");
        pref_set(&e.conn, "automation_level", "2").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.97, ?1, 0)",
                params![
                    serde_json::json!({
                        "known": {"album": true},
                        "field_confidence": {"album": 0.95},
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: Some("旧专辑".into()),
                    to: Some("新专辑".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 2 },
                request_id: Some("field-conf-2".into()),
                confidence: Some(0.97),
                margin: Some(0.50),
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_eq!(r.outcome, "written", "这一维够像就该写：{:?}", r.skipped);
        let album: String = e
            .conn
            .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album, "新专辑");
    }

    /// #1027：`extra:*` 不能恒判「非空」——Discogs 的 label/catno 目前是
    /// `Field::Extra`，恒非空会让 L1 永远补不了这些字段，且永远按覆盖闸处理。
    #[test]
    fn extra_field_is_empty_until_value_present() {
        let mut tags = mt_core::TagSet::default();
        let label = mt_core::Field::Extra("label".to_string());
        assert!(field_is_empty(&label, &tags), "缺键应算空");
        tags.set_extra("label", Some("华纳".into()));
        assert!(!field_is_empty(&label, &tags), "有值应算非空");
        tags.set_extra("label", Some("   ".into()));
        assert!(field_is_empty(&label, &tags), "纯空白应算空");
    }

    /// 逐字段闸门的边界：只拦覆盖 / 只拦有分数的字段 / 冲突理由优先 / L3 用 0.85。
    #[test]
    fn field_confidence_gate_edges() {
        let tags = mt_core::TagSet {
            album: Some("旧专辑".into()),
            ..Default::default()
        };
        let scores = serde_json::json!({"album": 0.62});
        let overwrite = |field: mt_core::Field| {
            vec![FieldChange {
                field,
                from: Some("旧".into()),
                to: Some("新".into()),
            }]
        };

        // 1) 填空白字段不看这一维的分数（没有旧值可毁）
        let (kept, skipped) = split_by_field_confidence(
            vec![FieldChange {
                field: mt_core::Field::Album,
                from: None,
                to: Some("新".into()),
            }],
            &mt_core::TagSet::default(),
            crate::policy::Level::L2,
            0.90,
            &scores,
            &[],
        );
        assert_eq!(kept.len(), 1, "填空白字段不该被逐维分数拦下");
        assert!(skipped.is_empty());

        // 2) 不在提案七维里的字段没有分数 ⇒ 退回整体置信度，不加新闸
        let (kept2, skipped2) = split_by_field_confidence(
            overwrite(mt_core::Field::Genre),
            &tags,
            crate::policy::Level::L2,
            0.90,
            &scores,
            &[],
        );
        assert_eq!(kept2.len(), 1, "没有这一维的分数 ≠ 分数为 0");
        assert!(skipped2.is_empty());

        // 3) 老提案没有 field_confidence ⇒ 整段不加闸
        let (kept3, _) = split_by_field_confidence(
            overwrite(mt_core::Field::Album),
            &tags,
            crate::policy::Level::L2,
            0.90,
            &serde_json::Value::Null,
            &[],
        );
        assert_eq!(kept3.len(), 1, "没有信号时保持原行为");

        // 4) 冲突字段让位给 `policy:conflict_pending`（更根本的理由）
        let (kept4, skipped4) = split_by_field_confidence(
            overwrite(mt_core::Field::Album),
            &tags,
            crate::policy::Level::L2,
            0.90,
            &scores,
            &["album".to_string()],
        );
        assert_eq!(kept4.len(), 1, "冲突字段交给冲突闸，理由要说准");
        assert!(skipped4.is_empty());

        // 5) L3 的覆盖门槛是 0.85，不吃全局地板 0.90
        let (kept5, _) = split_by_field_confidence(
            overwrite(mt_core::Field::Album),
            &tags,
            crate::policy::Level::L3,
            0.90,
            &serde_json::json!({"album": 0.87}),
            &[],
        );
        assert_eq!(kept5.len(), 1, "L3 覆盖门槛 0.85：0.87 应当放行");

        // 6) 正向：L2 下 0.87 < 0.90 必须拦。缺这一条时整道闸被摘掉也全绿（验证判决 R1）。
        let (kept6, skipped6) = split_by_field_confidence(
            overwrite(mt_core::Field::Album),
            &tags,
            crate::policy::Level::L2,
            0.90,
            &serde_json::json!({"album": 0.87}),
            &[],
        );
        assert!(kept6.is_empty(), "0.87 < L2 的门槛 0.90，必须拦");
        assert_eq!(skipped6.len(), 1);
        assert!(
            skipped6[0]
                .1
                .starts_with("policy:field_low_confidence:0.87"),
            "理由码要带分数与门槛：{}",
            skipped6[0].1
        );
    }

    /// 给用例准备「当前值非空」的标签行（覆盖才有旧值可毁）。
    fn set_current_field(tags: &mut mt_core::TagSet, field: mt_core::Field) {
        match field {
            mt_core::Field::Title => tags.title = Some("旧标题".into()),
            mt_core::Field::Artist => tags.artist = Some("旧艺术家".into()),
            mt_core::Field::AlbumArtist => tags.album_artist = Some("旧专辑艺术家".into()),
            mt_core::Field::Album => tags.album = Some("旧专辑".into()),
            mt_core::Field::TrackNo => tags.track_no = Some(1),
            mt_core::Field::DiscNo => tags.disc_no = Some(1),
            mt_core::Field::Year => tags.year = Some(2001),
            mt_core::Field::Genre => tags.genre = Some("旧风格".into()),
            mt_core::Field::Composer => tags.composer = Some("旧作曲".into()),
            mt_core::Field::Lyricist => tags.lyricist = Some("旧作词".into()),
            mt_core::Field::Comment => tags.comment = Some("旧备注".into()),
            mt_core::Field::Lyrics => tags.lyrics = Some("旧歌词".into()),
            other => panic!("本用例没有为 {other:?} 准备当前值"),
        }
    }

    /// 一条「覆盖已有值」的变更。
    fn overwrite_of(field: mt_core::Field) -> Vec<FieldChange> {
        vec![FieldChange {
            field,
            from: Some("旧值".into()),
            to: Some("新值".into()),
        }]
    }

    /// #727 R2（父单 #9 AC1）：逐维闸门要覆盖**七维映射表的每一项**。
    ///
    /// 只测 `album` 时，把 `proposal_score_key` 的 `"track_no" => "track"` 改成
    /// `"title"` 全套仍绿 —— 覆盖会比错维度。这里逐维各给一个低分、其余维给 0.99，
    /// 任何一条映射写错都会让那道闸放行，本用例立刻红。
    #[test]
    fn field_gate_covers_every_proposal_dimension() {
        for (field, key) in [
            (mt_core::Field::Title, "title"),
            (mt_core::Field::Artist, "artist"),
            (mt_core::Field::Album, "album"),
            (mt_core::Field::TrackNo, "track"),
            (mt_core::Field::Year, "year"),
        ] {
            let mut current = mt_core::TagSet::default();
            set_current_field(&mut current, field.clone());
            let mut scores = serde_json::Map::new();
            for dim in ["title", "artist", "album", "track", "year"] {
                scores.insert(dim.to_string(), serde_json::json!(0.99));
            }
            scores.insert(key.to_string(), serde_json::json!(0.10));
            let (kept, skipped) = split_by_field_confidence(
                overwrite_of(field.clone()),
                &current,
                crate::policy::Level::L2,
                0.90,
                &serde_json::Value::Object(scores),
                &[],
            );
            assert!(
                kept.is_empty(),
                "{} 这一维只有 0.10，必须拦：{kept:?}",
                field.key()
            );
            assert_eq!(skipped.len(), 1, "{} 必须留一条拦截理由", field.key());
            assert!(
                skipped[0].1.starts_with("policy:field_low_confidence:0.10"),
                "{} 的理由要带这一维的分数（映射错维度就会变成别维的高分）：{}",
                field.key(),
                skipped[0].1
            );
        }

        // 提案七维里**没有分数**、但可写的标签字段：退回整体置信度，不加新闸。
        for field in [
            mt_core::Field::AlbumArtist,
            mt_core::Field::DiscNo,
            mt_core::Field::Genre,
            mt_core::Field::Composer,
            mt_core::Field::Lyricist,
            mt_core::Field::Comment,
            mt_core::Field::Lyrics,
        ] {
            let mut current = mt_core::TagSet::default();
            set_current_field(&mut current, field.clone());
            let (kept, skipped) = split_by_field_confidence(
                overwrite_of(field.clone()),
                &current,
                crate::policy::Level::L2,
                0.90,
                &serde_json::json!({ "title": 0.99 }),
                &[],
            );
            assert_eq!(
                kept.len(),
                1,
                "{} 没有这一维的分数 ≠ 分数为 0，不该被拦",
                field.key()
            );
            assert!(skipped.is_empty());
        }
    }

    /// #9 AC1 的**生产构造**回归：批量自动接受由 `batch_accept_patch_request` 生成
    /// （请求里 `origin: None`），真正来源是调用方实参 `Some("scrape")`
    /// （`routes::scrape` 的 apply_all）。闸门若只看 `req.origin`，这条路径永远不拦 ——
    /// 2026-12-07 的验证判决正是这样抓到阻塞的，本用例钉住它。
    #[test]
    fn batch_accept_path_blocks_low_field_confidence_overwrite() {
        let e = env("field-conf-batch");
        pref_set(&e.conn, "automation_level", "2").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.97, ?1, 0)",
                params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
            )
            .unwrap();
        // 生产构造：来源在实参里，请求体里没有 origin。
        let req = batch_accept_patch_request(
            &e.conn,
            1,
            vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            0.97,
            Some(0.50),
        );
        assert_eq!(
            req.origin, None,
            "批量路径的请求体不带 origin（正是坑所在）"
        );
        let r = accept_proposal_with_conflicts(&e.conn, &req, Some("scrape"), &[], None).unwrap();
        assert_ne!(
            r.outcome, "written",
            "批量自动接受也必须按逐维分数拦：{:?}",
            r.skipped
        );
        let reason = r
            .skipped
            .iter()
            .find(|s| s.field == "album")
            .map(|s| s.reason.clone())
            .unwrap_or_default();
        assert!(
            reason.starts_with("policy:field_low_confidence:0.62"),
            "真实生产构造要被拦，且理由说准是哪一维：{reason}"
        );
        let album: String = e
            .conn
            .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album, "旧专辑", "被拦下的覆盖不许动库里的值");
    }

    /// #727 R5（父单 #9 AC1）：逐维理由不许盖住**更根本**的分级理由。
    ///
    /// L1 只补空 —— 这次覆盖的头号原因是「级别不允许覆盖」，不是「专辑这一维只有 0.62」。
    /// 写成后者会引导用户去调分数，而真正该做的是把自动化级别提上去。
    #[test]
    fn level_reason_wins_over_low_field_confidence() {
        let e = env("field-conf-level-reason");
        pref_set(&e.conn, "automation_level", "1").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.97, ?1, 0)",
                params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: Some("旧专辑".into()),
                    to: Some("新专辑".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 1 },
                request_id: Some("field-conf-level".into()),
                confidence: Some(0.97),
                margin: Some(0.50),
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_ne!(r.outcome, "written", "L1 不许覆盖已有值：{:?}", r.skipped);
        let reason = r
            .skipped
            .iter()
            .find(|s| s.field == "album")
            .map(|s| s.reason.clone())
            .unwrap_or_default();
        assert_eq!(
            reason, "policy:L1_fill_only",
            "理由要说「L1 只补空」，不是逐维分数：{reason}"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #727 R5：整档降级（`policy:band_degraded`）同样不被逐维理由遮蔽。
    ///
    /// 这一档失准 ⇒ 整档降级是比「这一维像不像」更根本的原因，用户该等这一档
    /// 恢复（或换源），不是去调分数。
    #[test]
    fn band_degraded_reason_wins_over_low_field_confidence() {
        let e = env("field-conf-band-reason");
        pref_set(&e.conn, "automation_level", "2").unwrap();
        e.conn
            .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
            .unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        // 30 条样本、10 条正确 → Wilson 下界约 0.19，远低于 0.95
        e.conn
            .execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
                [],
            )
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.96, ?1, 0)",
                params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
            )
            .unwrap();
        let req = PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("field-conf-band".into()),
            confidence: Some(0.96),
            margin: Some(0.50),
            origin: None,
            batch_id: None,
        };
        let (kept, skipped) =
            gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), Some("scrape")).unwrap();
        assert!(kept.is_empty(), "失准档的覆盖必须降级为建议：{skipped:?}");
        let reason = skipped
            .iter()
            .find(|s| s.field == "album")
            .map(|s| s.reason.clone())
            .unwrap_or_default();
        assert!(
            reason.starts_with("policy:band_degraded:"),
            "整档降级要先说话，不能被逐维理由盖住：{reason}"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #727 R1（父单 #9 AC1）：L3 的逐维门槛是 0.85，不吃全局地板 0.90。
    ///
    /// 把 `threshold` 里的 `.max(confidence_threshold(level))` 删掉（L3 门槛变 0）时
    /// 本用例会红：0.80 的覆盖会被放行。
    #[test]
    fn l3_field_gate_keeps_the_085_threshold() {
        let e = env("field-conf-l3-floor");
        pref_set(&e.conn, "automation_level", "3").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'applying', 0.86, ?1, 0)",
                params![serde_json::json!({"field_confidence": {"album": 0.80}}).to_string()],
            )
            .unwrap();
        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: Some("旧专辑".into()),
                    to: Some("新专辑".into()),
                }],
                source: ConfirmSourceDto::Policy { level: 3 },
                request_id: Some("field-conf-l3".into()),
                confidence: Some(0.86),
                margin: Some(0.50),
                origin: Some("review".into()),
                batch_id: None,
            },
        )
        .unwrap();
        assert_ne!(r.outcome, "written", "0.80 < L3 的 0.85：{:?}", r.skipped);
        let reason = r
            .skipped
            .iter()
            .find(|s| s.field == "album")
            .map(|s| s.reason.clone())
            .unwrap_or_default();
        assert_eq!(
            reason, "policy:field_low_confidence:0.80<0.85",
            "L3 的逐维门槛是 0.85（分级门槛），不是全局地板 0.90：{reason}"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #99：多源冲突未解决时，自动写入不得覆盖已有字段（NFO/网络源冲突同形）。
    ///
    /// 场景取最激进的一档：L3、置信度 0.99、分差 0.50 都放行，唯一能拦下这次
    /// 覆盖的就是冲突名单本身。把冲突闸去掉，本用例立刻红。
    #[test]
    fn conflicted_overwrite_is_skipped_even_at_l3_with_high_margin() {
        let tags = mt_core::TagSet {
            year: Some(2002),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Year,
            from: Some("2002".into()),
            to: Some("2003".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            0.0,
            Some(0.50),
            &["year".to_string()],
            None,
            0.9,
        );
        assert!(kept.is_empty(), "冲突字段不许自动覆盖已有值");
        assert_eq!(skipped.len(), 1);
        assert_eq!(
            skipped[0].1, "policy:conflict_pending",
            "原因要指出是未解决冲突，不是置信度或分差"
        );
    }

    /// 冲突只拦覆盖：字段为空时照旧补空（没有旧值可毁）。
    #[test]
    fn conflicted_empty_field_is_still_fillable() {
        let tags = mt_core::TagSet::default();
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            Some(0.50),
            &["title".to_string()],
            None,
            0.9,
        );
        assert_eq!(kept.len(), 1, "空字段不受冲突闸影响");
        assert!(skipped.is_empty());
    }

    /// 冲突名单是逐字段的：没点名的字段照常覆盖，不整首降级成「只补空」。
    #[test]
    fn conflict_gate_only_matches_named_field() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }];
        let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            Some(0.50),
            &["album".to_string()],
            None,
            0.9,
        );
        assert_eq!(kept.len(), 1, "没冲突的字段照写");
        assert!(skipped.is_empty());
    }

    /// 试探期（Probation）只补空：覆盖已有值转建议、补空仍写。
    ///
    /// 走的是生产用的逐字段闸门（`filter_by_policy_with_circuit`），
    /// 所以断言的跳过原因也必须准确——是「覆盖被拒」，不是「精度不够」。
    #[test]
    fn probation_only_fills_empty_fields() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![
            FieldChange {
                field: mt_core::Field::Title,
                from: Some("已有标题".into()),
                to: Some("新标题".into()),
            },
            FieldChange {
                field: mt_core::Field::Album,
                from: None,
                to: Some("新专辑".into()),
            },
        ];
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.99),
            crate::policy::Level::L3,
            mt_core::CircuitState::Probation,
            0.0,
            None,
        );
        assert_eq!(kept.len(), 1, "只应保留补空的那个字段");
        assert_eq!(kept[0].field, mt_core::Field::Album);
        assert_eq!(skipped.len(), 1, "覆盖已有值的字段必须被拦下");
        assert_eq!(skipped[0].0.field, mt_core::Field::Title);
        assert_eq!(
            skipped[0].1, "policy:overwrite_not_allowed",
            "试探期拒绝覆盖的原因必须是覆盖被拒，不能报成精度不够"
        );
    }

    /// 置信度不够时转建议（不写）。
    #[test]
    fn low_confidence_is_not_written() {
        let tags = mt_core::TagSet::default();
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("T".into()),
        }];
        // L1 需要 ≥0.90
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.5),
            crate::policy::Level::L1,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert!(kept.is_empty());
        assert_eq!(skipped.len(), 1);
    }

    /// 端到端：被锁时，接受建议**真的不写库**，并回报原因。
    ///
    /// 这是闸门最要紧的一条：不是「不调用」，是「库和文件都没变」。
    #[test]
    fn accept_skips_locked_track_and_reports_reason() {
        let e = env("locked-apply");
        add_lock(&e.conn, "track", Some("1"));
        // 留底：文件一个字节都不能变（接受建议不碰音频文件，ADR-0001）
        let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

        // 先手动接受一个标题（手动不受曲目锁阻挡，走库）
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("原标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        let r1 = accept_proposal(&e.conn, &manual, None).unwrap();
        assert_eq!(r1.outcome, "written");

        // 自动接受（Policy）必须被锁挡下
        let r2 = accept_proposal(&e.conn, &policy_req(Some(0.99)), None).unwrap();
        assert_eq!(r2.outcome, "skipped", "被锁应跳过");
        assert!(
            r2.skipped.iter().any(|s| s.reason == "locked:track"),
            "应回报 locked:track，实际 {:?}",
            r2.skipped
        );

        // 库值没被改（标题还是手动接受的那条），文件也没被动过
        let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(
            db.title.as_deref(),
            Some("原标题"),
            "被锁的自动接受不应改库"
        );
        assert_eq!(
            std::fs::read(e.dir.join("root/a.wav")).unwrap(),
            bytes_before,
            "被锁的文件不应被自动流程改写"
        );
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 端到端：L0 时自动接受不写库（同样回报 skipped）。
    #[test]
    fn accept_l0_does_not_write() {
        let e = env("l0-apply");
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level','0')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        let r = accept_proposal(&e.conn, &policy_req(Some(0.99)), None).unwrap();
        assert_eq!(r.outcome, "skipped");
        assert!(r.skipped.iter().any(|s| s.reason == "policy:L0"));
        let title: Option<String> = e
            .conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
            .ok();
        assert!(title.is_none() || title.as_deref() == Some(""));
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// T68：被分级拦下的字段要**进复核队列**，不能静默丢弃。
    #[test]
    fn skipped_fields_go_to_review_queue() {
        let e = env("review-queue");

        // 先手动写一个标题，让字段非空
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("原标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();

        // 自动写（L1，标题非空 → 被拦）
        let r =
            accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
        assert_eq!(r.outcome, "skipped");
        assert!(r.skipped.iter().any(|s| s.reason == "policy:L1_fill_only"));

        // 复核队列里要有这条，而且带**待写的值**
        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1 AND status='pending'",
                [],
                |r| r.get(0),
            )
            .expect("被拦下的字段应进复核队列");

        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let arr = v.get("proposals").and_then(|p| p.as_array()).unwrap();
        assert_eq!(arr.len(), 1, "应有一条提案：{payload}");
        let p0 = &arr[0];
        assert_eq!(p0.get("field").and_then(|x| x.as_str()), Some("title"));
        assert_eq!(p0.get("to").and_then(|x| x.as_str()), Some("自动改的"));
        assert_eq!(
            p0.get("origin").and_then(|x| x.as_str()),
            Some("automation")
        );
        assert_eq!(
            p0.get("reason").and_then(|x| x.as_str()),
            Some("policy:L1_fill_only")
        );

        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 复核队列不覆盖已有 pending 提案，只合并新字段。
    #[test]
    fn review_queue_merges_and_does_not_duplicate_field() {
        let e = env("review-merge");
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("原标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();

        // 同一字段被拦两次：队列里只应有一条
        accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
        accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();

        let payload: String = e
            .conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let arr = v.get("proposals").and_then(|p| p.as_array()).unwrap();
        assert_eq!(arr.len(), 1, "同一字段不该重复进队列：{payload}");
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// T69：因锁跳过要留审计，否则用户不知道「为什么点了没变」。
    #[test]
    fn locked_skip_is_audited() {
        let e = env("audit-skip");
        add_lock(&e.conn, "track", Some("1"));

        let r =
            accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
        assert_eq!(r.outcome, "skipped");

        let (op, detail): (String, String) = e
            .conn
            .query_row(
                "SELECT op, detail FROM op_log WHERE track_id=1 ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("应留下审计");
        assert_eq!(op, "write_skipped");
        assert!(detail.contains("locked:track"), "审计要写明原因：{detail}");
        assert!(detail.contains("title"), "审计要写明字段：{detail}");

        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// T69：全被分级拦下也要留审计。
    #[test]
    fn policy_skip_is_audited() {
        let e = env("audit-policy");
        // 先让标题非空
        let manual = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("原标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();
        accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();

        let n: i64 = e
            .conn
            .query_row(
                "SELECT count(*) FROM op_log WHERE track_id=1 AND op='write_skipped'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n >= 1, "分级拦下应留审计，实际 {n} 条");
        let _ = std::fs::remove_dir_all(&e.dir);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod field_lock_tests {
    use super::*;
    use mt_api::{ConfirmSourceDto, FieldChangeDto};

    /// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
    fn accept_for_test(
        conn: &Connection,
        _data_dir: &Path,
        _music_dir: Option<&Path>,
        req: &PatchRequest,
    ) -> Result<WriteResultDto, PatchError> {
        accept_proposal(conn, req, None)
    }

    /// 与其它测试模块同款的 wav 生成（各模块独立一份，避免跨模块耦合）。
    fn silence_wav(path: &Path) {
        use std::io::Write;
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-fieldlock-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        silence_wav(&dir.join("root/a.wav"));
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        Env { dir, conn }
    }

    fn lock_field(conn: &rusqlite::Connection, field: &str) {
        let key = crate::locks::field_key(1, field);
        conn.execute(
            "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business','field',?1,'u')",
            params![key],
        )
        .unwrap();
    }

    fn manual(title: &str, album: Option<&str>) -> PatchRequest {
        let mut changes = vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some(title.into()),
        }];
        if let Some(a) = album {
            changes.push(FieldChangeDto {
                field: "album".into(),
                from: None,
                to: Some(a.into()),
            });
        }
        PatchRequest {
            track_id: 1,
            changes,
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        }
    }

    /// Q14：业务字段锁**不挡手动**——用户自己改标题照常写库；
    /// 同批的 album 也照写，文件仍不被接受动作触碰（ADR-0001）。
    #[test]
    fn business_field_lock_allows_manual_write() {
        let e = env("manual");
        lock_field(&e.conn, "title");
        // 留底：文件一个字节都不能变（接受建议不碰音频文件，ADR-0001）
        let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

        let r = accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            None,
            &manual("新标题", Some("新专辑")),
        )
        .unwrap();

        assert_eq!(r.outcome, "written");
        assert_eq!(r.fields, 2, "业务锁不挡手动，两字段都写入");
        assert!(r.skipped.is_empty(), "实际 {:?}", r.skipped);

        let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(db.title.as_deref(), Some("新标题"));
        assert_eq!(db.album.as_deref(), Some("新专辑"));
        assert_eq!(
            std::fs::read(e.dir.join("root/a.wav")).unwrap(),
            bytes_before,
            "文件不应被改动"
        );
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// Q14：engine / selfprotect 的字段锁**挡手动**，业务锁不挡。
    #[test]
    fn engine_and_selfprotect_field_locks_block_manual_write() {
        for kind in ["engine", "selfprotect"] {
            let e = env(&format!("manual-{kind}"));
            e.conn
                .execute(
                    "INSERT INTO lock (kind, effect, scope, target_key, owner)
                     VALUES (?1,'readonly','field',?2,'sys')",
                    params![kind, crate::locks::field_key(1, "title")],
                )
                .unwrap();
            let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("新标题", None))
                .unwrap();
            assert_eq!(r.outcome, "skipped", "{kind} 锁必须挡手动");
            assert!(r.skipped.iter().any(|s| s.reason == "locked:field"));
            let _ = std::fs::remove_dir_all(&e.dir);
        }
    }

    /// 锁住 title：自动写回同样被跳过。
    #[test]
    fn field_lock_blocks_automatic_write() {
        let e = env("auto");
        lock_field(&e.conn, "title");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("机器给的标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: None,
            confidence: Some(0.99),
            margin: None,
            origin: None,
            batch_id: None,
        };
        let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &req).unwrap();
        assert_eq!(r.outcome, "skipped");
        assert!(r.skipped.iter().any(|s| s.reason == "locked:field"));

        // 字段锁**不进**复核队列（用户说不要改就是不要改）
        let n: i64 = e
            .conn
            .query_row(
                "SELECT count(*) FROM scrape_proposal WHERE track_id=1 AND status='pending'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "字段锁不该产生复核提案");
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 两个字段各锁一次 → 两条独立记录，互不影响。
    #[test]
    fn multiple_field_locks_are_independent() {
        let e = env("multi");
        lock_field(&e.conn, "title");
        lock_field(&e.conn, "album");

        let got = crate::locks::field_locks(&e.conn, 1).unwrap();
        assert_eq!(got.len(), 2, "应有两条字段锁，实际 {got:?}");
        let fields: Vec<&str> = got.iter().map(|(_, f)| f.as_str()).collect();
        assert!(fields.contains(&"title"));
        assert!(fields.contains(&"album"));
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 字段锁只属于这一首：别的曲目同名位置不受影响。
    #[test]
    fn field_lock_is_scoped_to_one_track() {
        let e = env("scope");
        e.conn
            .execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (2,1,'b.wav','b.wav')",
                [],
            )
            .unwrap();
        lock_field(&e.conn, "title");

        assert_eq!(crate::locks::field_locks(&e.conn, 1).unwrap().len(), 1);
        assert_eq!(crate::locks::field_locks(&e.conn, 2).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 解锁后立刻能写（engine 字段锁挡手动，解开后放行）。
    #[test]
    fn unlocking_restores_write() {
        let e = env("unlock");
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('engine','readonly','field',?1,'sys')",
                params![crate::locks::field_key(1, "title")],
            )
            .unwrap();
        let r1 =
            accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
        assert_eq!(r1.outcome, "skipped");

        e.conn
            .execute("DELETE FROM lock WHERE scope='field'", [])
            .unwrap();

        let r2 =
            accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
        assert_eq!(r2.outcome, "written");
        let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(db.title.as_deref(), Some("想写的"), "解锁后库应能写入");
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 曲目被彻底删除时，字段锁与曲目锁一并清掉（避免 id 复用误锁）。
    #[test]
    fn deleting_track_purges_its_locks() {
        let e = env("purge");
        lock_field(&e.conn, "title");
        e.conn
            .execute(
                "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business','track','1','u')",
                [],
            )
            .unwrap();

        let n = crate::locks::purge_for_track(&e.conn, 1).unwrap();
        assert_eq!(n, 2, "应清掉曲目锁与字段锁各一条");

        let left: i64 = e
            .conn
            .query_row("SELECT count(*) FROM lock", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    /// 回归：Policy 写流派必须真的落盘并能通过回读校验。
    ///
    /// 之前必失败——apply 只更新了 genre，而读侧会把 GENRE 帧拆成
    /// genre + genres，两者对不上，写后回读校验永远报「回读校验失败」。
    /// 结果就是**自动补流派一次都没成功过**。
    #[test]
    fn policy_write_fills_empty_genre() {
        let e = env("policy-write");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "genre".into(),
                from: None,
                to: Some("摇滚".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: None,
            confidence: Some(0.95),
            margin: None,
            origin: None,
            batch_id: None,
        };
        let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &req).unwrap();
        assert_eq!(
            r.outcome, "written",
            "Policy 高置信度写空字段应成功：{:?}",
            r.skipped
        );
        // ADR-0001：断言点是库值（文件由「写入文件」动作刷）
        let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(db.genre.as_deref(), Some("摇滚"));
        assert!(
            mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
            "自动接受同样要置待写盘"
        );
        let _ = std::fs::remove_dir_all(&e.dir);
    }
}

#[cfg(test)]
mod origin_audit_tests {
    use super::*;
    use mt_api::{ConfirmSourceDto, FieldChangeDto, PatchRequest};

    /// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
    fn accept_for_test(
        conn: &Connection,
        _data_dir: &Path,
        _music_dir: Option<&Path>,
        req: &PatchRequest,
    ) -> Result<WriteResultDto, PatchError> {
        accept_proposal(conn, req, None)
    }

    fn accept_for_test_with_origin(
        conn: &Connection,
        _data_dir: &Path,
        _music_dir: Option<&Path>,
        req: &PatchRequest,
        origin: Option<&str>,
    ) -> Result<WriteResultDto, PatchError> {
        accept_proposal(conn, req, origin)
    }

    /// 与其它测试模块同款的 wav 生成（各模块独立一份，文件里既有约定）。
    fn silence_wav(path: &Path) {
        use std::io::Write;
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    struct Env {
        dir: std::path::PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-origin-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        silence_wav(&dir.join("root/a.wav"));
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        Env { dir, conn }
    }

    /// 回退必须在审计里能认出来。
    ///
    /// 之前所有写入的 commit reason 都是硬编码 "api-patch"，decision 里也只有
    /// 级别/置信度/来源——用户回退一版之后，历史里看不出那条是回退来的。
    /// 这是「库治理与安全」能力地图里记的最后一个缺口。
    #[test]
    fn origin_is_recorded_for_revert() {
        let e = env("revert");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("回退后的标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("origin-revert".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        let r = accept_for_test_with_origin(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &req,
            Some("revert:42"),
        )
        .unwrap();
        assert_eq!(r.outcome, "written", "写入应成功");

        let reason: String = e
            .conn
            .query_row(
                "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        assert_eq!(reason, "revert:42", "commit reason 应记下回退来源");

        let raw: String = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(d["origin"], "revert:42", "决策审计应带 origin");
    }

    /// 不传 origin（界面手工改）保持老行为：别把普通编辑也标成回退。
    #[test]
    fn manual_edit_keeps_default_reason() {
        let e = env("manual");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "artist".into(),
                from: None,
                to: Some("手工改的艺术家".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("origin-manual".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &req,
        )
        .unwrap();

        let reason: String = e
            .conn
            .query_row(
                "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        assert_eq!(reason, "api-patch", "手工编辑沿用原 reason");

        let raw: String = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(d["origin"].is_null(), "手工编辑的 origin 应为 null");
    }

    /// 界面按动作带上的来源必须落到审计里（#498 验收 3）。
    ///
    /// 之前界面发起的写请求什么来源都不带，于是 `/history` 的每条版本都显示
    /// 「手动编辑」——匹配写入、复核接受、编码修复、批量刮削长得一模一样。
    /// 这条用例钉住「请求自带 origin → commit reason 与 decision.origin 同值」。
    #[test]
    fn request_origin_reaches_audit() {
        let e = env("request-origin");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("匹配写入的标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("origin-request-match".into()),
            confidence: None,
            margin: None,
            origin: Some("match".into()),
            batch_id: None,
        };
        accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &req,
        )
        .unwrap();

        let reason: String = e
            .conn
            .query_row(
                "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        assert_eq!(reason, "match", "commit reason 应记下请求自带的来源");

        let raw: String = e
            .conn
            .query_row(
                "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(d["origin"], "match", "决策审计应带请求自带的来源");
    }

    /// 服务端自己知道的来源（batch / scrape / revert…）压过请求里的值。
    ///
    /// 界面无权把一次批量动作标成「手动编辑」或别的什么：调用方显式传的
    /// `origin` 是权威口径，请求字段只在它缺省时生效。
    #[test]
    fn explicit_origin_beats_request_origin() {
        let e = env("origin-precedence");
        let req = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("批量动作的标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("origin-precedence-1".into()),
            confidence: None,
            margin: None,
            // 界面谎称是手工改的
            origin: Some("manual".into()),
            batch_id: None,
        };
        accept_for_test_with_origin(
            &e.conn,
            &e.dir.join("data"),
            Some(&e.dir.join("root")),
            &req,
            Some("batch"),
        )
        .unwrap();

        let reason: String = e
            .conn
            .query_row(
                "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
                [],
                |x| x.get(0),
            )
            .unwrap();
        assert_eq!(reason, "batch", "调用方显式来源应压过请求字段");
    }
}

/// 「写入文件」的安全性回归（F1/F2/F3/F5/F6）。
///
/// 这一组用例守的是**红线**：写入文件不得抹掉用户已有的标签、
/// 不得绕过用户自己加的锁、不得留下「改了库却没有版本」的半截状态。
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod write_file_safety_tests {
    use super::*;
    use mt_api::FieldChangeDto;

    /// 与其它测试模块同款的 wav 生成（各模块独立一份，避免跨模块耦合）。
    fn silence_wav(path: &Path) {
        use std::io::Write;
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-wfsafe-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        silence_wav(&dir.join("root/a.wav"));
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        Env { dir, conn }
    }

    /// 给文件写一个标签（模拟「文件里本来就有值」）。
    fn write_file_tag(path: &Path, field: mt_core::Field, value: &str) {
        let cp = mt_core::ConfirmedPatch::new(
            mt_core::TagPatch {
                changes: vec![mt_core::FieldChange {
                    field,
                    from: None,
                    to: Some(value.to_string()),
                }],
            },
            mt_core::ConfirmSource::User,
        );
        mt_tagger::write_tags(path, &cp, mt_tagger::write::WriteOptions::default()).unwrap();
    }

    fn file_tags(path: &Path) -> mt_core::TagSet {
        mt_tagger::read::read_file(path).unwrap().tags
    }

    fn write_file(env: &Env) -> Result<WriteResultDto, PatchError> {
        write_tags_to_file(
            &env.conn,
            &env.dir.join("data"),
            Some(&env.dir.join("root")),
            1,
            Some("write-file"),
            None,
        )
    }

    fn lock(conn: &Connection, kind: &str, effect: &str, scope: &str, key: Option<&str>) {
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES (?1,?2,?3,?4,'u')",
            params![kind, effect, scope, key],
        )
        .unwrap();
    }

    /// **F1 回归**：DB 没有 title、文件有 title 时，写入文件后文件的 title 仍在。
    ///
    /// 以前用 `diff(文件, DB)` 组补丁，DB 为空的字段会产出 `to: None` 的变更——
    /// 写进文件就是**清空**那个标签。而 DB 的 tag 行本来就是稀疏的
    /// （`set_pending_write` 没有 tag 行时会先建一行空的）。
    #[test]
    fn write_file_keeps_tags_the_db_does_not_have() {
        let e = env("keep-file-tags");
        let path = e.dir.join("root/a.wav");
        // 文件里本来有标题
        write_file_tag(&path, mt_core::Field::Title, "文件原标题");
        // 库里只有艺术家（tag 行稀疏：title 为空）
        e.conn
            .execute(
                "INSERT INTO tag (track_id, artist) VALUES (1, '周杰伦')",
                [],
            )
            .unwrap();

        let dto = write_file(&e).unwrap();
        assert_eq!(dto.outcome, "written", "应写入艺术家：{:?}", dto.skipped);

        let after = file_tags(&path);
        assert_eq!(
            after.title.as_deref(),
            Some("文件原标题"),
            "DB 没有 title，文件里的 title 不能被抹掉"
        );
        assert_eq!(
            after.artist.as_deref(),
            Some("周杰伦"),
            "DB 有的值要写进文件"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F2**：业务锁（用户自己加的）对「写入文件」生效——曲目被跳过，文件不动。
    ///
    /// 以前这条路径按 `manual=true` 判定，业务锁被整批绕过：
    /// 用户锁住的曲目照样被重写音频文件。
    #[test]
    fn write_file_skips_business_locked_track() {
        let e = env("locked-track");
        let path = e.dir.join("root/a.wav");
        let bytes_before = std::fs::read(&path).unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
            .unwrap();
        // 用户加了业务锁：别让机器改这首
        lock(&e.conn, "business", "readonly", "track", Some("1"));

        let dto = write_file(&e).unwrap();
        assert_eq!(dto.outcome, "skipped", "被业务锁的曲目必须跳过");
        assert!(
            dto.skipped.iter().any(|s| s.reason == "locked:track"),
            "要回报原因：{:?}",
            dto.skipped
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes_before,
            "被锁的曲目文件不能被改"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F2**：字段级锁只跳过那一个字段，其余字段照写；
    /// 而且**被跳过的字段在库里的值不能被文件旧值抹掉**。
    #[test]
    fn write_file_field_lock_skips_only_that_field() {
        let e = env("locked-field");
        let path = e.dir.join("root/a.wav");
        write_file_tag(&path, mt_core::Field::Title, "文件旧标题");
        e.conn
            .execute(
                "INSERT INTO tag (track_id, title, artist) VALUES (1, '新标题', '周杰伦')",
                [],
            )
            .unwrap();
        // 标题被锁：机器不许覆盖
        lock(
            &e.conn,
            "business",
            "nooverwrite",
            "field",
            Some(&crate::locks::field_key(1, "title")),
        );

        let dto = write_file(&e).unwrap();
        assert_eq!(dto.outcome, "written");
        let after = file_tags(&path);
        assert_eq!(
            after.title.as_deref(),
            Some("文件旧标题"),
            "被锁的字段不能被改"
        );
        assert_eq!(after.artist.as_deref(), Some("周杰伦"), "没被锁的字段照写");
        // 库里被锁字段的值要保住（不能被文件旧值回灌）
        let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
            .unwrap()
            .unwrap();
        assert_eq!(
            db.title.as_deref(),
            Some("新标题"),
            "被锁字段的库值不能被抹掉"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F2**：曲目级的 `nooverwrite`（禁覆盖）锁要能拦住「覆盖非空值」的写入。
    ///
    /// 以前只查 scope=field 的锁，库/目录/专辑/曲目级的禁覆盖锁**从不生效**。
    #[test]
    fn write_file_respects_track_level_nooverwrite_lock() {
        let e = env("nooverwrite-track");
        let path = e.dir.join("root/a.wav");
        write_file_tag(&path, mt_core::Field::Title, "文件旧标题");
        e.conn
            .execute(
                "INSERT INTO tag (track_id, title, album) VALUES (1, '新标题', '叶惠美')",
                [],
            )
            .unwrap();
        // 曲目级「禁覆盖」：文件里已有的值不许被覆盖
        lock(&e.conn, "business", "nooverwrite", "track", Some("1"));

        let dto = write_file(&e).unwrap();
        assert_eq!(dto.outcome, "written");
        let after = file_tags(&path);
        assert_eq!(
            after.title.as_deref(),
            Some("文件旧标题"),
            "禁覆盖：非空值不许被覆盖"
        );
        assert_eq!(
            after.album.as_deref(),
            Some("叶惠美"),
            "禁覆盖只拦覆盖，空字段照写"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F2**：预演与执行必须是同一套判定——预演说「要写」，执行就真会写。
    #[test]
    fn preview_and_apply_agree() {
        let e = env("preview-apply");
        e.conn
            .execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
            .unwrap();
        let plan = plan_write_file(&e.conn, 1, Some(&e.dir.join("root"))).unwrap();
        assert_eq!(plan.writable.len(), 1, "预演应说要写标题");
        assert!(plan.locked.is_empty(), "没有锁就不该有跳过项");
        assert!(plan.track_block.is_none());

        let dto = write_file(&e).unwrap();
        assert_eq!(dto.outcome, "written");
        assert_eq!(
            file_tags(&e.dir.join("root/a.wav")).title.as_deref(),
            Some("新标题")
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F3（不变量 I6）**：接受建议的「tag 行 + 版本 + 待写盘位」必须**同一事务**。
    ///
    /// 用触发器让版本插入失败：整笔必须回滚，不能留下「tag 行已改、没有版本」
    /// 的库值——那既不可回退也不可对账。
    #[test]
    fn accept_proposal_is_atomic() {
        let e = env("accept-atomic");
        e.conn
            .execute(
                "CREATE TRIGGER fail_version BEFORE INSERT ON tag_version
                 BEGIN SELECT RAISE(ABORT, 'boom'); END",
                [],
            )
            .unwrap();
        let r = PatchRequest {
            track_id: 1,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: None,
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        let res = accept_proposal(&e.conn, &r, None);
        assert!(res.is_err(), "版本写不进去时整笔必须失败");

        let title: Option<String> = e
            .conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |x| x.get(0))
            .ok();
        assert!(title.is_none(), "回滚后不能留下改过的 tag 行");
        assert!(
            !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
            "回滚后不能有「待写盘」位"
        );
        let n: i64 = e
            .conn
            .query_row("SELECT count(*) FROM tag_version", [], |x| x.get(0))
            .unwrap();
        assert_eq!(n, 0, "回滚后不能有版本行");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// **F6**：分级门槛只有一份（`policy::decide` 那份），跳过原因不能写反。
    #[test]
    fn policy_skip_reason_follows_policy_threshold() {
        let tags = mt_core::TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = vec![FieldChange {
            field: mt_core::Field::Title,
            from: None,
            to: Some("新标题".into()),
        }];
        // L2 门槛 0.90：0.87 不够 → 原因是「精度不够」，不是「不许覆盖」
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.87),
            crate::policy::Level::L2,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert!(kept.is_empty());
        assert_eq!(
            skipped[0].1, "low_confidence",
            "L2 的门槛是 0.90（以 policy::decide 为准）"
        );
        // L3 门槛更松（0.85）：0.87 该写
        let (kept3, _) = filter_by_policy_with_circuit(
            changes,
            &tags,
            Some(0.87),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            0.0,
            None,
        );
        assert_eq!(kept3.len(), 1, "L3 更松（0.85），0.87 该写");
    }

    /// **F5**：处置状态集合只有一份，且不含不可达的 `applied`。
    #[test]
    fn proposal_status_vocabulary_is_reachable() {
        assert!(
            PROPOSAL_STATUSES.contains(&"accepted"),
            "已接受是新语义下的处置状态（ADR-0001）"
        );
        assert!(
            !PROPOSAL_STATUSES.contains(&"applied"),
            "`applied` 在新语义下不可达，不能进过滤条件"
        );
        for s in PROPOSAL_STATUS_HANDLED {
            assert!(
                PROPOSAL_STATUSES.contains(s),
                "「已处理」集合必须是实际存在状态的子集：{s}"
            );
        }
        assert!(
            !PROPOSAL_STATUS_HANDLED.contains(&"failed"),
            "刮削失败的曲目还要重试，不算已处理"
        );
        let clause = proposal_status_in(PROPOSAL_STATUS_HANDLED);
        assert!(clause.contains("'accepted'"));
        assert!(!clause.contains("'applied'"));
    }

    /// 多根库解析：曲目绑定了哪个根就用哪个根；旧数据（root_id=NULL）**不再探测**
    /// 文件系统（探测会握着全局 db 锁卡几十秒，2026-12-11 事故），按第一个活跃根解析；
    /// 需要「到底哪个根上有这个文件」的探测只允许出现在后台 worker 里
    /// （`routes::infra::backfill_track_roots`）。
    #[test]
    fn resolve_path_uses_track_root_then_falls_back_to_existing() {
        let base = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/resolve-multi-root");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("r2/album")).unwrap();
        std::fs::write(base.join("r2/album/song.flac"), b"x").unwrap();

        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (id, library_id, path) VALUES (1, 1, ?1), (2, 1, ?2)",
            params![
                base.join("r1").to_string_lossy().to_string(),
                base.join("r2").to_string_lossy().to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
             VALUES (1, 1, 2, 'k1', 'album/song.flac'), (2, 1, NULL, 'k2', 'album/song.flac')",
            [],
        )
        .unwrap();

        let bound = resolve_path(&conn, 1, None).expect("绑定根可解析");
        assert_eq!(bound, base.join("r2/album/song.flac"));

        // 旧行没有 root_id：请求路径上只按第一个活跃根拼，**不碰盘**
        let legacy = resolve_path(&conn, 2, None).expect("旧行按首根解析");
        assert_eq!(legacy, base.join("r1/album/song.flac"));

        let _ = std::fs::remove_dir_all(base);
    }

    /// 结构侧守卫：`resolve_path` 一旦开始碰文件系统，就会有人握着全局 db 锁等网络盘
    /// （2026-12-11：`Path::exists()` 卡 60~70 秒 → 全站接口超时 → 「下一首」点不动）。
    /// 需要探测的场景只能放在后台 worker 里（`infra::backfill_track_roots`）。
    #[test]
    fn resolve_path_never_touches_filesystem() {
        let src = include_str!("patches.rs");
        let at = src
            .find("pub(crate) fn resolve_path(")
            .expect("resolve_path 必须存在");
        let tail = &src[at..];
        let body = &tail[..tail.find("\n}\n").unwrap_or(tail.len())];
        assert!(
            !body.contains(concat!(".exist", "s(")),
            "resolve_path 不得探测文件系统（网络盘会卡死全局锁）：\n{body}"
        );
        assert!(
            !body.contains(concat!("std::fs", "::")),
            "resolve_path 不得做任何文件 IO：\n{body}"
        );
    }
}
