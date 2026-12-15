//! 缺口（gaps）域：专辑/曲目缺口、孤儿记录、标记缺失、删库/删曲。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;

use crate::AppState;
use crate::api_err;
use crate::trash;

pub(crate) fn gap_sql(kind: &str, library_id: i64) -> Option<String> {
    let base = |cond: &str| {
        Some(format!(
            "FROM track t LEFT JOIN tag g ON g.track_id = t.id \
             WHERE t.library_id = {library_id} {cond}"
        ))
    };
    match kind {
        "no_cover" => base("AND t.cover_at IS NULL AND COALESCE(t.cover_embedded,0) = 0"),
        "no_album" => base("AND COALESCE(g.album,'') = ''"),
        "no_album_artist" => base("AND COALESCE(g.album_artist,'') = ''"),
        // 艺术家：识别打分的第一维（`mt-core` 的字段打分与 `policy` 的覆盖判定都读它），
        // 单曲页早就展示 `tag.artist`，缺口页却一直没有出口 —— 用户无法回答「哪些曲目没有艺术家」。
        // 该列可为 NULL，也可能是显式空串；没有 tag 行的曲目同样算缺（与 `no_album_artist` 同一口径）。
        "no_artist" => base("AND COALESCE(g.artist,'') = ''"),
        // 标题：识别打分与整理模板 `{title}` 的第一维；单曲页早已展示 `tag.title`，
        // 缺口页一直没有出口，用户答不出「哪些曲目没有标题」。该列可为 NULL，
        // 也可能是显式空串；没有 tag 行的曲目同样算缺（与 `no_artist` 同一口径）。
        "no_title" => base("AND COALESCE(g.title,'') = ''"),
        "no_year" => base("AND g.year IS NULL"),
        "no_genre" => base("AND COALESCE(g.genre,'') = ''"),
        // 曲序：整理模板 `{track:02}` 与专辑级对齐都要它；没有 tag 行的曲目同样算缺。
        "no_track_no" => base("AND COALESCE(g.track_no,0) <= 0"),
        // 时长：识别打分的一个维度（`duration`）。该列 `NOT NULL DEFAULT 0`，
        // 所以「没读到时长」在库里就是 0，不存在 NULL 形态。
        "no_duration" => base("AND t.duration_sec = 0"),
        // 作词 / 编曲：单曲页已经展示（`tag.lyricist` / `tag.composer`），
        // 但缺口页一直没有出口，用户无法回答「哪些曲目没有作词 / 编曲」。
        // 两列都可能为 NULL（老数据、非音乐文件），`COALESCE` 统一成空串；
        // 没有 tag 行的曲目同样算缺。
        "no_lyricist" => base("AND COALESCE(g.lyricist,'') = ''"),
        "no_composer" => base("AND COALESCE(g.composer,'') = ''"),
        // 语言：单曲页已经展示（`tag.language`，`#881`），缺口页一直没有出口，
        // 用户无法回答「哪些曲目没有语言」。该列 `ALTER TABLE tag ADD COLUMN language TEXT`
        // 可为 NULL，也可能是显式空串；没有 tag 行的曲目同样算缺（与 `no_artist` 同一口径）。
        "no_language" => base("AND COALESCE(g.language,'') = ''"),
        // 厂牌：单曲页已经展示（`tag.label`），缺口页一直没有出口，用户无法回答
        // 「哪些曲目没有厂牌」。该列 `ALTER TABLE tag ADD COLUMN label TEXT` 可为 NULL，
        // 也可能是显式空串；没有 tag 行的曲目同样算缺（与 `no_language` 同一口径）。
        "no_label" => base("AND COALESCE(g.label,'') = ''"),
        // BPM：速度分析、DJ 使用与整理模板 `{bpm}` 都要它；单曲页早已展示 `tag.bpm`，
        // 缺口页一直没有出口，用户无法回答「哪些曲目没有 BPM」。该列
        // `ALTER TABLE tag ADD COLUMN bpm INTEGER` 可为 NULL，旧数据里也可能是 0，
        // 两种形态都归入同一类；没有 tag 行的曲目同样算缺（与 `no_disc_no` 同一口径）。
        "no_bpm" => base("AND COALESCE(g.bpm,0) <= 0"),
        // ISRC：跨数据源对齐与版权识别都要它（多个源按它判同一条录音）；单曲页早已展示
        // `tag.isrc`，缺口页一直没有出口，用户无法回答「哪些曲目没有 ISRC」。该列
        // `ALTER TABLE tag ADD COLUMN isrc TEXT` 可为 NULL，也可能是显式空串；
        // 没有 tag 行的曲目同样算缺（与 `no_label` 同一口径）。
        "no_isrc" => base("AND COALESCE(g.isrc,'') = ''"),
        // 条码：跨数据源按 EAN/UPC 对齐同一张发行（与 `isrc` 的录音对齐互补）；单曲页早已
        // 展示 `tag.barcode`（`DetailPanel.tsx`），缺口页一直没有出口 —— 用户无法回答
        // 「哪些曲目没有条码」。该列 `ALTER TABLE tag ADD COLUMN barcode TEXT` 可为 NULL，
        // 也可能是显式空串；没有 tag 行的曲目同样算缺（与 `no_isrc` 同一口径）。
        "no_barcode" => base("AND COALESCE(g.barcode,'') = ''"),
        // 碟号：多碟专辑的整理模板 `{disc}` 与专辑级对齐都要它；没有 tag 行的曲目同样算缺。
        // 该列 `INTEGER` 可为 NULL，老数据里也可能是 0，两种形态都归入同一类。
        "no_disc_no" => base("AND COALESCE(g.disc_no,0) <= 0"),
        "no_tags" => base("AND g.track_id IS NULL"),
        // 孤儿记录：库里有、磁盘上没了（由文件监听发现）。
        // 清单接口的投影要取 g.title，所以这里必须和 base() 一样带上 tag join；
        // tag.track_id 是主键（至多一行），LEFT JOIN 不会让清单出现重复行。
        "orphan_track" => Some(format!(
            "FROM track t LEFT JOIN tag g ON g.track_id = t.id \
             WHERE t.library_id = {library_id} AND EXISTS ( \
             SELECT 1 FROM watch_event w WHERE w.library_id = t.library_id \
               AND w.kind='missing' AND w.status='open' AND w.rel_path = t.rel_path)"
        )),
        // 孤儿文件：磁盘上有、库里没有
        "orphan_file" => Some(format!(
            "FROM watch_event w WHERE w.library_id = {library_id} \
             AND w.kind='new' AND w.status='open'"
        )),
        _ => None,
    }
}

pub(crate) const GAP_KINDS: [&str; 20] = [
    "no_cover",
    "no_album",
    "no_album_artist",
    "no_artist",
    "no_title",
    "no_year",
    "no_genre",
    "no_track_no",
    "no_disc_no",
    "no_duration",
    "no_lyricist",
    "no_composer",
    "no_language",
    "no_label",
    "no_bpm",
    "no_isrc",
    "no_barcode",
    "no_tags",
    "orphan_track",
    "orphan_file",
];

/// 各缺口的曲目计数（给界面的「缺口」页签用，一次请求返回全部 kind 的计数）。
pub(crate) async fn api_library_gaps(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    // #1036：只读查询走独立连接，避免被扫描/写入的全局写锁拖住。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut counts = serde_json::Map::new();
    for kind in GAP_KINDS {
        let Some(from) = gap_sql(kind, id) else {
            continue;
        };
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) {from}"), [], |r| r.get(0))
            .unwrap_or(0);
        counts.insert(kind.to_string(), serde_json::json!(n));
    }
    Json(serde_json::json!({
        "library_id": id,
        "total": total,
        "counts": counts,
    }))
    .into_response()
}

/// 某个缺口的清单。
pub(crate) async fn api_library_gap_items(
    State(st): State<AppState>,
    AxumPath((id, kind)): AxumPath<(i64, String)>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let offset: i64 = q
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(0);
    let limit: i64 = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let Some(from) = gap_sql(&kind, id) else {
        return api_err(StatusCode::BAD_REQUEST, 2, "未知的缺口类型");
    };
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    // 孤儿文件没有 track 行，所以按 kind 选不同的列
    let sql = if kind == "orphan_file" {
        format!(
            "SELECT 0 AS track_id, w.rel_path, NULL AS title \
             {from} ORDER BY w.rel_path LIMIT {limit} OFFSET {offset}"
        )
    } else {
        format!(
            "SELECT t.id AS track_id, t.rel_path, g.title \
             {from} ORDER BY t.rel_path LIMIT {limit} OFFSET {offset}"
        )
    };
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(&sql)?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "track_id": r.get::<_, i64>(0)?,
                "rel_path": r.get::<_, String>(1)?,
                "title": r.get::<_, Option<String>>(2)?,
                "kind": kind,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 把一首曲目标成「文件已失」。
///
/// 与扫描时文件消失的处理一致（`status='missing'`），不顺带删行：
/// 文件可能在移动硬盘上、可能挂载断了，删了就真找不回来了。
///
/// 只读挂载不设 403（#313 / ADR-0003）：只读只拦「改音频文件」的写动作，
/// 这一条只改 `track.status` 与监听事件，不动磁盘上的任何文件。
pub(crate) async fn api_track_mark_missing(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rel: Option<(i64, String)> = conn
        .query_row(
            "SELECT library_id, rel_path FROM track WHERE id=?1",
            params![id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .ok();
    let Some((lib, rel)) = rel else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    match conn.execute("UPDATE track SET status='missing' WHERE id=?1", params![id]) {
        Ok(_) => {
            // 对应的监听事件也确认掉，否则「孤儿记录」会一直挂着
            let _ = conn.execute(
                "UPDATE watch_event SET status='acked'
                 WHERE library_id=?1 AND rel_path=?2 AND kind='missing' AND status='open'",
                params![lib, rel],
            );
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 删除空库：库里还有曲目时返回 409，先删/迁曲目再删库。
///
/// 只读挂载不设 403（ADR-0003 / #313）：只删 `library` 与 `library_root` 两表行，
/// 不动磁盘上的任何文件。闸门判据是「会不会写音频文件」，不是「是不是删除」。
pub(crate) async fn api_delete_library(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let tracks: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if tracks > 0 {
        return api_err(
            StatusCode::CONFLICT,
            2,
            format!("库里还有 {tracks} 首曲目：先删除或迁移后再删库"),
        );
    }
    let tx = match conn.unchecked_transaction() {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let a = tx.execute("DELETE FROM library_root WHERE library_id=?1", params![id]);
    let b = tx.execute("DELETE FROM library WHERE id=?1", params![id]);
    match (a, b) {
        (Ok(_), Ok(0)) => api_err(StatusCode::NOT_FOUND, 2, "库不存在"),
        (Ok(_), Ok(_)) => match tx.commit() {
            Ok(()) => Json(serde_json::json!({ "deleted": id })).into_response(),
            Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        },
        (_, Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        (Err(e), _) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 删除一首曲目：文件进回收站（不顺带删库行），只读模式 403。
pub(crate) async fn api_delete_track(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝删除");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let lib: Option<i64> = conn
        .query_row(
            "SELECT library_id FROM track WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    let Some(lib) = lib else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
            params![lib],
            |r| r.get(0),
        )
        .ok();
    let Some(root) = root.or_else(|| {
        st.music_dir
            .as_ref()
            .map(|m| m.to_string_lossy().into_owned())
    }) else {
        return api_err(StatusCode::CONFLICT, 2, "库根未注册");
    };
    match trash::delete_to_trash(&conn, std::path::Path::new(&root), lib, id, "ui") {
        Ok(row) => Json(row).into_response(),
        Err(trash::TrashError::NotFound) => api_err(StatusCode::NOT_FOUND, 1, "文件不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "gaps_tests.rs"]
mod tests;
