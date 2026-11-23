//! mt-db: SQLite schema、仓储与版本链。spec/SPEC-m-db.md

#![forbid(unsafe_code)]

pub mod repo;
pub mod schema;

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

pub use repo::{
    RepoError, VersionRow, blame, count_versions, create_commit, current_tags, fp_pending,
    gc_blobs, history, load_blob, mark_fingerprint, prune_versions, release_blob, revert_to,
    save_version, stable_hash, store_blob, tags_hash, tags_json,
};
pub use schema::{ALL_TABLES, LATEST, MigrateError, migrate};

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
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // journal_mode 只在不是 WAL 时才设置：设置它会取排他锁，
    // 每个新连接都执行一次会在并发下互相等待（实测把接口拖到 20 秒超时）。
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap_or_default();
    if !mode.eq_ignore_ascii_case("wal") {
        conn.pragma_update(None, "journal_mode", "WAL")?;
    }
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;",
    )?;
    Ok(conn)
}

/// 升级前自动备份（T49 验收：迁移前自动备份）：仅当旧库版本 0<v<LATEST。
pub fn backup_before_upgrade(path: &Path) -> Result<Option<std::path::PathBuf>, DbError> {
    let conn = Connection::open(path)?;
    let cur: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    drop(conn);
    if cur <= 0 || cur >= LATEST {
        return Ok(None);
    }
    let bak = path.with_extension(format!("db.bak-v{cur}"));
    // 用 VACUUM INTO 而不是 fs::copy：直接拷主库文件会漏掉 -wal 里尚未
    // checkpoint 的提交，备份看起来正常但实际缺最新数据——升级失败时
    // 这份备份正是唯一的救命绳。
    let conn = Connection::open(path)?;
    let target = bak.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{target}'"))?;
    drop(conn);
    Ok(Some(bak))
}

/// 打开 + 迁移到最新（升级前自动备份旧库）。
pub fn open_migrated(path: impl AsRef<Path>) -> Result<Connection, DbError> {
    let path = path.as_ref();
    if path.exists() {
        let _ = backup_before_upgrade(path)?;
    }
    let mut conn = open(path)?;
    migrate(&mut conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_sets_pragmas_and_migrates() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-db-open");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.db");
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
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn upgrade_backup_is_created_for_old_version() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-db-backup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.db");
        {
            let conn = open_migrated(&p).unwrap();
            // 模拟旧库：版本回退到 4（结构已是 v5，但备份逻辑只看 user_version）
            conn.pragma_update(None, "user_version", 4).unwrap();
        }
        let bak = backup_before_upgrade(&p).unwrap().expect("旧库应触发备份");
        assert!(bak.exists(), "备份文件应存在: {bak:?}");
        assert!(bak.to_string_lossy().contains("bak-v4"));
        // 指针回到最新后不再备份
        {
            let conn = Connection::open(&p).unwrap();
            conn.pragma_update(None, "user_version", LATEST).unwrap();
        }
        assert!(
            backup_before_upgrade(&p).unwrap().is_none(),
            "已是最新不再备份"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
