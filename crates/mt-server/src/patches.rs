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
//! - 两条路径都必须过 `write_admission` 写入闸门（锁 / 分级 / 置信度，Q19）；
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

pub(crate) fn resolve_path(
    conn: &Connection,
    track_id: i64,
    music_dir: Option<&Path>,
) -> Option<PathBuf> {
    let (library_id, rel): (i64, String) = conn
        .query_row(
            "SELECT library_id, rel_path FROM track WHERE id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
            params![library_id],
            |r| r.get(0),
        )
        .ok();
    // 库根优先；其次服务启动参数里的 music_dir
    let base = root
        .map(PathBuf::from)
        .or_else(|| music_dir.map(Path::to_path_buf))?;
    Some(base.join(rel))
}

/// 写入准入的判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// 允许写入这些字段
    Allow,
    /// 全部跳过，原因如 `locked:library`
    Blocked(String),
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
    // 这个库显式设过级别就用它（更具体的设置优先），没设过才用全局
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
    let base = per_lib.unwrap_or(global);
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
    write_admission_for(conn, track_id, source, confidence, effective_level, WriteCheck::default())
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
        Field::Extra(_) => false,
    }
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

/// 决策审计内容（§19.11）：当时凭什么这么写。
///
/// 记下来的东西：级别、置信度、来源、改了哪些字段、是否被抽检。
/// 没记的：top2_margin（写盘时拿不到候选分差）、batch_id（请求里没有）。
pub fn decision_json(
    conn: &Connection,
    req: &mt_api::PatchRequest,
    level: crate::policy::Level,
    fields: usize,
    origin: Option<&str>,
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
        .map(|c| {
            serde_json::json!({
                "field": c.field,
                "from": c.from,
                "to": c.to,
            })
        })
        .collect();
    let _ = conn;
    serde_json::json!({
        "policy_version": POLICY_VERSION,
        "level": effective,
        "level_label": format!("L{effective}"),
        "requested_level": requested_level,
        "confidence": req.confidence,
        "source": source,
        // 谁发起的这次写入：None = 界面上手工改（老行为），
        // 其余是 revert:123 / batch / name-to-tag / scrape
        "origin": origin,
        "fields": fields,
        "changes": changes,
        "sampled": false,
        "at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs()).unwrap_or(0),
    })
}

/// 策略版本号：改了分级/阈值规则就 +1，方便日后追溯「当时是按哪版规则写的」。
pub const POLICY_VERSION: &str = "policy-v2";

/// 逐字段的精度判定：只保留允许写的字段。
///
/// 返回 (保留的变更, 被跳过的字段+原因)。
fn filter_by_policy(
    conn: &Connection,
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    confidence: Option<f32>,
    level: crate::policy::Level,
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    // 熔断期间不允许任何自动写入：这里以前硬编码 Auto，
    // 于是「熔断即降级」这条规则永远不会生效（状态机再准也白搭）
    let circuit = crate::automation::circuit_state(conn);
    filter_by_policy_with_circuit(
        changes,
        current,
        confidence,
        level,
        circuit,
        confidence_floor(),
    )
}

/// 逐字段精度判定的纯逻辑（熔断状态由调用方给，方便单测）。
fn filter_by_policy_with_circuit(
    changes: Vec<FieldChange>,
    current: &mt_core::TagSet,
    confidence: Option<f32>,
    level: crate::policy::Level,
    circuit: mt_core::CircuitState,
    floor: f32,
) -> (Vec<FieldChange>, Vec<(FieldChange, String)>) {
    let conf = confidence.unwrap_or(0.0);
    // 总门槛由调用方传入（不许低于它，不是把分数抬到门槛——抬高等于放行低分）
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
            source_trust: 0.9,
        });
        match action {
            crate::policy::Action::Write => kept.push(ch),
            crate::policy::Action::Suggest | crate::policy::Action::Blocked => {
                // 理由要说准：「精度不够」和「L1 只许补空」是两回事，
                // 混成一句话会让人以为调高置信度就能解决。
                let threshold = match level {
                    crate::policy::Level::L0 => 1.0,
                    crate::policy::Level::L1 => 0.90,
                    crate::policy::Level::L2 => 0.85,
                    crate::policy::Level::L3 => 0.95,
                };
                let reason = if conf < threshold {
                    "low_confidence".to_string()
                } else if !empty && level == crate::policy::Level::L1 {
                    "policy:L1_fill_only".to_string()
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

/// 把被分级/精度拦下的字段写进复核队列（`scrape_proposal`，status='pending'）。
///
/// 表以 track_id 为主键，所以一首歌一条记录；已有 pending 记录时**合并**提案，
/// 不覆盖用户还没处理的内容。
///
/// `proposed` 里带**待写的值**——复核页要能显示「建议把 X 改成 Y」，
/// 只记字段名没有意义。
fn queue_for_review(
    conn: &Connection,
    track_id: i64,
    proposed: &[(FieldChange, String)],
    confidence: Option<f32>,
) {
    // 读现有 pending 提案（可能是上一次自动流程留下的）
    let existing: Option<String> = conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=?1 AND status='pending'",
            params![track_id],
            |r| r.get(0),
        )
        .ok();

    let mut proposals: Vec<serde_json::Value> = existing
        .as_deref()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
        .and_then(|v| v.get("proposals").and_then(|p| p.as_array()).cloned())
        .unwrap_or_default();

    for (ch, reason) in proposed {
        let field = ch.field.key();
        // 同一字段已有提案就不重复加
        if proposals
            .iter()
            .any(|p| p.get("field").and_then(|f| f.as_str()) == Some(field.as_str()))
        {
            continue;
        }
        proposals.push(serde_json::json!({
            "field": field,
            "from": ch.from,
            "to": ch.to,
            "reason": reason,
            "score": confidence,
            // 让前端知道这条是「分级不许写」而不是「源返回的候选」
            "origin": "automation",
        }));
    }

    let payload = serde_json::json!({ "proposals": proposals }).to_string();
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
) -> Result<(Vec<FieldChange>, Vec<mt_api::SkippedFieldDto>), PatchError> {
    let changes = parse_changes(req)?;
    let patch = TagPatch { changes };
    if patch.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let effective_level = effective_automation_level(conn, &req.source, track_id);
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
    let current: mt_core::TagSet = mt_db::repo::current_tags_from_tag_row(
        conn,
        mt_core::TrackId(track_id),
    )
    .ok()
    .flatten()
    .unwrap_or_default();
    let manual = matches!(req.source, mt_api::ConfirmSourceDto::User);
    let field_locks = crate::locks::field_lock_rows(conn, track_id).unwrap_or_default();
    let (unlocked, locked_changes): (Vec<FieldChange>, Vec<FieldChange>) = patch
        .changes
        .into_iter()
        .partition(|ch| {
            let field = ch.field.key();
            let overwrite = from_is_nonempty(ch.from.as_deref()) || !field_is_empty(&ch.field, &current);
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
        filter_by_policy(conn, unlocked, &current, req.confidence, effective_level)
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
        queue_for_review(conn, track_id, &policy_skipped, req.confidence);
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
/// 要落到文件须经 `write_tags_to_file`（独立、显式的后续动作）。
pub fn accept_proposal(
    conn: &Connection,
    req: &PatchRequest,
    origin: Option<&str>,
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
        .query_row("SELECT id FROM track WHERE id=?1", params![track_id], |r| r.get(0))
        .ok();
    if exists.is_none() {
        return Err(PatchError::TrackNotFound);
    }
    let (kept, skipped) = gate_and_filter(conn, req, track_id)?;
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
            return Ok(skipped_dto(req.track_id, skipped));
        }
        return Ok(noop_dto(req.track_id));
    }
    let patch = TagPatch { changes: kept };

    let (_, actor) = source_of(&req.source);

    // —— 只写库（ADR-0001）：把补丁应用到 DB 真值上 ——
    let base: mt_core::TagSet = mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id))?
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
    let reason = origin.unwrap_or("api-patch");
    let commit: CommitId = mt_db::create_commit(conn, library_id, actor, Some(reason))?;

    // ① 同步 tag 表（列表/详情立刻能读到新值）
    crate::scanim::upsert_tag(conn, track_id, &after)?;
    // ② 标签级历史版本：snapshot = NULL（零成本可撤销，I6）
    mt_db::save_version_with_snapshot(conn, TrackId(track_id), commit, &after, None)?;
    // ③ 待写盘：库值领先于文件（ADR-0001）
    mt_db::repo::set_pending_write(conn, TrackId(track_id), true)?;

    // 字段级来源：人工确认的字段置信度记 1.0，策略/导入分别标注。
    let (src_label, conf) = match &req.source {
        mt_api::ConfirmSourceDto::User => ("user".to_string(), 1.0),
        mt_api::ConfirmSourceDto::Policy { level } => (format!("policy-L{level}"), 0.9),
        mt_api::ConfirmSourceDto::Import => ("import".to_string(), 0.8),
    };
    for ch in &req.changes {
        let _ = mt_db::repo::record_field_source(
            conn,
            track_id,
            &ch.field,
            &src_label,
            conf,
        );
    }

    let version_id: i64 = conn.query_row(
        "SELECT id FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 1",
        params![track_id],
        |r| r.get(0),
    )?;
    // 决策审计：只写库的接受同样要能回答「当时凭什么这么写」。
    let decision = decision_json(
        conn,
        req,
        effective_automation_level(conn, &req.source, track_id),
        patch.changes.len(),
        origin,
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
        let rel: String = conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", params![track_id], |r| r.get(0))
            .unwrap_or_default();
        let ext = std::path::Path::new(&rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_type = match ext.as_str() {
            "flac" => "flac",
            "mp3" => "mp3",
            _ => "other",
        };
        // 数据源优先取字段来源（musicbrainz / acoustid / filename …），
        // 没记过时退回来源标签，保证每个样本都有可分的源维度。
        let source = conn
            .query_row(
                "SELECT source FROM tag_field_source WHERE track_id=?1 ORDER BY field LIMIT 1",
                params![track_id],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_else(|_| source_of(&req.source).1.to_string());
        let sampled = crate::automation::note_auto_write(
            conn,
            track_id,
            Some(version_id),
            "policy",
            &source,
            req.confidence,
            file_type,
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

    let path = resolve_path(conn, track_id, music_dir).ok_or(PatchError::TrackNotFound)?;
    if !path.exists() {
        return Err(PatchError::FileMissing);
    }

    // —— 写入准入闸门 ——
    // 写文件是用户显式动作（把已接受的库值刷出去）：按 SPEC-write-guard，
    // 用户操作放行闸门；字段锁在下面单独生效（定稿字段任何来源都不许改）。
    // 这里仍然走一遍 write_admission：保证闸门在**这条**路径上也被调用，
    // 不会因为新路径绕过闸门（ADR-0001 验收要求）。
    let source = ConfirmSourceDto::User;
    let effective_level = effective_automation_level(conn, &source, track_id);
    match write_admission(conn, track_id, &source, None, effective_level) {
        Admission::Allow => {}
        Admission::Blocked(reason) => {
            tracing::info!(track_id, reason = %reason, "write-file: 被准入闸门拦下");
            log_skip(conn, track_id, &reason, &[]);
            return Ok(skipped_dto(track_id as i32, Vec::new()));
        }
    }

    // —— 组补丁：diff(文件当前值 → 库真值)，字段锁单独过滤 ——
    // 无标签的文件（ReadError::NoTag）按「当前无标签」处理：
    // 把库值整个刷进去正是这种文件最需要的事；解析失败等其它错误照常报错。
    let file_tags: mt_core::TagSet = match mt_tagger::read::read_file(&path) {
        Ok(r) => r.tags,
        Err(mt_tagger::read::ReadError::NoTag) => mt_core::TagSet::default(),
        Err(e) => return Err(PatchError::Tagger(e.to_string())),
    };
    let db_tags: mt_core::TagSet =
        mt_db::repo::current_tags_from_tag_row(conn, TrackId(track_id))?.unwrap_or_default();
    let all = mt_core::diff(&file_tags, &db_tags);
    let field_locks = crate::locks::field_lock_rows(conn, track_id).unwrap_or_default();
    let (unlocked, locked_changes): (Vec<FieldChange>, Vec<FieldChange>) = all
        .changes
        .into_iter()
        .partition(|ch| {
            let field = ch.field.key();
            let overwrite = from_is_nonempty(ch.from.as_deref());
            !field_locks.iter().any(|l| {
                crate::locks::blocking_reason(
                    l,
                    true, // 写入文件是手动动作；业务锁按 Q14 放行
                    crate::locks::Op::WriteField,
                    Some(field.as_str()),
                    overwrite,
                )
                .is_some()
            })
        });
    if !locked_changes.is_empty() {
        tracing::info!(track_id, fields = locked_changes.len(), "write-file: 字段级锁命中，跳过这些字段");
        log_skip(
            conn,
            track_id,
            "locked:field",
            &locked_changes.iter().map(|ch| ch.field.key()).collect::<Vec<_>>(),
        );
    }
    if unlocked.is_empty() {
        // 库与文件一致（或差异全被字段锁挡住）：没有要写的字段；
        // 库与文件一致时顺手清掉残留的待写盘标记。
        if locked_changes.is_empty() {
            let _ = mt_db::repo::set_pending_write(conn, TrackId(track_id), false);
        }
        let skipped: Vec<mt_api::SkippedFieldDto> = locked_changes
            .into_iter()
            .map(|ch| mt_api::SkippedFieldDto {
                field: ch.field.key(),
                reason: "locked:field".to_string(),
            })
            .collect();
        if skipped.is_empty() {
            return Ok(noop_dto(track_id as i32));
        }
        return Ok(skipped_dto(track_id as i32, skipped));
    }
    let patch = TagPatch { changes: unlocked };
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
        &path,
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
            let after: mt_core::TagSet = mt_tagger::read::read_file(&path)
                .map_err(|e| PatchError::Tagger(e.to_string()))?
                .tags;
            let library_id: Option<i64> = conn
                .query_row(
                    "SELECT library_id FROM track WHERE id=?1",
                    params![track_id],
                    |r| r.get(0),
                )
                .ok();
            let reason = origin.unwrap_or("write-file");
            let commit: CommitId = mt_db::create_commit(conn, library_id, "user", Some(reason))?;
            crate::scanim::upsert_tag(conn, track_id, &after)?;
            // 文件级历史版本：snapshot 非空（写文件留了快照/journal，ADR-0001）
            mt_db::save_version_with_snapshot(conn, TrackId(track_id), commit, &after, Some("file"))?;
            // 库与文件重新一致：清待写盘
            mt_db::repo::set_pending_write(conn, TrackId(track_id), false)?;
            let version_id: i64 = conn.query_row(
                "SELECT id FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 1",
                params![track_id],
                |r| r.get(0),
            )?;
            // 决策审计：写文件同样记「当时凭什么写」。
            let audit_req = PatchRequest {
                track_id: track_id as i32,
                changes: Vec::new(),
                source,
                request_id: None,
                confidence: None,
            };
            let decision = decision_json(conn, &audit_req, effective_level, fields, origin);
            let _ = conn.execute(
                "UPDATE tag_version SET decision_json=?1 WHERE id=?2",
                params![decision.to_string(), version_id],
            );
            tracing::info!(target: "mt_server::patches", track_id, fields,
                version_id, "write-file: 已写入文件，待写盘已清");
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

    fn lock_with(conn: &rusqlite::Connection, kind: &str, effect: &str, scope: &str, key: Option<&str>) {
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
        let fill = WriteCheck { field: Some("title"), overwrite: false, ..Default::default() };
        let cover = WriteCheck { field: Some("title"), overwrite: true, ..Default::default() };
        assert_eq!(
            write_admission_for(&e.conn, 1, &policy, Some(0.99), crate::policy::Level::L2, fill),
            Admission::Allow
        );
        assert_eq!(
            write_admission_for(&e.conn, 1, &policy, Some(0.99), crate::policy::Level::L2, cover),
            Admission::Blocked("locked:field".into())
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        // nomove / nosidecar 不影响字段写入，但拦对应动作
        lock_with(&e.conn, "business", "nomove", "track", Some("1"));
        let mv = WriteCheck { op: crate::locks::Op::Move, ..Default::default() };
        assert_eq!(
            write_admission_for(&e.conn, 1, &ConfirmSourceDto::User, None, crate::policy::Level::L0, mv),
            Admission::Blocked("locked:track".into())
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "business", "nosidecar", "library", Some("1"));
        let sc = WriteCheck { op: crate::locks::Op::Sidecar, ..Default::default() };
        assert_eq!(
            write_admission_for(&e.conn, 1, &ConfirmSourceDto::User, None, crate::policy::Level::L0, sc),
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
            write_admission(&e.conn, 1, &ConfirmSourceDto::User, None, crate::policy::Level::L0),
            Admission::Allow,
            "业务锁不挡手动"
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "engine", "readonly", "track", Some("1"));
        assert_eq!(
            write_admission(&e.conn, 1, &ConfirmSourceDto::User, None, crate::policy::Level::L0),
            Admission::Blocked("locked:track".into()),
            "工程锁挡手动"
        );
        e.conn.execute("DELETE FROM lock", []).unwrap();
        lock_with(&e.conn, "selfprotect", "readonly", "library", Some("1"));
        assert_eq!(
            write_admission(&e.conn, 1, &ConfirmSourceDto::User, None, crate::policy::Level::L0),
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
        }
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

    /// 总门槛：置信度低于它就一律不自动写（哪怕级别是 L3）。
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
        // 0.92 分：低于总门槛 0.95 → 不写
        let (kept, skipped) = filter_by_policy_with_circuit(
            changes.clone(),
            &tags,
            Some(0.92),
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            0.95,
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
            crate::policy::Level::L3,
            mt_core::CircuitState::Auto,
            0.95,
        );
        assert_eq!(kept2.len(), 1);
        // 默认门槛是 0.90
        assert_eq!(confidence_floor(), 0.90);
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
        );
        assert_eq!(kept.len(), 1, "空字段应可写");
        assert!(skipped.is_empty());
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
        assert_eq!(db.title.as_deref(), Some("原标题"), "被锁的自动接受不应改库");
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
        };
        accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();

        // 自动写（L1，标题非空 → 被拦）
        let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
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

        let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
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
        let r1 = accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
        assert_eq!(r1.outcome, "skipped");

        e.conn
            .execute("DELETE FROM lock WHERE scope='field'", [])
            .unwrap();

        let r2 = accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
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
}
