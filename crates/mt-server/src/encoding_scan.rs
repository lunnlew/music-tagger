//! 编码体检（/api/encoding/scan）：只读扫标签，给出「可修/歧义/不可修」。
//!
//! 不写盘：真正修复走 /api/patches（确认后）。

use rusqlite::{Connection, params};

use mt_tagger::encoding::{EncDecision, detect_with_evidence};

#[derive(Debug, Clone, serde::Serialize)]
pub struct EncRow {
    pub track_id: i64,
    pub path: String,
    pub field: String,
    pub current: String,
    pub proposed: Option<String>,
    pub status: String,
    /// 判定所依据的候选编码名（`GB18030` / `BIG5` / …）。
    ///
    /// 老字段集只有 `status`，于是界面「编码」列只能写「自动识别」这种状态字，
    /// 「置信度」列恒为「—」——用户看不到「凭什么建议这么改」（#906）。
    pub encoding: Option<String>,
    /// 最高分候选的质量分（[`mt_tagger::encoding::text_score`] 口径，0 分以上）。
    pub score: Option<f32>,
    /// 第一名与第二名的分差；只有一个候选时为空。
    pub margin: Option<f32>,
    pub candidates: Vec<String>,
}

fn classify(field: &str, cur: &str) -> Option<EncRow> {
    let verdict = detect_with_evidence(cur);
    let encoding = verdict.encoding.map(str::to_string);
    let score = verdict.score;
    let margin = verdict.margin;
    match verdict.decision {
        EncDecision::Ok | EncDecision::NotRepairable => None,
        EncDecision::RepairTo(t) => Some(EncRow {
            track_id: 0,
            path: String::new(),
            field: field.into(),
            current: cur.into(),
            proposed: Some(t),
            status: "repair".into(),
            encoding,
            score,
            margin,
            candidates: Vec::new(),
        }),
        EncDecision::Ambiguous(c) => Some(EncRow {
            track_id: 0,
            path: String::new(),
            field: field.into(),
            current: cur.into(),
            proposed: None,
            status: "ambiguous".into(),
            encoding,
            score,
            margin,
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
        // GBK 字节被当 Latin-1 读后的 mojibake（「晚风」→ U+00C7 U+00E7 U+00CC U+00EC）。
        // 不用 UTF-8 字节构造：那串解码出来仍是合法 UTF-8，赢家会是 UTF-8，
        // 钉不住「GBK 归 GB18030」这个真实场景（#906 第一次就踩在这里）。
        let mojibake = "Íí·ç";
        let tags = TagSet {
            title: Some(mojibake.into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        mt_db::save_version(&conn, mt_core::TrackId(1), commit, &tags).unwrap();
        let res = scan(&conn, 100).unwrap();
        assert_eq!(res.scanned, 1);
        assert_eq!(res.rows.len(), 1, "只有 title 被标记");
        assert_eq!(res.rows[0].field, "title");
        assert_eq!(res.rows[0].status, "repair");
        // #906：修复行必须带上「哪种编码、分数多少、领先多少」，
        // 否则界面那两列只能填状态字与「—」。
        assert_eq!(
            res.rows[0].encoding.as_deref(),
            Some("GB18030"),
            "GBK mojibake 的赢家编码必须报出来"
        );
        assert!(
            res.rows[0].score.unwrap_or(0.0) > 0.0,
            "修复行必须带分数，0 分不该判生灵"
        );
        assert!(
            res.rows[0]
                .margin
                .is_some_and(|m| m >= mt_tagger::encoding::AMBIGUITY_THRESHOLD),
            "判为可修就必须有超过歧义阈值的分差（第二个候选确实存在）"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
