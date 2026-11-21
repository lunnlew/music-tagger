//! 版本链仓储：commit / tag_version / tag 的写入、历史与回退。
//!
//! 不变量（§4、§21）：
//! - 每次成功写入产生恰好一条 `tag_version`（I6 对账）。
//! - `tag_version` 只追加；回退是「再写一个新版本」（I8）。
//! - 无变化写入不产生版本、不触盘（由调用方先 diff 判定）。

use mt_core::{CommitId, TagSet, TrackId, VersionId};
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("sqlite 错误: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("json 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("版本 {0} 不存在（或不属于该曲目）")]
    VersionNotFound(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRow {
    pub version_id: i64,
    pub commit_id: Option<i64>,
    pub tags_hash: String,
    pub created_at: i64,
}

/// 稳定哈希（FNV-1a 64）：跨进程一致，可直接作为内容指纹。
pub fn stable_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn tags_json(tags: &TagSet) -> Result<String, RepoError> {
    Ok(serde_json::to_string(tags)?)
}

pub fn tags_hash(tags: &TagSet) -> Result<String, RepoError> {
    Ok(stable_hash(&tags_json(tags)?))
}

pub fn create_commit(
    conn: &Connection,
    library_id: Option<i64>,
    actor: &str,
    reason: Option<&str>,
) -> Result<CommitId, RepoError> {
    conn.execute(
        "INSERT INTO commit_log (library_id, actor, reason) VALUES (?1, ?2, ?3)",
        params![library_id, actor, reason],
    )?;
    Ok(CommitId(conn.last_insert_rowid()))
}

/// 写入一个版本：更新当前 tag 快照 + 追加 tag_version，二者同一事务。
pub fn save_version(
    conn: &Connection,
    track_id: TrackId,
    commit: CommitId,
    tags: &TagSet,
) -> Result<String, RepoError> {
    let json = tags_json(tags)?;
    let hash = stable_hash(&json);
    let extras = serde_json::to_string(&tags.extras)?;
    let tx = conn.unchecked_transaction()?;

    tx.execute(
        "INSERT INTO tag (
            track_id, title, artist, album_artist, album, track_no, disc_no, year,
            genre, composer, lyricist, comment, lyrics, extras_json, tags_hash, updated_at
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15, unixepoch())
         ON CONFLICT(track_id) DO UPDATE SET
            title=excluded.title, artist=excluded.artist, album_artist=excluded.album_artist,
            album=excluded.album, track_no=excluded.track_no, disc_no=excluded.disc_no,
            year=excluded.year, genre=excluded.genre, composer=excluded.composer,
            lyricist=excluded.lyricist, comment=excluded.comment, lyrics=excluded.lyrics,
            extras_json=excluded.extras_json, tags_hash=excluded.tags_hash,
            updated_at=excluded.updated_at",
        params![
            track_id.get(),
            tags.title,
            tags.artist,
            tags.album_artist,
            tags.album,
            tags.track_no,
            tags.disc_no,
            tags.year,
            tags.genre,
            tags.composer,
            tags.lyricist,
            tags.comment,
            tags.lyrics,
            extras,
            hash
        ],
    )?;

    tx.execute(
        "INSERT INTO tag_version (track_id, commit_id, tags_hash, tags_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![track_id.get(), commit.get(), hash, json],
    )?;

    tx.commit()?;
    Ok(hash)
}

/// 当前快照（`tag` 表）。
pub fn current_tags(conn: &Connection, track_id: TrackId) -> Result<Option<TagSet>, RepoError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT tags_json FROM tag_version WHERE track_id = ?1
             ORDER BY id DESC LIMIT 1",
            params![track_id.get()],
            |r| r.get(0),
        )
        .optional()?;
    match json {
        Some(j) => Ok(Some(serde_json::from_str(&j)?)),
        None => Ok(None),
    }
}

/// 历史（新→旧）。
pub fn history(
    conn: &Connection,
    track_id: TrackId,
    limit: u32,
) -> Result<Vec<VersionRow>, RepoError> {
    let mut stmt = conn.prepare(
        "SELECT id, commit_id, tags_hash, created_at FROM tag_version
         WHERE track_id = ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![track_id.get(), limit], |r| {
            Ok(VersionRow {
                version_id: r.get(0)?,
                commit_id: r.get(1)?,
                tags_hash: r.get(2)?,
                created_at: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn count_versions(conn: &Connection, track_id: TrackId) -> Result<i64, RepoError> {
    Ok(conn.query_row(
        "SELECT count(*) FROM tag_version WHERE track_id = ?1",
        params![track_id.get()],
        |r| r.get(0),
    )?)
}

/// 回退到某个历史版本：读取旧值，作为**新版本**写入（I8）。
pub fn revert_to(
    conn: &Connection,
    track_id: TrackId,
    version: VersionId,
    actor: &str,
) -> Result<CommitId, RepoError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT tags_json FROM tag_version WHERE id = ?1 AND track_id = ?2",
            params![version.get(), track_id.get()],
            |r| r.get(0),
        )
        .optional()?;
    let json = json.ok_or(RepoError::VersionNotFound(version.get()))?;
    let tags: TagSet = serde_json::from_str(&json)?;

    let commit = create_commit(conn, None, actor, Some("revert"))?;
    save_version(conn, track_id, commit, &tags)?;
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> (std::path::PathBuf, Connection) {
        let p = std::env::temp_dir().join(format!("mt-repo-{}-{name}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let conn = crate::open_migrated(&p).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', '/music')",
            [],
        )
        .unwrap();
        let lib_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (?1, 'a/b.flac', 'b.flac')",
            params![lib_id],
        )
        .unwrap();
        (p, conn)
    }

    fn track(conn: &Connection) -> TrackId {
        TrackId(conn.query_row("SELECT max(id) FROM track", [], |r| r.get(0)).unwrap())
    }

    fn tags(title: &str) -> TagSet {
        TagSet {
            title: Some(title.into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            track_no: Some(3),
            ..Default::default()
        }
    }

    #[test]
    fn write_count_matches_version_count() {
        let (p, conn) = fixture("reconcile");
        let t = track(&conn);
        for i in 0..5 {
            let c = create_commit(&conn, None, "user", None).unwrap();
            save_version(&conn, t, c, &tags(&format!("v{i}"))).unwrap();
        }
        assert_eq!(count_versions(&conn, t).unwrap(), 5);
        let cur = current_tags(&conn, t).unwrap().unwrap();
        assert_eq!(cur.title.as_deref(), Some("v4"));
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn history_is_newest_first() {
        let (p, conn) = fixture("history");
        let t = track(&conn);
        for i in 0..3 {
            let c = create_commit(&conn, None, "user", None).unwrap();
            save_version(&conn, t, c, &tags(&format!("h{i}"))).unwrap();
        }
        let h = history(&conn, t, 10).unwrap();
        assert_eq!(h.len(), 3);
        assert!(h[0].version_id > h[1].version_id);
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn revert_appends_new_version_and_restores_content() {
        let (p, conn) = fixture("revert");
        let t = track(&conn);
        let c1 = create_commit(&conn, None, "user", None).unwrap();
        save_version(&conn, t, c1, &tags("原始")).unwrap();
        let first = history(&conn, t, 10).unwrap()[0].version_id;

        let c2 = create_commit(&conn, None, "policy:2", None).unwrap();
        save_version(&conn, t, c2, &tags("被改")).unwrap();

        revert_to(&conn, t, VersionId(first), "user").unwrap();
        assert_eq!(count_versions(&conn, t).unwrap(), 3, "回退必须新增版本而不是删历史");
        assert_eq!(
            current_tags(&conn, t).unwrap().unwrap().title.as_deref(),
            Some("原始")
        );
        drop(conn);
        let _ = std::fs::remove_file(p);
    }
}