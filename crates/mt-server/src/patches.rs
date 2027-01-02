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
    effective_automation_level_for(conn, source, track_id, false)
}

/// 生效等级的完整口径（`proposal_derived` 见 `WriteCheck::proposal_derived`）。
///
/// - `Policy { level }`：请求声明的等级与库/全局设置取小，声明永远封顶；
/// - 从提案派生的交互式接受（`User` + `review`/`scrape-batch`）：请求方没有
///   声明等级，直接取当前库/全局的生效等级（同样封顶 3，不会因为「是用户点的」
///   就抬到 L3 覆盖已有值）；
/// - 其余（手动改字段、导入、批量文本动作…）：保持旧口径（`User` 请求按 1 封顶），
///   这些路径不受分级过滤约束，等级只进决策快照。
fn effective_automation_level_for(
    conn: &Connection,
    source: &mt_api::ConfirmSourceDto,
    track_id: i64,
    proposal_derived: bool,
) -> crate::policy::Level {
    let base = requested_automation_level(conn, track_id);
    let requested = match source {
        mt_api::ConfirmSourceDto::Policy { level } => *level,
        _ if proposal_derived => base,
        _ => 1,
    };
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
    /// 这次写入是否从刮削提案/复核建议派生。
    ///
    /// 从提案派生的写入＝机器推断覆盖用户数据：交互式接受只是发起人变成
    /// `User`（审计要分得清是谁点的），风险没有变——锁、库/生效级别、置信度、
    /// 歧义、分差、冲突、按档降级都要与「全部接受」/后台自动写入过同一道闸。
    /// 只有真正的用户手动编辑字段才走 Q14 的 `manual` 豁免。
    pub proposal_derived: bool,
}

impl Default for WriteCheck<'_> {
    fn default() -> Self {
        Self {
            op: crate::locks::Op::WriteField,
            field: None,
            overwrite: false,
            proposal_derived: false,
        }
    }
}

/// 写入准入闸门（SPEC-write-guard / ADR-0002）。
///
/// 语义：
/// - **锁**按 (kind, effect, scope) 判定：业务锁只挡自动/提案派生的字段写入，
///   engine/selfprotect 挡一切；移动/侧车锁对手动也生效（Q14 只豁免字段编辑）；
/// - 锁命中就整首跳过，回报 `locked:<scope>`；
/// - **分级**对 Policy 来源与提案派生的交互式接受生效：L0 不写，精度不够转建议；
///   请求自报的等级永远不超过库/全局生效级别；
/// - 自动/提案派生写入必须带 `confidence`。带不了就证明不了精度，保守起见不写。
#[cfg(test)]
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
    // 手动只有「用户显式编辑字段」这一种；Import 与 Policy 同属自动来源，
    // 从提案派生的交互式接受也按机器推断处理（发起人仍是 User，见审计）。
    let manual = matches!(source, mt_api::ConfirmSourceDto::User) && !check.proposal_derived;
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

    if !matches!(source, mt_api::ConfirmSourceDto::Policy { .. }) && !check.proposal_derived {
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
///
/// 走**连接**而不是进程级配置缓存（同 `config::recognize_mode(conn)`）：
/// 写入/快照总是拿着连接判断，读本库的生效值才与「设置页/快照/闸门同源」；
/// 进程级缓存写一次就影响全进程——并行测试里会读到别的用例临时写进去的地板，
/// 快照与闸门也会跨库串值（迭代 13 复现：同一用例两次写入记下 0.9125 与 0.90 两个地板）。
pub fn confidence_floor(conn: &Connection) -> f32 {
    crate::config::value(conn, "policy.min_confidence")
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
pub(crate) const EVIDENCE_ORIGINS: [&str; 3] = ["scrape", "review", "scrape-batch"];

/// 这次写入是否从提案派生（`origin` 落在 `EVIDENCE_ORIGINS` 里）。
fn is_proposal_derived(origin: Option<&str>) -> bool {
    origin.is_some_and(|o| EVIDENCE_ORIGINS.contains(&o))
}

/// 提案行里存的整体置信度（生成建议时的识别分数）。
///
/// 从提案派生的写入统一以它为准：请求体里自报的 `confidence` 不能抬高机器证据
/// （否则客户端填 0.99 就绕过了置信度闸）。库里没有提案行（批量刮削页直接接受、
/// 单元测试直接构造请求）时才回落到请求自带的值。
fn proposal_score(conn: &Connection, track_id: i64) -> Option<f32> {
    conn.query_row(
        "SELECT score FROM scrape_proposal WHERE track_id=?1",
        params![track_id],
        |r| r.get::<_, Option<f64>>(0),
    )
    .ok()
    .flatten()
    .map(|s| s as f32)
}

/// 提案 payload 里第一条带源名的建议的源名（`proposals[].source`）。
///
/// 交互式接受不带 `source_name` 参数，但提案 payload 里存着产生建议的源：
/// 按档降级、来源可信度（文本源不许覆盖）与复核队列归属都要用同一个字符串。
fn proposal_source(conn: &Connection, track_id: i64) -> Option<String> {
    let payload: String = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&payload).ok()?;
    v.get("proposals")
        .and_then(|p| p.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|p| {
                p.get("source")
                    .and_then(|s| s.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
        })
}

/// 提案 payload 里的多源冲突字段（与 API 视图 `routes::scrape::conflict_fields`
/// 同一归一化口径）：交互式接受与「全部接受」必须看到同一份冲突名单。
fn proposal_conflicts(conn: &Connection, track_id: i64) -> Vec<String> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();
    let Some(v) = payload.and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok()) else {
        return Vec::new();
    };
    crate::routes::scrape::conflict_fields(&v)
}

/// 一次写入最终采用的证据（请求自带 + 提案行回落，口径统一）。
struct ResolvedEvidence {
    /// 是否从提案派生（决定要不要过分级/歧义/字段证据/按档降级闸门）。
    from_proposal: bool,
    confidence: Option<f32>,
    margin: Option<f64>,
    source_name: Option<String>,
    conflicts: Vec<String>,
}

/// 统一解析写入门控要用的证据。
///
/// 非提案派生路径原样使用请求参数（手工编辑 / 导入 / 回退 / 批量文本动作不受分级约束）；
/// 提案派生路径以**库里提案行**的 score / margin / source / conflicts 为准：
/// 交互式接受与「全部接受」/后台自动写入读的是同一份证据，才会得出同一个结果。
fn resolve_evidence(
    conn: &Connection,
    req: &PatchRequest,
    origin: Option<&str>,
    conflicted_fields: &[String],
    source_name: Option<&str>,
) -> ResolvedEvidence {
    let from_proposal = is_proposal_derived(write_origin(req, origin).as_deref());
    if !from_proposal {
        return ResolvedEvidence {
            from_proposal: false,
            confidence: req.confidence,
            margin: req.margin,
            source_name: source_name.map(str::to_string),
            conflicts: conflicted_fields.to_vec(),
        };
    }
    let track_id = req.track_id as i64;
    // Policy 来源沿用请求自带的置信度（批量/自动路径的生产调用方本来就传提案
    // score；测试也用它模拟「这一轮」的分数）；交互式接受不带请求置信度语义，
    // 以库里提案行的 score 为准，防止客户端自报高分绕过闸门。
    let confidence = if matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. }) {
        req.confidence
    } else {
        proposal_score(conn, track_id).or(req.confidence)
    };
    ResolvedEvidence {
        from_proposal: true,
        confidence,
        margin: req.margin.or_else(|| proposal_margin(conn, req.track_id)),
        source_name: source_name
            .map(str::to_string)
            .or_else(|| proposal_source(conn, track_id)),
        conflicts: if conflicted_fields.is_empty() {
            proposal_conflicts(conn, track_id)
        } else {
            conflicted_fields.to_vec()
        },
    }
}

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
    let from_proposal = is_proposal_derived(origin);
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
        "floor": threshold_snapshot(level_floor(level, confidence_floor(conn))),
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
        confidence_floor(conn),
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

    let evidence = resolve_evidence(conn, req, origin, conflicted_fields, source_name);
    let effective_level =
        effective_automation_level_for(conn, &req.source, track_id, evidence.from_proposal);
    // 按档熔断（#10 AC3 选项 A「按档降级」）：这一档（源 × 置信度段 × 文件类型）
    // 抽检失准时，**只有这一档**的自动写入降级为建议，其余档与全局熔断状态都不动。
    // 档键与抽检落库必须同源：`source_name` 就是下面抽检记录写进 `origin` 的那个源名，
    // 而不是这里另算一个（以前一边记 `file`/`policy-L2`、一边查 `policy-L2`，两边永远对不上）。
    // 提案派生的交互式接受也参与（与自动写入同一档、同一源名）；
    // 手动编辑 / 导入 / 批量文本动作 / 回退等非提案路径不参与。
    let band_degraded = if matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. })
        || evidence.from_proposal
    {
        evidence.source_name.as_deref().and_then(|source| {
            evidence.confidence.and_then(|conf| {
                crate::automation::degraded_lb(conn, source, conf, &track_file_type(conn, track_id))
            })
        })
    } else {
        None
    };
    let admission_check = WriteCheck {
        proposal_derived: evidence.from_proposal,
        ..WriteCheck::default()
    };
    match write_admission_for(
        conn,
        track_id,
        &req.source,
        evidence.confidence,
        effective_level,
        admission_check,
    ) {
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
    // 业务锁只挡自动来源与提案派生的交互式接受；engine/selfprotect 对手动也生效。
    // 基线用 tag 表行（DB 真值）：版本链可能落后于 tag 行。
    let current: mt_core::TagSet =
        mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id))
            .ok()
            .flatten()
            .unwrap_or_default();
    let manual = matches!(req.source, mt_api::ConfirmSourceDto::User) && !evidence.from_proposal;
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
    // 提案派生的交互式接受与 Policy 来源走**同一套**逐字段判定：
    // 以前 User 来源直接落到 else 分支（写全部字段、只挡字段锁），
    // 于是同一句「接受」在单曲页/复核页与「全部接受」上给出两个结果（P1-2）。
    let (kept, policy_skipped) = if matches!(req.source, mt_api::ConfirmSourceDto::Policy { .. })
        || evidence.from_proposal
    {
        // #9 AC1：覆盖还得看**这一维自己**的相似度（提案 payload 的 `field_confidence`）。
        // 只对从提案派生的写入生效——别的来源拿不到「这次写入所依据的提案」，
        // 用库里残留的旧提案分数当闸门，等于拿别人的证据做决定。
        //
        // ⚠️ 来源必须用 `write_origin`（调用方实参优先），不能只看 `req.origin`：
        // 真正的自动写回由 `batch_accept_patch_request` 构造，`origin: None`，
        // 来源是 `routes::scrape` 的实参 `Some("scrape")`。只看请求字段的话，
        // 这道闸在生产上永远不触发（2026-12-07 验证判决抓到的阻塞）。
        //
        // 「不确定」是识别层给出的明确结论：top1 与 top2 的分差不足以区分。
        // 自动/批量/交互式接受都必须把它留在复核队列，不能因为「字段是空的」
        // 就写掉——空字段写错也是错，而且用户根本没机会看到两个候选。
        // 用户确实要采用其中一个值时，走单曲页的手动字段编辑（Q14 手动动作）。
        if evidence.from_proposal && proposal_ambiguous(conn, req.track_id) {
            let skipped = unlocked
                .into_iter()
                .map(|ch| (ch, "policy:ambiguous".to_string()))
                .collect();
            (Vec::new(), skipped)
        } else {
            let field_confidence = if evidence.from_proposal {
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
                evidence.confidence,
                effective_level,
                evidence.margin,
                &evidence.conflicts,
                band_degraded,
                source_trust_for(evidence.source_name.as_deref()),
            );
            let (kept, field_skipped) = split_by_field_confidence(
                by_policy,
                &current,
                effective_level,
                confidence_floor(conn),
                &field_confidence,
                &evidence.conflicts,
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
        queue_for_review(
            conn,
            track_id,
            &policy_skipped,
            evidence.confidence,
            evidence.source_name.as_deref(),
        );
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
/// 取不到源名的路径（导入 / 批量文本动作 / 旧调用）传 `None`：不参与按档降级，
/// 抽检仍按旧的字段来源口径记录。从提案派生的写入（`origin` 落在
/// `EVIDENCE_ORIGINS`：自动写入、全部接受、交互式接受）若调用方没传源名，
/// 会从提案 payload 的 `proposals[].source` 补全——交互式接受与「全部接受」
/// 看同一份源名、同一档。
///
/// 交互式接受（`ConfirmSourceDto::User` + `origin=review`/`scrape-batch`）与
/// 自动写入过**同一套**门控（锁、生效级别、置信度、歧义、分差、冲突、按档降级）；
/// `User` 只标记发起人（审计可见），不再绕过闸门。被拦下的字段留在复核队列，
/// 用户确实要采用时走单曲页的手动字段编辑（Q14：动作形状是「改一个字段」）。
///
/// **覆盖面（#642，2026-12-07 维护者裁决「选项 A：先补文档 + 加守卫」）**：
/// 非提案路径（批量文本动作 / 名字写标签 / 导入 / 回退）不参与按档降级。
/// `POST /api/patches` 自报 `Policy` 且不带提案来源 `origin` 时仍没有源名，
/// 该已知盲区继续由 `band_degradation_does_not_cover_*` 守卫钉住。
///
/// 改动覆盖面（给某条路径补上源名、或放宽降级判据）＝ 一次**行为变更**：
/// 必须同时改 `docs/automation/gates.md` §2.1 与 `crates/mt-server/src/tests.rs`
/// 里的 `band_degradation_does_not_cover_*` 用例，否则它们会假绿。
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
    let origin_owned = write_origin(req, origin);
    let evidence = resolve_evidence(conn, req, origin, conflicted_fields, source_name);
    let effective_level =
        effective_automation_level_for(conn, &req.source, track_id, evidence.from_proposal);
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
    // 快照里的置信度/分差/冲突必须与闸门实际采用的那一份同源（提案行回落后的值），
    // 否则交互式接受会在审计里写成「没有置信度」却真的写入了。
    let resolved_req = PatchRequest {
        confidence: evidence.confidence,
        margin: evidence.margin,
        ..req.clone()
    };
    let decision = decision_json(
        conn,
        &resolved_req,
        effective_level,
        patch.changes.len(),
        origin_owned.as_deref(),
        &evidence.conflicts,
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
        let source = sample_source(conn, req, evidence.source_name.as_deref());
        let sampled = crate::automation::note_auto_write(
            conn,
            track_id,
            Some(version_id),
            "policy",
            &source,
            evidence.confidence,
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

    // #813：部分写入时把已生效字段从待确认提案里剔除，与「全部接受」同一口径：
    // 被闸门拦下的字段留在复核队列，已经写进库的字段不再冒充待处理。
    // 只在有字段因分级/置信度被留下时才收窄（纯字段锁跳过的部分写入与批量路径一致，
    // 仍按「已接受」处理）。
    if evidence.from_proposal && skipped.iter().any(|s| is_gate_code(&s.reason)) {
        let written_fields: Vec<String> = req
            .changes
            .iter()
            .map(|c| c.field.clone())
            .filter(|f| !skipped.iter().any(|s| &s.field == f))
            .collect();
        if !written_fields.is_empty() {
            let current: Option<String> = conn
                .query_row(
                    "SELECT payload FROM scrape_proposal WHERE track_id=?1",
                    params![track_id],
                    |r| r.get(0),
                )
                .ok();
            let drop: Vec<&str> = written_fields.iter().map(String::as_str).collect();
            if let Some(narrowed) = current
                .as_deref()
                .and_then(|p| crate::routes::scrape::narrow_payload_dropping_fields(p, &drop))
            {
                let _ = conn.execute(
                    "UPDATE scrape_proposal SET payload=?2, updated_at=unixepoch()
                     WHERE track_id=?1",
                    params![track_id, narrowed],
                );
            }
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
#[path = "patches_tests.rs"]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "patches_write_guard_tests.rs"]
mod write_guard_tests;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "patches_field_lock_tests.rs"]
mod field_lock_tests;

#[cfg(test)]
#[path = "patches_origin_audit_tests.rs"]
mod origin_audit_tests;

/// 「写入文件」的安全性回归（F1/F2/F3/F5/F6）。
///
/// 这一组用例守的是**红线**：写入文件不得抹掉用户已有的标签、
/// 不得绕过用户自己加的锁、不得留下「改了库却没有版本」的半截状态。
#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "patches_write_file_safety_tests.rs"]
mod write_file_safety_tests;
