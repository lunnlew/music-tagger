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
    let next = next_state(cur, correct, samples, &cfg, manual as u32);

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
