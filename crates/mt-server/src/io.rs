//! 导入导出（T46）：CSV（防公式注入）/ JSON / M3U8 / .mtlib 导出，
//! CSV 导入按 path_key/字段匹配生成计划（预演 → 仅填空应用）。
//!
//! 安全铁律：
//! - CSV 导出值若以 = + - @ 开头，前缀 `'`（Excel/Sheets 公式注入防护）；
//! - CSV 写 UTF-8 with BOM（Excel 打开不乱码）；
//! - 导入默认「仅填空」，覆盖必须显式确认（复用 ConfirmedPatch 语义，见 lib.rs 调用方）。

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Json,
    M3u8,
    Mtlib,
}

pub const CSV_FIELDS: &[&str] = &[
    "path",
    "title",
    "artist",
    "album",
    "album_artist",
    "track",
    "disc",
    "year",
    "genre",
    "duration_ms",
];

/// Excel 公式注入防护：危险前缀加单引号。
pub fn csv_esc(s: &str) -> String {
    if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_string()
    }
}

pub fn csv_line(row: &[String]) -> String {
    row.iter()
        .map(|v| {
            let v = csv_esc(v).replace('"', "\"\"");
            if v.contains([',', '"', '\n']) {
                format!("\"{v}\"")
            } else {
                v
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn track_row(conn: &Connection) -> rusqlite::Result<Vec<Vec<String>>> {
    // #898：tag 表还有 17 个标签列（作曲/作词/厂牌/语言…），以前只取前 12 列，
    // 于是「JSON 备份无损」这个界面承诺是假的 —— 导出再导入会静默丢字段。
    // 新列一律**追加在末尾**（12..=28），不动已有列位号（#884 同一做法）。
    // 歌词（tag.lyrics）除外：单字段可达 KB 级，全库拼进内存会顶爆导出路径，
    // 这一点写进了 #898 正文，不是漏。
    let mut stmt = conn.prepare(
        "SELECT t.rel_path, g.title, g.artist, g.album, g.album_artist,
                g.track_no, g.disc_no, g.year, g.genre,
                t.duration_sec, g.isrc, g.mbid,
                g.composer, g.lyricist, g.comment, g.label, g.catalog_no, g.barcode,
                g.language, g.script, g.media, g.bpm, g.initial_key,
                g.disc_total, g.track_total, g.release_date, g.release_country,
                g.genres_json, g.external_ids_json
         FROM track t LEFT JOIN tag g ON g.track_id = t.id
         ORDER BY g.artist, g.album, g.track_no, t.id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            let p: String = r.get(0)?;
            let title: Option<String> = r.get(1)?;
            let artist: Option<String> = r.get(2)?;
            let album: Option<String> = r.get(3)?;
            let album_artist: Option<String> = r.get(4)?;
            let track_no: Option<i32> = r.get(5)?;
            let disc_no: Option<i32> = r.get(6)?;
            let year: Option<i32> = r.get(7)?;
            let genre: Option<String> = r.get(8)?;
            let duration_sec: i64 = r.get(9)?;
            let isrc: Option<String> = r.get(10)?;
            let mbid: Option<String> = r.get(11)?;
            // #898 追加的 17 列（顺序与 SELECT 尾部一一对应）
            let composer: Option<String> = r.get(12)?;
            let lyricist: Option<String> = r.get(13)?;
            let comment: Option<String> = r.get(14)?;
            let label: Option<String> = r.get(15)?;
            let catalog_no: Option<String> = r.get(16)?;
            let barcode: Option<String> = r.get(17)?;
            let language: Option<String> = r.get(18)?;
            let script: Option<String> = r.get(19)?;
            let media: Option<String> = r.get(20)?;
            let bpm: Option<i64> = r.get(21)?;
            let initial_key: Option<String> = r.get(22)?;
            let disc_total: Option<i64> = r.get(23)?;
            let track_total: Option<i64> = r.get(24)?;
            let release_date: Option<String> = r.get(25)?;
            let release_country: Option<String> = r.get(26)?;
            let genres_json: Option<String> = r.get(27)?;
            let external_ids_json: Option<String> = r.get(28)?;
            Ok(vec![
                p,
                title.unwrap_or_default(),
                artist.unwrap_or_default(),
                album.unwrap_or_default(),
                album_artist.unwrap_or_default(),
                track_no.map(|v| v.to_string()).unwrap_or_default(),
                disc_no.map(|v| v.to_string()).unwrap_or_default(),
                year.map(|v| v.to_string()).unwrap_or_default(),
                genre.unwrap_or_default(),
                (duration_sec * 1000).to_string(),
                isrc.unwrap_or_default(),
                mbid.unwrap_or_default(),
                composer.unwrap_or_default(),
                lyricist.unwrap_or_default(),
                comment.unwrap_or_default(),
                label.unwrap_or_default(),
                catalog_no.unwrap_or_default(),
                barcode.unwrap_or_default(),
                language.unwrap_or_default(),
                script.unwrap_or_default(),
                media.unwrap_or_default(),
                bpm.map(|v| v.to_string()).unwrap_or_default(),
                initial_key.unwrap_or_default(),
                disc_total.map(|v| v.to_string()).unwrap_or_default(),
                track_total.map(|v| v.to_string()).unwrap_or_default(),
                release_date.unwrap_or_default(),
                release_country.unwrap_or_default(),
                genres_json.unwrap_or_default(),
                external_ids_json.unwrap_or_default(),
            ])
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// #901：把「用户勾选的导出列」归一成真正要写进 CSV 的那一列。
///
/// 规则（写进 #901 正文）：
/// - 缺省 / 空数组 ⇒ 全部列（老调用方不受影响，导出结果与以前逐字节一致）；
/// - 每项必须是 `CSV_FIELDS` 里的键，否则 `Err(<未知键>)`，由路由层转 400；
/// - **输出顺序按 `CSV_FIELDS` 归一**，不按请求顺序 —— 勾选顺序不该改变列序；
///   同一列勾两次也只出现一次（按 `CSV_FIELDS` 过滤一次就自然去重）。
pub fn resolve_csv_fields(requested: &[String]) -> Result<Vec<&'static str>, String> {
    if requested.is_empty() {
        return Ok(CSV_FIELDS.to_vec());
    }
    if let Some(bad) = requested.iter().find(|f| !CSV_FIELDS.contains(&f.as_str())) {
        return Err(bad.clone());
    }
    Ok(CSV_FIELDS
        .iter()
        .copied()
        .filter(|f| requested.iter().any(|r| r == f))
        .collect())
}

/// BOM + 列头 + 数据行（只导出选定字段）。
pub fn export_csv(conn: &Connection, fields: &[&str]) -> rusqlite::Result<String> {
    let rows = track_row(conn)?;
    let mut out = String::from("\u{feff}");
    out.push_str(&csv_line(
        &fields.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    ));
    out.push('\n');
    let idx: Vec<usize> = fields
        .iter()
        .map(|f| CSV_FIELDS.iter().position(|c| c == f).unwrap_or(0))
        .collect();
    for r in &rows {
        let line: Vec<String> = idx
            .iter()
            .map(|&i| r.get(i).cloned().unwrap_or_default())
            .collect();
        out.push_str(&csv_line(&line));
        out.push('\n');
    }
    Ok(out)
}

#[derive(Serialize)]
struct JsonTrack {
    path: String,
    title: String,
    artist: String,
    album: String,
    album_artist: String,
    track_no: String,
    disc_no: String,
    year: String,
    genre: String,
    duration_ms: String,
    isrc: String,
    mbid: String,
    // #898：tag 表里剩下 17 个标签列，JSON 备份必须带上，否则「无损」是假的。
    // 两个 JSON 串列（genres_json / external_ids_json）按原样字符串输出，不二次解析。
    composer: String,
    lyricist: String,
    comment: String,
    label: String,
    catalog_no: String,
    barcode: String,
    language: String,
    script: String,
    media: String,
    bpm: String,
    initial_key: String,
    disc_total: String,
    track_total: String,
    release_date: String,
    release_country: String,
    genres_json: String,
    external_ids_json: String,
}

pub fn export_json(conn: &Connection) -> anyhow::Result<String> {
    let rows = track_row(conn)?;
    let list: Vec<JsonTrack> = rows
        .into_iter()
        .map(|r| JsonTrack {
            path: r[0].clone(),
            title: r[1].clone(),
            artist: r[2].clone(),
            album: r[3].clone(),
            album_artist: r[4].clone(),
            track_no: r[5].clone(),
            disc_no: r[6].clone(),
            year: r[7].clone(),
            genre: r[8].clone(),
            duration_ms: r[9].clone(),
            isrc: r[10].clone(),
            mbid: r[11].clone(),
            composer: r[12].clone(),
            lyricist: r[13].clone(),
            comment: r[14].clone(),
            label: r[15].clone(),
            catalog_no: r[16].clone(),
            barcode: r[17].clone(),
            language: r[18].clone(),
            script: r[19].clone(),
            media: r[20].clone(),
            bpm: r[21].clone(),
            initial_key: r[22].clone(),
            disc_total: r[23].clone(),
            track_total: r[24].clone(),
            release_date: r[25].clone(),
            release_country: r[26].clone(),
            genres_json: r[27].clone(),
            external_ids_json: r[28].clone(),
        })
        .collect();
    Ok(serde_json::to_string_pretty(&list)?)
}

/// M3U8：只含路径与顺序。
pub fn export_m3u(conn: &Connection) -> rusqlite::Result<String> {
    let mut out = String::from("#EXTM3U\n");
    let mut stmt = conn.prepare("SELECT rel_path FROM track ORDER BY id")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for p in rows {
        out.push_str(&p?);
        out.push('\n');
    }
    Ok(out)
}

/// .mtlib：库级打包（策略 + 根 + 歌单骨架），无损 JSON 容器。
pub fn export_mtlib(conn: &Connection) -> anyhow::Result<String> {
    let libs: Vec<(i64, String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT l.id, l.name, l.base_dir, COALESCE((SELECT value FROM preference WHERE key='lib_level_'||l.id), ''), COALESCE((SELECT value FROM preference WHERE key='lib_excludes_'||l.id), '[]') FROM library l ORDER BY l.id"
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    #[derive(Serialize)]
    struct Lib {
        id: i64,
        name: String,
        base_dir: String,
        roots: Vec<String>,
        level: String,
        excludes: Vec<String>,
    }
    let libs: Vec<Lib> = libs
        .into_iter()
        .map(|(id, name, base_dir, level, excludes)| Lib {
            id,
            name,
            roots: vec![base_dir.clone()],
            base_dir,
            level,
            excludes: serde_json::from_str(&excludes).unwrap_or_default(),
        })
        .collect();
    #[derive(Serialize)]
    struct Bundle {
        version: u32,
        app: &'static str,
        libraries: Vec<Lib>,
    }
    Ok(serde_json::to_string_pretty(&Bundle {
        version: 1,
        app: "music-tagger",
        libraries: libs,
    })?)
}

// ---------------- 导入 ----------------

#[derive(Debug, Deserialize)]
pub struct CsvImportReq {
    /// 原始 CSV 文本（UTF-8，BOM 可带可不带）
    pub content: String,
    /// CSV 列名 → 目标字段（如 {"name":"title","artist":"artist"}）；"__skip" 表示不导入
    pub column_map: std::collections::HashMap<String, String>,
    /// 冲突策略：skip | fill（仅填空）| overwrite
    #[serde(default = "default_conflict")]
    pub conflict: String,
    /// 根重映射：CSV 里的根 → 本地根（换盘符/换机用）
    pub root_remap: Option<(String, String)>,
}

fn default_conflict() -> String {
    "fill".to_string()
}

#[derive(Debug, Serialize)]
pub struct ImportRowPlan {
    pub csv_path: String,
    pub local_path: Option<String>,
    pub matched: String, // exact | remap | fields | none
    pub action: String,  // update | create | skip-conflict | skip-no-fields
    pub fields: Vec<String>,
    /// 命中到的曲目 id（apply 用）
    pub track_id: Option<i64>,
    /// CSV 里映射到字段的实际值
    pub values: std::collections::HashMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct ImportPlan {
    pub rows: Vec<ImportRowPlan>,
    pub update: i64,
    pub create: i64,
    pub skip: i64,
    /// 本版本导入**不新建曲目**：CSV 里没有对应文件的 `create` 行在执行时会被跳过。
    /// 计划里显式带出这条策略，界面才不会把 `create` 说成「将新建」（#488）。
    pub create_unsupported: bool,
}

fn parse_csv(content: &str) -> Vec<Vec<String>> {
    let text = content.trim_start_matches('\u{feff}');
    let mut rows = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        // 简易解析：处理引号字段
        let mut row = Vec::new();
        let mut cur = String::new();
        let mut in_q = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if in_q && chars.peek() == Some(&'"') => {
                    cur.push('"');
                    chars.next();
                }
                '"' => in_q = !in_q,
                ',' if !in_q => {
                    row.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            }
        }
        row.push(cur);
        rows.push(row);
    }
    rows
}

fn norm_rel(rel: &str, remap: &Option<(String, String)>) -> String {
    let rel = rel.replace('\\', "/").trim_start_matches('/').to_string();
    if let Some((from, to)) = remap {
        let from_owned = from.replace('\\', "/");
        let to_owned = to.replace('\\', "/");
        let from = from_owned.trim_end_matches('/');
        let to = to_owned.trim_end_matches('/');
        if rel.starts_with(from) && !from.is_empty() {
            return format!("{to}/{}", rel[from.len()..].trim_start_matches('/'));
        }
    }
    rel
}

/// 生成导入计划（不落库；落库由 lib.rs 的 commit 走确认语义）。
pub fn plan_import(conn: &Connection, req: &CsvImportReq) -> anyhow::Result<ImportPlan> {
    let rows = parse_csv(&req.content);
    if rows.is_empty() {
        anyhow::bail!("CSV 为空");
    }
    let header = &rows[0];
    let col_index: Vec<usize> = header
        .iter()
        .enumerate()
        .filter_map(|(i, h)| req.column_map.get(h.trim()).map(|_| i))
        .collect();
    if col_index.is_empty() {
        anyhow::bail!("列映射为空：没有列被映射");
    }
    let mut plan = ImportPlan {
        rows: vec![],
        update: 0,
        create: 0,
        skip: 0,
        create_unsupported: false,
    };
    for raw in &rows[1..] {
        let mut fields: std::collections::HashMap<String, Option<String>> = Default::default();
        let mut csv_path = String::new();
        for (i, col) in header.iter().enumerate() {
            let Some(target) = req.column_map.get(col.trim()) else {
                continue;
            };
            let val = raw.get(i).cloned().unwrap_or_default();
            if target == "path" {
                csv_path = val;
            } else if target != "__skip" && !val.is_empty() {
                fields.insert(target.clone(), Some(val));
            }
        }
        if csv_path.is_empty() && fields.is_empty() {
            continue;
        }
        let local_rel = if csv_path.is_empty() {
            None
        } else {
            Some(norm_rel(&csv_path, &req.root_remap))
        };

        // 按 path_key 再按字段匹配
        let path_match: Option<String> = local_rel.as_ref().and_then(|p| {
            conn.query_row(
                "SELECT rel_path FROM track WHERE path_key = ?1",
                params![p.to_lowercase()],
                |r| r.get(0),
            )
            .ok()
        });
        let (local, matched, action, track_id) = match path_match {
            Some(lp) => {
                let id: Option<i64> = conn
                    .query_row("SELECT id FROM track WHERE rel_path=?1", params![lp], |r| {
                        r.get(0)
                    })
                    .ok();
                (Some(lp), "exact".to_string(), "update".to_string(), id)
            }
            None => {
                // 字段匹配：title+artist+album 命中
                let t = fields.get("title").and_then(|v| v.as_deref()).unwrap_or("");
                let a = fields
                    .get("artist")
                    .and_then(|v| v.as_deref())
                    .unwrap_or("");
                let al = fields.get("album").and_then(|v| v.as_deref()).unwrap_or("");
                if !t.is_empty() && !a.is_empty() && !al.is_empty() {
                    let hit = conn
                        .query_row(
                            "SELECT t.rel_path FROM track t JOIN tag g ON g.track_id=t.id
                             WHERE g.title=?1 AND g.artist=?2 AND g.album=?3 LIMIT 1",
                            params![t, a, al],
                            |r| r.get(0),
                        )
                        .ok();
                    match hit {
                        Some(lp) => {
                            let id: Option<i64> = conn
                                .query_row(
                                    "SELECT id FROM track WHERE rel_path=?1",
                                    params![lp],
                                    |r| r.get(0),
                                )
                                .ok();
                            (Some(lp), "fields".to_string(), "update".to_string(), id)
                        }
                        None => (None, "none".to_string(), "create".to_string(), None),
                    }
                } else {
                    (None, "none".to_string(), "create".to_string(), None)
                }
            }
        };
        if req.conflict == "skip" && action == "update" {
            plan.skip += 1;
            plan.rows.push(ImportRowPlan {
                csv_path,
                local_path: local.clone(),
                matched: format!("{matched}-skip"),
                action: "skip-conflict".to_string(),
                fields: fields.keys().cloned().collect(),
                track_id,
                values: fields
                    .iter()
                    .filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v)))
                    .collect(),
            });
            continue;
        }
        plan.rows.push(ImportRowPlan {
            csv_path,
            local_path: local.clone(),
            matched,
            action: action.clone(),
            fields: fields.keys().cloned().collect(),
            track_id,
            values: fields
                .iter()
                .filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v)))
                .collect(),
        });
        match action.as_str() {
            "update" => plan.update += 1,
            "create" => plan.create += 1,
            _ => plan.skip += 1,
        }
    }
    plan.create_unsupported = plan.create > 0;
    Ok(plan)
}

/// 执行导入：**不新建曲目**，只更新已命中的曲目（action=update）。
///
/// 没有对应文件的 `create` 行会被记为跳过，并在 `ImportPlan::create_unsupported`
/// 上明说——预览不该承诺一件执行时不做的事（#488）。
/// 导入并逐行回报进度；回调返回 false 表示取消。
///
/// ADR-0001：导入 = 用户显式给值 → **接受建议**语义，只写数据库（不碰音频文件）；
/// `data_dir`/`music_dir` 不再需要（写文件是独立的「写入文件」动作）。
pub fn apply_import(
    conn: &Connection,
    req: &CsvImportReq,
    mut on_row: impl FnMut(usize, usize) -> bool,
) -> anyhow::Result<ImportApplyReport> {
    use mt_api::{ConfirmSourceDto, FieldChangeDto, PatchRequest};

    let plan = plan_import(conn, req)?;
    let mut report = ImportApplyReport {
        updated: 0,
        failed: 0,
        skipped: 0,
        errors: Vec::new(),
    };
    let total_rows = plan.rows.len();
    for (i, row) in plan.rows.iter().enumerate() {
        // 每行都回报一次：导入可能几千行，进度条要动
        if !on_row(i + 1, total_rows) {
            break;
        }
        if row.action != "update" {
            report.skipped += 1;
            continue;
        }
        let Some(track_id) = row.track_id else {
            report.skipped += 1;
            continue;
        };
        let changes: Vec<FieldChangeDto> = row
            .values
            .iter()
            .filter(|(k, _)| k.as_str() != "path" && k.as_str() != "__skip")
            .map(|(k, v)| FieldChangeDto {
                field: k.clone(),
                from: None,
                to: Some(v.clone()),
            })
            .collect();
        if changes.is_empty() {
            report.skipped += 1;
            continue;
        }
        let preq = PatchRequest {
            // CSV 导入是用户显式给的值，不是机器推断 → 置信度 1.0
            confidence: Some(1.0),
            margin: None,
            // 历史页要能区分「CSV 导入」与「界面手工改」（#498 验收 3）。
            origin: Some("import".into()),
            batch_id: None,
            track_id: track_id as i32,
            changes,
            source: ConfirmSourceDto::Import,
            request_id: Some(format!("import-{}-{}-{i}", req.conflict, track_id)),
        };
        // CSV 导入是用户显式给的值（ADR-0001：只写库，待写盘由写入文件动作刷出去）
        match crate::patches::accept_proposal(conn, &preq, None) {
            Ok(dto) => {
                if dto.outcome == "written" {
                    report.updated += 1;
                } else {
                    report.skipped += 1;
                }
            }
            Err(e) => {
                report.failed += 1;
                if report.errors.len() < 10 {
                    report.errors.push(format!(
                        "{}: {e}",
                        row.local_path.clone().unwrap_or_default()
                    ));
                }
            }
        }
    }
    Ok(report)
}

#[derive(Debug, Serialize)]
pub struct ImportApplyReport {
    pub updated: i64,
    pub failed: i64,
    pub skipped: i64,
    pub errors: Vec<String>,
}

// ---------------- .mtlib 导入（库定义包） ----------------

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct MtlibBundle {
    version: u32,
    app: String,
    libraries: Vec<MtlibLib>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct MtlibLib {
    name: String,
    base_dir: String,
    #[serde(default)]
    roots: Vec<String>,
    #[serde(default = "default_level")]
    level: String,
    #[serde(default)]
    excludes: Vec<String>,
}

fn default_level() -> String {
    "L1".into()
}

/// 解析 .mtlib（换机用的库定义包）：只取库名与根，不触碰音乐文件。
/// .mtlib 中的一条库定义：(名称, 根目录, 归档等级, 排除目录)
pub type MtlibEntry = (String, String, String, Vec<String>);

pub fn parse_mtlib(content: &str) -> anyhow::Result<Vec<MtlibEntry>> {
    let b: MtlibBundle = serde_json::from_str(content)?;
    if b.app != "music-tagger" {
        anyhow::bail!("不是 Music Shelf 导出的 .mtlib 文件");
    }
    if b.version != 1 {
        anyhow::bail!("不支持的 .mtlib 版本：{}", b.version);
    }
    let mut out: Vec<(String, String, String, Vec<String>)> = Vec::new();
    for l in b.libraries {
        let name = l.name.trim().to_string();
        let base = l.base_dir.trim().to_string();
        let level = if ["L0", "L1", "L2", "L3"].contains(&l.level.as_str()) {
            l.level.clone()
        } else {
            "L1".into()
        };
        if name.is_empty() || base.is_empty() {
            continue;
        }
        if out.iter().any(|(n, _, _, _)| n == &name) {
            continue;
        }
        let excludes: Vec<String> = l
            .excludes
            .into_iter()
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect();
        out.push((name, base, level, excludes));
    }
    if out.is_empty() {
        anyhow::bail!(".mtlib 里没有可导入的库");
    }
    Ok(out)
}

#[cfg(test)]
mod mtlib_tests {
    use super::parse_mtlib;

    #[test]
    fn parses_bundle_and_dedupes() {
        let text = r#"{"version":1,"app":"music-tagger","libraries":[
            {"id":1,"name":"主库","base_dir":"D:/Music","roots":["D:/Music"]},
            {"id":2,"name":"主库","base_dir":"D:/Music2","roots":[]},
            {"id":3,"name":"","base_dir":"D:/X","roots":[]}
        ]}"#;
        let libs = parse_mtlib(text).unwrap();
        assert_eq!(libs.len(), 1);
        assert_eq!(libs[0].0, "主库");
        assert_eq!(libs[0].1, "D:/Music");
    }

    #[test]
    fn rejects_foreign_or_unknown_version() {
        assert!(parse_mtlib(r#"{"version":1,"app":"other","libraries":[]}"#).is_err());
        assert!(parse_mtlib(r#"{"version":9,"app":"music-tagger","libraries":[]}"#).is_err());
        assert!(parse_mtlib("not json").is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_esc_defuses_formula_injection() {
        assert_eq!(csv_esc("=SUM(A1:A9)"), "'=SUM(A1:A9)");
        assert_eq!(csv_esc("+1"), "'+1");
        assert_eq!(csv_esc("-cmd"), "'-cmd");
        assert_eq!(csv_esc("@cmd"), "'@cmd");
        assert_eq!(csv_esc("晚风"), "晚风");
    }

    #[test]
    fn csv_line_quotes_when_needed() {
        let row = vec!["a,b".to_string(), "c\"d".to_string(), "e".to_string()];
        assert_eq!(csv_line(&row), "\"a,b\",\"c\"\"d\",e");
    }

    /// #901：勾选列归一。空 ⇒ 全集；乱序 ⇒ 按 CSV_FIELDS；重复勾 ⇒ 只出现一次。
    #[test]
    fn resolve_csv_fields_normalizes_selection() {
        assert_eq!(
            resolve_csv_fields(&[]).unwrap(),
            CSV_FIELDS.to_vec(),
            "没勾任何列（缺省/空数组）⇒ 全部列，老调用方结果不变"
        );
        assert_eq!(
            resolve_csv_fields(&[
                "genre".to_string(),
                "path".to_string(),
                "path".to_string(),
                "title".to_string(),
            ])
            .unwrap(),
            vec!["path", "title", "genre"],
            "列序按 CSV_FIELDS 归一，重复项去重"
        );
        assert_eq!(
            resolve_csv_fields(&["path".to_string(), "bpm".to_string()]).unwrap_err(),
            "bpm",
            "未知列必须报出具体键，交给路由层转 400"
        );
    }

    #[test]
    fn export_csv_has_bom_and_header() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-io-csv");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        let out = export_csv(&conn, &["path", "title", "artist"]).unwrap();
        assert!(out.starts_with('\u{feff}'), "必须带 BOM");
        assert!(out.contains("path,title,artist"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #898：导出页对 JSON 的承诺是「给程序用的脚本处理、备份（无损：保留全部字段）」，
    /// 但以前只导 12 列，作词/作曲/厂牌/语言这些字段导出再导入会静默丢。
    /// 这条用例把它们钉在 JSON 上：键要出现，且值就是库里那一行。
    #[test]
    fn export_json_carries_all_tag_columns() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-io-json-tags");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path, duration_sec)
             VALUES (1,'a.flac','a.flac',245)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, composer, lyricist, label, language,
                              bpm, disc_total, track_total, release_date, comment, catalog_no,
                              barcode, script, media, initial_key, release_country,
                              genres_json, external_ids_json)
             VALUES (1,'晚风','陆云舟','陆云舟','沈听澜','星澜唱片','zh',120,1,12,'2003-07-31',
                     '备注c','CAT-1','4601234567890','Latn','CD','C#m','TW',
                     '[\"pop\"]','{\"mbid\":\"abc\"}')",
            [],
        )
        .unwrap();
        // 没有 tag 行的曲目：17 个新键都要给空串，不能变成 "0" 之类的假值
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path, duration_sec)
             VALUES (1,'b.flac','b.flac',0)",
            [],
        )
        .unwrap();

        let out = export_json(&conn).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let row = v
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == "a.flac")
            .unwrap();
        // 新列：值来自库里，不是空串占位。17 列逐列钉住 —— 只钉几列时，
        // 「列位写串了」（如 comment 取成 label）仍会全绿（#898 验证会话反例 1）。
        assert_eq!(row["composer"], "陆云舟", "{row}");
        assert_eq!(row["lyricist"], "沈听澜", "{row}");
        assert_eq!(row["comment"], "备注c", "{row}");
        assert_eq!(row["label"], "星澜唱片", "{row}");
        assert_eq!(row["catalog_no"], "CAT-1", "{row}");
        assert_eq!(row["barcode"], "4601234567890", "{row}");
        assert_eq!(row["language"], "zh", "{row}");
        assert_eq!(row["script"], "Latn", "{row}");
        assert_eq!(row["media"], "CD", "{row}");
        assert_eq!(row["bpm"], "120", "{row}");
        assert_eq!(row["initial_key"], "C#m", "{row}");
        assert_eq!(row["disc_total"], "1", "{row}");
        assert_eq!(row["track_total"], "12", "{row}");
        assert_eq!(row["release_date"], "2003-07-31", "{row}");
        assert_eq!(row["release_country"], "TW", "{row}");
        assert_eq!(row["genres_json"], "[\"pop\"]", "{row}");
        assert_eq!(row["external_ids_json"], "{\"mbid\":\"abc\"}", "{row}");
        // 老列不变：键名与口径（duration_ms = 秒 × 1000）都不动
        assert_eq!(row["title"], "晚风", "{row}");
        assert_eq!(row["duration_ms"], "245000", "{row}");

        // 「空值给空串」也钉住：无 tag 行 ⇒ 17 个新键全为 ""，不是 "0" / null
        let bare = v
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["path"] == "b.flac")
            .unwrap();
        for k in [
            "composer",
            "lyricist",
            "comment",
            "label",
            "catalog_no",
            "barcode",
            "language",
            "script",
            "media",
            "bpm",
            "initial_key",
            "disc_total",
            "track_total",
            "release_date",
            "release_country",
            "genres_json",
            "external_ids_json",
        ] {
            assert_eq!(bare[k], "", "无 tag 行的曲目 {k} 必须是空串：{bare}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_import_matches_by_path_and_fields() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-io-import");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1,'a.flac','a.flac')",
            [],
        )
        .unwrap();
        let req = CsvImportReq {
            content: "\u{feff}path,name,artist\r\na.flac,长夜将明,陆云舟\r\nb.flac,晚风,陆云舟"
                .to_string(),
            column_map: [
                ("path".to_string(), "path".to_string()),
                ("name".to_string(), "title".to_string()),
                ("artist".to_string(), "artist".to_string()),
            ]
            .into_iter()
            .collect(),
            conflict: "fill".to_string(),
            root_remap: None,
        };
        let plan = plan_import(&conn, &req).unwrap();
        assert_eq!(plan.update, 1, "a.flac 应精确命中");
        assert_eq!(plan.create, 1, "b.flac 应新建");
        assert_eq!(plan.rows[0].matched, "exact");
        assert_eq!(plan.rows[0].action, "update");
        assert_eq!(plan.rows[1].action, "create");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #488：预览不能承诺一件执行时不做的事。
    /// 没有对应文件的 CSV 行只可能是 `create`；本版本导入**不新建曲目**，
    /// 所以计划要明说 `create_unsupported`，执行时这些行必须记为跳过、曲目数不变。
    #[test]
    fn apply_import_reports_create_rows_as_unsupported_skips() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-io-import-create");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1,'a.flac','a.flac')",
            [],
        )
        .unwrap();
        let req = CsvImportReq {
            content: "path,name\r\na.flac,长夜将明\r\nb.flac,晚风\r\nc.flac,麦浪".to_string(),
            column_map: [
                ("path".to_string(), "path".to_string()),
                ("name".to_string(), "title".to_string()),
            ]
            .into_iter()
            .collect(),
            conflict: "fill".to_string(),
            root_remap: None,
        };

        let plan = plan_import(&conn, &req).unwrap();
        assert_eq!(plan.update, 1, "a.flac 命中");
        assert_eq!(plan.create, 2, "b.flac / c.flac 没有对应文件");
        assert!(
            plan.create_unsupported,
            "计划必须明说新建不支持，界面才不会承诺新建"
        );

        let report = apply_import(&conn, &req, |_, _| true).unwrap();
        assert_eq!(report.updated, 1, "命中行照旧写库");
        assert_eq!(report.skipped, 2, "create 行按跳过回报，不能假装新建");
        assert_eq!(report.failed, 0);
        let tracks: i64 = conn
            .query_row("SELECT COUNT(*) FROM track", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tracks, 1, "导入不得凭空新建曲目");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_import_applies_root_remap() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-io-remap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1,'/music/a.flac','/music/a.flac')",
            [],
        )
        .unwrap();
        let req = CsvImportReq {
            content: "path,name\r\nmusic/a.flac,长夜将明\r\nother/b.flac,晚风".to_string(),
            column_map: [
                ("path".to_string(), "path".to_string()),
                ("name".to_string(), "title".to_string()),
            ]
            .into_iter()
            .collect(),
            conflict: "fill".to_string(),
            root_remap: Some(("music".to_string(), "/music".to_string())),
        };
        let plan = plan_import(&conn, &req).unwrap();
        assert_eq!(plan.rows[0].matched, "exact", "根重映射后应精确命中");
        assert_eq!(plan.rows[1].matched, "none");
        let _ = std::fs::remove_dir_all(dir);
    }
}
