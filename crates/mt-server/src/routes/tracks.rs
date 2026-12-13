//! 曲目（tracks）域：列表、详情、字段来源、版本、可执行操作、艺术家列表。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::patches;
use mt_api::{TrackDto, TrackPage};

/// 把用户输入包成 FTS5 短语：内部的 `"` 翻倍，其余符号按字面匹配。
///
/// FTS5 的 MATCH 是查询语法（`-` 是列排除、`/`/`.`/`'` 是语法符号），
/// 直接拼用户输入会把 `Don't Stop`、`AC/DC`、`Jay-Z` 打成 500。
fn fts_phrase(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

#[derive(Debug, Deserialize)]
pub(crate) struct TrackQuery {
    library_id: Option<i32>,
    offset: Option<i32>,
    limit: Option<i32>,
    /// 全库搜索：标题 / 艺术家 / 专辑 / 相对路径，大小写不敏感
    q: Option<String>,
    /// 排序字段（白名单）：title | artist | album | year | duration | track | added
    sort: Option<String>,
    /// asc | desc
    dir: Option<String>,
    /// 只看缺标签（标题或艺术家为空）的曲目
    missing: Option<bool>,
    /// 只看从未匹配过的曲目（没有 AcoustID 命中，也没有刮削建议）
    no_match: Option<bool>,
    /// 智能列表（白名单）：suggested(待确认) | locked(冲突) | duplicate(重复)
    smart: Option<String>,
    /// keyset 分页：上一页最后一行的 id（仅对按 id 排序生效，避免 OFFSET 深翻页）
    after: Option<i32>,
    /// 精确艺术家过滤（区别于模糊 q 搜索）
    artist: Option<String>,
    /// 按刮削状态过滤：pending / noop / failed
    scrape: Option<String>,
}

fn to_track_dto(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackDto> {
    Ok(TrackDto {
        id: row.get(0)?,
        library_id: row.get(1)?,
        rel_path: row.get(2)?,
        title: row.get(3)?,
        artist: row.get(4)?,
        album: row.get(5)?,
        track_no: row.get(6)?,
        disc_no: row.get(7)?,
        year: row.get(8)?,
        genre: row.get(9)?,
        duration_sec: row.get::<_, i64>(10)? as u32,
        status: row.get(11)?,
        tags_hash: row.get(12)?,
        // **待写盘**（ADR-0001）：库值领先于文件，界面据此显示徽标
        pending_write: row.get::<_, i64>(16)? != 0,
        // 文件体积：扫描写入 `track.file_size`（没测到时为 0）。追加在 SELECT 末尾，
        // 避免把后面 6 个列位号全改一遍（#884）。
        file_size: row.get::<_, i64>(17)?,
        fp_status: row.get(13)?,
        // 封面索引存在库里（track.cover_at），不用扫目录
        source: row.get(15)?,
        has_cover: row.get::<_, Option<i64>>(14)?.is_some(),
        cover_ver: row.get::<_, Option<i64>>(14)?.unwrap_or(0) as u32,
        // 刮削状态：追加在 SELECT 末尾（与 file_size 同样避免改列位号）。
        scrape_status: row.get(18)?,
    })
}

pub(crate) async fn list_tracks(
    State(st): State<AppState>,
    Query(q): Query<TrackQuery>,
) -> Response {
    let offset = q.offset.unwrap_or(0).max(0);
    let limit = q.limit.unwrap_or(500).clamp(1, 500);
    let lib = q.library_id;
    let term = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    // LIKE 模式：转义 % _ \，两端加通配
    let like = term.map(|t| {
        let esc = t
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{esc}%")
    });
    // FTS5 的 MATCH 是**查询语法**，不是纯文本：`Don't Stop`、`AC/DC`、`Jay-Z`、
    // `R.E.M.` 里的 `'` `/` `-` `.` 都会被当成语法符号，直接把接口打成 500
    // （`fts5: syntax error near "'"`）。用户搜的是字符串，不是查询表达式，
    // 所以整段包成短语（内部 `"` 翻倍），让所有符号按字面参与匹配。
    let fts_term = term.map(fts_phrase);
    let use_fts = term.map(|t| t.chars().count() >= 3).unwrap_or(false);
    // ?2 在两条分支里含义不同：短词是 LIKE 模式，长词是 FTS 短语。
    let search_param = if use_fts { fts_term } else { like.clone() };

    let only_missing: i64 = if q.missing.unwrap_or(false) { 1 } else { 0 };
    // 从未匹配过：既没有刮削处置记录，也没有 AcoustID 命中。
    // 判据与侧栏计数同源（`patches::never_matched_sql`）——这里以前指着已废弃的
    // `preference 'scrape.prop.*'`，于是「徽标 0 条、点进去有行」（#1001）。
    let only_no_match: i64 = if q.no_match.unwrap_or(false) { 1 } else { 0 };
    let no_match_sql = patches::never_matched_sql("t");
    // 刮削状态过滤：只认**实际存在**的状态（见 patches::PROPOSAL_STATUSES）。
    // 未知值一律当作「不过滤」，不再静默返回 0 条。
    let scrape_status = q
        .scrape
        .as_deref()
        .filter(|s| patches::PROPOSAL_STATUSES.contains(s));
    // 智能列表：白名单映射（不拼接用户输入），在曲库内原地筛选而不跳页
    // 返回 `String` 而不是 `&'static str`：「已锁定」要把毫秒时钟内联进 SQL（见下）。
    let now_ms = crate::locks::now_ms();
    let smart_clause: Option<String> = match q.smart.as_deref() {
        // 建议已迁到 scrape_proposal（preference 时代结束），这里曾指着旧表，
        // 导致「待确认」筛选永远返回 0 条。
        Some("suggested") => Some(
            "AND EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id \
             AND sp.status = 'pending' AND sp.payload IS NOT NULL \
             AND json_array_length(sp.payload, '$.proposals') > 0)"
                .to_string(),
        ),
        // 「已锁定」= 有**当前生效**的曲目锁。`lock.expires_at` 是**毫秒**
        // （写入时 `now_ms() + ttl_ms`），以前这里拿 `unixepoch()`（秒）去比 ——
        // 毫秒数永远大于秒数 ⇒ 判据恒真 ⇒ TTL 到期的锁照样算「已锁定」，
        // 而写入侧（`locks::field_lock_rows`）早已放行，两边口径打架。
        // 这是 #641 同一根因的第三处（#646）。时钟只认 `locks::now_ms()`。
        //
        // 为什么内联而不是 `?9` 参数：这两条查询在 `smart != locked` 时不引用该占位符，
        // 绑第 9 个参数会越界（sqlite 按「出现过的最大序号」算参数个数）。
        // 内联的是 i64 数值、不是用户输入，与本文件 keyset 的 `AND t.id < {after_id}` 同做法。
        Some("locked") => Some(format!(
            "AND EXISTS (SELECT 1 FROM lock l WHERE l.scope = 'track' \
             AND l.target_key = CAST(t.id AS TEXT) \
             AND (l.expires_at IS NULL OR l.expires_at > {now_ms}))"
        )),
        Some("duplicate") => Some(
            "AND EXISTS (SELECT 1 FROM fingerprint f2 JOIN fingerprint f1 ON f1.track_id = t.id \
             WHERE f2.track_id <> t.id AND f2.kind = f1.kind AND f2.fp = f1.fp \
             AND COALESCE(f1.fp, '') <> '')"
                .to_string(),
        ),
        // 待写盘（ADR-0001）：接受过的值还没落进音频文件（库领先于文件）
        Some("pending_write") => Some(
            "AND COALESCE((SELECT g.pending_write FROM tag g WHERE g.track_id = t.id), 0) = 1"
                .to_string(),
        ),
        _ => None,
    };
    let smart_sql = smart_clause.unwrap_or_default();
    // 「缺封面」直接查索引列 cover_at（走 idx_track_cover），不再扫目录、不再拼 JSON。
    // P0-6 口径统一：有内嵌封面不算缺，与 gaps::no_cover / counts 一致。
    let no_cover_sql = if q.smart.as_deref() == Some("no_cover") {
        "AND t.cover_at IS NULL AND COALESCE(t.cover_embedded,0) = 0"
    } else {
        ""
    };
    // trigram 索引对 1–2 个字无效：短词回落 LIKE，长词走 FTS MATCH。
    // 在 Rust 侧决定，避免把分支写进 SQL 让查询计划退化（实测慢 5 倍）。
    // MATCH 的右侧是**已包成短语并转义**的 `search_param`，不再直接拼用户输入。
    let search_sql = if use_fts {
        "t.id IN (SELECT track_id FROM track_fts WHERE track_fts MATCH ?2)"
    } else {
        "(g.title LIKE ?2 ESCAPE '\\' OR g.artist LIKE ?2 ESCAPE '\\' OR g.album LIKE ?2 ESCAPE '\\' OR t.rel_path LIKE ?2 ESCAPE '\\')"
    };
    // keyset 分页：仅对 id 序生效（默认顺序与「最近导入」都以 id 为最后一级键）
    let after_id = q.after.unwrap_or(0) as i64;
    let going_desc = q.dir.as_deref() == Some("desc");
    let keyset_sql = if after_id > 0 && matches!(q.sort.as_deref(), None | Some("added")) {
        Some(if going_desc {
            format!("AND t.id < {after_id}")
        } else {
            format!("AND t.id > {after_id}")
        })
    } else {
        None
    };
    let keyset = keyset_sql.as_deref().unwrap_or("");
    // 排序：只允许白名单列，方向只认 desc，其它一律 asc
    let order = match q.sort.as_deref() {
        Some("title") => Some("COALESCE(g.title, '')"),
        Some("artist") => Some("COALESCE(g.artist, '')"),
        Some("album") => Some("COALESCE(g.album, '')"),
        Some("year") => Some("COALESCE(g.year, 0)"),
        Some("duration") => Some("t.duration_sec"),
        Some("track") => Some("COALESCE(g.track_no, 0)"),
        Some("added") => Some("t.id"),
        _ => None,
    };
    let dir = if q.dir.as_deref() == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    let order_clause = match order {
        Some(col) => format!("{col} {dir}, t.id"),
        None => "g.artist, g.album, g.track_no, t.id".to_string(),
    };

    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let count_sql = format!(
        "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?5 = 0 OR g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')
           AND (?6 = 0 OR ({no_match_sql}))
           AND (?2 IS NULL OR {search_sql})
           AND (?7 IS NULL OR g.artist = ?7)
           AND (?8 IS NULL OR EXISTS (
                 SELECT 1 FROM scrape_proposal sp
                 WHERE sp.track_id = t.id AND sp.status = ?8))
         {smart_sql}
         {no_cover_sql}
         {keyset}"
    );
    let total: i64 = match conn.query_row(
        &count_sql,
        // 位置参数必须按 ?1..?8 全给上，否则绑定为 NULL 会静默过滤掉所有行
        params![
            lib,
            search_param,
            0i64,
            0i64,
            only_missing,
            only_no_match,
            q.artist,
            scrape_status
        ],
        |r| r.get(0),
    ) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };

    let sql = format!(
        "SELECT t.id, t.library_id, t.rel_path, g.title, g.artist, g.album,
                g.track_no, g.disc_no, g.year, g.genre, t.duration_sec,
                t.status, t.tags_hash, t.fp_status, t.cover_at,
                (SELECT f.source FROM tag_field_source f
                  WHERE f.track_id = t.id
                  ORDER BY f.updated_at DESC, f.field LIMIT 1),
                COALESCE(g.pending_write, 0), t.file_size,
                (SELECT sp.status FROM scrape_proposal sp WHERE sp.track_id = t.id)
         FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?5 = 0 OR g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')
           AND (?6 = 0 OR ({no_match_sql}))
           AND (?2 IS NULL OR {search_sql})
           AND (?7 IS NULL OR g.artist = ?7)
           AND (?8 IS NULL OR EXISTS (
                 SELECT 1 FROM scrape_proposal sp
                 WHERE sp.track_id = t.id AND sp.status = ?8))
         {smart_sql}
         {no_cover_sql}
         {keyset}
         ORDER BY {order_clause}
         LIMIT ?3 OFFSET ?4"
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Result<Vec<TrackDto>, _> = stmt
        .query_map(
            params![
                lib,
                search_param,
                limit,
                offset,
                only_missing,
                only_no_match,
                q.artist,
                scrape_status
            ],
            to_track_dto,
        )
        .and_then(|iter| iter.collect());
    match items {
        Ok(items) => Json(TrackPage {
            items,
            total: total as i32,
            offset,
            limit,
        })
        .into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_get_track(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let dto = conn
        .query_row(
            "SELECT t.id, t.library_id, t.rel_path, g.title, g.artist, g.album,
                    g.track_no, g.disc_no, g.year, g.genre, t.duration_sec,
                    t.status, t.tags_hash, t.fp_status, t.cover_at,
                (SELECT f.source FROM tag_field_source f
                  WHERE f.track_id = t.id
                  ORDER BY f.updated_at DESC, f.field LIMIT 1),
                COALESCE(g.pending_write, 0), t.file_size,
                (SELECT sp.status FROM scrape_proposal sp WHERE sp.track_id = t.id)
             FROM track t LEFT JOIN tag g ON g.track_id = t.id
             WHERE t.id = ?1",
            params![id],
            to_track_dto,
        )
        .ok();
    match dto {
        Some(dto) => {
            let tags = mt_db::current_tags(&conn, mt_core::TrackId(id))
                .ok()
                .flatten()
                .or_else(|| {
                    // 没有版本记录时（刚扫描、还没写过盘）直接读 tag 行。
                    // 这里必须把 M19 的扩展列一并读出来，否则界面会把
                    // 厂牌/ISRC/调号这些明明存在的字段显示成空。
                    // SQL 只有一份：mt_db::repo::current_tags_from_tag_row。
                    mt_db::repo::current_tags_from_tag_row(&conn, mt_core::TrackId(id))
                        .ok()
                        .flatten()
                });
            let versions: i64 = conn
                .query_row(
                    "SELECT count(*) FROM tag_version WHERE track_id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            // #871：底栏「第 N / M 首」以前靠首页 500 条近似，>500 首的库 N 恒为「—」。
            // 顺序必须与 `list_tracks` 的**默认**排序完全一致（换列表排序时这里不跟着变，
            // 因为底栏说的是「当前库里的第几首」，不是「某个自定义排序下的第几行」）。
            let pos = track_position(&conn, i64::from(dto.id), dto.library_id);
            // extras 瘦身：去掉音频指纹（同一段指纹常有 4 个别名，单首能占到 14KB），
            // 并把 Unknown("X") 这种调试形状的键名还原成 X
            let tags_val = tags.as_ref().map(slim_tags_json);
            Json(serde_json::json!({
                "track": dto,
                "tags": tags_val,
                "versions": versions,
                // 老客户端不读这个字段；库里查不到时给 null，界面显示「—」而不是 1。
                // `next` 是同一窗口里的下一条 id（最后一首为 null），#873：底栏「下一首」
                // 以前只能从首页 500 条里找，>500 首的库直接禁用。
                "pos": pos.map(|(index, total, next)| {
                    serde_json::json!({ "index": index, "total": total, "next": next })
                }),
            }))
            .into_response()
        }
        None => api_err(StatusCode::NOT_FOUND, 1, "曲目不存在"),
    }
}

/// 指纹类键：属于后台指纹子系统，不随标签详情返回。
fn is_fingerprint_key(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k.contains("FINGERPRINT") || k.contains("ACOUSTID") || k.contains("CHROMAPRINT")
}

/// 把 `Unknown("X")` 这类调试形状的 extras 键还原成 `X`，并顺手丢掉指纹。
fn slim_tags_json(tags: &mt_core::TagSet) -> serde_json::Value {
    let mut val = serde_json::to_value(tags).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = val.get_mut("extras").and_then(|v| v.as_object_mut()) {
        let pairs: Vec<(String, serde_json::Value)> =
            obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        obj.clear();
        for (k, v) in pairs {
            let mut clean = k.as_str();
            if let Some(rest) = clean.strip_prefix("Unknown(\"") {
                clean = rest.strip_suffix("\")").unwrap_or(rest);
            }
            if is_fingerprint_key(clean) {
                continue;
            }
            // 同名键保留第一个，避免别名互相覆盖
            obj.entry(clean.to_string()).or_insert(v);
        }
    }
    val
}

/// 曲目在**所属曲库默认顺序**里的位置（1-based）、总数与下一条 id；查不到返回 None。
///
/// 为什么不是「前端拿列表找一下」：`/api/tracks` 单次最多 500 条（`limit.clamp(1,500)`），
/// 大库首页根本装不下整库，界面只能显示「第 — / M 首」。这里在库里算一次，
/// 只回三个整数，与库多大无关。
///
/// `next` 是同一窗口里紧邻的下一条 `t.id`（最后一首为 `None`），供底栏「下一首」用；
/// 它和位置共用同一个 `ORDER BY`，不会出现「位置按默认排序、下一首按 id 序」的口径分裂。
///
/// 排序口径必须与 `list_tracks` 的默认顺序逐字一致：
/// `g.artist, g.album, g.track_no, t.id`。SQLite 的 `ASC` 把 NULL 排在最前，
/// 这里用同一句 `ORDER BY` 让数据库自己决定，不再手写 NULL 规则（两处口径会漂）。
fn track_position(
    conn: &rusqlite::Connection,
    track_id: i64,
    library_id: i32,
) -> Option<(i64, i64, Option<i64>)> {
    let row = conn.query_row(
        "WITH ordered AS (
             SELECT t.id AS id,
                    ROW_NUMBER() OVER (ORDER BY g.artist, g.album, g.track_no, t.id) AS pos,
                    LEAD(t.id) OVER (ORDER BY g.artist, g.album, g.track_no, t.id) AS next_id
             FROM track t LEFT JOIN tag g ON g.track_id = t.id
             WHERE t.library_id = ?1
         )
         SELECT (SELECT pos FROM ordered WHERE id = ?2),
                (SELECT count(*) FROM ordered),
                (SELECT next_id FROM ordered WHERE id = ?2)",
        params![library_id, track_id],
        |r| {
            let index: Option<i64> = r.get(0)?;
            let total: i64 = r.get(1)?;
            let next: Option<i64> = r.get(2)?;
            Ok(index.map(|i| (i, total, next)))
        },
    );
    match row {
        Ok(pos) => pos,
        // 位置查不到不是致命错（详情照常返回，界面退化到「第 — / — 首」），但**不能静默**：
        // 一次读库抖动（busy / IO）就会让底栏两个数字都变「—」，而「下一首」正是靠这里的
        // `next` 决定能不能点——早先 `.ok().flatten()` 把错误吞掉，线上只能看到「点了没反应」，
        // 日志里一条线索都没有。
        Err(e) => {
            tracing::warn!(
                track_id,
                library_id,
                error = %e,
                "曲目位置查询失败，详情响应将不带 pos（底栏「第 N / M 首」与「下一首」会退化）"
            );
            None
        }
    }
}

/// 某首曲目的字段来源：每个字段的值来自哪个源、置信度多少。
/// 刮削管理的基础数据——冲突时能说清每个值的出处。
pub(crate) async fn api_track_field_sources(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    match mt_db::repo::field_sources(&conn, id) {
        Ok(rows) => {
            let items: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(field, source, confidence, updated_at)| {
                    serde_json::json!({
                        "field": field, "source": source,
                        "confidence": confidence, "updated_at": updated_at
                    })
                })
                .collect();
            Json(serde_json::json!({ "track_id": id, "items": items })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_track_versions(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            "SELECT id, commit_id, tags_hash, tags_json, created_at, decision_json
             FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 100",
        )?;
        let it = stmt.query_map(params![id], |r| {
            let json: String = r.get(3)?;
            let tags: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
            let decision: Option<String> = r.get(5)?;
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "commit_id": r.get::<_, Option<i64>>(1)?,
                "tags_hash": r.get::<_, String>(2)?,
                "tags": tags,
                "created_at": r.get::<_, i64>(4)?,
                // 决策审计：当时凭什么这么写（老版本没有这一列 → null）
                "decision": decision
                    .and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok()),
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 曲目的操作审计（`op_log`）。
///
/// `op_log` 之前是**只写不读**的：写入闸门会记 `write_skipped`，
/// 但没有任何接口能查出来，等于「留了痕但没人看得见」。
/// 这个接口把痕迹接到界面上（曲目页的「操作记录」）。
pub(crate) async fn api_track_ops(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            "SELECT id, op, detail, created_at FROM op_log
             WHERE track_id=?1 ORDER BY id DESC LIMIT 50",
        )?;
        let it = stmt.query_map(params![id], |r| {
            let detail: Option<String> = r.get(2)?;
            // detail 可能是 JSON（如 write_skipped 的 {reason, fields}），
            // 解析失败就原样当字符串返回，不让界面因为脏数据整页报错。
            let parsed = detail
                .as_deref()
                .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
                .unwrap_or_else(|| serde_json::Value::String(detail.clone().unwrap_or_default()));
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "op": r.get::<_, String>(1)?,
                "detail": parsed,
                "created_at": r.get::<_, i64>(3)?,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

fn patch_between(from: &mt_core::TagSet, to: &mt_core::TagSet) -> mt_core::TagPatch {
    use mt_core::{Field, FieldChange};
    let mut changes = Vec::new();
    macro_rules! cmp {
        ($field:expr, $a:expr, $b:expr) => {
            if $a != $b {
                changes.push(FieldChange {
                    field: $field,
                    from: $a.as_ref().map(|v: &String| v.clone()),
                    to: $b.as_ref().map(|v: &String| v.clone()),
                });
            }
        };
    }
    cmp!(Field::Title, from.title, to.title);
    cmp!(Field::Artist, from.artist, to.artist);
    cmp!(Field::AlbumArtist, from.album_artist, to.album_artist);
    cmp!(Field::Album, from.album, to.album);
    cmp!(Field::Genre, from.genre, to.genre);
    cmp!(Field::Composer, from.composer, to.composer);
    cmp!(Field::Lyricist, from.lyricist, to.lyricist);
    cmp!(Field::Comment, from.comment, to.comment);
    cmp!(Field::Lyrics, from.lyrics, to.lyrics);
    if from.track_no != to.track_no {
        changes.push(FieldChange {
            field: Field::TrackNo,
            from: from.track_no.map(|v| v.to_string()),
            to: to.track_no.map(|v| v.to_string()),
        });
    }
    if from.disc_no != to.disc_no {
        changes.push(FieldChange {
            field: Field::DiscNo,
            from: from.disc_no.map(|v| v.to_string()),
            to: to.disc_no.map(|v| v.to_string()),
        });
    }
    if from.year != to.year {
        changes.push(FieldChange {
            field: Field::Year,
            from: from.year.map(|v| v.to_string()),
            to: to.year.map(|v| v.to_string()),
        });
    }
    // 只回退**用户字段**，不回退 `extras`。
    //
    // extras 里装的是指纹、编码器信息、格式特有项（MOOD 等）——派生数据，
    // 而且键名形状不稳定（快照里可能是 `Unknown("ACOUSTID_FINGERPRINT")`，
    // 读回来会规范化成 `acoustid`）。把它写回去会：
    // ① 在文件里造出无意义的标签项；
    // ② 写后回读校验必然失败（期望与实际的 extras 键名对不上），
    //    于是**每一次回退都报「回读校验失败」**。
    //
    // 用户真正在意的字段（标题/艺术家/专辑/年份/流派/词曲/歌词…）照常回退。
    mt_core::TagPatch { changes }
}

pub(crate) async fn api_revert_track(
    State(st): State<AppState>,
    AxumPath((id, version_id)): AxumPath<(i64, i64)>,
) -> Response {
    // 回退只调 `accept_proposal`（只写库，ADR-0001），不碰音频文件 →
    // 只读挂载下放行（ADR-0003 / #574 A）。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 两种失败要分开报：找不到行 vs 快照反序列化失败。
    // 之前一律说「版本不存在」，字段增删后旧快照读不出来时会把用户引向错误方向。
    let raw: Option<String> = conn
        .query_row(
            "SELECT tags_json FROM tag_version WHERE id=?1 AND track_id=?2",
            params![version_id, id],
            |r| r.get::<_, String>(0),
        )
        .ok();
    let Some(raw) = raw else {
        return api_err(StatusCode::NOT_FOUND, 1, "版本不存在");
    };
    let target: mt_core::TagSet = match serde_json::from_str(&raw) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                track_id = id,
                version_id,
                error = %e,
                "revert: 版本快照无法解析"
            );
            return api_err(
                StatusCode::UNPROCESSABLE_ENTITY,
                2,
                format!("版本 #{version_id} 的数据无法解析：{e}"),
            );
        }
    };
    // #1019：回退是「当前库值 → 版本快照」的完整 diff，不是「空 → 快照」。
    // 后者只还原快照里有值的字段；快照里为空、当前非空的字段会被留下，
    // 用户看到「回退了」但多余值还在。以 tag 行为基线（DB 真值，版本链可能落后）。
    let current = mt_db::repo::current_tags_from_tag_row(&conn, mt_core::TrackId(id))
        .ok()
        .flatten()
        .unwrap_or_default();
    let patch = patch_between(&current, &target);
    let req = mt_api::PatchRequest {
        track_id: id as i32,
        changes: patch
            .changes
            .iter()
            .map(|c| mt_api::FieldChangeDto {
                field: c.field.key(),
                from: c.from.clone(),
                to: c.to.clone(),
            })
            .collect(),
        source: mt_api::ConfirmSourceDto::User,
        request_id: Some(format!("revert-{id}-{version_id}")),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    // 回退是一种**可区分的**写入：审计里要能看出「这条是回退来的」。
    // ADR-0001：回退也是「把值写进数据库」——只写库 + 置待写盘，
    // 库值被回退成旧版本后（若与文件不同）库再次领先于文件。
    let origin = format!("revert:{version_id}");
    match patches::accept_proposal(&conn, &req, Some(&origin)) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ArtistsQuery {
    library_id: Option<i64>,
    q: Option<String>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_artists_limit")]
    limit: i64,
}

/// 艺术家分页列表：侧栏放不下，主区做"按艺术家浏览"用。
/// 返回每个艺术家的曲目数与已刮比例（有建议或已写入的都算已处理）。
pub(crate) async fn api_artists(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ArtistsQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    let like =
        q.q.as_ref()
            .filter(|v| !v.trim().is_empty())
            .map(|v| format!("%{}%", v.trim()));
    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };

    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM (
                SELECT g.artist FROM track t JOIN tag g ON g.track_id = t.id
                WHERE (?1 IS NULL OR t.library_id = ?1)
                  AND (?2 IS NULL OR g.artist LIKE ?2 ESCAPE '\\')
                  AND COALESCE(g.artist,'') <> ''
                GROUP BY g.artist)",
            params![q.library_id, like],
            |r| r.get(0),
        )
        .unwrap_or(0);

    // 「已刮」= 有建议或已写入（状态集合只有一份，见 patches::PROPOSAL_STATUS_HANDLED）：
    // pending 有建议待复核 / applying 处理中 / accepted 已接受（ADR-0001，值已进库，
    // 等「写入文件」落盘）/ dismissed 已忽略 / noop 刮过但没差异；
    // failed 不算（还要重试，曲目仍属于没匹配上）。
    let handled = crate::patches::proposal_status_in(crate::patches::PROPOSAL_STATUS_HANDLED);
    let mut stmt = match conn.prepare(&format!(
        "SELECT g.artist AS name, count(*) AS n,
                sum(CASE WHEN EXISTS (
                        SELECT 1 FROM scrape_proposal sp
                        WHERE sp.track_id = t.id AND sp.status IN ({handled})) THEN 1 ELSE 0 END) AS scraped
         FROM track t JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?2 IS NULL OR g.artist LIKE ?2 ESCAPE '\\')
           AND COALESCE(g.artist,'') <> ''
         GROUP BY g.artist
         ORDER BY n DESC, name
         LIMIT ?3 OFFSET ?4"
    )) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Vec<serde_json::Value> = stmt
        .query_map(params![q.library_id, like, limit, offset], |r| {
            let name: String = r.get(0)?;
            let n: i64 = r.get(1)?;
            let scraped: i64 = r.get(2)?;
            Ok(serde_json::json!({
                "name": name, "count": n, "scraped": scraped,
                "coverage": if n > 0 { scraped as f64 / n as f64 } else { 0.0 },
            }))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();

    Json(serde_json::json!({ "items": items, "total": total })).into_response()
}

/// 专辑分页列表：与 api_artists 同构，供左栏「浏览 → 专辑」用。
/// 只列有专辑名的曲目；专辑的曲目数与已刮比例口径同艺术家。
pub(crate) async fn api_albums(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ArtistsQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    let like =
        q.q.as_ref()
            .filter(|v| !v.trim().is_empty())
            .map(|v| format!("%{}%", v.trim()));
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };

    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM (
                SELECT g.album FROM track t JOIN tag g ON g.track_id = t.id
                WHERE (?1 IS NULL OR t.library_id = ?1)
                  AND (?2 IS NULL OR g.album LIKE ?2 ESCAPE '\\')
                  AND COALESCE(g.album,'') <> ''
                GROUP BY g.album)",
            params![q.library_id, like],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let handled = crate::patches::proposal_status_in(crate::patches::PROPOSAL_STATUS_HANDLED);
    let mut stmt = match conn.prepare(&format!(
        "SELECT g.album AS name, count(*) AS n,
                sum(CASE WHEN EXISTS (
                        SELECT 1 FROM scrape_proposal sp
                        WHERE sp.track_id = t.id AND sp.status IN ({handled})) THEN 1 ELSE 0 END) AS scraped
         FROM track t JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?2 IS NULL OR g.album LIKE ?2 ESCAPE '\\')
           AND COALESCE(g.album,'') <> ''
         GROUP BY g.album
         ORDER BY n DESC, name
         LIMIT ?3 OFFSET ?4"
    )) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Vec<serde_json::Value> = stmt
        .query_map(params![q.library_id, like, limit, offset], |r| {
            let name: String = r.get(0)?;
            let n: i64 = r.get(1)?;
            let scraped: i64 = r.get(2)?;
            Ok(serde_json::json!({
                "name": name, "count": n, "scraped": scraped,
                "coverage": if n > 0 { scraped as f64 / n as f64 } else { 0.0 },
            }))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();

    Json(serde_json::json!({ "items": items, "total": total })).into_response()
}

/// 文件夹分页列表：按曲目所在目录分组（NAS 库里 rel_path 用反斜杠，
/// 本地库用正斜杠，两个都算）。没有父目录的曲目归到根目录。
pub(crate) async fn api_folders(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ArtistsQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    let like =
        q.q.as_ref()
            .filter(|v| !v.trim().is_empty())
            .map(|v| format!("%{}%", v.trim()));
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };

    // 取 rel_path 最后一个分隔符之前的部分
    let dir_expr = "CASE
        WHEN instr(replace(t.rel_path, '\\', '/'), '/') > 0 THEN
            substr(replace(t.rel_path, '\\', '/'), 1,
                   length(replace(t.rel_path, '\\', '/'))
                   - length(replace(replace(t.rel_path, '\\', '/'), '/', '')) - 1)
        ELSE '' END";

    let total: i64 = conn
        .query_row(
            &format!(
                "SELECT count(*) FROM (
                    SELECT {dir_expr} AS d FROM track t
                    WHERE (?1 IS NULL OR t.library_id = ?1)
                      AND (?2 IS NULL OR {dir_expr} LIKE ?2 ESCAPE '\\')
                    GROUP BY d)"
            ),
            params![q.library_id, like],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let mut stmt = match conn.prepare(&format!(
        "SELECT {dir_expr} AS name, count(*) AS n
         FROM track t
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?2 IS NULL OR {dir_expr} LIKE ?2 ESCAPE '\\')
         GROUP BY {dir_expr}
         ORDER BY n DESC, name
         LIMIT ?3 OFFSET ?4"
    )) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Vec<serde_json::Value> = stmt
        .query_map(params![q.library_id, like, limit, offset], |r| {
            let name: String = r.get(0)?;
            let n: i64 = r.get(1)?;
            Ok(serde_json::json!({ "name": name, "count": n }))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();

    Json(serde_json::json!({ "items": items, "total": total })).into_response()
}

/// 库统计（侧栏用）
pub(crate) fn default_artists_limit() -> i64 {
    100
}

#[cfg(test)]
mod tests {
    use super::fts_phrase;

    /// 真实用户会搜的字符串：撇号、斜杠、连字符、点号、引号都不能把查询
    /// 变成 FTS5 语法（NAS 全量只读测试 D1：这些都是 500）。
    #[test]
    fn fts_phrase_quotes_every_syntax_character() {
        for term in [
            "Don't Stop",
            "AC/DC",
            "Jay-Z",
            "R.E.M.",
            "a AND b",
            "100%",
            "\"quoted\"",
        ] {
            let q = fts_phrase(term);
            assert!(q.starts_with('"') && q.ends_with('"'), "{term} -> {q}");
            // 内部引号必须成对翻倍，否则短语提前闭合
            let inner = &q[1..q.len() - 1];
            assert_eq!(inner.matches("\"\"").count(), term.matches('"').count());
        }
        assert_eq!(fts_phrase("Don't Stop"), "\"Don't Stop\"");
        assert_eq!(fts_phrase("a\"b"), "\"a\"\"b\"");
    }
}
