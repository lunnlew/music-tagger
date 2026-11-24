//! 回收区（T47）：`.mt-trash` 生命周期。
//!
//! 规则（§21）：
//! - 删除永不直接执行：文件移动到 `<root>/.mt-trash/<batch>/`；
//! - 保留 30 天，超期由 purge_expired 清理（整批从最旧删起）；
//! - 恢复不会覆盖现有文件，重名加后缀；
//! - 容量超过上限（配置，默认 10GB）时先删最旧整批（调用方触发）。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

pub const TRASH_DIR: &str = ".mt-trash";
pub const RETAIN_DAYS: i64 = 30;

#[derive(Debug, thiserror::Error)]
pub enum TrashError {
    #[error("sqlite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("曲目不存在或已被处理")]
    NotFound,
}

#[derive(Debug, serde::Serialize)]
pub struct TrashRow {
    pub id: i64,
    pub track_id: Option<i64>,
    pub batch: String,
    pub orig_path: String,
    pub trash_path: String,
    pub file_size: i64,
    pub deleted_at: i64,
    pub expires_at: i64,
}

fn next_suffix(path: &Path) -> PathBuf {
    let mut cand = path.to_path_buf();
    let mut n = 2;
    while cand.exists() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        cand = path.with_file_name(format!("{stem} ({n}).{ext}").trim_end_matches('.'));
        n += 1;
    }
    cand
}

/// 把文件移进回收区并记账。root 是库根、rel 是曲目相对路径。
pub fn delete_to_trash(
    conn: &Connection,
    root: &Path,
    library_id: i64,
    track_id: i64,
    batch: &str,
) -> Result<TrashRow, TrashError> {
    let rel: String = conn.query_row(
        "SELECT rel_path FROM track WHERE id = ?1 AND library_id = ?2",
        params![track_id, library_id],
        |r| r.get(0),
    )?;
    let src = root.join(&rel);
    if !src.exists() {
        return Err(TrashError::NotFound);
    }
    let trash_root = root.join(TRASH_DIR).join(batch);
    std::fs::create_dir_all(&trash_root)?;
    let dest = next_suffix(&trash_root.join(src.file_name().unwrap_or_default()));
    std::fs::rename(&src, &dest)?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let expires = now + RETAIN_DAYS * 86400;
    let size = std::fs::metadata(&dest)?.len() as i64;
    conn.execute(
        "INSERT INTO trash (library_id, track_id, batch, orig_path, trash_path, file_size, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            library_id,
            track_id,
            batch,
            rel,
            dest.to_string_lossy().replace('\\', "/"),
            size,
            expires
        ],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "UPDATE track SET status='trashed' WHERE id = ?1",
        params![track_id],
    )?;
    Ok(TrashRow {
        id,
        track_id: Some(track_id),
        batch: batch.to_string(),
        orig_path: rel,
        trash_path: dest.to_string_lossy().replace('\\', "/"),
        file_size: size,
        deleted_at: now,
        expires_at: expires,
    })
}

/// 恢复：移回原路径（重名加后缀），状态回 active。
pub fn restore(conn: &Connection, root: &Path, id: i64) -> Result<TrashRow, TrashError> {
    let row: (String, Option<i64>, String) = conn.query_row(
        "SELECT trash_path, track_id, orig_path FROM trash WHERE id = ?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (trash_path, track_id, orig_rel) = row;
    let src = Path::new(&trash_path);
    if !src.exists() {
        return Err(TrashError::NotFound);
    }
    let dst = next_suffix(&root.join(&orig_rel));
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(src, &dst)?;
    conn.execute("DELETE FROM trash WHERE id = ?1", params![id])?;
    if let Some(tid) = track_id {
        let rel = dst.to_string_lossy().replace('\\', "/");
        conn.execute(
            "UPDATE track SET rel_path = ?2, status='active' WHERE id = ?1",
            params![tid, rel],
        )?;
    }
    list_one(conn, id, track_id, orig_rel)
}

fn list_one(
    conn: &Connection,
    id: i64,
    track_id: Option<i64>,
    orig_path: String,
) -> Result<TrashRow, TrashError> {
    let (file_size, deleted_at, batch, trash_path): (i64, i64, String, String) = conn
        .query_row(
            "SELECT file_size, deleted_at, batch, trash_path FROM trash WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((0, 0, String::new(), String::new()));
    Ok(TrashRow {
        id,
        track_id,
        batch,
        orig_path,
        trash_path,
        file_size,
        deleted_at,
        expires_at: deleted_at + RETAIN_DAYS * 86400,
    })
}

/// 列出回收区（按删除时间倒序）。
pub fn list(conn: &Connection, limit: i64) -> Result<Vec<TrashRow>, TrashError> {
    let mut stmt = conn.prepare(
        "SELECT id, track_id, batch, orig_path, trash_path, file_size, deleted_at, expires_at
         FROM trash ORDER BY deleted_at DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit.clamp(1, 500)], |r| {
            Ok(TrashRow {
                id: r.get(0)?,
                track_id: r.get(1)?,
                batch: r.get(2)?,
                orig_path: r.get(3)?,
                trash_path: r.get(4)?,
                file_size: r.get(5)?,
                deleted_at: r.get(6)?,
                expires_at: r.get(7)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 清理超期：删文件、删行、删曲目记录。返回清理数。
/// 启动对账：修掉"文件已进回收区、库里没记账"这类崩溃残留。
///
/// delete_to_trash 的顺序是 rename → INSERT trash → UPDATE track。
/// 任何一步之间被强杀，就会留下：① 文件在 .mt-trash 里但 trash 表没行
/// （purge 永远看不到，永久占盘）；② 行有了但 track 还是 active。
pub fn reconcile(conn: &Connection, root: &Path, library_id: i64) -> usize {
    let mut fixed = 0usize;

    // ① 有回收记录但曲目状态没改
    fixed += conn
        .execute(
            "UPDATE track SET status = 'trashed'
             WHERE status <> 'trashed'
               AND id IN (SELECT track_id FROM trash WHERE library_id = ?1 AND track_id IS NOT NULL)",
            params![library_id],
        )
        .unwrap_or(0);

    // ② 回收区里有文件但没记账：补登记，让它至少能被正常清理
    let trash_root = root.join(TRASH_DIR);
    if !trash_root.exists() {
        return fixed;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let expires = now + RETAIN_DAYS * 86400;
    let Ok(batches) = std::fs::read_dir(&trash_root) else {
        return fixed;
    };
    for batch in batches.flatten() {
        let batch_name = batch.file_name().to_string_lossy().to_string();
        let Ok(files) = std::fs::read_dir(batch.path()) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            if !p.is_file() {
                continue;
            }
            let key = p.to_string_lossy().replace('\\', "/");
            let exists: i64 = conn
                .query_row(
                    "SELECT count(*) FROM trash WHERE trash_path = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if exists > 0 {
                continue;
            }
            let size = std::fs::metadata(&p).map(|m| m.len() as i64).unwrap_or(0);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if conn
                .execute(
                    "INSERT INTO trash (library_id, track_id, batch, orig_path, trash_path, file_size, expires_at)
                     VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
                    params![library_id, batch_name, name, key, size, expires],
                )
                .is_ok()
            {
                fixed += 1;
            }
        }
    }
    fixed
}

pub fn purge_expired(conn: &Connection, root: &Path) -> Result<usize, TrashError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let rows: Vec<(i64, i64, String, Option<i64>)> = {
        let mut stmt = conn.prepare(
            "SELECT id, library_id, trash_path, track_id FROM trash WHERE expires_at <= ?1",
        )?;
        let r = stmt.query_map(params![now], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        r.collect::<Result<_, _>>()?
    };
    let mut n = 0;
    for (id, _lib, trash_path, track_id) in rows {
        // 只删回收区内的文件，绝不追越
        let p = Path::new(&trash_path);
        if p.starts_with(root.join(TRASH_DIR)) {
            let _ = std::fs::remove_file(p);
        }
        conn.execute("DELETE FROM trash WHERE id = ?1", params![id])?;
        if let Some(tid) = track_id {
            // 先清锁再删曲目：lock 表对 track 没有外键，
            // 不显式清理会留下孤儿锁，曲目 id 复用时新曲目会被莫名锁住。
            let _ = crate::locks::purge_for_track(conn, tid);
            conn.execute("DELETE FROM track WHERE id = ?1", params![tid])?;
        }
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-trash-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("music")).unwrap();
        dir
    }
    fn root_db(dir: &Path) -> Connection {
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("music").to_string_lossy()],
        )
        .unwrap();
        conn
    }
    fn seed(conn: &Connection, dir: &Path, name: &str) -> i64 {
        let rel = format!("music/{name}");
        std::fs::write(dir.join(&rel), b"abc").unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
            params![rel.to_lowercase(), rel],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn delete_moves_to_trash_and_restore_roundtrips() {
        let dir = root("rt");
        let conn = root_db(&dir);
        let tid = seed(&conn, &dir, "a.flac");
        let t = delete_to_trash(&conn, &dir, 1, tid, "dup-clean").unwrap();
        assert!(!dir.join("music/a.flac").exists(), "原文件应移走");
        assert!(
            Path::new(&t.trash_path).exists(),
            "回收文件应在 .mt-trash 下"
        );
        assert_eq!(list(&conn, 50).unwrap().len(), 1);
        let status: String = conn
            .query_row("SELECT status FROM track WHERE id=?1", [tid], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "trashed");
        restore(&conn, &dir, t.id).unwrap();
        assert!(dir.join("music/a.flac").exists(), "应恢复原路径");
        assert_eq!(list(&conn, 50).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_never_overwrites_existing() {
        let dir = root("noover");
        let conn = root_db(&dir);
        let tid = seed(&conn, &dir, "b.flac");
        let t = delete_to_trash(&conn, &dir, 1, tid, "batch1").unwrap();
        std::fs::write(dir.join("music/b.flac"), b"occupied").unwrap();
        restore(&conn, &dir, t.id).unwrap();
        assert!(dir.join("music/b.flac").exists());
        assert!(dir.join("music/b (2).flac").exists(), "重名应加后缀");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_removes_expired_only() {
        let dir = root("purge");
        let conn = root_db(&dir);
        let t1 = seed(&conn, &dir, "c.flac");
        let t2 = seed(&conn, &dir, "d.flac");
        let a = delete_to_trash(&conn, &dir, 1, t1, "old").unwrap();
        let b = delete_to_trash(&conn, &dir, 1, t2, "new").unwrap();
        conn.execute(
            "UPDATE trash SET expires_at = deleted_at - 1 WHERE id = ?1",
            params![a.id],
        )
        .unwrap();
        // 制造 b 未过期：直接删 a 的时间已过期，b 默认未来
        conn.execute(
            "UPDATE trash SET expires_at = expires_at + 100000 WHERE id = ?1",
            params![b.id],
        )
        .unwrap();
        let n = purge_expired(&conn, &dir).unwrap();
        assert_eq!(n, 1, "只清超期的那条");
        assert_eq!(list(&conn, 50).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
