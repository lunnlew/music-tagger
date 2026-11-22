//! 编码体检（/api/encoding/scan）：只读扫标签，给出「可修/歧义/不可修」。
//!
//! 不写盘：真正修复走 /api/patches（确认后）。

use rusqlite::{Connection, params};

use mt_tagger::encoding::{EncDecision, detect_and_fix};

#[derive(Debug, Clone, serde::Serialize)]
pub struct EncRow {
    pub track_id: i64,
    pub path: String,
    pub field: String,
    pub current: String,
    pub proposed: Option<String>,
    pub status: String,
    pub candidates: Vec<String>,
}

fn classify(field: &str, cur: &str) -> Option<EncRow> {
    match detect_and_fix(cur) {
        EncDecision::Ok | EncDecision::NotRepairable => None,
        EncDecision::RepairTo(t) => Some(EncRow {
            track_id: 0,
            path: String::new(),
            field: field.into(),
            current: cur.into(),
            proposed: Some(t),
            status: "repair".into(),
            candidates: Vec::new(),
        }),
        EncDecision::Ambiguous(c) => Some(EncRow {
            track_id: 0,
            path: String::new(),
            field: field.into(),
            current: cur.into(),
            proposed: None,
            status: "ambiguous".into(),
            candidates: c
                .into_iter()
                .map(|x| format!("{}: {}", x.label, x.text))
                .collect(),
        }),
    }
}

pub struct ScanResult {
    pub rows: Vec<EncRow>,
    pub scanned: usize,
}

#[allow(clippy::type_complexity)]
pub fn scan(conn: &Connection, limit: i64) -> Result<ScanResult, rusqlite::Error> {
    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>)> = conn
        .prepare(
            "SELECT t.id, t.rel_path, g.title, g.artist, g.album
             FROM track t JOIN tag g ON g.track_id=t.id
             WHERE t.status='active' ORDER BY t.id LIMIT ?1",
        )?
        .query_map(params![limit.clamp(1, 5000)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;

    let scanned = rows.len();
    let mut out = Vec::new();
    for (id, path, title, artist, album) in rows {
        for (field, value) in [
            ("title", title.as_deref()),
            ("artist", artist.as_deref()),
            ("album", album.as_deref()),
        ] {
            if let Some(v) = value
                && let Some(mut row) = classify(field, v)
            {
                row.track_id = id;
                row.path = path.clone();
                out.push(row);
            }
        }
    }
    Ok(ScanResult { rows: out, scanned })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::TagSet;

    #[test]
    fn scans_only_flagged_fields() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-encscan");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1,'a','a.flac')",
            [],
        )
        .unwrap();
        let commit = mt_db::create_commit(&conn, Some(1), "test", Some("seed")).unwrap();
        // UTF-8 被当 Latin-1 读后的 mojibake（用字节构造，避免手写错）
        let mojibake: String = "晴天".as_bytes().iter().map(|b| *b as char).collect();
        let tags = TagSet {
            title: Some(mojibake),
            artist: Some("周杰伦".into()),
            ..Default::default()
        };
        mt_db::save_version(&conn, mt_core::TrackId(1), commit, &tags).unwrap();
        let res = scan(&conn, 100).unwrap();
        assert_eq!(res.scanned, 1);
        assert_eq!(res.rows.len(), 1, "只有 title 被标记");
        assert_eq!(res.rows[0].field, "title");
        assert_eq!(res.rows[0].status, "repair");
        let _ = std::fs::remove_dir_all(dir);
    }
}
