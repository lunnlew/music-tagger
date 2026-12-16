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

/// 后台 worker 停滞告警状态机（#1024/#1075）：每个停滞 episode 只告警一次，
/// 恢复（stalled 为空）后重置；避免每 60 秒检查都重复写通知。
#[derive(Debug, Default)]
pub struct StallAlertTracker {
    alerted: bool,
}

impl StallAlertTracker {
    /// 返回本次应告警的 worker 名单（排序去重）；已告警过同一 episode 或未停滞时返回 None。
    pub fn observe(&mut self, stalled: &[String]) -> Option<Vec<String>> {
        if stalled.is_empty() {
            self.alerted = false;
            return None;
        }
        if self.alerted {
            return None;
        }
        self.alerted = true;
        let mut names: Vec<String> = stalled.to_vec();
        names.sort();
        names.dedup();
        Some(names)
    }

    /// 落库/加锁失败时回滚本 episode 的已告警标记，让下一次检查重试（不让通知被吞掉）。
    pub fn rearm(&mut self) {
        self.alerted = false;
    }
}

fn stall_label(name: &str) -> &str {
    match name {
        "fp" => "指纹",
        "tags" => "标签补全",
        "scrape" => "刮削",
        "watchdog" => "看门狗线程",
        other => other,
    }
}

/// 通知正文：把内部 worker key 换成人能看懂的短名。
pub fn stall_body(names: &[String]) -> String {
    let labels: Vec<&str> = names.iter().map(|n| stall_label(n)).collect();
    format!(
        "以下后台任务心跳超时：{}。可打开任务中心查看进度与停滞提示。",
        labels.join("、")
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

    #[test]
    fn stall_alert_once_per_episode_then_rearms_after_recovery() {
        let mut t = StallAlertTracker::default();
        assert_eq!(t.observe(&[]), None, "健康时不告警");
        assert_eq!(
            t.observe(&["tags".to_string(), "fp".to_string(), "tags".to_string()]),
            Some(vec!["fp".to_string(), "tags".to_string()]),
            "首次停滞告警并排序去重"
        );
        assert_eq!(
            t.observe(&["fp".to_string(), "tags".to_string()]),
            None,
            "同一 episode 不重复告警"
        );
        assert_eq!(
            t.observe(&["fp".to_string(), "tags".to_string(), "watchdog".to_string()]),
            None,
            "同一 episode 新增 worker 也不刷屏，等恢复后再报"
        );
        assert_eq!(t.observe(&[]), None, "恢复时静默重置");
        assert_eq!(
            t.observe(&["scrape".to_string()]),
            Some(vec!["scrape".to_string()]),
            "恢复后再次停滞要再告警"
        );
    }

    #[test]
    fn stall_body_uses_readable_labels() {
        let body = stall_body(&[
            "fp".to_string(),
            "tags".to_string(),
            "scrape".to_string(),
            "watchdog".to_string(),
        ]);
        assert!(body.contains("指纹"));
        assert!(body.contains("标签补全"));
        assert!(body.contains("刮削"));
        assert!(body.contains("看门狗线程"));
        assert!(!body.contains("fp"), "不把内部 key 直接给用户：{body}");
    }

    #[test]
    fn stall_alert_rearms_when_push_failed() {
        let mut t = StallAlertTracker::default();
        let s = vec!["fp".to_string()];
        assert_eq!(t.observe(&s), Some(s.clone()));
        t.rearm();
        assert_eq!(
            t.observe(&s),
            Some(s.clone()),
            "落库失败 rearm 后同一 episode 应重试"
        );
        assert_eq!(t.observe(&s), None, "重试成功后仍只告警一次");
    }
}
