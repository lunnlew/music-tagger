//! 疑似重复（T39 后端部分）：按「标题 + 艺术家」归组，供去重页预演。
//!
//! 说明：真正的重复判定要等音频指纹后台任务（fp_pending）；这里给出
//! 元数据层面的候选组，UI 标「疑似」，删除永远走回收区。

use rusqlite::{Connection, params};

#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateGroup {
    pub title: String,
    pub artist: String,
    pub count: i64,
    pub total_bytes: i64,
    pub paths: Vec<String>,
    pub track_ids: Vec<i64>,
}

pub fn groups(conn: &Connection, limit: i64) -> Result<Vec<DuplicateGroup>, rusqlite::Error> {
    let sql = "
        SELECT t.title, COALESCE(t.artist,''), count(*) AS n, COALESCE(sum(tr.file_size),0) AS bytes
        FROM tag t JOIN track tr ON tr.id = t.track_id
        WHERE t.title IS NOT NULL AND t.title <> ''
        GROUP BY lower(t.title), lower(COALESCE(t.artist,''))
        HAVING n > 1
        ORDER BY n DESC, bytes DESC
        LIMIT ?1";
    let mut stmt = conn.prepare(sql)?;
    let rows: Vec<(String, String, i64, i64)> = stmt
        .query_map(params![limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (title, artist, count, total_bytes) in rows {
        let pairs: Vec<(i64, String)> = conn
            .prepare(
                "SELECT tr.id, tr.rel_path FROM tag t JOIN track tr ON tr.id=t.track_id
                 WHERE lower(t.title)=lower(?1) AND lower(COALESCE(t.artist,''))=lower(?2)
                 ORDER BY tr.id",
            )?
            .query_map(params![title, artist], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        let paths: Vec<String> = pairs.iter().map(|(_, p)| p.clone()).collect();
        let track_ids: Vec<i64> = pairs.iter().map(|(id, _)| *id).collect();
        out.push(DuplicateGroup {
            title,
            artist,
            count,
            total_bytes,
            paths,
            track_ids,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::TagSet;

    fn seed(conn: &Connection, rel: &str, title: &str, artist: &str) {
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
            params![rel, rel],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();
        let commit = mt_db::create_commit(conn, Some(1), "test", Some("seed")).unwrap();
        let tags = TagSet {
            title: Some(title.into()),
            artist: Some(artist.into()),
            ..Default::default()
        };
        mt_db::save_version(conn, mt_core::TrackId(tid), commit, &tags).unwrap();
    }

    #[test]
    fn groups_same_title_and_artist() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-dup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/m')",
            [],
        )
        .unwrap();
        seed(&conn, "a/晴天.flac", "晴天", "周杰伦");
        seed(&conn, "b/晴天.mp3", "晴天", "周杰伦");
        seed(&conn, "c/晴天 (Live).flac", "晴天 (Live)", "周杰伦");
        let g = groups(&conn, 20).unwrap();
        assert_eq!(g.len(), 1, "同标题同艺术家归一组");
        assert_eq!(g[0].count, 2);
        assert_eq!(g[0].paths.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }
}
