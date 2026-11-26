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

/// 记一次自动写入，按 (数据源 × 置信度段 × 文件类型) 分层攒批。
///
/// 攒够 `audit.sample_every` 条（即「本批」）后做一次分层抽检：每层至少 1 条，
/// 总量 `min(1% × 本批, 30)`（至少覆盖层数，硬上限 30）。
/// 返回**当前这条**是否被抽中（供 decision_json.sampled 标记）。
/// 一条待抽检的自动写入（进 note_auto_write_with 的入参打包）。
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
    note_auto_write_with(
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
    )
}

/// 可注入批次大小的实现（测试用），生产由 note_auto_write 读配置。
fn note_auto_write_with(
    conn: &Connection,
    entry: AutoWriteEntry<'_>,
    batch_size: i64,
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
    batch.push(crate::policy::AutoWrite {
        track_id,
        version_id,
        source: source.to_string(),
        confidence: confidence.unwrap_or(0.0),
        file_type: file_type.to_string(),
    });
    if (batch.len() as i64) < batch_size {
        set_pref(
            conn,
            "audit.batch",
            &serde_json::to_string(&batch).unwrap_or_default(),
        )?;
        return Ok(false);
    }

    let picked = crate::policy::stratified_sample(&batch);
    let hit = picked.contains(&(batch.len() - 1));
    for idx in picked {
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
    set_pref(conn, "audit.batch", "[]")?;
    Ok(hit)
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

    /// 判定错了足够多次 → Wilson 下界跌破阈值 → 自动熔断。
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
