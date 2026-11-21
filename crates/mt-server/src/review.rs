//! 评审队列（§19.5 / T29）：入库、按期望损失排序、噪声预算。

use mt_api::{ReviewItemDto, ReviewListDto};
use rusqlite::{Connection, params};

/// 预算 = clamp(5% × 曲目数, 10, 200)；超出即暂停自动化。
pub const BUDGET_RATIO: f64 = 0.05;
pub const BUDGET_MAX: i64 = 200;
pub const BUDGET_MIN: i64 = 10;

pub fn budget_for(total_tracks: i64) -> i64 {
    ((total_tracks as f64 * BUDGET_RATIO).ceil() as i64).clamp(BUDGET_MIN, BUDGET_MAX)
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("sqlite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("非法状态: {0}")]
    BadState(String),
}

/// 入队一条待评审项（重复入队不合并：同一曲目不同原因应分别记录）。
pub fn add(
    conn: &Connection,
    track_id: i32,
    kind: &str,
    reason: Option<&str>,
    expected_loss: f64,
    candidate_json: Option<&str>,
) -> Result<i64, ReviewError> {
    conn.execute(
        "INSERT INTO review_item (track_id, kind, reason, expected_loss, candidate_json, state)
         VALUES (?1, ?2, ?3, ?4, ?5, 'open')",
        params![track_id, kind, reason, expected_loss, candidate_json],
    )?;
    Ok(conn.last_insert_rowid())
}

fn open_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT count(*) FROM review_item WHERE state = 'open'",
        [],
        |r| r.get(0),
    )
}

pub fn total_tracks(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM track", [], |r| r.get(0))
}

/// 按期望损失从高到低列出待评审项。
pub fn open_list(conn: &Connection, limit: i32) -> Result<ReviewListDto, ReviewError> {
    let mut stmt = conn.prepare(
        "SELECT id, track_id, kind, reason, expected_loss, state
         FROM review_item WHERE state='open'
         ORDER BY expected_loss DESC, id ASC
         LIMIT ?1",
    )?;
    let items = stmt
        .query_map(params![limit.clamp(1, 500)], |r| {
            Ok(ReviewItemDto {
                id: r.get::<_, i64>(0)? as i32,
                track_id: r.get(1)?,
                kind: r.get(2)?,
                reason: r.get(3)?,
                expected_loss: r.get(4)?,
                state: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let open = open_count(conn)? as i32;
    let budget = budget_for(total_tracks(conn)?) as i32;
    Ok(ReviewListDto {
        items,
        open,
        budget,
        over_budget: open > budget,
    })
}

/// 处理一条：done（采纳人工结论）或 dismissed（忽略）。
pub fn resolve(conn: &Connection, id: i64, state: &str) -> Result<bool, ReviewError> {
    if !matches!(state, "done" | "dismissed" | "open") {
        return Err(ReviewError::BadState(state.to_string()));
    }
    let n = conn.execute(
        "UPDATE review_item SET state=?2, resolved_at=unixepoch() WHERE id=?1",
        params![id, state],
    )?;
    Ok(n > 0)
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
            .join(format!("mt-review-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (conn, dir)
    }

    fn seed_tracks(conn: &Connection, n: i32) {
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
            [],
        )
        .unwrap();
        for i in 0..n {
            conn.execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?1)",
                [format!("t{i}.flac")],
            )
            .unwrap();
        }
    }

    #[test]
    fn budget_clamps_between_10_and_200() {
        assert_eq!(budget_for(10), 10);
        assert_eq!(budget_for(100), 10); // 5% = 5 → 下限 10
        assert_eq!(budget_for(1000), 50);
        assert_eq!(budget_for(100_000), 200); // 上限 200
    }

    #[test]
    fn list_sorted_by_expected_loss_and_over_budget() {
        let (conn, dir) = db("list");
        seed_tracks(&conn, 10); // 预算 = 10
        add(&conn, 1, "ambiguous", Some("两个候选分差小"), 0.42, None).unwrap();
        add(&conn, 2, "low_score", Some("0.61"), 0.05, None).unwrap();
        add(&conn, 3, "encoding", Some("GBK"), 0.9, None).unwrap();

        let l = open_list(&conn, 50).unwrap();
        assert_eq!(l.open, 3);
        assert_eq!(l.budget, 10);
        assert!(!l.over_budget);
        let losses: Vec<f64> = l.items.iter().map(|i| i.expected_loss).collect();
        assert_eq!(losses, vec![0.9, 0.42, 0.05], "按期望损失降序");

        for i in 0..9 {
            add(&conn, 1, "ambiguous", None, 0.1, None).unwrap();
            let _ = i;
        }
        let l2 = open_list(&conn, 50).unwrap();
        assert_eq!(l2.open, 12);
        assert!(l2.over_budget, "12 > 预算 10 必须报警");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolve_removes_from_open_and_validates_state() {
        let (conn, dir) = db("resolve");
        seed_tracks(&conn, 5);
        let id = add(&conn, 1, "external", None, 0.3, None).unwrap();
        assert!(resolve(&conn, id, "done").unwrap());
        assert_eq!(open_list(&conn, 10).unwrap().open, 0);
        assert!(matches!(
            resolve(&conn, id, "wat"),
            Err(ReviewError::BadState(_))
        ));
        let _ = std::fs::remove_dir_all(dir);
    }
}
