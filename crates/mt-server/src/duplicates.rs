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

/// 确定重复：指纹完全相同（内容指纹或文件自带 AcoustID）。
/// 与 `groups()` 的「标题+艺术家相同」不同，这里的判定不依赖元数据。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExactGroup {
    pub fp: String,
    pub kind: String,
    pub count: i64,
    pub total_bytes: i64,
    pub paths: Vec<String>,
    pub track_ids: Vec<i64>,
    /// 代表曲目的标题/艺术家，方便界面显示
    pub title: String,
    pub artist: String,
}

pub fn exact_groups(conn: &Connection, limit: i64) -> Result<Vec<ExactGroup>, rusqlite::Error> {
    let heads: Vec<(String, String, i64, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT f.fp, f.kind, count(*) AS n, COALESCE(sum(t.file_size), 0) AS bytes
             FROM fingerprint f JOIN track t ON t.id = f.track_id
             WHERE f.fp <> '' AND f.kind IN ('content', 'acoustid')
             GROUP BY f.fp
             HAVING n > 1
             ORDER BY n DESC, bytes DESC
             LIMIT ?1",
        )?;
        let it = stmt.query_map(params![limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        it.collect::<Result<_, _>>()?
    };

    let mut out = Vec::new();
    for (fp, kind, count, total_bytes) in heads {
        let rows: Vec<(i64, String, Option<String>, Option<String>)> = conn
            .prepare(
                "SELECT t.id, t.rel_path, g.title, g.artist
                 FROM fingerprint f
                 JOIN track t ON t.id = f.track_id
                 LEFT JOIN tag g ON g.track_id = t.id
                 WHERE f.fp = ?1
                 ORDER BY t.id",
            )?
            .query_map(params![fp], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        let paths = rows.iter().map(|(_, p, _, _)| p.clone()).collect();
        let track_ids = rows.iter().map(|(id, _, _, _)| *id).collect();
        let first = rows.first();
        out.push(ExactGroup {
            fp,
            kind,
            count,
            total_bytes,
            paths,
            track_ids,
            title: first.and_then(|(_, _, t, _)| t.clone()).unwrap_or_default(),
            artist: first.and_then(|(_, _, _, a)| a.clone()).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// 用标准 Chromaprint 指纹做「同一录音」判定：汉明距离比例 < 0.35 视为同一首。
/// 这样 flac 与 320k mp3 也能被认出来（内容指纹做不到）。
pub fn acoustic_groups(conn: &Connection, limit: i64) -> Result<Vec<ExactGroup>, rusqlite::Error> {
    // 一行：曲目 id、相对路径、指纹、指纹类型、标题、艺术家
    type AcousticRow = (i64, String, String, String, Option<String>, Option<String>);
    let rows: Vec<AcousticRow> = conn
        .prepare(
            "SELECT t.id, t.rel_path, f.fp, f.kind, g.title, g.artist
             FROM fingerprint f
             JOIN track t ON t.id = f.track_id
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE f.kind = 'chromaprint'
             ORDER BY t.id
             LIMIT 2000",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;

    let parse = |s: &str| -> Vec<u32> { s.split(',').filter_map(|x| x.parse().ok()).collect() };

    // 并查集：两两比对（最多 2000 首，够用且不拖慢接口）
    let n = rows.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut Vec<usize>, x: usize) -> usize {
        if p[x] != x {
            let r = find(p, p[x]);
            p[x] = r;
        }
        p[x]
    }
    let words: Vec<Vec<u32>> = rows.iter().map(|(_, _, fp, _, _, _)| parse(fp)).collect();
    for i in 0..n {
        for j in (i + 1)..n {
            let m = words[i].len().min(words[j].len());
            if m < 20 {
                continue;
            }
            let bits: u32 = words[i]
                .iter()
                .zip(words[j].iter())
                .map(|(a, b)| (a ^ b).count_ones())
                .sum();
            let ratio = bits as f32 / (m as f32 * 32.0);
            if ratio < 0.35 {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[a] = b;
                }
            }
        }
    }

    use std::collections::HashMap;
    let mut buckets: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        buckets.entry(r).or_default().push(i);
    }

    let mut out = Vec::new();
    for (_, idxs) in buckets {
        if idxs.len() < 2 {
            continue;
        }
        let bytes: i64 = idxs
            .iter()
            .filter_map(|i| {
                conn.query_row(
                    "SELECT file_size FROM track WHERE id = ?1",
                    params![rows[*i].0],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
            })
            .sum();
        out.push(ExactGroup {
            fp: format!("cp:{}", rows[idxs[0]].0),
            kind: "chromaprint".to_string(),
            count: idxs.len() as i64,
            total_bytes: bytes,
            paths: idxs.iter().map(|i| rows[*i].1.clone()).collect(),
            track_ids: idxs.iter().map(|i| rows[*i].0).collect(),
            title: rows[idxs[0]].4.clone().unwrap_or_default(),
            artist: rows[idxs[0]].5.clone().unwrap_or_default(),
        });
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.count));
    out.truncate(limit as usize);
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

    #[test]
    fn exact_groups_by_fingerprint() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-dup-exact");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for (id, rel, fp) in [
            (1, "a.flac", "c:aaaaaaaaaaaaaaaa"),
            (2, "b.flac", "c:aaaaaaaaaaaaaaaa"),
            (3, "c.flac", "c:bbbbbbbbbbbbbbbb"),
        ] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 100, 1, 0, 1)",
                params![id, rel],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'content', ?2)",
                params![id, fp],
            )
            .unwrap();
        }
        let g = exact_groups(&conn, 10).unwrap();
        assert_eq!(g.len(), 1, "只有 a/b 指纹相同");
        assert_eq!(g[0].count, 2);
        assert_eq!(g[0].track_ids, vec![1, 2]);
        assert_eq!(g[0].kind, "content");
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
}
