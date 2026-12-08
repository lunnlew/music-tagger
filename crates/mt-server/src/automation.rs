//! 抽检与熔断持久化（§19.7 / T30）。

use mt_core::{BreakCfg, CircuitState, next_state, wilson_lower};
use rusqlite::{Connection, params};

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct AutomationSnapshot {
    pub state: CircuitState,
    pub lb: Option<f64>,
    pub samples: u64,
    pub correct: u64,
}

/// 当前熔断状态（读持久化值，不推进状态机）。
///
/// 写盘准入必须用它——`patches.rs` 以前硬编码 `CircuitState::Auto`，
/// 于是「熔断即降级」这条规则永远不会生效。
pub fn circuit_state(conn: &Connection) -> CircuitState {
    match pref(conn, "circuit.state")
        .unwrap_or_else(|| "Auto".into())
        .as_str()
    {
        "Suspended" => CircuitState::Suspended,
        "Probation" => CircuitState::Probation,
        _ => CircuitState::Auto,
    }
}

/// 一条待抽检的自动写入（进 note_auto_write_at 的入参打包）。
///
/// 打包是为了参数个数：散开就是 6 个 + conn + batch_size = 8 个，
/// 超过 clippy::too_many_arguments 的上限 7（CI 里是 `-D warnings`，会直接红）。
struct AutoWriteEntry<'a> {
    track_id: i64,
    version_id: Option<i64>,
    origin: &'a str,
    source: &'a str,
    confidence: Option<f32>,
    file_type: &'a str,
}

/// 批次最长等待（秒）：攒不满 `audit.sample_every` 时，超过这个时长就抽检现有批次。
///
/// 取 1 小时：小库的一次扫描/一轮自动化通常几分钟内结束，一小时足够让它拿到第一批样本；
/// 又不至于每来一条写入就抽一次（那会把抽检率从 1% 放大到 100%）。
pub const BATCH_MAX_WAIT_SECS: i64 = 60 * 60;

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 记一次自动写入，按 (数据源 × 置信度段 × 文件类型) 分层攒批。
///
/// 攒够 `audit.sample_every` 条（即「本批」）后做一次分层抽检：每层至少 1 条，
/// 总量 `min(1% × 本批, 30)`（至少覆盖层数，硬上限 30）。
/// 返回**当前这条**是否被抽中（供 decision_json.sampled 标记）。
///
/// 小库兜底（#10 AC2）：低自动化率的库可能永远攒不满一批（`audit.sample_every`
/// 默认 1000），抽检于是恒为零样本，精度统计与熔断形同虚设。所以批次另有**最长等待**：
/// 超过 [`BATCH_MAX_WAIT_SECS`] 仍未攒满，就按同一套分层规则对现有批次抽一次；
/// 之后不再有写入的库由 [`flush_stale_batch`] 在读取抽检待办时补上。
pub fn note_auto_write(
    conn: &Connection,
    track_id: i64,
    version_id: Option<i64>,
    origin: &str,
    source: &str,
    confidence: Option<f32>,
    file_type: &str,
) -> rusqlite::Result<bool> {
    let batch_size = crate::config::cached_i64("audit.sample_every").unwrap_or(1000);
    note_auto_write_at(
        conn,
        AutoWriteEntry {
            track_id,
            version_id,
            origin,
            source,
            confidence,
            file_type,
        },
        batch_size,
        BATCH_MAX_WAIT_SECS,
        now_epoch(),
    )
}

/// 只攒满一批才抽检的老口径（无最长等待），测试用。
#[cfg(test)]
fn note_auto_write_with(
    conn: &Connection,
    entry: AutoWriteEntry<'_>,
    batch_size: i64,
) -> rusqlite::Result<bool> {
    note_auto_write_at(conn, entry, batch_size, 0, 0)
}

/// 可注入批次大小 / 最长等待 / 时钟的实现（测试用），生产由 note_auto_write 读配置。
///
/// `max_wait_secs <= 0` 关闭最长等待兜底，只剩「攒满一批」的老口径。
fn note_auto_write_at(
    conn: &Connection,
    entry: AutoWriteEntry<'_>,
    batch_size: i64,
    max_wait_secs: i64,
    now: i64,
) -> rusqlite::Result<bool> {
    if batch_size <= 0 {
        return Ok(false); // 0 = 关闭抽检
    }
    let AutoWriteEntry {
        track_id,
        version_id,
        origin,
        source,
        confidence,
        file_type,
    } = entry;
    let raw = pref(conn, "audit.batch").unwrap_or_default();
    let mut batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
    // 批次从空变非空时记下起点；已有批次沿用旧起点（读不到就当「现在」，不立刻兜底）。
    let batch_since = if batch.is_empty() {
        now
    } else {
        pref(conn, "audit.batch_since")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(now)
    };
    batch.push(crate::policy::AutoWrite {
        track_id,
        version_id,
        source: source.to_string(),
        confidence: confidence.unwrap_or(0.0),
        file_type: file_type.to_string(),
        origin: origin.to_string(),
    });
    let full = batch.len() as i64 >= batch_size;
    let waited = max_wait_secs > 0 && now.saturating_sub(batch_since) >= max_wait_secs;
    if !full && !waited {
        set_pref(
            conn,
            "audit.batch",
            &serde_json::to_string(&batch).unwrap_or_default(),
        )?;
        set_pref(conn, "audit.batch_since", &batch_since.to_string())?;
        return Ok(false);
    }

    let picked = crate::policy::stratified_sample(&batch);
    let hit = picked.contains(&(batch.len() - 1));
    flush_picked(conn, &batch, &picked, origin)?;
    set_pref(conn, "audit.batch", "[]")?;
    set_pref(conn, "audit.batch_since", "0")?;
    Ok(hit)
}

/// 把选中的批次项写成抽检待办；`origin` 只进可读标签（`源|分层`）。
///
/// 标签的**每条**口径从批次项自己取（`AutoWrite.origin`）：同一批里可能既有
/// 真的写了盘的样本（`policy`），也有熔断期间只出了建议的样本（`suggest`，#9 AC2）。
/// 老缓存批次没有这个字段 → 空串，退回整批传入的口径（`audit` / `policy`）。
fn flush_picked(
    conn: &Connection,
    batch: &[crate::policy::AutoWrite],
    picked: &[usize],
    origin: &str,
) -> rusqlite::Result<()> {
    for &idx in picked {
        let w = &batch[idx];
        let band = crate::policy::confidence_band(w.confidence).as_str();
        let kind = crate::policy::file_kind(&w.file_type).as_str();
        let entry_origin = if w.origin.is_empty() {
            origin
        } else {
            w.origin.as_str()
        };
        // origin 带上分层信息：抽检待办里能看出「这一条为什么被抽到」。
        let label = format!("{entry_origin}|{}|{band}|{kind}", w.source);
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin, created_at)
             VALUES (?1, ?2, ?3, unixepoch())
             ON CONFLICT(track_id) DO UPDATE SET version_id=excluded.version_id,
                 origin=excluded.origin, created_at=excluded.created_at",
            params![w.track_id, w.version_id, label],
        )?;
    }
    Ok(())
}

/// 读路径兜底：在途批次超过最长等待就抽检并清空，返回是否发生了抽检。
///
/// 为什么需要它：小库可能跑完一轮自动化后再无自动写入，只靠「下一条写入」触发
/// 兜底就仍是零样本；抽检待办列表（`pending_audit`）是用户必然经过的读路径。
pub fn flush_stale_batch(conn: &Connection) -> rusqlite::Result<bool> {
    flush_stale_batch_at(conn, BATCH_MAX_WAIT_SECS, now_epoch())
}

fn flush_stale_batch_at(conn: &Connection, max_wait_secs: i64, now: i64) -> rusqlite::Result<bool> {
    if max_wait_secs <= 0 {
        return Ok(false);
    }
    let raw = pref(conn, "audit.batch").unwrap_or_default();
    let batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
    if batch.is_empty() {
        return Ok(false);
    }
    let since = pref(conn, "audit.batch_since")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(now);
    if now.saturating_sub(since) < max_wait_secs {
        return Ok(false);
    }
    let picked = crate::policy::stratified_sample(&batch);
    // 读路径上没有写入时的 origin：标成 audit，界面仍能看出是兜底抽检。
    flush_picked(conn, &batch, &picked, "audit")?;
    set_pref(conn, "audit.batch", "[]")?;
    set_pref(conn, "audit.batch_since", "0")?;
    Ok(true)
}

/// 人工判定一条抽检结果：写统计 → 推进熔断状态 → 从待办里移除。
///
/// 统计按抽检时记下的分层（`audit_sample.origin` 的后三段）落到分档行；
/// 没有分层信息的老待办仍落 legacy 行，保证「旧的全局精度」不丢。
pub fn judge(
    conn: &Connection,
    track_id: i64,
    correct: bool,
) -> rusqlite::Result<AutomationSnapshot> {
    let origin: Option<String> = conn
        .query_row(
            "SELECT origin FROM audit_sample WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok();
    let key = stratum_key(origin.as_deref());
    let snap = record_judgement(conn, key.as_deref(), correct)?;
    conn.execute(
        "DELETE FROM audit_sample WHERE track_id=?1",
        params![track_id],
    )?;
    Ok(snap)
}

/// legacy 统计行：分档之前（以及没有分层信息的老待办）的全局口径。
const LEGACY_SOURCE: &str = "audit";

/// 分档统计键的字段顺序：`<source>|<band>|<file_kind>`。
const STRATUM_SEP: &str = "|";

/// 一档的抽检精度：数据源 × 置信度档 × 文件类型。
#[derive(Debug, Clone, serde::Serialize)]
pub struct PrecisionBucket {
    pub source: String,
    pub band: String,
    pub file_kind: String,
    pub samples: u64,
    pub correct: u64,
    /// Wilson 95% 下界（与全局口径同一个函数）。
    pub lb: Option<f64>,
}

/// 从 `audit_sample.origin`（`<origin>|<source>|<band>|<kind>`）取分档键。
///
/// `origin` 只占第一段，`source` 里允许再出现 `|`（源名不做转义），
/// 所以反过来要把「第一段之后、最后两段之前」的部分整段当成 source。
/// 老待办没有分层信息（段数不足 / 段为空）→ `None`，仍记 legacy 行。
fn stratum_key(origin: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = origin?.split(STRATUM_SEP).collect();
    if parts.len() < 4 {
        return None;
    }
    let kind = parts[parts.len() - 1].trim();
    let band = parts[parts.len() - 2].trim();
    let source = parts[1..parts.len() - 2].join(STRATUM_SEP);
    let source = source.trim();
    if source.is_empty() || band.is_empty() || kind.is_empty() {
        return None;
    }
    Some(format!("{source}{STRATUM_SEP}{band}{STRATUM_SEP}{kind}"))
}

/// 把分档键拆回 `(source, band, file_kind)`；段数不足（手写行 / 未来格式）→ `None`。
fn split_stratum(key: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = key.split(STRATUM_SEP).collect();
    if parts.len() < 3 {
        return None;
    }
    let kind = parts[parts.len() - 1];
    let band = parts[parts.len() - 2];
    let source = parts[..parts.len() - 2].join(STRATUM_SEP);
    if source.is_empty() || band.is_empty() || kind.is_empty() {
        return None;
    }
    Some((source, band.to_string(), kind.to_string()))
}

/// 记录一次判定：有分档键落分档行，否则落 legacy 行（老待办 / 直接调用）。
fn record_judgement(
    conn: &Connection,
    key: Option<&str>,
    correct: bool,
) -> rusqlite::Result<AutomationSnapshot> {
    conn.execute(
        "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
         VALUES (?1, 1, ?2, unixepoch())",
        params![key.unwrap_or(LEGACY_SOURCE), if correct { 1 } else { 0 }],
    )?;
    state_after(conn)
}

/// 全局抽检精度：样本数、正确数、Wilson 95% 下界。
///
/// 口径与熔断状态机**完全一致**——同一句 `precision_stat` 全表求和
/// （见 `state_after`），不是「只取 `source_name = 'audit'`」那一档。
/// 评估门禁（#15 AC3）用的就是写入闸门那把尺子：两边口径一旦分叉，
/// 「门禁通过」和「没被熔断」就会各说各话。
///
/// 返回 `(样本数, 正确数, Wilson 下界)`；下界为 `None` = 没有样本或数据非法。
pub fn global_precision(conn: &Connection) -> (u64, u64, Option<f64>) {
    let (correct, samples): (i64, i64) = match conn.query_row(
        "SELECT
            (SELECT ifnull(sum(correct_count),0) FROM precision_stat),
            (SELECT ifnull(sum(sample_count),0) FROM precision_stat)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ) {
        Ok(v) => v,
        Err(_) => return (0, 0, None),
    };
    let correct = correct.max(0) as u64;
    let samples = samples.max(0) as u64;
    (samples, correct, wilson_lower(correct, samples))
}

/// 分源 / 分档 / 分文件类型的抽检精度。
///
/// 只读分档行：legacy（`source_name = 'audit'`）是分档之前的全局口径，
/// 保留在原表里继续参与全局熔断，但不混进分档视图。
pub fn breakdown(conn: &Connection) -> Vec<PrecisionBucket> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT source_name, sum(sample_count), sum(correct_count)
         FROM precision_stat
         WHERE source_name IS NOT NULL AND source_name <> ?1
         GROUP BY source_name",
    ) else {
        return Vec::new();
    };
    let mut out: Vec<PrecisionBucket> = stmt
        .query_map(params![LEGACY_SOURCE], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map(|rows| {
            rows.filter_map(Result::ok)
                .filter_map(|(key, samples, correct)| {
                    let (source, band, file_kind) = split_stratum(&key)?;
                    let samples = samples.max(0) as u64;
                    let correct = correct.clamp(0, samples as i64) as u64;
                    Some(PrecisionBucket {
                        source,
                        band,
                        file_kind,
                        samples,
                        correct,
                        lb: wilson_lower(correct, samples),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // 失准最该被看到：样本多的排前面；同分按 (源, 档, 类型) 稳定排序。
    out.sort_by(|a, b| {
        b.samples
            .cmp(&a.samples)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.band.cmp(&b.band))
            .then_with(|| a.file_kind.cmp(&b.file_kind))
    });
    out
}

/// 按档熔断的判据：**与全局熔断同一份阈值**（`BreakCfg` 默认 30 样本 / Wilson 下界 0.95）。
///
/// #10 AC3（人工裁决选项 A「按档降级」）：某档样本够了且下界跌破阈值时，
/// 只降级这一档的自动写入，其余档与全局状态都不动。
pub fn degraded_strata(conn: &Connection) -> Vec<PrecisionBucket> {
    let cfg = BreakCfg::default();
    breakdown(conn)
        .into_iter()
        .filter(|b| b.samples >= cfg.min_samples)
        .filter(|b| b.lb.is_some_and(|lb| lb < cfg.lb_threshold))
        .collect()
}

/// 某一档（源 × 置信度段 × 文件类型）的 Wilson 下界；`None` = 该档未失准或样本不足。
///
/// 键的字段顺序与 `breakdown` / `stratum_key` 一致（`<source>|<band>|<kind>`），
/// 段名取自 `policy::confidence_band` / `policy::file_kind`——与抽检落库时同一份映射。
pub fn degraded_lb(
    conn: &Connection,
    source: &str,
    confidence: f32,
    file_type: &str,
) -> Option<f64> {
    let band = crate::policy::confidence_band(confidence).as_str();
    let kind = crate::policy::file_kind(file_type).as_str();
    degraded_strata(conn)
        .into_iter()
        .find(|b| b.source == source && b.band == band && b.file_kind == kind)
        .and_then(|b| b.lb)
}

/// 抽检待办项是不是「熔断期间只出了建议、没写盘」的那一类（#9 AC2 / #736 R2）。
///
/// `origin` 的格式是 `<写入口径>|<源>|<置信度档>|<文件类型>`：首段是写入口径
/// （`policy` = 真写了盘、`suggest` = 只出了建议、`audit` = 读路径兜底抽检）。
///
/// **只认首段**：整串比较会被分层里的内容误伤（源名/档名都可能长得像口径）。
pub fn is_suggestion_origin(origin: Option<&str>) -> bool {
    origin
        .and_then(|o| o.split('|').next())
        .is_some_and(|kind| kind == "suggest")
}

/// 提案里「机器建议改成什么」（只读）。
///
/// 熔断期间的建议样本**没有 version_id**，界面上只剩歌名与路径：用户判「对了/错了」
/// 时根本不知道机器建议了什么，只能自己去复核队列对着 payload 猜。
/// 这里把提案的目标字段值一并带出来（`routes::scrape` 的 `to_payload` 的 `proposals`）。
///
/// 读不到提案（老数据 / 提案已被处理掉）→ 空数组：不猜、不编。
fn suggested_changes(conn: &Connection, track_id: i64) -> Vec<serde_json::Value> {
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
    v.get("proposals")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let field = p.get("field").and_then(|v| v.as_str())?;
                    let to = p.get("to").and_then(|v| v.as_str())?;
                    Some(serde_json::json!({"field": field, "to": to}))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 待抽检的条目（最新的在前，最多 50 条）。
pub fn pending_audit(conn: &Connection) -> Vec<serde_json::Value> {
    // 读之前先把过期的在途批次落成待办（不引入后台定时器，见 flush_stale_batch）。
    let _ = flush_stale_batch(conn);
    let Ok(mut stmt) = conn.prepare(
        "SELECT a.track_id, a.version_id, a.origin, a.created_at,
                COALESCE(g.title,''), COALESCE(g.artist,''), COALESCE(g.album,''),
                COALESCE(t.rel_path,'')
         FROM audit_sample a
         LEFT JOIN track t ON t.id = a.track_id
         LEFT JOIN tag g ON g.track_id = a.track_id
         ORDER BY a.created_at DESC
         LIMIT 50",
    ) else {
        return Vec::new();
    };
    let rows: Vec<serde_json::Value> = stmt
        .query_map([], |r| {
            Ok(serde_json::json!({
                "track_id": r.get::<_, i64>(0)?,
                "version_id": r.get::<_, Option<i64>>(1)?,
                "origin": r.get::<_, Option<String>>(2)?,
                "created_at": r.get::<_, i64>(3)?,
                "title": r.get::<_, String>(4)?,
                "artist": r.get::<_, String>(5)?,
                "album": r.get::<_, String>(6)?,
                "rel_path": r.get::<_, String>(7)?,
            }))
        })
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows.into_iter()
        .map(|mut item| {
            // 建议样本与写入样本要能一眼分开（#736 R2）：界面据此渲染徽标与建议值。
            let suggestion = is_suggestion_origin(item.get("origin").and_then(|v| v.as_str()));
            let track_id = item
                .get("track_id")
                .and_then(|v| v.as_i64())
                .unwrap_or_default();
            let suggested = if suggestion {
                suggested_changes(conn, track_id)
            } else {
                Vec::new()
            };
            if let Some(obj) = item.as_object_mut() {
                obj.insert(
                    "suggestion".to_string(),
                    serde_json::Value::Bool(suggestion),
                );
                obj.insert(
                    "suggested".to_string(),
                    serde_json::to_value(&suggested).unwrap_or_default(),
                );
            }
            item
        })
        .collect()
}

/// 记录一次抽检结果（legacy 全局口径），并按 Wilson 下界推进熔断状态。
///
/// 生产路径的判定走 [`judge`]（会带上分档）；这个入口保留给没有分档上下文的调用。
pub fn record_sample(conn: &Connection, correct: bool) -> rusqlite::Result<AutomationSnapshot> {
    record_judgement(conn, None, correct)
}

/// 由当前累计抽检与持久化状态计算最新快照，并把新状态写回。
pub fn state_after(conn: &Connection) -> rusqlite::Result<AutomationSnapshot> {
    // rusqlite 0.43 起 u64 不再实现 FromSql（SQLite 本身无无符号整数），先读 i64 再转。
    let (correct, samples): (i64, i64) = conn.query_row(
        "SELECT
            (SELECT ifnull(sum(correct_count),0) FROM precision_stat),
            (SELECT ifnull(sum(sample_count),0) FROM precision_stat)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let correct = correct.max(0) as u64;
    let samples = samples.max(0) as u64;

    let lb = wilson_lower(correct, samples);
    let stored = pref(conn, "circuit.state").unwrap_or_else(|| "Auto".to_string());
    let manual: u64 = pref(conn, "circuit.manual_batches")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let cur = match stored.as_str() {
        "Suspended" => CircuitState::Suspended,
        "Probation" => CircuitState::Probation,
        _ => CircuitState::Auto,
    };
    let cfg = BreakCfg::default();
    // 「自动熔断」关掉 → 永远不熔断（用户明确选择承担风险）
    let breaker_on = crate::config::cached_bool("circuit.enabled");
    // 「恢复需手动确认」关掉 → 直接放行恢复，不需要人工批次数。
    //
    // 读库不走进程级缓存：这是**每个库自己的**安全阀口径，缓存一份会让并行用例
    // 互相踩（#775 的教训），也会让「设置页刚关掉、写入侧还按旧值拦」重现。
    let manual_required =
        crate::config::value_bool(conn, "circuit.manual_required").unwrap_or(true);
    let manual_eff = if manual_required {
        manual as u32
    } else {
        u32::MAX
    };
    let next = if breaker_on {
        next_state(cur, correct, samples, &cfg, manual_eff)
    } else {
        CircuitState::Auto
    };

    let name = match next {
        CircuitState::Auto => "Auto",
        CircuitState::Suspended => "Suspended",
        CircuitState::Probation => "Probation",
    };
    set_pref(conn, "circuit.state", name)?;

    // 一次熔断 = 一次新的「人工确认」要求：进入 Suspended 的那一刻把上一轮
    // 恢复时攒下的 manual_batches 清零。否则第二次熔断会直接满足
    // probation_after_batches，绕过人工确认跳进 Probation（#9 AC2 残余）。
    if next == CircuitState::Suspended && cur != CircuitState::Suspended {
        set_pref(conn, "circuit.manual_batches", "0")?;
    }

    // 熔断发生的那一刻（Auto → Suspended）通知用户。
    // 文案必须跟着「恢复需手动确认」这个开关走：自然恢复模式下再说「需人工确认恢复」
    // 就是在界面上误导用户去点一个不必点的按钮（#741）。
    if next == CircuitState::Suspended && cur == CircuitState::Auto {
        let hint = if manual_required {
            "抽检精度跌破阈值，新写入已暂停；修复后需人工确认恢复"
        } else {
            "抽检精度跌破阈值，新写入已暂停；精度回升后会自动恢复"
        };
        let _ = crate::notify::push(conn, "error", "自动化已熔断", Some(hint));
    }

    Ok(AutomationSnapshot {
        state: next,
        lb,
        samples,
        correct,
    })
}

/// 人工介入：确认一批抽检（进入 Probation 的计数）。
pub fn record_manual_check(conn: &Connection) -> rusqlite::Result<AutomationSnapshot> {
    let manual: u64 = pref(conn, "circuit.manual_batches")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    set_pref(conn, "circuit.manual_batches", &(manual + 1).to_string())?;
    state_after(conn)
}

/// 重新熔断（人工裁决：立即降级并清计数后重新抽检）。
pub fn force_suspend(conn: &Connection) -> rusqlite::Result<AutomationSnapshot> {
    conn.execute("DELETE FROM precision_stat", [])?;
    set_pref(conn, "circuit.state", "Suspended")?;
    set_pref(conn, "circuit.manual_batches", "0")?;
    state_after(conn)
}

fn pref(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![key],
        |r| r.get(0),
    )
    .ok()
}

fn set_pref(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn db(name: &str) -> (Connection, PathBuf) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-auto-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (conn, dir)
    }

    #[test]
    fn bad_precision_suspends_and_good_precision_recovers() {
        let (conn, dir) = db("suspend");
        // 本用例钉的是**人工确认**那条路（`circuit.manual_required=1`）。
        // 默认已改成自然恢复（#741），所以这里必须显式把开关打开，否则
        // 「不足 2 批不许出熔断」这条断言就不再对应任何真实配置。
        crate::config::save(&conn, "circuit.manual_required", Some("1")).unwrap();
        // 先 85/100 错 15 → 下界 ~0.77 < 0.95 → Suspended
        for i in 0..100 {
            record_sample(&conn, i >= 15).unwrap();
        }
        let s = state_after(&conn).unwrap();
        assert_eq!(s.state, CircuitState::Suspended, "85% 点估计必须熔断");
        assert!(s.lb.unwrap() < 0.95);

        // 又积累 2000 全对 + 人工 2 批 → 先 Probation
        for _ in 0..2000 {
            record_sample(&conn, true).unwrap();
        }
        let after_many = state_after(&conn).unwrap();
        assert_eq!(
            after_many.state,
            CircuitState::Suspended,
            "人工确认不足 2 批不许出熔断"
        );
        let p1 = record_manual_check(&conn).unwrap();
        assert_eq!(p1.state, CircuitState::Suspended);
        let p2 = record_manual_check(&conn).unwrap();
        assert_eq!(p2.state, CircuitState::Probation);
        // Probation 期间大幅失准 → 立即再熔断（20 错对 2100 样本影响小，
        // 必须错到跌破下界才熔断——这正是 Wilson 的意图）
        for _ in 0..3000 {
            record_sample(&conn, false).unwrap();
        }
        let back = state_after(&conn).unwrap();
        assert_eq!(back.state, CircuitState::Suspended);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #741（维护者裁决「减少人工判定，自然恢复」）：**默认配置**下熔断后
    /// 不需要任何人工确认，抽检精度回升就自己走回 Probation → Auto。
    ///
    /// 这条是 #9 AC2「默认配置下熔断后可恢复」在状态机层面的证据：老口径要求
    /// 人工确认满 2 批，而默认库一旦熔断就没有界面可达的路径能攒出 2 批
    /// （下界要 389 条正确样本），于是永远卡在 Suspended。
    #[test]
    fn default_config_recovers_naturally_without_manual_batches() {
        let (conn, dir) = db("natural-recovery");
        // 默认库：preference 里没有 circuit.manual_required 这一行
        assert_eq!(
            crate::config::value_bool(&conn, "circuit.manual_required"),
            Some(false),
            "默认必须是不需要人工确认（自然恢复）"
        );

        // 85/100 → 下界 < 0.95 → Suspended
        for i in 0..100 {
            record_sample(&conn, i >= 15).unwrap();
        }
        assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);

        // 熔断后抽检又攒够准确样本 → 不点任何确认按钮就能出去。
        // `record_sample` 每次都推进一次状态机，所以「走出熔断」的最终落在 Auto
        // （中间经过 Probation，见 quality.rs 的过渡态）。
        for _ in 0..2000 {
            record_sample(&conn, true).unwrap();
        }
        assert_eq!(
            state_after(&conn).unwrap().state,
            CircuitState::Auto,
            "默认配置下精度回升必须自己走出熔断"
        );
        assert_eq!(
            pref(&conn, "circuit.manual_batches").as_deref(),
            Some("0"),
            "自然恢复不该偷偷累加人工批次数"
        );

        // 把开关打开 → 同一批数据必须重新要求人工确认（开关不是摆设）。
        // 用 precision_stat 直接铺「失准 / 达标」两档，避免为了压 Wilson 下界
        // 灌几万条样本（与 re_trip 用例同一手法）。
        crate::config::save(&conn, "circuit.manual_required", Some("1")).unwrap();
        let stat = |samples: i64, correct: i64| {
            conn.execute("DELETE FROM precision_stat", []).unwrap();
            conn.execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES (?1, ?2, ?3, unixepoch())",
                params![LEGACY_SOURCE, samples, correct],
            )
            .unwrap();
        };
        stat(1000, 700);
        assert_eq!(
            state_after(&conn).unwrap().state,
            CircuitState::Suspended,
            "前提：这批错样本必须重新熔断"
        );
        stat(4000, 4000);
        assert_eq!(
            state_after(&conn).unwrap().state,
            CircuitState::Suspended,
            "打开「恢复需手动确认」后，光有精度回升不许自己出熔断"
        );
        assert_eq!(
            record_manual_check(&conn).unwrap().state,
            CircuitState::Suspended,
            "一次人工确认不够（阈值 2 批）"
        );
        assert_eq!(
            record_manual_check(&conn).unwrap().state,
            CircuitState::Probation,
            "凑满 2 批才放回 Probation"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 每一轮熔断都要重新人工确认：进入 Suspended 时上一轮恢复攒下的
    /// `manual_batches` 必须清零，否则下一次熔断会绕过人工确认进 Probation。
    ///
    /// 历史值取 1 / 2 / 4：不能恰好等于阈值（2），否则「减 2」「≥2 才清」
    /// 这类错误实现也能全绿。
    #[test]
    fn re_trip_requires_fresh_manual_confirmation() {
        for seed in [1u64, 2, 4] {
            let (conn, dir) = db(&format!("retrip-{seed}"));
            // 同样：这条用例覆盖的是「开了人工确认」的口径（默认已是自然恢复）。
            crate::config::save(&conn, "circuit.manual_required", Some("1")).unwrap();
            let stat = |samples: i64, wrong: i64| {
                conn.execute(
                    "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                     VALUES (?1, ?2, ?3, unixepoch())",
                    params![LEGACY_SOURCE, samples, samples - wrong],
                )
                .unwrap();
            };
            let manual = || pref(&conn, "circuit.manual_batches");

            // 上一轮恢复后留下的历史人工确认数（用户可能确认过不止 2 批）
            set_pref(&conn, "circuit.manual_batches", &seed.to_string()).unwrap();

            // 第一次熔断：85/100 → Suspended；本轮计数必须从 0 开始
            stat(100, 15);
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);
            assert_eq!(
                manual().as_deref(),
                Some("0"),
                "seed={seed}: 熔断那一刻必须清零"
            );

            // 数据变好也不能自己进 Probation；一次新确认不够（阈值是 2 批）
            stat(4000, 0);
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);
            assert_eq!(
                record_manual_check(&conn).unwrap().state,
                CircuitState::Suspended,
                "seed={seed}: 一次新确认不足以恢复"
            );
            assert_eq!(
                record_manual_check(&conn).unwrap().state,
                CircuitState::Probation
            );
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Auto);

            // 第二次熔断（Auto → Suspended）同样清零
            stat(1000, 300);
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);
            assert_eq!(
                manual().as_deref(),
                Some("0"),
                "seed={seed}: 第二次熔断必须清零"
            );

            // 数据重新达标也不能自动进 Probation → 再确认两批 → Probation，
            // 然后 Probation 期间再失准 → 再熔断，也必须清零。
            stat(4000, 0);
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);
            assert_eq!(
                record_manual_check(&conn).unwrap().state,
                CircuitState::Suspended
            );
            assert_eq!(
                record_manual_check(&conn).unwrap().state,
                CircuitState::Probation
            );
            stat(1000, 400);
            assert_eq!(state_after(&conn).unwrap().state, CircuitState::Suspended);
            assert_eq!(
                manual().as_deref(),
                Some("0"),
                "seed={seed}: Probation 期间再熔断必须清零"
            );

            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Q24：攒满一批后按 (源 × 置信度段 × 文件类型) 分层进抽检待办。
    #[test]
    fn auto_writes_are_sampled_by_stratified_batch() {
        let (conn, dir) = db("sample");
        // 建 4 首曲目（audit_sample 有外键）
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1,'L','/m',0)",
            [],
        )
        .unwrap();
        for id in 1..=4 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1,1,?2,?2,10,1,100,1)",
                params![id, format!("{id}.flac")],
            )
            .unwrap();
        }

        // 每条都在自己的层里：4 层 × 批次大小 4 → 每层至少 1 条，共 4 条
        let cases = [
            ("musicbrainz", 0.995, "flac"),
            ("discogs", 0.96, "flac"),
            ("acoustid", 0.91, "mp3"),
            ("filename", 0.85, "wav"),
        ];
        for (i, (source, conf, kind)) in cases.iter().enumerate().take(3) {
            let tid = (i + 1) as i64;
            assert!(
                !note_auto_write_with(
                    &conn,
                    AutoWriteEntry {
                        track_id: tid,
                        version_id: Some(tid),
                        origin: "policy",
                        source,
                        confidence: Some(*conf),
                        file_type: kind,
                    },
                    4,
                )
                .unwrap()
            );
        }
        // 第 4 条把批次填满，触发分层抽检；当前这条也在自己的层里，被抽中
        let (source, conf, kind) = cases[3];
        assert!(
            note_auto_write_with(
                &conn,
                AutoWriteEntry {
                    track_id: 4,
                    version_id: Some(4),
                    origin: "policy",
                    source,
                    confidence: Some(conf),
                    file_type: kind,
                },
                4,
            )
            .unwrap()
        );
        assert_eq!(pending_audit(&conn).len(), 4, "每层至少抽一条");
        let origins: Vec<String> = conn
            .prepare("SELECT origin FROM audit_sample ORDER BY track_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(
            origins.iter().all(|o| o.split('|').count() == 4),
            "origin 带分层信息"
        );

        // 判定后从待办移除，并计入统计
        let snap = judge(&conn, 1, true).unwrap();
        assert_eq!(snap.samples, 1);
        assert_eq!(snap.correct, 1);
        assert_eq!(pending_audit(&conn).len(), 3, "判定后应从待办移除");

        // batch_size=0 关闭抽样
        assert!(
            !note_auto_write_with(
                &conn,
                AutoWriteEntry {
                    track_id: 1,
                    version_id: Some(1),
                    origin: "policy",
                    source: "x",
                    confidence: Some(0.9),
                    file_type: "flac",
                },
                0,
            )
            .unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 建 1 个库 + n 首曲目（audit_sample 有外键）。
    fn seed_tracks(conn: &Connection, n: i64) {
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1,'L','/m',0)",
            [],
        )
        .unwrap();
        for id in 1..=n {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1,1,?2,?2,10,1,100,1)",
                params![id, format!("{id}.flac")],
            )
            .unwrap();
        }
    }

    /// 同层（musicbrainz / 0.95 / flac）的一条自动写入，批次大小与等待可注入。
    fn auto_write_at(
        conn: &Connection,
        tid: i64,
        batch_size: i64,
        max_wait: i64,
        now: i64,
    ) -> bool {
        note_auto_write_at(
            conn,
            AutoWriteEntry {
                track_id: tid,
                version_id: Some(tid),
                origin: "policy",
                source: "musicbrainz",
                confidence: Some(0.95),
                file_type: "flac",
            },
            batch_size,
            max_wait,
            now,
        )
        .unwrap()
    }

    /// #10 AC2：小库攒不满一批时，超过最长等待也要抽到样本（否则精度统计恒为零）。
    #[test]
    fn small_library_gets_sampled_after_max_wait() {
        let (conn, dir) = db("sample-wait");
        seed_tracks(&conn, 4);
        let t0 = now_epoch();

        // 一批要 1000 条，小库攒不满：等待窗口内一条都不抽。
        assert!(!auto_write_at(&conn, 1, 1000, BATCH_MAX_WAIT_SECS, t0));
        assert!(!auto_write_at(&conn, 2, 1000, BATCH_MAX_WAIT_SECS, t0 + 60));
        assert!(!auto_write_at(
            &conn,
            3,
            1000,
            BATCH_MAX_WAIT_SECS,
            t0 + 120
        ));
        assert_eq!(pending_audit(&conn).len(), 0, "未到最长等待前不抽检");

        // 边界：差 1 秒不兜底。
        assert!(
            !flush_stale_batch_at(&conn, BATCH_MAX_WAIT_SECS, t0 + BATCH_MAX_WAIT_SECS - 1)
                .unwrap()
        );
        assert_eq!(pending_audit(&conn).len(), 0, "差 1 秒不许抽");

        // 写入触发：窗口满了，按现有批次（同层 4 条）抽 1 条。
        assert!(!auto_write_at(
            &conn,
            4,
            1000,
            BATCH_MAX_WAIT_SECS,
            t0 + BATCH_MAX_WAIT_SECS
        ));
        assert_eq!(pending_audit(&conn).len(), 1, "小库也要拿到样本");
        assert_eq!(pref(&conn, "audit.batch").as_deref(), Some("[]"));
        assert_eq!(pref(&conn, "audit.batch_since").as_deref(), Some("0"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 跑完一轮就再无写入的库：读抽检待办时也要把过期批次落成样本。
    #[test]
    fn stale_batch_is_flushed_on_read() {
        let (conn, dir) = db("sample-read");
        seed_tracks(&conn, 2);
        let t0 = now_epoch();
        assert!(!auto_write_at(&conn, 1, 1000, BATCH_MAX_WAIT_SECS, t0));
        assert!(!auto_write_at(&conn, 2, 1000, BATCH_MAX_WAIT_SECS, t0 + 60));
        // 模拟「批次攒起来后两小时没有新写入」：把起点改到两小时前。
        set_pref(&conn, "audit.batch_since", &(t0 - 7200).to_string()).unwrap();

        let got = pending_audit(&conn);
        assert_eq!(got.len(), 1, "读待办时要兜底抽检");
        assert!(
            got[0]["origin"]
                .as_str()
                .is_some_and(|o| o.starts_with("policy|")),
            "样本口径按**这一条**自己记（写盘 = policy）：以前按整批统一记成 audit，\
             熔断期间的建议因此会被标成「自动写入」"
        );

        // 老缓存批次没有逐条口径（`AutoWrite.origin` 是本轮加的字段）→ 退回整批口径
        // `audit`，所以「读路径补抽」这个信息对旧数据仍然留得住。
        conn.execute("DELETE FROM audit_sample", []).unwrap();
        set_pref(
            &conn,
            "audit.batch",
            r#"[{"track_id":2,"version_id":1,"source":"musicbrainz","confidence":0.95,"file_type":"flac"}]"#,
        )
        .unwrap();
        set_pref(&conn, "audit.batch_since", &(t0 - 7200).to_string()).unwrap();
        let legacy = pending_audit(&conn);
        assert_eq!(legacy.len(), 1, "{legacy:?}");
        assert!(
            legacy[0]["origin"]
                .as_str()
                .is_some_and(|o| o.starts_with("audit|")),
            "老批次读不出逐条口径时，仍要能看出是读路径补的"
        );
        assert_eq!(pref(&conn, "audit.batch").as_deref(), Some("[]"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 生产入口 note_auto_write 必须带上最长等待（接线被改成 0 时要能红）。
    #[test]
    fn production_entry_flushes_stale_batch() {
        let (conn, dir) = db("sample-entry");
        seed_tracks(&conn, 2);
        let t0 = now_epoch();
        assert!(!auto_write_at(&conn, 1, 1000, 0, t0));
        set_pref(&conn, "audit.batch_since", &(t0 - 7200).to_string()).unwrap();

        assert!(
            !note_auto_write(
                &conn,
                2,
                Some(2),
                "policy",
                "musicbrainz",
                Some(0.95),
                "flac"
            )
            .unwrap()
        );
        let count: i64 = conn
            .query_row("SELECT count(*) FROM audit_sample", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "生产入口必须带最长等待兜底");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 最长等待 <= 0 时回到「只认攒满一批」的老口径（关闭兜底）。
    #[test]
    fn max_wait_zero_disables_stale_flush() {
        let (conn, dir) = db("sample-no-wait");
        seed_tracks(&conn, 1);
        let t0 = now_epoch();
        for offset in [0, 10 * 60 * 60, 100 * 60 * 60] {
            assert!(!auto_write_at(&conn, 1, 1000, 0, t0 + offset));
        }
        assert!(!flush_stale_batch_at(&conn, 0, t0 + 10 * 60 * 60).unwrap());
        assert_eq!(pending_audit(&conn).len(), 0, "关闭兜底后不因时间抽检");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_judgements_suspend_the_circuit() {
        let (conn, dir) = db("judge-bad");
        for _ in 0..30 {
            record_sample(&conn, false).unwrap();
        }
        let snap = state_after(&conn).unwrap();
        assert_eq!(snap.state, CircuitState::Suspended);
        assert_eq!(
            circuit_state(&conn),
            CircuitState::Suspended,
            "状态要能读回来"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn force_suspend_resets_and_defers() {
        let (conn, dir) = db("force");
        for _ in 0..50 {
            record_sample(&conn, true).unwrap();
        }
        let snap = force_suspend(&conn).unwrap();
        assert_eq!(snap.state, CircuitState::Suspended);
        assert_eq!(snap.samples, 0, "强制熔断要清空统计重新抽检");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 生产链路：自动写入 → 分层抽样落待办 → 判定 → 分档统计。
    ///
    /// 直接手工 INSERT `audit_sample.origin` 的用例抓不到「label 的字段顺序被改反」
    /// 这类错位（档位和类型对调后分档视图会整体错位，但其余测试全绿），
    /// 所以这里从头走一遍 `note_auto_write_at → flush_picked → judge → breakdown`。
    #[test]
    fn production_chain_keeps_source_band_and_kind_in_the_right_slots() {
        let (conn, dir) = db("stratum-chain");
        seed_tracks(&conn, 1);

        // batch_size=1：这条写入立刻触发分层抽检，并抽中自己。
        assert!(
            note_auto_write_at(
                &conn,
                AutoWriteEntry {
                    track_id: 1,
                    version_id: Some(1),
                    origin: "policy",
                    source: "musicbrainz",
                    confidence: Some(0.96), // 档 = 0.95-0.99
                    file_type: "flac",
                },
                1,
                0,
                now_epoch(),
            )
            .unwrap()
        );
        let pending = pending_audit(&conn);
        assert_eq!(pending.len(), 1, "批次满一条就要抽自己进待办");
        assert_eq!(
            pending[0]["origin"].as_str(),
            Some("policy|musicbrainz|0.95-0.99|flac"),
            "待办标签的字段顺序必须是 origin|源|档|类型"
        );

        let snap = judge(&conn, 1, true).unwrap();
        assert_eq!((snap.samples, snap.correct), (1, 1));
        let b = breakdown(&conn).pop().expect("判定后必须产出一档");
        assert_eq!(
            (b.source.as_str(), b.band.as_str(), b.file_kind.as_str()),
            ("musicbrainz", "0.95-0.99", "flac"),
            "源的 slot 里不能是档，类型的 slot 里也不能是档"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #9 AC2 / #633 选项 1：熔断期间「只出了建议、没写盘」的样本也要能判定，
    /// 而且要和写盘样本落进**同一档**——否则恢复判据（Wilson 下界）看不到这些样本，
    /// 熔断期间 precision_stat 仍然冻结。
    #[test]
    fn suggestion_sample_is_judgeable_and_shares_the_write_stratum() {
        let (conn, dir) = db("suggest-stratum");
        seed_tracks(&conn, 2);

        // ① 建议样本：没有版本号，origin = suggest。
        assert!(
            note_auto_write_at(
                &conn,
                AutoWriteEntry {
                    track_id: 1,
                    version_id: None,
                    origin: "suggest",
                    source: "musicbrainz",
                    confidence: Some(0.96),
                    file_type: "flac",
                },
                1,
                0,
                now_epoch(),
            )
            .unwrap()
        );
        let pending = pending_audit(&conn);
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0]["origin"].as_str(),
            Some("suggest|musicbrainz|0.95-0.99|flac"),
            "建议样本要能一眼认出（首段 suggest），分层信息不能丢"
        );
        assert_eq!(pending[0]["version_id"].as_i64(), None, "建议没有版本号");
        let snap = judge(&conn, 1, true).unwrap();
        assert_eq!((snap.samples, snap.correct), (1, 1));

        // ② 同档的写盘样本：judge 之后仍落在**同一行**，样本累加而不是新开一档。
        assert!(
            note_auto_write_at(
                &conn,
                AutoWriteEntry {
                    track_id: 2,
                    version_id: Some(7),
                    origin: "policy",
                    source: "musicbrainz",
                    confidence: Some(0.96),
                    file_type: "flac",
                },
                1,
                0,
                now_epoch(),
            )
            .unwrap()
        );
        let _ = judge(&conn, 2, true).unwrap();
        let buckets = breakdown(&conn);
        assert_eq!(buckets.len(), 1, "建议与写入共享同一档：{}", buckets.len());
        let b = &buckets[0];
        assert_eq!(
            (b.source.as_str(), b.band.as_str(), b.file_kind.as_str()),
            ("musicbrainz", "0.95-0.99", "flac")
        );
        assert_eq!((b.samples, b.correct), (2, 2));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 同一批里「写入样本」与「建议样本」混着的时候，标签必须**逐条**取，
    /// 不能按整批的统一口径记——否则熔断期间的建议会被标成「自动写入」，
    /// 用户在抽检待办里会以为机器真的写过盘。
    #[test]
    fn mixed_batch_labels_each_entry_with_its_own_origin() {
        let (conn, dir) = db("suggest-mixed-batch");
        seed_tracks(&conn, 2);

        // 两条不同置信度 → 两个层 → 本批 2 条会被各抽 1 条（层数是硬下限）。
        assert!(
            !note_auto_write_at(
                &conn,
                AutoWriteEntry {
                    track_id: 1,
                    version_id: Some(11),
                    origin: "policy",
                    source: "musicbrainz",
                    confidence: Some(0.96),
                    file_type: "flac",
                },
                2,
                0,
                now_epoch(),
            )
            .unwrap(),
            "第一批还不满，不该抽检"
        );
        assert!(
            note_auto_write_at(
                &conn,
                AutoWriteEntry {
                    track_id: 2,
                    version_id: None,
                    origin: "suggest",
                    source: "musicbrainz",
                    confidence: Some(0.91),
                    file_type: "flac",
                },
                2,
                0,
                now_epoch(),
            )
            .unwrap()
        );

        let mut labels: Vec<String> = pending_audit(&conn)
            .iter()
            .map(|v| v["origin"].as_str().unwrap_or_default().to_string())
            .collect();
        labels.sort();
        assert_eq!(
            labels,
            vec![
                "policy|musicbrainz|0.95-0.99|flac".to_string(),
                "suggest|musicbrainz|0.90-0.95|flac".to_string(),
            ],
            "同一批里的每条样本各记各的口径"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #10 AC1：分层键从抽检待办的 origin 里来，源名允许含分隔符，老数据一律不进分档。
    #[test]
    fn stratum_key_parses_dimensions_and_rejects_legacy_origins() {
        assert_eq!(
            stratum_key(Some("policy|musicbrainz|ge0.99|flac")).as_deref(),
            Some("musicbrainz|ge0.99|flac")
        );
        // 源名本身带 `|`：只有第一段是 origin，最后两段才是档与类型
        assert_eq!(
            stratum_key(Some("audit|weird|source|0.90-0.95|mp3")).as_deref(),
            Some("weird|source|0.90-0.95|mp3")
        );
        assert!(stratum_key(None).is_none(), "没有 origin 就是老数据");
        assert!(stratum_key(Some("policy")).is_none(), "缺段不进分档");
        assert!(
            stratum_key(Some("policy|musicbrainz|flac")).is_none(),
            "只有源+类型、没有档 → 不猜"
        );
        assert!(
            stratum_key(Some("policy||ge0.99|flac")).is_none(),
            "空源名不进分档"
        );
        assert_eq!(
            split_stratum("weird|source|0.90-0.95|mp3"),
            Some((
                "weird|source".to_string(),
                "0.90-0.95".to_string(),
                "mp3".to_string()
            )),
            "拆回来要还原带分隔符的源名"
        );
        assert!(split_stratum("audit").is_none(), "legacy 行不是分档键");
    }

    /// #10 AC1：判定一条带分层的抽检 → 落一条分档行，且全局只计一次。
    #[test]
    fn judge_records_stratified_row_and_counts_once() {
        let (conn, dir) = db("stratum-judge");
        seed_tracks(&conn, 1);
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin)
             VALUES (1, 1, 'policy|musicbrainz|0.95-0.99|flac')",
            [],
        )
        .unwrap();

        let snap = judge(&conn, 1, true).unwrap();
        assert_eq!(
            (snap.samples, snap.correct),
            (1, 1),
            "一条判定只能计一次（分档行顶替 legacy 行，不能双写）"
        );

        let buckets = breakdown(&conn);
        assert_eq!(buckets.len(), 1, "一档只有一行");
        let b = &buckets[0];
        assert_eq!(
            (b.source.as_str(), b.band.as_str(), b.file_kind.as_str()),
            ("musicbrainz", "0.95-0.99", "flac")
        );
        assert_eq!((b.samples, b.correct), (1, 1));
        assert!(b.lb.is_some(), "有样本就该有 Wilson 下界");

        let legacy: i64 = conn
            .query_row(
                "SELECT count(*) FROM precision_stat WHERE source_name='audit'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 0, "分档判定不写 legacy 行");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #10 AC1：老待办（无分层）仍写 legacy 行，不伪造分档。
    #[test]
    fn judge_on_legacy_pending_row_falls_back_to_legacy_stat() {
        let (conn, dir) = db("stratum-fallback");
        seed_tracks(&conn, 1);
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin) VALUES (1, 1, 'legacy')",
            [],
        )
        .unwrap();
        let snap = judge(&conn, 1, false).unwrap();
        assert_eq!((snap.samples, snap.correct), (1, 0));
        assert!(breakdown(&conn).is_empty(), "没有分层信息就不造分档行");
        let legacy: i64 = conn
            .query_row(
                "SELECT count(*) FROM precision_stat WHERE source_name='audit'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 1, "老待办仍落 legacy 行");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #10 AC1：legacy 行不进分档视图，但仍计入全局熔断口径（旧数据不清零）。
    #[test]
    fn breakdown_excludes_legacy_rows_from_view_but_keeps_them_in_global() {
        let (conn, dir) = db("stratum-legacy");
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count)
             VALUES ('audit', 40, 39)",
            [],
        )
        .unwrap();
        record_judgement(&conn, Some("discogs|0.95-0.99|mp3"), true).unwrap();
        record_judgement(&conn, Some("discogs|0.95-0.99|mp3"), false).unwrap();

        let buckets = breakdown(&conn);
        assert_eq!(buckets.len(), 1, "legacy 行不能混进分档");
        assert_eq!((buckets[0].samples, buckets[0].correct), (2, 1));
        assert!(
            buckets[0].lb.unwrap() < 0.5,
            "2 条错 1 条的 Wilson 下界必须远低于点估计"
        );

        let snap = state_after(&conn).unwrap();
        assert_eq!(snap.samples, 42, "legacy 40 + 新 2");
        assert_eq!(snap.correct, 40);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 分档视图排序：样本多的在前，同分按 (源, 档, 类型)，刷新界面不跳动。
    #[test]
    fn breakdown_orders_by_samples_then_by_stable_key() {
        let (conn, dir) = db("stratum-order");
        for _ in 0..3 {
            record_judgement(&conn, Some("b|ge0.99|flac"), true).unwrap();
        }
        record_judgement(&conn, Some("c|lt0.90|mp3"), true).unwrap();
        record_judgement(&conn, Some("a|lt0.90|mp3"), true).unwrap();
        let keys: Vec<String> = breakdown(&conn)
            .into_iter()
            .map(|b| format!("{}|{}|{}", b.source, b.band, b.file_kind))
            .collect();
        assert_eq!(
            keys,
            vec![
                "b|ge0.99|flac".to_string(),
                "a|lt0.90|mp3".to_string(),
                "c|lt0.90|mp3".to_string(),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #10 AC1：同一数据源的**不同档**、同一档的**不同文件类型**必须各占一桶。
    ///
    /// 只按源合并（或只按档合并）的 `breakdown` 能让别的测试全绿，
    /// 但界面就回答不了「这个源的哪一档在失准」——分档视图的意义就在这里。
    #[test]
    fn breakdown_keeps_band_and_kind_axes_separate_within_one_source() {
        let (conn, dir) = db("stratum-axes");
        record_judgement(&conn, Some("musicbrainz|ge0.99|flac"), true).unwrap();
        record_judgement(&conn, Some("musicbrainz|ge0.99|flac"), false).unwrap();
        record_judgement(&conn, Some("musicbrainz|lt0.90|mp3"), false).unwrap();
        record_judgement(&conn, Some("musicbrainz|lt0.90|flac"), true).unwrap();

        let buckets: Vec<(String, String, String, u64, u64)> = breakdown(&conn)
            .into_iter()
            .map(|b| (b.source, b.band, b.file_kind, b.samples, b.correct))
            .collect();
        assert_eq!(
            buckets.len(),
            3,
            "同源的两个档 / 两个类型必须各占一桶，不能被合并：{buckets:?}"
        );
        let key = |band: &str, kind: &str| {
            buckets
                .iter()
                .find(|(s, b, k, _, _)| s == "musicbrainz" && b == band && k == kind)
                .map(|(_, _, _, samples, correct)| (*samples, *correct))
        };
        assert_eq!(key("ge0.99", "flac"), Some((2, 1)), "同档同类要累加");
        assert_eq!(
            key("lt0.90", "mp3"),
            Some((1, 0)),
            "低档的错不能记到高档头上"
        );
        assert_eq!(key("lt0.90", "flac"), Some((1, 1)), "同档不同类要分开");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 熔断期间的建议样本**没有版本号**：待办里必须标明「这是建议」并带上机器
    /// 建议改成什么，否则用户判「对了/错了」时根本不知道机器到底建议了什么
    /// （#9 AC2 / #736 R2）。
    ///
    /// 写入样本（`policy|…`）不许被标成建议——那条真的写进库里了。
    #[test]
    fn pending_audit_separates_suggestions_from_writes() {
        let (conn, dir) = db("pending-suggestion");
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', 'D:/lib')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path)
             VALUES (7, 1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path)
             VALUES (8, 1, 'b.wav', 'b.wav')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO tag (track_id, title) VALUES (7, '旧标题')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (7, 'pending', 0.97, ?1, unixepoch())",
            params![
                r#"{"proposals":[{"field":"title","from":"旧标题","to":"新标题"},
                                {"field":"album","from":null,"to":"新专辑"}]}"#
            ],
        )
        .unwrap();
        // 建议样本：熔断期间只出了建议，没有版本号。
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin, created_at)
             VALUES (7, NULL, 'suggest|musicbrainz|ge0.99|mp3', unixepoch())",
            [],
        )
        .unwrap();
        // 写入样本：真写进库里了，有版本号。
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin, created_at)
             VALUES (8, 42, 'policy|musicbrainz|ge0.99|mp3', unixepoch())",
            [],
        )
        .unwrap();

        let items = pending_audit(&conn);
        assert_eq!(items.len(), 2, "两条待办都要在");
        let suggestion = items
            .iter()
            .find(|i| i["track_id"] == serde_json::json!(7))
            .expect("建议样本");
        assert_eq!(
            suggestion["suggestion"],
            serde_json::Value::Bool(true),
            "建议样本必须标出来：界面要据此显示「建议待判」"
        );
        assert_eq!(
            suggestion["version_id"],
            serde_json::Value::Null,
            "建议没写盘，不该有版本号"
        );
        let suggested = suggestion["suggested"].as_array().expect("建议值是数组");
        assert_eq!(suggested.len(), 2, "两个字段都要带出来");
        assert_eq!(suggested[0]["field"], "title");
        assert_eq!(suggested[0]["to"], "新标题");
        assert_eq!(suggested[1]["field"], "album");
        assert_eq!(suggested[1]["to"], "新专辑");

        let write = items
            .iter()
            .find(|i| i["track_id"] == serde_json::json!(8))
            .expect("写入样本");
        assert_eq!(
            write["suggestion"],
            serde_json::Value::Bool(false),
            "真的写盘了就不能标成建议"
        );
        assert_eq!(
            write["suggested"].as_array().map(|a| a.len()),
            Some(0),
            "写入样本不挂建议值"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 建议样本的判定只看 origin 的**首段**（写入口径），不看整串。
    #[test]
    fn suggestion_origin_only_looks_at_the_first_segment() {
        assert!(is_suggestion_origin(Some("suggest|musicbrainz|ge0.99|mp3")));
        assert!(!is_suggestion_origin(Some("policy|musicbrainz|ge0.99|mp3")));
        assert!(!is_suggestion_origin(Some("audit|musicbrainz|ge0.99|mp3")));
        assert!(!is_suggestion_origin(Some("policy")));
        assert!(!is_suggestion_origin(None));
        // 分层里出现 "suggest" 字样也不能被当成建议样本。
        assert!(!is_suggestion_origin(Some("policy|suggest|ge0.99|mp3")));
    }
}

/// 自动扫描是否到期：关闭、从未扫描（last=0）或已超过间隔都返回 true。
pub fn auto_scan_due(enabled: bool, last: i64, every_min: i64, now: i64) -> bool {
    if !enabled {
        return false;
    }
    let every = every_min.clamp(5, 24 * 60);
    last <= 0 || now.saturating_sub(last) >= every * 60
}

#[cfg(test)]
mod auto_scan_tests {
    use super::auto_scan_due;

    #[test]
    fn disabled_never_due() {
        assert!(!auto_scan_due(false, 0, 30, 1_000_000));
    }

    #[test]
    fn first_run_is_due() {
        assert!(auto_scan_due(true, 0, 30, 1_000_000));
    }

    #[test]
    fn due_after_interval() {
        assert!(!auto_scan_due(true, 1_000_000, 30, 1_000_000 + 60 * 29));
        assert!(auto_scan_due(true, 1_000_000, 30, 1_000_000 + 60 * 30));
    }

    #[test]
    fn interval_is_clamped() {
        // 小于 5 分钟按 5 分钟算；首次（last=0）立刻到期已在 first_run_is_due 覆盖
        assert!(!auto_scan_due(true, 1_000_000, 1, 1_000_000 + 60 * 5 - 1));
        assert!(auto_scan_due(true, 1_000_000, 1, 1_000_000 + 60 * 5));
    }
}
