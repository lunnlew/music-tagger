//! 重复文件（T39 / #491）：按「标题+艺术家」「内容指纹」「音频指纹」三种口径归组。
//!
//! 三档口径的可信度不同，界面必须分开说（#491 验收 1）：
//!
//! - `groups()`：**疑似重复**——标题 + 艺术家相同。纯元数据，翻唱/重录会混进来。
//! - `exact_groups()`：**确定重复**——内容指纹（`content`）或文件自带 AcoustID 完全相同。
//! - `acoustic_groups()`：**同一录音**——Chromaprint 汉明距离足够近，flac 与 320k mp3 也能认出来。
//!
//! 每个组都带 `members`（逐条路径 / 大小 / 格式）与 `suggested_keep_track_id`：
//! 用户要的不只是「这里有 2 个重复」，而是「留哪个、删哪个、差在哪」。
//! **删除永远走回收区**（`trash::delete_to_trash`），这里不提供任何直接删文件的路径。
//!
//! `ignored()` 存「标记为不重复」的组键：组键是**成员曲目 id 的有序集合**，
//! 因此同一组里新增一首副本会换键、重新出现——这正是想要的（新增重复要重新提醒）。

use rusqlite::{Connection, params};

/// 「标记为不重复」的组键存这里（preference 表）。
pub const IGNORE_KEY: &str = "duplicates.ignored";

/// 组内一条成员：路径、大小、格式都是「留哪个」的判断依据。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct DupMember {
    pub track_id: i64,
    pub rel_path: String,
    pub file_size: i64,
    pub title: String,
    pub artist: String,
    /// 从扩展名推的格式标签（`flac` / `mp3` / …），未知为空串。
    pub format: String,
    /// 无损格式：同为「同一录音」时优先保留（9.2 MB 的 mp3 与 38 MB 的 flac 不是等价取舍）。
    pub lossless: bool,
}

const LOSSLESS_FORMATS: &[&str] = &["flac", "wav", "aiff", "aif", "ape", "wv", "dsf", "dff"];

/// 从相对路径取小写扩展名；没有扩展名返回空串。
pub fn format_of(rel_path: &str) -> String {
    rel_path
        .rsplit_once('.')
        .map(|(_, ext)| ext.trim().to_ascii_lowercase())
        .filter(|ext| !ext.is_empty() && ext.len() <= 8 && !ext.contains('/'))
        .unwrap_or_default()
}

pub fn is_lossless(format: &str) -> bool {
    LOSSLESS_FORMATS.contains(&format)
}

/// 组键：`<kind>:<成员曲目 id 升序用逗号连接>`。
///
/// 用 id 集合而不是标题/指纹：曲目被删后同一组会换键重新出现（应当重新提醒），
/// 而「同一组内新增第 3 个副本」也会换键——两者都是我们要的行为。
pub fn group_key(kind: &str, track_ids: &[i64]) -> String {
    let mut ids = track_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let joined = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    format!("{kind}:{joined}")
}

/// 建议保留哪一条：无损优先 → 文件更大 → id 更小（纯函数，便于单测与解释）。
///
/// 「文件更大」在**同为无损/同为有损**时才有意义（同一录音的 320k 与 128k mp3）；
/// 跨档次时无损一定赢——这正是用户自己会做的取舍。
pub fn suggested_keep(members: &[DupMember]) -> Option<i64> {
    members
        .iter()
        .max_by(|a, b| {
            a.lossless
                .cmp(&b.lossless)
                .then(a.file_size.cmp(&b.file_size))
                // 越大越优，所以 id 要反过来比，让 id 小的胜出
                .then(b.track_id.cmp(&a.track_id))
        })
        .map(|m| m.track_id)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateGroup {
    /// 组键（`meta:`…），前端「标记为不重复」原样回传。
    pub key: String,
    pub title: String,
    pub artist: String,
    pub count: i64,
    pub total_bytes: i64,
    pub paths: Vec<String>,
    pub track_ids: Vec<i64>,
    pub members: Vec<DupMember>,
    pub suggested_keep_track_id: Option<i64>,
}

/// 疑似重复：标题 + 艺术家相同（元数据口径，界面必须标「疑似」）。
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
        let members = members_of_query(
            conn,
            "SELECT t.id, t.rel_path, t.file_size, COALESCE(g.title,''), COALESCE(g.artist,'')
             FROM tag g JOIN track t ON t.id = g.track_id
             WHERE lower(g.title)=lower(?1) AND lower(COALESCE(g.artist,''))=lower(?2)
             ORDER BY t.id",
            params![title, artist],
        )?;
        let track_ids: Vec<i64> = members.iter().map(|m| m.track_id).collect();
        out.push(DuplicateGroup {
            key: group_key("meta", &track_ids),
            title,
            artist,
            count,
            total_bytes,
            paths: members.iter().map(|m| m.rel_path.clone()).collect(),
            suggested_keep_track_id: suggested_keep(&members),
            track_ids,
            members,
        });
    }
    Ok(out)
}

/// 确定重复：指纹完全相同（内容指纹或文件自带 AcoustID）。
/// 与 `groups()` 的「标题+艺术家相同」不同，这里的判定不依赖元数据。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExactGroup {
    pub key: String,
    pub fp: String,
    pub kind: String,
    pub count: i64,
    pub total_bytes: i64,
    pub paths: Vec<String>,
    pub track_ids: Vec<i64>,
    /// 代表曲目的标题/艺术家，方便界面显示
    pub title: String,
    pub artist: String,
    pub members: Vec<DupMember>,
    pub suggested_keep_track_id: Option<i64>,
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
        let members = members_of_query(
            conn,
            "SELECT t.id, t.rel_path, t.file_size, COALESCE(g.title,''), COALESCE(g.artist,'')
             FROM fingerprint f
             JOIN track t ON t.id = f.track_id
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE f.fp = ?1
             ORDER BY t.id",
            params![fp],
        )?;
        let track_ids: Vec<i64> = members.iter().map(|m| m.track_id).collect();
        let first = members.first();
        out.push(ExactGroup {
            key: group_key("exact", &track_ids),
            fp,
            kind,
            count,
            total_bytes,
            paths: members.iter().map(|m| m.rel_path.clone()).collect(),
            title: first.map(|m| m.title.clone()).unwrap_or_default(),
            artist: first.map(|m| m.artist.clone()).unwrap_or_default(),
            suggested_keep_track_id: suggested_keep(&members),
            track_ids,
            members,
        });
    }
    Ok(out)
}

/// 用标准 Chromaprint 指纹做「同一录音」判定：汉明距离比例 < 0.35 视为同一首。
/// 这样 flac 与 320k mp3 也能被认出来（内容指纹做不到）。
pub fn acoustic_groups(conn: &Connection, limit: i64) -> Result<Vec<ExactGroup>, rusqlite::Error> {
    // 一行：曲目 id、相对路径、指纹、指纹类型、标题、艺术家、文件大小
    type AcousticRow = (
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
    );
    let rows: Vec<AcousticRow> = conn
        .prepare(
            "SELECT t.id, t.rel_path, f.fp, f.kind, g.title, g.artist, t.file_size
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
                r.get(6)?,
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
    let words: Vec<Vec<u32>> = rows
        .iter()
        .map(|(_, _, fp, _, _, _, _)| parse(fp))
        .collect();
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
        let members: Vec<DupMember> = idxs
            .iter()
            .map(|i| {
                let (track_id, rel_path, _, _, title, artist, file_size) = &rows[*i];
                let format = format_of(rel_path);
                DupMember {
                    track_id: *track_id,
                    rel_path: rel_path.clone(),
                    file_size: *file_size,
                    title: title.clone().unwrap_or_default(),
                    artist: artist.clone().unwrap_or_default(),
                    lossless: is_lossless(&format),
                    format,
                }
            })
            .collect();
        let track_ids: Vec<i64> = members.iter().map(|m| m.track_id).collect();
        out.push(ExactGroup {
            key: group_key("acoustic", &track_ids),
            fp: format!("cp:{}", rows[idxs[0]].0),
            kind: "chromaprint".to_string(),
            count: idxs.len() as i64,
            total_bytes: members.iter().map(|m| m.file_size).sum(),
            paths: members.iter().map(|m| m.rel_path.clone()).collect(),
            title: rows[idxs[0]].4.clone().unwrap_or_default(),
            artist: rows[idxs[0]].5.clone().unwrap_or_default(),
            suggested_keep_track_id: suggested_keep(&members),
            track_ids,
            members,
        });
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.count));
    out.truncate(limit as usize);
    Ok(out)
}

/// 把「成员查询」的样板收成一处：五列固定顺序 `(id, rel_path, file_size, title, artist)`。
fn members_of_query<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    p: P,
) -> Result<Vec<DupMember>, rusqlite::Error> {
    let mut stmt = conn.prepare(sql)?;
    let it = stmt.query_map(p, |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let rows = it.collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(track_id, rel_path, file_size, title, artist)| {
            let format = format_of(&rel_path);
            DupMember {
                track_id,
                rel_path,
                file_size,
                title,
                artist,
                lossless: is_lossless(&format),
                format,
            }
        })
        .collect())
}

/// 已标记为「不重复」的组键（读活配置，界面一改立即生效）。
pub fn ignored(conn: &Connection) -> Vec<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![IGNORE_KEY],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
    .unwrap_or_default()
}

/// 追加一批组键；已在表里的不重复写。返回本次新增条数。
///
/// 只追加不覆盖：用户对 A 组点「不重复」不该把 B 组的标记清掉。
pub fn ignore(conn: &Connection, keys: &[String]) -> rusqlite::Result<usize> {
    let mut cur = ignored(conn);
    let before = cur.len();
    for k in keys.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !cur.iter().any(|c| c == k) {
            cur.push(k.to_string());
        }
    }
    if cur.len() == before {
        return Ok(0);
    }
    let json = serde_json::to_string(&cur).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![IGNORE_KEY, json],
    )?;
    Ok(cur.len() - before)
}

/// 撤销「标记为不重复」：把这些组键从忽略列表里删掉，让它们重新回到列表。
///
/// 空 `keys` = 清空全部（界面「全部恢复」入口）。为什么允许清空：忽略标记只是
/// 「这次别提示我」的展示偏好，不碰任何文件与曲目；恢复全部最坏只是重复列表重新出现，
/// 完全可逆，不需要二次确认。
///
/// 返回本次真正删掉的条数：不存在的键不算（调用方据此区分「恢复了」与「本来就没标」）。
pub fn unignore(conn: &Connection, keys: &[String]) -> rusqlite::Result<usize> {
    let cur = ignored(conn);
    if cur.is_empty() {
        return Ok(0);
    }
    let before = cur.len();
    let next: Vec<String> = if keys.is_empty() {
        Vec::new()
    } else {
        cur.into_iter()
            .filter(|k| !keys.iter().any(|x| x.trim() == k))
            .collect()
    };
    let removed = before - next.len();
    if removed == 0 {
        return Ok(0);
    }
    if next.is_empty() {
        // 清空时删行而不是写 `[]`：偏好表里不留「空列表」这种半状态。
        conn.execute("DELETE FROM preference WHERE key=?1", params![IGNORE_KEY])?;
        return Ok(removed);
    }
    let json = serde_json::to_string(&next).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![IGNORE_KEY, json],
    )?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::TagSet;

    fn seed(conn: &Connection, rel: &str, title: &str, artist: &str) {
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path, file_size) VALUES (1, ?1, ?2, 100)",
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

    fn temp_db(name: &str) -> (std::path::PathBuf, Connection) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        (dir, conn)
    }

    #[test]
    fn groups_same_title_and_artist() {
        let (dir, conn) = temp_db("mt-dup");
        seed(&conn, "a/晴天.flac", "晴天", "周杰伦");
        seed(&conn, "b/晴天.mp3", "晴天", "周杰伦");
        seed(&conn, "c/晴天 (Live).flac", "晴天 (Live)", "周杰伦");
        let g = groups(&conn, 20).unwrap();
        assert_eq!(g.len(), 1, "同标题同艺术家归一组");
        assert_eq!(g[0].count, 2);
        assert_eq!(g[0].paths.len(), 2);
        assert_eq!(
            g[0].members.len(),
            2,
            "组内要有逐条成员（#491 的 A/B 对照）"
        );
        assert_eq!(g[0].members[0].format, "flac");
        assert!(g[0].members[0].lossless);
        assert!(g[0].key.starts_with("meta:"), "组键要能回传给 /ignore");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exact_groups_by_fingerprint() {
        let (dir, conn) = temp_db("mt-dup-exact");
        for (id, rel, fp, size) in [
            (1, "a.flac", "c:aaaaaaaaaaaaaaaa", 400),
            (2, "b.mp3", "c:aaaaaaaaaaaaaaaa", 100),
            (3, "c.flac", "c:bbbbbbbbbbbbbbbb", 400),
        ] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, ?3, 1, 0, 1)",
                params![id, rel, size],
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
        assert_eq!(
            g[0].suggested_keep_track_id,
            Some(1),
            "同为同一录音时保留无损那条（a.flac），不是体积更小的 mp3"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 建议保留必须**可解释**：无损优先，其次更大，最后 id 更小（稳定，不随查询顺序抖动）。
    #[test]
    fn suggested_keep_prefers_lossless_then_size_then_stable_id() {
        let m = |track_id, rel: &str, file_size| {
            let format = format_of(rel);
            DupMember {
                track_id,
                rel_path: rel.to_string(),
                file_size,
                title: String::new(),
                artist: String::new(),
                lossless: is_lossless(&format),
                format,
            }
        };
        // 无损 > 有损：即使 mp3 更大
        assert_eq!(
            suggested_keep(&[m(1, "a.mp3", 9_000), m(2, "b.flac", 3_000)]),
            Some(2)
        );
        // 同为有损：大的赢
        assert_eq!(
            suggested_keep(&[m(1, "a.mp3", 3_000), m(2, "b.mp3", 9_000)]),
            Some(2)
        );
        // 完全同档：id 小的赢（稳定）
        assert_eq!(
            suggested_keep(&[m(7, "a.flac", 5_000), m(3, "b.flac", 5_000)]),
            Some(3)
        );
        assert_eq!(suggested_keep(&[]), None);
    }

    #[test]
    fn format_and_lossless_come_from_extension() {
        assert_eq!(format_of("周杰伦/叶惠美/01.FLAC"), "flac");
        assert_eq!(format_of("a/b.mp3"), "mp3");
        assert_eq!(format_of("no-extension"), "");
        assert_eq!(format_of("weird."), "");
        assert!(is_lossless("flac") && is_lossless("ape"));
        assert!(!is_lossless("mp3") && !is_lossless(""));
    }

    #[test]
    fn ignored_keys_roundtrip_and_append_only() {
        let (dir, conn) = temp_db("mt-dup-ignore");
        assert_eq!(ignored(&conn), Vec::<String>::new(), "默认没有忽略项");
        assert_eq!(
            ignore(&conn, &["exact:1,2".to_string()]).unwrap(),
            1,
            "首次标记应新增 1 条"
        );
        assert_eq!(ignored(&conn), vec!["exact:1,2".to_string()]);
        assert_eq!(
            ignore(&conn, &["exact:1,2".to_string()]).unwrap(),
            0,
            "重复标记不重复计数"
        );
        assert_eq!(
            ignore(&conn, &[" acoustic:3,4 ".to_string(), "  ".to_string()]).unwrap(),
            1,
            "追加新键、忽略空串，且不覆盖已有标记"
        );
        let list = ignored(&conn);
        assert_eq!(list.len(), 2);
        assert!(list.contains(&"exact:1,2".to_string()));
        assert!(
            list.contains(&"acoustic:3,4".to_string()),
            "应存去空格后的键"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #571 第 6 条：`ignore` 只追加不撤销会让偏好键无界增长，用户也没有回头路。
    /// `unignore` 必须**只删点名的键**，并支持「全部恢复」（空 keys）。
    #[test]
    fn unignore_removes_only_named_keys_and_can_clear_all() {
        let (dir, conn) = temp_db("mt-dup-unignore");
        assert_eq!(
            unignore(&conn, &["exact:1,2".to_string()]).unwrap(),
            0,
            "没有标记时撤销是空操作，不得写任何偏好行"
        );

        ignore(
            &conn,
            &[
                "exact:1,2".to_string(),
                "acoustic:3,4".to_string(),
                "meta:5,6".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(ignored(&conn).len(), 3);

        assert_eq!(
            unignore(&conn, &["acoustic:3,4".to_string()]).unwrap(),
            1,
            "只删点名的键"
        );
        assert_eq!(
            ignored(&conn),
            vec!["exact:1,2".to_string(), "meta:5,6".to_string()],
            "其它标记必须原样保留（不能整表覆盖）"
        );
        assert_eq!(
            unignore(&conn, &["not-there".to_string()]).unwrap(),
            0,
            "不存在的键不算删除"
        );

        assert_eq!(
            unignore(&conn, &[]).unwrap(),
            2,
            "空 keys = 全部恢复（界面「全部恢复」入口）"
        );
        assert_eq!(ignored(&conn), Vec::<String>::new(), "清空后一条不剩");
        // 清空写的是删行：偏好表里不留 `[]` 这种半状态，界面读到的就是「没标过」。
        let row: i64 = conn
            .query_row(
                "SELECT count(*) FROM preference WHERE key=?1",
                params![IGNORE_KEY],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(row, 0, "全部恢复后不留空列表行");
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 组键对成员顺序不敏感：同一个组无论查询顺序如何都得到同一个键，
    /// 否则「标记为不重复」会在下一次查询后失效。
    #[test]
    fn group_key_is_order_insensitive_and_dedups() {
        assert_eq!(group_key("exact", &[2, 1, 2]), "exact:1,2");
        assert_eq!(group_key("exact", &[1, 2]), group_key("exact", &[2, 1]));
        assert_ne!(group_key("exact", &[1, 2]), group_key("acoustic", &[1, 2]));
    }
}
