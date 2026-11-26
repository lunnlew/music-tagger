//! 版本链仓储：commit / tag_version / tag 的写入、历史与回退。
//!
//! 不变量（§4、§21）：
//! - 每次成功写入产生恰好一条 `tag_version`（I6 对账）。
//! - `tag_version` 只追加；回退是「再写一个新版本」（I8）。
//! - 无变化写入不产生版本、不触盘（由调用方先 diff 判定）。

use mt_core::{CommitId, TagSet, TrackId, VersionId};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("sqlite 错误: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("json 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io 错误: {0}")]
    Io(#[from] std::io::Error),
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

/// 写一行 tag（含 M19 扩展字段）。repo 与 scanim 共用，避免两处 SQL 漂移。
pub fn upsert_tag_row(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
    extras: &str,
    hash: &str,
) -> rusqlite::Result<()> {
    let genres = serde_json::to_string(&tags.genres).unwrap_or_else(|_| "[]".into());
    let ext_ids = serde_json::to_string(&tags.external_ids).unwrap_or_else(|_| "{}".into());
    conn.execute(
        "INSERT INTO tag (
            track_id, title, artist, album_artist, album, track_no, disc_no, year,
            genre, composer, lyricist, comment, lyrics,
            label, catalog_no, barcode, isrc, language, script, media, bpm, initial_key,
            disc_total, track_total, release_date, release_country, genres_json,
            external_ids_json, extras_json, tags_hash, updated_at
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,
                   ?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30, unixepoch())
         ON CONFLICT(track_id) DO UPDATE SET
            title=excluded.title, artist=excluded.artist, album_artist=excluded.album_artist,
            album=excluded.album, track_no=excluded.track_no, disc_no=excluded.disc_no,
            year=excluded.year, genre=excluded.genre, composer=excluded.composer,
            lyricist=excluded.lyricist, comment=excluded.comment, lyrics=excluded.lyrics,
            label=excluded.label, catalog_no=excluded.catalog_no, barcode=excluded.barcode,
            isrc=excluded.isrc, language=excluded.language, script=excluded.script,
            media=excluded.media, bpm=excluded.bpm, initial_key=excluded.initial_key,
            disc_total=excluded.disc_total, track_total=excluded.track_total,
            release_date=excluded.release_date, release_country=excluded.release_country,
            genres_json=excluded.genres_json, external_ids_json=excluded.external_ids_json,
            extras_json=excluded.extras_json, tags_hash=excluded.tags_hash,
            updated_at=unixepoch()",
        params![
            track_id,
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
            tags.label,
            tags.catalog_no,
            tags.barcode,
            tags.isrc,
            tags.language,
            tags.script,
            tags.media,
            tags.bpm,
            tags.initial_key,
            tags.disc_total,
            tags.track_total,
            tags.release_date,
            tags.release_country,
            genres,
            ext_ids,
            extras,
            hash
        ],
    )?;
    Ok(())
}

/// 记录「某个字段的值来自哪个源、置信度多少」。
/// 这是刮削管理的基础：冲突时能说清每个值的出处，而不是谁后写谁覆盖。
pub fn record_field_source(
    conn: &Connection,
    track_id: i64,
    field: &str,
    source: &str,
    confidence: f64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO tag_field_source (track_id, field, source, confidence, updated_at)
         VALUES (?1, ?2, ?3, ?4, unixepoch())
         ON CONFLICT(track_id, field) DO UPDATE SET
           source = excluded.source,
           confidence = excluded.confidence,
           updated_at = unixepoch()",
        params![track_id, field, source, confidence],
    )?;
    Ok(())
}

/// 字段来源一行：(field, source, confidence, updated_at)
pub type FieldSourceRow = (String, String, Option<f64>, i64);

/// 只在还没有来源时写入。
/// 扫描记录 file 来源时用它：重扫不该把用户确认/刮削来源冲掉。
pub fn record_field_source_if_absent(
    conn: &Connection,
    track_id: i64,
    field: &str,
    source: &str,
    confidence: f64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO tag_field_source (track_id, field, source, confidence, updated_at)
         VALUES (?1, ?2, ?3, ?4, unixepoch())
         ON CONFLICT(track_id, field) DO NOTHING",
        params![track_id, field, source, confidence],
    )?;
    Ok(())
}

/// 读某首曲目的字段来源：field → (source, confidence, updated_at)。
pub fn field_sources(conn: &Connection, track_id: i64) -> rusqlite::Result<Vec<FieldSourceRow>> {
    let mut stmt = conn.prepare(
        "SELECT field, source, confidence, updated_at FROM tag_field_source
         WHERE track_id = ?1 ORDER BY field",
    )?;
    let rows = stmt.query_map(params![track_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })?;
    rows.collect()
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
    save_version_with_snapshot(conn, track_id, commit, tags, None)
}

/// 同 save_version，但可给版本行标 **snapshot**（ADR-0001）：
///
/// - `Some(..)` = **文件级**版本（写音频文件成功后落，快照/journal 已留档）；
/// - `None` = **标签级**版本（只改库，零成本可撤销）。
///
/// 存量约定：迁移（M23）之前产生的行全是文件级——它们的 snapshot 是 NULL，
/// 属于「迁移前 NULL = 文件级」的历史口径；迁移后 NULL 只由标签级版本产生。
pub fn save_version_with_snapshot(
    conn: &Connection,
    track_id: TrackId,
    commit: CommitId,
    tags: &TagSet,
    snapshot: Option<&str>,
) -> Result<String, RepoError> {
    let tx = conn.unchecked_transaction()?;
    let hash = write_version_row(&tx, track_id, commit, tags, snapshot)?;
    tx.commit()?;
    Ok(hash)
}

/// 批量写版本：**同一个 commit 下 N 条 `tag_version`**（docs/02-data.md §21.1
/// 「一次批量操作 = 一个 commit，含 N 个 tag_version 条目」）。
///
/// 为什么单独一个批量入口：逐首 `save_version` 会开 N 个事务（N 次落盘），
/// 而批量补标签动辄几百首——一个事务里写完，既快又保证「要么全成，要么全不成」。
pub fn save_versions_with_snapshot(
    conn: &Connection,
    items: &[(TrackId, TagSet)],
    commit: CommitId,
    snapshot: Option<&str>,
) -> Result<Vec<String>, RepoError> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.unchecked_transaction()?;
    let mut hashes = Vec::with_capacity(items.len());
    for (track_id, tags) in items {
        hashes.push(write_version_row(&tx, *track_id, commit, tags, snapshot)?);
    }
    tx.commit()?;
    Ok(hashes)
}

/// 版本行的写入（**不含**事务）：tag 快照 + tag_version + 派生搜索键。
fn write_version_row(
    conn: &Connection,
    track_id: TrackId,
    commit: CommitId,
    tags: &TagSet,
    snapshot: Option<&str>,
) -> Result<String, RepoError> {
    let json = tags_json(tags)?;
    let hash = stable_hash(&json);
    let extras = serde_json::to_string(&tags.extras)?;

    upsert_tag_row(conn, track_id.get(), tags, &extras, &hash)?;

    conn.execute(
        "INSERT INTO tag_version (track_id, commit_id, tags_hash, tags_json, snapshot)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![track_id.get(), commit.get(), hash, json, snapshot],
    )?;

    // 派生搜索键（拼音/简体）写到 track；原文仍在 tag/tag_version
    let keys = mt_core::search_keys(tags);
    conn.execute(
        "UPDATE track SET title_norm=?2, artist_norm=?3, album_norm=?4,
            title_py=?5, artist_py=?6, album_py=?7 WHERE id=?1",
        params![
            track_id.get(),
            keys.title_norm,
            keys.artist_norm,
            keys.album_norm,
            keys.title_py,
            keys.artist_py,
            keys.album_py
        ],
    )?;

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

/// 直接读 `tag` 表行作为标签真值（ADR-0001：DB 是「接受」的目标）。
///
/// 与 `current_tags` 的区别：扫描为推断值写 tag 行但不建版本，两边可能不同步；
/// 「只写库」路径必须以 tag 表为准，否则接受的基线会落后于扫描补的值。
/// 含 M19 扩展列（与 routes/tracks.rs 详情兜底一致，SQL 只此一份）。
/// `tag` 表一行的形状（顺序与下面的 SELECT 一一对应）。
///
/// 单独起别名不是为了好看：直接写这个元组会触发 clippy::type_complexity
/// （CI 里是 `-D warnings`，会直接红）。
type TagRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    String,
    String,
);

pub fn current_tags_from_tag_row(
    conn: &Connection,
    track_id: TrackId,
) -> Result<Option<TagSet>, RepoError> {
    let row: Option<TagRow> = conn
        .query_row(
            "SELECT title, artist, album_artist, album, track_no, disc_no, year,
                    genre, composer, lyricist, comment, lyrics, extras_json,
                    label, catalog_no, barcode, isrc, language, script, media, bpm,
                    initial_key, disc_total, track_total, release_date,
                    release_country, genres_json, external_ids_json
             FROM tag WHERE track_id=?1",
            params![track_id.get()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                    r.get(15)?,
                    r.get(16)?,
                    r.get(17)?,
                    r.get(18)?,
                    r.get(19)?,
                    r.get(20)?,
                    r.get(21)?,
                    r.get(22)?,
                    r.get(23)?,
                    r.get(24)?,
                    r.get(25)?,
                    r.get(26)?,
                    r.get(27)?,
                ))
            },
        )
        .optional()?;
    let Some((
        title,
        artist,
        album_artist,
        album,
        track_no,
        disc_no,
        year,
        genre,
        composer,
        lyricist,
        comment,
        lyrics,
        extras,
        label,
        catalog_no,
        barcode,
        isrc,
        language,
        script,
        media,
        bpm,
        initial_key,
        disc_total,
        track_total,
        release_date,
        release_country,
        genres,
        ext_ids,
    )) = row
    else {
        return Ok(None);
    };
    Ok(Some(TagSet {
        title,
        artist,
        album_artist,
        album,
        track_no: track_no.map(|v| v as u32),
        disc_no: disc_no.map(|v| v as u32),
        year: year.map(|v| v as i32),
        genre,
        composer,
        lyricist,
        comment,
        lyrics,
        extras: serde_json::from_str(&extras).unwrap_or_default(),
        label,
        catalog_no,
        barcode,
        isrc,
        language,
        script,
        media,
        bpm: bpm.map(|v| v as i32),
        initial_key,
        disc_total: disc_total.map(|v| v as i32),
        track_total: track_total.map(|v| v as i32),
        release_date,
        release_country,
        genres: serde_json::from_str(&genres).unwrap_or_default(),
        external_ids: serde_json::from_str(&ext_ids).unwrap_or_default(),
    }))
}

/// 读/置「待写盘」位（ADR-0001：库值领先于文件）。
pub fn pending_write(conn: &Connection, track_id: TrackId) -> Result<bool, RepoError> {
    let v: Option<i64> = conn
        .query_row(
            "SELECT pending_write FROM tag WHERE track_id=?1",
            params![track_id.get()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(v.unwrap_or(0) != 0)
}

/// 置/清「待写盘」。接受建议置 1；写文件成功清 0。
pub fn set_pending_write(
    conn: &Connection,
    track_id: TrackId,
    pending: bool,
) -> Result<(), RepoError> {
    let n = conn.execute(
        "UPDATE tag SET pending_write=?2 WHERE track_id=?1",
        params![track_id.get(), if pending { 1 } else { 0 }],
    )?;
    if n == 0 {
        // 还没有 tag 行（刚入库、扫描未读到标签）：先补一行空标签再置位，
        // 否则「接受」产生的状态无处安放。
        conn.execute(
            "INSERT OR IGNORE INTO tag (track_id) VALUES (?1)",
            params![track_id.get()],
        )?;
        conn.execute(
            "UPDATE tag SET pending_write=?2 WHERE track_id=?1",
            params![track_id.get(), if pending { 1 } else { 0 }],
        )?;
    }
    Ok(())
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

/// 版本压缩：只保留最近 `keep` 个版本，**直接删除**超限记录。
/// 用户决策：不归档冷表、不保留。
pub fn prune_versions(conn: &Connection, track_id: TrackId, keep: u32) -> Result<usize, RepoError> {
    let n = conn.execute(
        "DELETE FROM tag_version WHERE track_id = ?1 AND id NOT IN (
            SELECT id FROM tag_version WHERE track_id = ?1 ORDER BY id DESC LIMIT ?2
        )",
        params![track_id.get(), keep],
    )?;
    Ok(n)
}

/// 指纹队列：待计算的曲目（导入早的优先）。
/// 用户决策：音频指纹是后台持续性工作，不阻塞扫描。
pub fn fp_pending(
    conn: &Connection,
    library_id: Option<i64>,
    limit: u32,
) -> Result<Vec<i64>, RepoError> {
    let mut out = Vec::new();
    match library_id {
        Some(lib) => {
            let mut stmt = conn.prepare(
                "SELECT id FROM track WHERE fp_status='pending' AND status='active'
                 AND library_id=?1 ORDER BY imported_at ASC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![lib, limit], |r| r.get::<_, i64>(0))?;
            for r in rows {
                out.push(r?);
            }
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT id FROM track WHERE fp_status='pending' AND status='active'
                 ORDER BY imported_at ASC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit], |r| r.get::<_, i64>(0))?;
            for r in rows {
                out.push(r?);
            }
        }
    }
    Ok(out)
}

/// 标记指纹结果：`status` 为 `done` / `failed` / `skipped`。
pub fn mark_fingerprint(
    conn: &Connection,
    track_id: TrackId,
    fp_hash: Option<&str>,
    status: &str,
) -> Result<(), RepoError> {
    conn.execute(
        "UPDATE track SET fp_hash=?2, fp_status=?3 WHERE id=?1",
        params![track_id.get(), fp_hash, status],
    )?;
    Ok(())
}

/// 内容寻址存储：相同字节只存一份（zstd 压缩），引用计数 +1。
pub fn store_blob(conn: &Connection, data: &[u8]) -> Result<String, RepoError> {
    let hash = mt_core::stable_fnv1a_bytes(data);
    let compressed = zstd::encode_all(data, 3)?;
    conn.execute(
        "INSERT INTO blob (hash, data, size, ref_count) VALUES (?1, ?2, ?3, 1)
         ON CONFLICT(hash) DO UPDATE SET ref_count = blob.ref_count + 1",
        params![hash, compressed, data.len() as i64],
    )?;
    Ok(hash)
}

/// 读回并解压。
pub fn load_blob(conn: &Connection, hash: &str) -> Result<Vec<u8>, RepoError> {
    let comp: Vec<u8> = conn.query_row(
        "SELECT data FROM blob WHERE hash = ?1",
        params![hash],
        |r| r.get(0),
    )?;
    Ok(zstd::decode_all(&comp[..])?)
}

/// 引用减一（不立即删，等 GC）。
pub fn release_blob(conn: &Connection, hash: &str) -> Result<(), RepoError> {
    conn.execute(
        "UPDATE blob SET ref_count = ref_count - 1 WHERE hash = ?1",
        params![hash],
    )?;
    Ok(())
}

/// 清理无引用的 blob，返回删除条数。
pub fn gc_blobs(conn: &Connection) -> Result<usize, RepoError> {
    Ok(conn.execute("DELETE FROM blob WHERE ref_count <= 0", [])?)
}

/// blame：每个字段最后一次被改动的版本（新→旧扫描，首次命中即最近一次）。
pub fn blame(conn: &Connection, track_id: TrackId) -> Result<Vec<(String, i64)>, RepoError> {
    use std::collections::BTreeMap;

    let mut stmt =
        conn.prepare("SELECT id, tags_json FROM tag_version WHERE track_id = ?1 ORDER BY id DESC")?;
    let rows: Vec<(i64, String)> = stmt
        .query_map(params![track_id.get()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut seen: BTreeMap<String, i64> = BTreeMap::new();
    for pair in rows.windows(2) {
        let (newer_id, newer_json) = &pair[0];
        let (_, older_json) = &pair[1];
        let newer: TagSet = serde_json::from_str(newer_json)?;
        let older: TagSet = serde_json::from_str(older_json)?;
        for ch in mt_core::diff(&older, &newer).changes {
            seen.entry(ch.field.key()).or_insert(*newer_id);
        }
    }

    // 从最早版本就有、之后从未变过的字段 → 归最早的版本
    if let Some((oldest_id, oldest_json)) = rows.last() {
        let oldest: TagSet = serde_json::from_str(oldest_json)?;
        for ch in mt_core::diff(&TagSet::default(), &oldest).changes {
            if ch.to.is_some() {
                seen.entry(ch.field.key()).or_insert(*oldest_id);
            }
        }
    }

    Ok(seen.into_iter().collect())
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
        TrackId(
            conn.query_row("SELECT max(id) FROM track", [], |r| r.get(0))
                .unwrap(),
        )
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
        assert_eq!(
            count_versions(&conn, t).unwrap(),
            3,
            "回退必须新增版本而不是删历史"
        );
        assert_eq!(
            current_tags(&conn, t).unwrap().unwrap().title.as_deref(),
            Some("原始")
        );
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn save_populates_search_columns_but_keeps_raw() {
        let (p, conn) = fixture("search");
        let t = track(&conn);
        let c = create_commit(&conn, None, "user", None).unwrap();
        save_version(&conn, t, c, &tags("晴天")).unwrap();
        let (norm, py): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT title_norm, title_py FROM track WHERE id=?1",
                params![t.get()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(norm.as_deref(), Some("晴天"));
        assert_eq!(py.as_deref(), Some("qtqingtian"));
        // 原文仍在 tag
        let title: Option<String> = conn
            .query_row(
                "SELECT title FROM tag WHERE track_id=?1",
                params![t.get()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title.as_deref(), Some("晴天"));
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn prune_deletes_only_oldest_and_keeps_newest() {
        let (p, conn) = fixture("prune");
        let t = track(&conn);
        for i in 0..25 {
            let c = create_commit(&conn, None, "user", None).unwrap();
            save_version(&conn, t, c, &tags(&format!("v{i}"))).unwrap();
        }
        let pruned = prune_versions(&conn, t, 20).unwrap();
        assert_eq!(pruned, 5, "25 - 20 = 5 条被删");
        assert_eq!(count_versions(&conn, t).unwrap(), 20);
        // 最新一条还在，最旧的不在
        let newest = tags("v24");
        assert_eq!(current_tags(&conn, t).unwrap(), Some(newest));
        let oldest_title: Option<String> = conn
            .query_row(
                "SELECT tags_json FROM tag_version WHERE track_id=?1
                 ORDER BY id ASC LIMIT 1",
                params![t.get()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(oldest_title.unwrap().contains("v5"), "删除后最旧应是 v5");
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn fingerprint_queue_is_background_ordered() {
        let (p, conn) = fixture("fp");
        // 造两个曲目
        for i in 0..2 {
            conn.execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
                params![format!("t{i}.flac"), format!("t{i}.flac")],
            )
            .unwrap();
        }
        let t1 = track(&conn);
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 't2.flac', 't2.flac')",
            [],
        )
        .unwrap();
        let t2 = TrackId(conn.last_insert_rowid());

        let pending = fp_pending(&conn, None, 10).unwrap();
        assert!(pending.contains(&t1.get()) && pending.contains(&t2.get()));

        mark_fingerprint(&conn, t1, Some("abc123"), "done").unwrap();
        let after = fp_pending(&conn, None, 10).unwrap();
        assert!(!after.contains(&t1.get()));
        assert!(after.contains(&t2.get()));
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn blob_is_deduped_compressed_and_gc_works() {
        let (p, conn) = fixture("blob");
        let data: Vec<u8> = b"cover-image-bytes".repeat(500);
        let h1 = store_blob(&conn, &data).unwrap();
        let h2 = store_blob(&conn, &data).unwrap();
        assert_eq!(h1, h2, "相同内容必须同一 hash");

        let n: i64 = conn
            .query_row("SELECT count(*) FROM blob", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "只存一份");
        let refs: i64 = conn
            .query_row(
                "SELECT ref_count FROM blob WHERE hash=?1",
                params![h1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(refs, 2);

        assert_eq!(load_blob(&conn, &h1).unwrap(), data, "解压后必须字节一致");

        release_blob(&conn, &h1).unwrap();
        release_blob(&conn, &h1).unwrap();
        assert_eq!(gc_blobs(&conn).unwrap(), 1);
        let left: i64 = conn
            .query_row("SELECT count(*) FROM blob", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn blame_finds_last_version_touching_each_field() {
        let (p, conn) = fixture("blame");
        let t = track(&conn);

        let mk = |title: &str, artist: Option<&str>| TagSet {
            title: Some(title.into()),
            artist: artist.map(str::to_string),
            album: Some("叶惠美".into()), // 始终不变
            ..Default::default()
        };

        let c1 = create_commit(&conn, None, "user", None).unwrap();
        save_version(&conn, t, c1, &mk("A", None)).unwrap();
        let v1 = history(&conn, t, 10).unwrap()[0].version_id;

        let c2 = create_commit(&conn, None, "user", None).unwrap();
        save_version(&conn, t, c2, &mk("B", None)).unwrap();
        let v2 = history(&conn, t, 10).unwrap()[0].version_id;

        let c3 = create_commit(&conn, None, "policy:2", None).unwrap();
        save_version(&conn, t, c3, &mk("B", Some("周杰伦"))).unwrap();
        let v3 = history(&conn, t, 10).unwrap()[0].version_id;

        let b: std::collections::BTreeMap<String, i64> =
            blame(&conn, t).unwrap().into_iter().collect();
        assert_eq!(b.get("title"), Some(&v2), "标题最后一次改动在 v2");
        assert_eq!(b.get("artist"), Some(&v3), "艺术家最后一次改动在 v3");
        assert_eq!(b.get("album"), Some(&v1), "从未变过的字段归属最早版本");
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    /// ADR-0001：标签级版本（snapshot=NULL）与文件级版本（非空）并存，
    /// 二者都走 append-only（I6/I8 不变）。
    #[test]
    fn save_version_with_snapshot_records_both_levels() {
        let (p, conn) = fixture("snapshot");
        let t = track(&conn);

        // 文件级（写文件成功）
        let c1 = create_commit(&conn, None, "user", None).unwrap();
        save_version_with_snapshot(&conn, t, c1, &tags("文件级"), Some("file")).unwrap();
        // 标签级（接受建议只写库）
        let c2 = create_commit(&conn, None, "user", None).unwrap();
        save_version_with_snapshot(&conn, t, c2, &tags("标签级"), None).unwrap();

        let snaps: Vec<Option<String>> = conn
            .prepare("SELECT snapshot FROM tag_version ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(snaps.len(), 2, "I6：每次写入恰好一条版本");
        assert_eq!(snaps[0].as_deref(), Some("file"), "写文件 = 文件级");
        assert!(snaps[1].is_none(), "只写库 = 标签级");
        // 标签级之后 current_tags 取的是最新版本
        assert_eq!(
            current_tags(&conn, t).unwrap().unwrap().title.as_deref(),
            Some("标签级")
        );
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    /// §21.1：一次批量 = 一个 commit，N 条 `tag_version` 挂在它下面。
    #[test]
    fn batch_versions_share_one_commit() {
        let (p, conn) = fixture("batch-versions");
        let t1 = track(&conn);
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'b.flac', 'b.flac')",
            [],
        )
        .unwrap();
        let t2 = TrackId(conn.last_insert_rowid());

        let c = create_commit(&conn, None, "scan", Some("fill-backfill")).unwrap();
        let items = vec![(t1, tags("A")), (t2, tags("B"))];
        let hashes = save_versions_with_snapshot(&conn, &items, c, None).unwrap();
        assert_eq!(hashes.len(), 2, "每首一条版本");

        let (n, distinct): (i64, i64) = conn
            .query_row(
                "SELECT count(*), count(DISTINCT commit_id) FROM tag_version",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(n, 2, "两条版本");
        assert_eq!(distinct, 1, "两条版本必须挂在同一个 commit 下");
        let commit_ids: Vec<i64> = conn
            .prepare("SELECT DISTINCT commit_id FROM tag_version")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(commit_ids, vec![c.get()]);
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    /// 「待写盘」位：置位/清除；没有 tag 行时也能置位（补空行）。
    #[test]
    fn pending_write_roundtrip_without_tag_row() {
        let (p, conn) = fixture("pending");
        let t = track(&conn);
        // 还没有任何 tag 行
        assert!(!pending_write(&conn, t).unwrap());
        set_pending_write(&conn, t, true).unwrap();
        assert!(pending_write(&conn, t).unwrap(), "无 tag 行也应能置待写盘");
        set_pending_write(&conn, t, false).unwrap();
        assert!(!pending_write(&conn, t).unwrap());
        drop(conn);
        let _ = std::fs::remove_file(p);
    }

    /// 从 tag 表行读标签真值：含扩展字段，upsert 不应被 pending_write 影响。
    #[test]
    fn current_tags_from_tag_row_reads_rich_fields() {
        let (p, conn) = fixture("tagrow");
        let t = track(&conn);
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, year, bpm, pending_write)
             VALUES (?1, '晴天', '周杰伦', 2003, 96, 1)",
            params![t.get()],
        )
        .unwrap();
        let got = current_tags_from_tag_row(&conn, t).unwrap().unwrap();
        assert_eq!(got.title.as_deref(), Some("晴天"));
        assert_eq!(got.year, Some(2003));
        assert_eq!(got.bpm, Some(96));
        // 置待写盘不影响读值
        assert!(pending_write(&conn, t).unwrap());
        drop(conn);
        let _ = std::fs::remove_file(p);
    }
}
