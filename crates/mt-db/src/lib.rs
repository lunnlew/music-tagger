//! mt-db: SQLite schema、仓储与版本链。spec/SPEC-m-db.md

#![forbid(unsafe_code)]

pub mod repo;
pub mod schema;

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

pub use repo::{
    blame, count_versions, create_commit, current_tags, fp_pending, gc_blobs, history, load_blob,
    mark_fingerprint, prune_versions, release_blob, revert_to, save_version, stable_hash,
    store_blob, tags_hash, tags_json, RepoError, VersionRow,
};
pub use schema::{migrate, MigrateError, ALL_TABLES, LATEST};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite 错误: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("迁移失败: {0}")]
    Migrate(#[from] MigrateError),
}

/// 打开（必要时创建）数据库并设置运行期 pragma。
pub fn open(path: impl AsRef<Path>) -> Result<Connection, DbError> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;",
    )?;
    Ok(conn)
}

/// 打开 + 迁移到最新。
pub fn open_migrated(path: impl AsRef<Path>) -> Result<Connection, DbError> {
    let mut conn = open(path)?;
    migrate(&mut conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_sets_pragmas_and_migrates() {
        let p = std::env::temp_dir().join(format!("mt-db-open-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let conn = open_migrated(&p).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        let fk: i32 = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        drop(conn);
        let _ = std::fs::remove_file(p);
    }
}