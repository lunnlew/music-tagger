//! 影子结论汇总（#795 裁决 C：复核页显示一行「会改 X 条」）。
//!
//! 数据来源：批量刮削时 `album_shadow::compare_groups` 把每组的影子报告贴进
//! 提案 payload 的 `album_shadow` 键（`routes/scrape.rs::annotate_album_shadow`），
//! 组内每一首带的是同一份副本。所以「对一个真实库跑影子汇总」= 扫这个库的
//! 提案 payload，按 `(album, album_artist)` 去重。**不联网、不重算对齐**：
//! 源曲目表只在刮削那一刻存在，事后拿不到（见 #795 的讨论）。
//!
//! 口径与 `mt-eval shadow` 对齐的部分：`groups` / `tracks` / `changed` / `moved` /
//! `unmatched`。**`legacy_errors` 只能是 `null`** —— 它要「期望值」才知道哪些条
//! 现在是错的，真实库给不出，只有录制夹具才有。
//!
//! 严格只读：本模块只 SELECT；唯一的写入是 data dir 下的报告文件（由调用方给出目录）。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

/// 报告 schema 版本；字段变更时递增。
pub const SCHEMA: &str = "mt-server/shadow-report/v1";

/// 只保留最近这么多份带时间戳的报告（`latest.json` 不计入）。
pub const KEEP_REPORTS: usize = 10;

/// 一组（一张专辑）的影子汇总。字段名与 `album_shadow::Report` 同名同义。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Group {
    pub album: String,
    pub album_artist: String,
    pub tracks: usize,
    pub paired: usize,
    pub moved: usize,
    pub unmatched: usize,
    pub changed: usize,
}

/// 一个库的影子汇总报告（落盘内容与 HTTP 响应是同一份）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    pub schema: String,
    pub library_id: i64,
    /// Unix 秒。报告按它命名，界面按它显示「多久以前」。
    pub generated_at: i64,
    pub groups: usize,
    pub tracks: usize,
    pub changed: usize,
    pub moved: usize,
    pub unmatched: usize,
    /// 现行错误数：**真实库给不出**（没有期望值），恒为 `null`。
    /// 保留这个键是为了让消费方不必区分「没有这个字段」与「有但未知」。
    pub legacy_errors: Option<usize>,
    /// 逐组结果，按 `(album, album_artist)` 升序。
    pub items: Vec<Group>,
}

impl Report {
    /// 汇总一组 `album_shadow` 报告的值。
    ///
    /// 同一组可能出现多份副本（组内每首一份）：**取第一份**即可，副本内容相同。
    /// 解析不了的 payload / 缺字段的项一律跳过，不报错 —— 老提案形状不齐是常态，
    /// 汇总报告不该因为一条坏数据整份失败。
    pub fn from_payloads<'a>(
        library_id: i64,
        generated_at: i64,
        payloads: impl Iterator<Item = &'a str>,
    ) -> Self {
        let mut seen: std::collections::BTreeMap<(String, String), Group> =
            std::collections::BTreeMap::new();
        for payload in payloads {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
                continue;
            };
            let Some(shadow) = value.get("album_shadow").filter(|v| v.is_object()) else {
                continue;
            };
            let text = |key: &str| {
                shadow
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let count = |key: &str| shadow.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let group = Group {
                album: text("album"),
                album_artist: text("album_artist"),
                tracks: count("tracks"),
                paired: count("paired"),
                moved: count("moved"),
                unmatched: count("unmatched"),
                changed: count("changed"),
            };
            // 空 album 也算一组（平铺库/缺专辑名的分组就是这样写进 payload 的），
            // 但只有真带报告字段的项才进来 —— 上面已经用 `is_object` 挡过。
            seen.entry((group.album.clone(), group.album_artist.clone()))
                .or_insert(group);
        }
        let items: Vec<Group> = seen.into_values().collect();
        Self {
            schema: SCHEMA.to_string(),
            library_id,
            generated_at,
            groups: items.len(),
            tracks: items.iter().map(|g| g.tracks).sum(),
            changed: items.iter().map(|g| g.changed).sum(),
            moved: items.iter().map(|g| g.moved).sum(),
            unmatched: items.iter().map(|g| g.unmatched).sum(),
            legacy_errors: None,
            items,
        }
    }
}

/// 扫一个库的提案 payload，汇总成报告。**只读**（只有一条 SELECT）。
pub fn collect(conn: &Connection, library_id: i64, generated_at: i64) -> rusqlite::Result<Report> {
    let mut stmt = conn.prepare(
        // `json_valid` 先挡一道：老/坏 payload（不是合法 JSON）会让 `json_extract` 直接抛
        // SQLite 错误，整份报告变成 500 —— 与「坏数据跳过」的契约不符（验证会话 R1 实测）。
        "SELECT sp.payload FROM scrape_proposal sp \
         JOIN track t ON t.id = sp.track_id \
         WHERE t.library_id = ?1 \
           AND json_valid(sp.payload) \
           AND json_extract(sp.payload, '$.album_shadow') IS NOT NULL",
    )?;
    let rows = stmt.query_map(params![library_id], |r| r.get::<_, String>(0))?;
    let mut payloads = Vec::new();
    for row in rows {
        payloads.push(row?);
    }
    Ok(Report::from_payloads(
        library_id,
        generated_at,
        payloads.iter().map(String::as_str),
    ))
}

/// 当前 Unix 秒（报告时间戳与文件名都用它）。
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 把报告写进 `<data_dir>/shadow/`：`<unix秒>.json` + `latest.json`，并裁剪旧文件。
///
/// 写入失败不影响汇总结果本身（调用方只记日志），所以返回 `io::Result` 由调用方决定。
pub fn write_report(dir: &Path, report: &Report) -> std::io::Result<PathBuf> {
    let dir = dir.join("shadow");
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(report)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let path = dir.join(format!("{}.json", report.generated_at));
    std::fs::write(&path, &json)?;
    std::fs::write(dir.join("latest.json"), &json)?;
    prune(&dir, KEEP_REPORTS)?;
    Ok(path)
}

/// 只留最近 `keep` 份 `<数字>.json`；`latest.json` 与不认识的文件一律不动。
fn prune(dir: &Path, keep: usize) -> std::io::Result<()> {
    let mut stamps: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()) {
            stamps.push(name);
        }
    }
    stamps.sort();
    // 按名字升序 = 按时间升序；多出来的最老的先删。
    let excess = stamps.len().saturating_sub(keep);
    for name in stamps.into_iter().take(excess) {
        std::fs::remove_file(dir.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(album: &str, artist: &str, tracks: usize, moved: usize, unmatched: usize) -> String {
        serde_json::json!({
            "ok": true,
            "proposals": [],
            "album_shadow": {
                "album": album,
                "album_artist": artist,
                "tracks": tracks,
                "paired": tracks - moved - unmatched,
                "moved": moved,
                "unmatched": unmatched,
                "changed": moved + unmatched,
                "samples": [],
            }
        })
        .to_string()
    }

    /// 组内每首都带一份副本：去重后只算一组，合计不重复。
    #[test]
    fn copies_of_the_same_group_are_counted_once() {
        let rows = [
            payload("晨雾岭", "陆云舟", 4, 2, 1),
            payload("晨雾岭", "陆云舟", 4, 2, 1),
            payload("晨雾岭", "陆云舟", 4, 2, 1),
            payload("春街雨", "陆云舟", 2, 0, 1),
        ];
        let report = Report::from_payloads(7, 100, rows.iter().map(String::as_str));
        assert_eq!(report.library_id, 7);
        assert_eq!(report.groups, 2, "同一组的副本不能重复计：{report:?}");
        assert_eq!(report.tracks, 6, "4 + 2");
        assert_eq!(report.changed, 4, "(2+1) + (0+1)");
        assert_eq!(report.moved, 2);
        assert_eq!(report.unmatched, 2);
        assert_eq!(report.legacy_errors, None, "真实库没有期望值");
        let albums: Vec<&str> = report.items.iter().map(|g| g.album.as_str()).collect();
        assert_eq!(albums, vec!["春街雨", "晨雾岭"], "按专辑名升序");
    }

    /// 坏 payload / 没有 `album_shadow` 的项跳过，不影响其它组。
    #[test]
    fn malformed_and_unrelated_payloads_are_skipped() {
        let rows = [
            "not json".to_string(),
            serde_json::json!({"ok": true, "proposals": []}).to_string(),
            serde_json::json!({"album_shadow": 3}).to_string(),
            payload("A", "B", 1, 1, 0),
        ];
        let report = Report::from_payloads(1, 1, rows.iter().map(String::as_str));
        assert_eq!(report.groups, 1);
        assert_eq!(report.changed, 1);
    }

    /// 落盘 + 保留策略：`latest.json` 恒在，带时间戳的只留最近 `KEEP_REPORTS` 份。
    #[test]
    fn write_report_keeps_latest_and_prunes_old_timestamped_files() {
        let dir = std::env::temp_dir().join(format!("mt-shadow-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shadow")).unwrap();
        // 先放 12 份「旧」报告，写一份新的应把最老的裁掉。
        for ts in 1..=12 {
            std::fs::write(dir.join("shadow").join(format!("{ts}.json")), "{}").unwrap();
        }
        let report = Report::from_payloads(1, 99, std::iter::empty());
        let path = write_report(&dir, &report).unwrap();
        assert!(path.ends_with("shadow\\99.json") || path.ends_with("shadow/99.json"));
        let latest = std::fs::read_to_string(dir.join("shadow").join("latest.json")).unwrap();
        assert!(
            latest.contains(SCHEMA),
            "latest.json 就是这份报告：{latest}"
        );
        let stamped: Vec<String> = std::fs::read_dir(dir.join("shadow"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "latest.json")
            .collect();
        assert_eq!(
            stamped.len(),
            KEEP_REPORTS,
            "带时间戳的报告应裁剪到 {KEEP_REPORTS} 份，实际 {stamped:?}"
        );
        assert!(!stamped.contains(&"1.json".to_string()), "最老的先删");
        assert!(stamped.contains(&"99.json".to_string()), "新写的必须留下");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
