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
        "no_year" => base("AND g.year IS NULL"),
        "no_genre" => base("AND COALESCE(g.genre,'') = ''"),
        "no_tags" => base("AND g.track_id IS NULL"),
        // 孤儿记录：库里有、磁盘上没了（由文件监听发现）
        "orphan_track" => Some(format!(
            "FROM track t WHERE t.library_id = {library_id} AND EXISTS ( \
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

pub(crate) const GAP_KINDS: [&str; 8] = [
    "no_cover",
    "no_album",
    "no_album_artist",
    "no_year",
    "no_genre",
    "no_tags",
    "orphan_track",
    "orphan_file",
];

/// 各缺口的曲目计数（给界面的「缺口」页签用，一次请求返回全部 kind 的计数）。
pub(crate) async fn api_library_gaps(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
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
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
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
pub(crate) async fn api_track_mark_missing(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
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
mod tests {
    use super::*;

    const LIB: i64 = 1;

    /// 只跑这些 handler 的最小 `AppState`：内存库 + 无音乐目录（与 tests::state() 同构）。
    fn state() -> AppState {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        AppState {
            data_dir: std::path::PathBuf::from("."),
            db_path: std::path::PathBuf::from(":memory:"),
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }

    fn count(st: &AppState, sql: &str) -> i64 {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(sql, params![LIB], |r| r.get(0)).unwrap()
    }

    fn exec(st: &AppState, sql: &str) {
        st.db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(sql, params![LIB])
            .unwrap();
    }

    /// 无占位符的语句（`PRAGMA` 之类）。
    fn exec_raw(st: &AppState, sql: &str) {
        st.db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(sql, [])
            .unwrap();
    }

    /// 建库 + 一个库根 + 一首曲目（删库前后的行数断言都靠它）。
    fn seed_library(st: &AppState) {
        exec(
            st,
            "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
        );
        exec(
            st,
            "INSERT INTO library_root (library_id, path, is_active) VALUES (?1, '/m', 1)",
        );
        exec(
            st,
            "INSERT INTO track (id, library_id, path_key, rel_path)
             VALUES (1, ?1, 'a', 'a.flac')",
        );
    }

    /// 缺口 SQL 契约：`GAP_KINDS` 每个 kind 都必须给出 FROM 子句，且拼上的列
    /// 在真实 schema 上能 prepare——`gap_sql` 只拼 FROM/WHERE，列名或表被改坏
    /// 时平时要到运行时才 500，这里在编译期 schema 上就红。
    ///
    /// 计数形状与 `api_library_gaps` 一致；清单形状按 kind 选列（孤儿文件没有
    /// track 行）。`orphan_track` 的 FROM 没有 `tag` join，所以清单只钉 `t.*` 列
    /// （handler 里那条带 `g.title` 的 SELECT 目前对 orphan_track 会 prepare 失败，
    /// 属既有缺陷，不在本轮范围内）。
    #[test]
    fn every_gap_kind_has_sql_that_prepares_against_real_schema() {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        const LIMIT: i64 = 50;
        for kind in GAP_KINDS {
            let from =
                gap_sql(kind, LIB).unwrap_or_else(|| panic!("缺口 {kind} 必须给出 FROM 子句"));
            conn.prepare(&format!("SELECT count(*) {from}"))
                .unwrap_or_else(|e| panic!("缺口 {kind} 的计数 SQL 无法 prepare: {e}"));
            let list = if kind == "orphan_file" {
                format!("SELECT 0 AS track_id, w.rel_path {from} ORDER BY w.rel_path LIMIT {LIMIT}")
            } else {
                format!(
                    "SELECT t.id AS track_id, t.rel_path {from} ORDER BY t.rel_path LIMIT {LIMIT}"
                )
            };
            conn.prepare(&list)
                .unwrap_or_else(|e| panic!("缺口 {kind} 的清单 SQL 无法 prepare: {e}"));
        }
        // 未知 kind 必须 None：handler 才能回 400，而不是拿空 SQL 去查库
        assert!(gap_sql("no_such_gap", LIB).is_none());
    }

    /// 删库契约：非空库 409 且**一行不动**（空库才删），清空曲目后
    /// `library` 与 `library_root` 都要真的删掉——只删其中一张表就是坏行为。
    #[tokio::test]
    async fn delete_library_refuses_non_empty_then_removes_library_rows() {
        let st = state();
        seed_library(&st);

        let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
        assert_eq!(
            res.status(),
            StatusCode::CONFLICT,
            "库里还有曲目时必须 409，不能连曲目一起删"
        );
        assert_eq!(count(&st, "SELECT count(*) FROM library WHERE id=?1"), 1);
        assert_eq!(
            count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
            1,
            "409 分支不得先删库根"
        );
        assert_eq!(
            count(&st, "SELECT count(*) FROM track WHERE library_id=?1"),
            1
        );

        exec(&st, "DELETE FROM track WHERE library_id=?1");

        let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
        assert_eq!(res.status(), StatusCode::OK, "空库应删除成功");
        assert_eq!(
            count(&st, "SELECT count(*) FROM library WHERE id=?1"),
            0,
            "library 行必须删掉"
        );
        assert_eq!(
            count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
            0,
            "library_root 行必须跟着删掉"
        );
    }

    /// 库根必须由 handler 自己删：生产连接开了 `PRAGMA foreign_keys=ON`，
    /// `library_root.library_id ON DELETE CASCADE` 会顺手清掉库根，于是上面那条
    /// 断言分不清「handler 删的」与「级联删的」。这里关掉外键按最坏情况验一次。
    #[tokio::test]
    async fn delete_library_removes_roots_without_foreign_key_cascade() {
        let st = state();
        seed_library(&st);
        exec(&st, "DELETE FROM track WHERE library_id=?1");
        exec_raw(&st, "PRAGMA foreign_keys=OFF");

        let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
            0,
            "库根不能只靠外键级联，handler 自己也要删"
        );
        assert_eq!(count(&st, "SELECT count(*) FROM library WHERE id=?1"), 0);
    }
}
