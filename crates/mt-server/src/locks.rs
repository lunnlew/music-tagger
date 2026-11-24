//! 锁（§20 / T32）：业务锁、工程锁、自保锁。
//!
//! 规则：
//! - 同一 (kind, scope, target) 同时只有一个持有者（SQLite UNIQUE + INSERT OR IGNORE）。
//! - 库级锁对管内曲目生效（继承只收紧，子级无法解父级）。
//! - 过期锁可回收；释放需 owner 匹配。
//! - 磁盘余量 <5% 或 <2GB 时，L2/L3 主动降级（`disk_headroom_ok`）。

use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// 用户显式锁定（不许自动改）
    Business,
    /// 引擎内部（如任务占用）
    Engine,
    /// 自保锁（升级/迁移期间冻结写入）
    SelfProtect,
}

impl LockKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LockKind::Business => "business",
            LockKind::Engine => "engine",
            LockKind::SelfProtect => "selfprotect",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockScope {
    Library,
    Track,
    /// 字段级：只锁「这首曲目的这个字段」（SPEC-field-lock）。
    ///
    /// `target_key` 编码为 `<track_id>:<field_key>`，`field_key` 与
    /// `mt_core::Field::key()` 一致（`title` / `album_artist` / `extra:MOOD`）。
    /// 之所以编码而不加列：`UNIQUE(kind, scope, target_key)` 已经很合适，
    /// 加列要为唯一约束重建表，编码零迁移。
    Field,
}

impl LockScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            LockScope::Library => "library",
            LockScope::Track => "track",
            LockScope::Field => "field",
        }
    }
}

/// 字段级锁的 `target_key`：`<track_id>:<field>`。
pub fn field_key(track_id: i64, field: &str) -> String {
    format!("{track_id}:{field}")
}

/// 某曲目被字段级锁住的字段（`(lock_id, field_key)`）。
///
/// 只查 `scope='field'`，不掺库级/曲目级——那两个是「整首」语义，
/// 由 `effective_locks` 负责。字段锁与它们的区别见 `SPEC-field-lock.md`。
pub fn field_locks(conn: &Connection, track_id: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    let prefix = format!("{track_id}:");
    let mut stmt = conn.prepare(
        "SELECT id, target_key FROM lock
         WHERE scope = 'field' AND target_key LIKE ?1
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![format!("{prefix}%")], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, key)| key.strip_prefix(&prefix).map(|f| (id, f.to_string())))
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRow {
    pub id: i64,
    pub kind: String,
    pub scope: String,
    pub target_key: Option<String>,
    pub owner: String,
    pub expires_at: Option<i64>,
}

/// 尝试加锁：成功 true，已被占用 false。
pub fn acquire(
    conn: &Connection,
    kind: LockKind,
    scope: LockScope,
    target_key: Option<&str>,
    owner: &str,
    ttl_ms: Option<i64>,
) -> rusqlite::Result<bool> {
    let expires = ttl_ms.map(|t| now_ms() + t);
    let n = conn.execute(
        "INSERT OR IGNORE INTO lock (kind, scope, target_key, owner, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![kind.as_str(), scope.as_str(), target_key, owner, expires],
    )?;
    Ok(n == 1)
}

/// 释放：owner 不匹配返回 false（子级/他人不能解）。
pub fn release(conn: &Connection, id: i64, owner: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "DELETE FROM lock WHERE id=?1 AND owner=?2",
        params![id, owner],
    )?;
    Ok(n > 0)
}

/// 清理过期锁。
pub fn purge_expired(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM lock WHERE expires_at IS NOT NULL AND expires_at <= ?1",
        params![now_ms()],
    )
}

/// 某曲目当前生效的锁（含继承自库级的锁）。
pub fn effective_locks(
    conn: &Connection,
    track_id: i64,
    library_id: i64,
) -> rusqlite::Result<Vec<LockRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, scope, target_key, owner, expires_at FROM lock
         WHERE (scope='track' AND target_key=?1)
            OR (scope='library' AND target_key=?2)
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![track_id.to_string(), library_id.to_string()], |r| {
            Ok(LockRow {
                id: r.get(0)?,
                kind: r.get(1)?,
                scope: r.get(2)?,
                target_key: r.get(3)?,
                owner: r.get(4)?,
                expires_at: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 是否被锁（任意一类）。
pub fn is_locked(conn: &Connection, track_id: i64, library_id: i64) -> rusqlite::Result<bool> {
    Ok(!effective_locks(conn, track_id, library_id)?.is_empty())
}

/// 曲目被彻底删除时，清掉它身上的锁（曲目级与字段级）。
///
/// `lock` 表没有对 `track` 的外键，不显式清理就会留孤儿锁；
/// 曲目 id 被复用时，新曲目会莫名继承旧锁。
pub fn purge_for_track(conn: &Connection, track_id: i64) -> rusqlite::Result<usize> {
    let n = conn.execute(
        "DELETE FROM lock
         WHERE (scope = 'track' AND target_key = ?1)
            OR (scope = 'field' AND target_key LIKE ?2)",
        params![track_id.to_string(), format!("{track_id}:%")],
    )?;
    Ok(n)
}

/// 解锁请求：库级锁存在时，曲目级解锁一律拒绝（继承只收紧）。
pub fn can_release(
    conn: &Connection,
    id: i64,
    owner: &str,
    track_library: i64,
) -> rusqlite::Result<bool> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT kind, scope, target_key FROM lock WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((_, scope, _)) = row else {
        return Ok(false);
    };
    if scope == "library" {
        // 库级锁只能由 owner 解
        return release(conn, id, owner);
    }
    // 曲目级：若其所属库有任意锁，则拒绝
    if is_locked(conn, 0, track_library)? {
        return Ok(false);
    }
    release(conn, id, owner)
}

/// 磁盘余量闸：≥5% 且 ≥2GB 才允许 L2/L3。
pub fn disk_headroom_ok(free_bytes: u64, total_bytes: u64) -> bool {
    const MIN_FREE: u64 = 2 * 1024 * 1024 * 1024;
    if total_bytes == 0 {
        return true;
    }
    free_bytes >= MIN_FREE && (free_bytes as f64 / total_bytes as f64) >= 0.05
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
            .join(format!("mt-locks-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (conn, dir)
    }

    #[test]
    fn only_one_owner_can_hold_a_lock() {
        let (conn, dir) = db("exclusive");
        assert!(
            acquire(
                &conn,
                LockKind::Engine,
                LockScope::Track,
                Some("1"),
                "jobA",
                None
            )
            .unwrap()
        );
        assert!(
            !acquire(
                &conn,
                LockKind::Engine,
                LockScope::Track,
                Some("1"),
                "jobB",
                None
            )
            .unwrap(),
            "并发写只允许一个成功"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_owner_cannot_release() {
        let (conn, dir) = db("owner");
        acquire(
            &conn,
            LockKind::Business,
            LockScope::Track,
            Some("1"),
            "user",
            None,
        )
        .unwrap();
        let id: i64 = conn
            .query_row("SELECT id FROM lock", [], |r| r.get(0))
            .unwrap();
        assert!(!release(&conn, id, "someone-else").unwrap());
        assert!(release(&conn, id, "user").unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn library_lock_covers_tracks_and_blocks_track_release() {
        let (conn, dir) = db("inherit");
        acquire(
            &conn,
            LockKind::Business,
            LockScope::Library,
            Some("7"),
            "user",
            None,
        )
        .unwrap();
        assert!(is_locked(&conn, 1, 7).unwrap(), "库级锁必须覆盖曲目");
        assert!(!is_locked(&conn, 1, 8).unwrap(), "别的库不受影响");

        // 曲目锁存在时，库锁在场 → 不允许解曲目锁
        acquire(
            &conn,
            LockKind::Engine,
            LockScope::Track,
            Some("1"),
            "job",
            None,
        )
        .unwrap();
        let track_lock: i64 = conn
            .query_row("SELECT id FROM lock WHERE scope='track'", [], |r| r.get(0))
            .unwrap();
        assert!(
            !can_release(&conn, track_lock, "job", 7).unwrap(),
            "父级(库)锁在场时子级不得解锁"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_locks_are_purged() {
        let (conn, dir) = db("ttl");
        acquire(
            &conn,
            LockKind::SelfProtect,
            LockScope::Track,
            Some("9"),
            "upgrade",
            Some(-1),
        )
        .unwrap();
        assert_eq!(purge_expired(&conn).unwrap(), 1);
        assert!(
            acquire(
                &conn,
                LockKind::SelfProtect,
                LockScope::Track,
                Some("9"),
                "upgrade2",
                None
            )
            .unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disk_headroom_gate() {
        let gb = 1024u64 * 1024 * 1024;
        assert!(disk_headroom_ok(100 * gb, 200 * gb));
        assert!(!disk_headroom_ok(gb, 200 * gb), "低于 2GB 必须停");
        assert!(!disk_headroom_ok(5 * gb, 200 * gb), "低于 5% 必须停");
        assert!(disk_headroom_ok(0, 0), "未知总量不阻拦");
    }
}
