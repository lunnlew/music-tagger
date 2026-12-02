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
        // origin 带上分层信息：抽检待办里能看出「这一条为什么被抽到」。
        let label = format!("{origin}|{}|{band}|{kind}", w.source);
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
pub fn judge(
    conn: &Connection,
    track_id: i64,
    correct: bool,
) -> rusqlite::Result<AutomationSnapshot> {
    let snap = record_sample(conn, correct)?;
    conn.execute(
        "DELETE FROM audit_sample WHERE track_id=?1",
        params![track_id],
    )?;
    Ok(snap)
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
    stmt.query_map([], |r| {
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
    .unwrap_or_default()
}

/// 记录一次抽检结果，并按 Wilson 下界推进熔断状态。
pub fn record_sample(conn: &Connection, correct: bool) -> rusqlite::Result<AutomationSnapshot> {
    conn.execute(
        "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
         VALUES ('audit', 1, ?1, unixepoch())",
        params![if correct { 1 } else { 0 }],
    )?;
    state_after(conn)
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
    // 「恢复需手动确认」关掉 → 直接放行恢复，不需要人工批次数
    let manual_required = crate::config::cached_bool("circuit.manual_required");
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

    // 熔断发生的那一刻（Auto → Suspended）通知用户
    if next == CircuitState::Suspended && cur == CircuitState::Auto {
        let _ = crate::notify::push(
            conn,
            "error",
            "自动化已熔断",
            Some("抽检精度跌破阈值，新写入已暂停；修复后需人工确认恢复"),
        );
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
                .is_some_and(|o| o.starts_with("audit|")),
            "兜底抽检的 origin 要能看出是读路径补的"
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
