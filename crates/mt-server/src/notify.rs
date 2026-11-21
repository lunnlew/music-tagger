//! 通知（T47）：分级（info/warn/error）+ 已读。熔断/任务失败由服务端写入。

use rusqlite::{Connection, params};

#[derive(Debug, Clone, serde::Serialize)]
pub struct NotificationRow {
    pub id: i64,
    pub sev: String,
    pub title: String,
    pub body: Option<String>,
    pub created_at: i64,
    pub read_at: Option<i64>,
}

pub fn push(
    conn: &Connection,
    sev: &str,
    title: &str,
    body: Option<&str>,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO notification (sev, title, body) VALUES (?1, ?2, ?3)",
        params![sev, title, body],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn list(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<NotificationRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, sev, title, body, created_at, read_at FROM notification
         ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit.clamp(1, 200)], |r| {
            Ok(NotificationRow {
                id: r.get(0)?,
                sev: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                created_at: r.get(4)?,
                read_at: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn mark_read(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE notification SET read_at=unixepoch() WHERE id=?1 AND read_at IS NULL",
        params![id],
    )?;
    Ok(n > 0)
}

pub fn unread_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT count(*) FROM notification WHERE read_at IS NULL",
        [],
        |r| r.get(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn db(name: &str) -> (Connection, PathBuf) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-notify-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (conn, dir)
    }

    #[test]
    fn push_list_and_mark_read() {
        let (conn, dir) = db("basic");
        push(&conn, "info", "扫描完成", Some("12,480 首")).unwrap();
        push(&conn, "error", "熔断", None).unwrap();
        assert_eq!(unread_count(&conn).unwrap(), 2);
        let list = list(&conn, 10).unwrap();
        assert_eq!(list[0].sev, "error", "最新在前");
        assert!(mark_read(&conn, list[0].id).unwrap());
        assert_eq!(unread_count(&conn).unwrap(), 1);
        assert!(!mark_read(&conn, list[0].id).unwrap(), "重复已读返回 false");
        let _ = std::fs::remove_dir_all(dir);
    }
}
