//! 多库（T48 后端）：列表 / 创建（含默认根）。
//!
//! 规则：库名与 base_dir 必填；创建时把 base_dir 同时登记为一个根；
//! 嵌套根由 `library_rules::validate_root` 在添加根时拦截。

use rusqlite::{Connection, params};

#[derive(Debug, Clone, serde::Serialize)]
pub struct LibraryInfo {
    pub id: i64,
    pub name: String,
    pub base_dir: String,
    pub offline: bool,
    pub track_count: i64,
    pub root_count: i64,
    pub roots: Vec<String>,
    pub level: String,
    pub excludes: Vec<String>,
}

pub fn list(conn: &Connection) -> Result<Vec<LibraryInfo>, rusqlite::Error> {
    let rows: Vec<(i64, String, String, bool, i64, i64)> = conn
        .prepare(
            "SELECT l.id, l.name, l.base_dir, l.offline_at IS NOT NULL,
                    (SELECT count(*) FROM track t WHERE t.library_id = l.id),
                    (SELECT count(*) FROM library_root r WHERE r.library_id = l.id AND r.is_active=1)
             FROM library l ORDER BY l.id",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (id, name, base_dir, offline, track_count, root_count) in rows {
        // 没设过 = 跟随全局（空串），不要硬编码成 L1——
        // 否则「这个库跟全局走」和「这个库固定 L1」分不清
        let level: String = conn
            .query_row(
                "SELECT value FROM preference WHERE key=?1",
                params![format!("lib_level_{id}")],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_default();
        let excludes: Vec<String> = conn
            .query_row(
                "SELECT value FROM preference WHERE key=?1",
                params![format!("lib_excludes_{id}")],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
            .unwrap_or_default();
        let roots: Vec<String> = conn
            .prepare("SELECT path FROM library_root WHERE library_id=?1 ORDER BY id")?
            .query_map(params![id], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect();
        out.push(LibraryInfo {
            id,
            name,
            base_dir,
            offline,
            track_count,
            root_count,
            roots,
            level,
            excludes,
        });
    }
    Ok(out)
}

pub fn create(conn: &Connection, name: &str, base_dir: &str) -> Result<i64, rusqlite::Error> {
    conn.execute(
        "INSERT INTO library (name, base_dir) VALUES (?1, ?2)",
        params![name, base_dir],
    )?;
    let id = conn.last_insert_rowid();
    if !base_dir.trim().is_empty() {
        conn.execute(
            "INSERT OR IGNORE INTO library_root (library_id, path) VALUES (?1, ?2)",
            params![id, base_dir],
        )?;
    }
    Ok(id)
}

/// 幂等创建（按库名去重）：返回 (id, 是否新建)。
pub fn create_if_absent(
    conn: &Connection,
    name: &str,
    base_dir: &str,
) -> Result<(i64, bool), rusqlite::Error> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM library WHERE name=?1 LIMIT 1",
            params![name],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = existing {
        return Ok((id, false));
    }
    Ok((create(conn, name, base_dir)?, true))
}

/// 每库自动化级别（L0..L3），存入 preference（key=lib_level_{id}）。
pub fn set_level(conn: &Connection, id: i64, level: &str) -> Result<(), rusqlite::Error> {
    let level = level.trim();
    if level.is_empty() {
        // 空 = 跟随全局：删掉这一项，读取时回落到全局设置
        conn.execute(
            "DELETE FROM preference WHERE key=?1",
            params![format!("lib_level_{id}")],
        )?;
        return Ok(());
    }
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![format!("lib_level_{id}"), level],
    )?;
    Ok(())
}

/// 这个库显式设置的自动化级别；没设过（跟随全局）返回 None。
pub fn level_of(conn: &Connection, id: i64) -> Option<String> {
    let v: String = conn
        .query_row(
            "SELECT value FROM preference WHERE key=?1",
            params![format!("lib_level_{id}")],
            |r| r.get(0),
        )
        .ok()?;
    let v = v.trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

/// "L2" → 2；认不出来返回 None。
pub fn level_value(v: &str) -> Option<u8> {
    match v.trim().to_ascii_uppercase().as_str() {
        "L0" => Some(0),
        "L1" => Some(1),
        "L2" => Some(2),
        "L3" => Some(3),
        _ => None,
    }
}

/// 每库排除目录（相对路径），存 preference 的 JSON 数组。
pub fn set_excludes(
    conn: &Connection,
    id: i64,
    excludes: &[String],
) -> Result<(), rusqlite::Error> {
    let json = serde_json::to_string(excludes).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![format!("lib_excludes_{id}"), json],
    )?;
    Ok(())
}

/// 这个库排除的相对路径（设置 → 库 → 排除目录）。
///
/// 以前只写不读：界面能存、库里也有，扫描时**完全不生效**。
pub fn excludes_of(conn: &Connection, id: i64) -> Vec<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![format!("lib_excludes_{id}")],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
    .unwrap_or_default()
    .into_iter()
    .map(|s| s.trim().replace('\\', "/").trim_matches('/').to_string())
    .filter(|s| !s.is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_list_with_roots() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-libs");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        let id = create(&conn, "古典", "D:/Music/Classical").unwrap();
        let list = list(&conn).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].name, "古典");
        assert_eq!(list[0].root_count, 1);
        assert_eq!(list[0].roots, vec!["D:/Music/Classical".to_string()]);
        assert_eq!(list[0].track_count, 0);
        assert!(!list[0].offline);
        let _ = std::fs::remove_dir_all(dir);
    }
}
