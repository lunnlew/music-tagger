//! 历史版本域：全库写入时间线（#875 / 父单 #1 切片）。
//!
//! 历史页原本只有单曲版本链（`GET /api/tracks/{id}/versions`），没有「全库最近写入了什么」的入口，
//! 于是直接打开 `/history` 只有一屏空状态。这里补一个只读的全局列表：
//! `tag_version`（每首每次写入一行）+ `commit_log`（actor/reason），按版本 id 倒序分页。
//!
//! 只读、不碰写入闸门；`tags_json` 直接解析标题/艺术家，不依赖 `track`/`tag` 行还在不在
//! （曲目被删后历史仍可读，正是「回退不会丢历史」的另一面）。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::Connection;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;

/// 一页最多给多少条：界面只用来「看最近写了什么」，不承担导出。
const MAX_LIMIT: i64 = 200;
const DEFAULT_LIMIT: i64 = 50;

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TimelineQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /api/versions?limit=&offset=`：全库最近写入，按版本 id 倒序。
pub(crate) async fn api_versions_timeline(
    State(st): State<AppState>,
    Query(q): Query<TimelineQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match timeline(
        &conn,
        q.limit.unwrap_or(DEFAULT_LIMIT),
        q.offset.unwrap_or(0),
    ) {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 纯查询：把 `limit` 夹到 `1..=MAX_LIMIT`、`offset` 负值归 0 后取一页。
///
/// `actor`/`reason` 来自 `commit_log`；老数据/导入数据没有 commit 行时是 `null`，
/// 界面按 `versionOrigin` 的既有口径兜底，不让整页报错。
pub(crate) fn timeline(
    conn: &Connection,
    limit: i64,
    offset: i64,
) -> rusqlite::Result<serde_json::Value> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let offset = offset.max(0);
    let total: i64 = conn.query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT v.id, v.track_id, v.created_at, v.tags_json, l.actor, l.reason
         FROM tag_version v
         LEFT JOIN commit_log l ON l.id = v.commit_id
         ORDER BY v.id DESC
         LIMIT ?1 OFFSET ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![limit, offset], |r| {
        let tags_json: String = r.get(3)?;
        let tags: serde_json::Value = serde_json::from_str(&tags_json).unwrap_or_default();
        let text = |key: &str| {
            tags.get(key)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        Ok(serde_json::json!({
            "version_id": r.get::<_, i64>(0)?,
            "track_id": r.get::<_, i64>(1)?,
            "created_at": r.get::<_, i64>(2)?,
            "title": text("title"),
            "artist": text("artist"),
            "actor": r.get::<_, Option<String>>(4)?,
            "reason": r.get::<_, Option<String>>(5)?,
        }))
    })?;
    let items: Vec<serde_json::Value> = rows.collect::<Result<_, _>>()?;
    Ok(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    fn state() -> AppState {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir: std::path::PathBuf::from("."),
            db_path: std::path::PathBuf::from(":memory:"),
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(crate::auth::Auth::new(Some("t".into()), None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// 直接往内存库塞一条版本；`commit` 给 `None` 用来覆盖「老数据没有 commit 行」。
    /// `tag_version.track_id` 有外键，所以要先把 library/track 行补齐。
    fn seed_version(conn: &Connection, track_id: i64, title: &str, commit: Option<i64>) {
        conn.execute(
            "INSERT OR IGNORE INTO library (id, name, base_dir) VALUES (1, 'lib', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?3)",
            rusqlite::params![
                track_id,
                format!("k{track_id}"),
                format!("a/{track_id}.flac")
            ],
        )
        .unwrap();
        let tags = serde_json::json!({ "title": title, "artist": "E2E Artist" });
        conn.execute(
            "INSERT INTO tag_version (track_id, commit_id, tags_hash, tags_json, snapshot)
             VALUES (?1, ?2, 'h', ?3, NULL)",
            rusqlite::params![track_id, commit, tags.to_string()],
        )
        .unwrap();
    }

    fn seed_commit(conn: &Connection, actor: &str, reason: &str) -> i64 {
        conn.execute(
            "INSERT INTO commit_log (library_id, actor, reason) VALUES (NULL, ?1, ?2)",
            rusqlite::params![actor, reason],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    async fn get(st: &AppState, query: &str) -> serde_json::Value {
        let app = crate::routes::build(st.clone());
        let res = app
            .oneshot(
                axum::http::Request::get(format!("/api/versions{query}"))
                    .header("authorization", "Bearer t")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        serde_json::from_slice(body.as_ref()).unwrap()
    }

    /// 验收 1：倒序 + total + 分页 + 夹取。造 3 条（两条同一 commit），
    /// `limit=2` 只回最新两条；`offset=2` 回最老一条；`limit=999` 回 200（这里只有 3 条，
    /// 断言的是回包里 echo 的生效 limit，而不是条数）。
    #[tokio::test]
    async fn timeline_is_ordered_paged_and_clamped() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let c = seed_commit(&conn, "scrape", "api-patch");
            seed_version(&conn, 11, "第一首", Some(c));
            seed_version(&conn, 12, "第二首", Some(c));
            seed_version(&conn, 13, "第三首", Some(c));
        }

        let page = get(&st, "?limit=2&offset=0").await;
        assert_eq!(page["total"], 3, "total 是全库版本数：{page:?}");
        let items = page["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 2, "limit=2 只回两条：{page:?}");
        assert_eq!(items[0]["version_id"], 3, "按版本 id 倒序（最新在前）");
        assert_eq!(items[1]["version_id"], 2);
        assert_eq!(items[0]["title"], "第三首", "标题取自该版本的 tags_json");
        assert_eq!(items[0]["artist"], "E2E Artist");
        assert_eq!(items[0]["actor"], "scrape");
        assert_eq!(items[0]["reason"], "api-patch");

        let second = get(&st, "?limit=2&offset=2").await;
        let items = second["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 1, "offset=2 只剩最老一条：{second:?}");
        assert_eq!(items[0]["version_id"], 1);

        let clamped = get(&st, "?limit=999&offset=-1").await;
        assert_eq!(clamped["limit"], 200, "limit 上限 200");
        assert_eq!(clamped["offset"], 0, "负 offset 归 0");

        let floor = get(&st, "?limit=0").await;
        assert_eq!(floor["limit"], 1, "limit=0 夹到 1，不是 0 条");
    }

    /// 验收 2：缺 commit 行的老数据不整页报错，actor/reason 为 null。
    #[tokio::test]
    async fn timeline_tolerates_versions_without_commit() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            seed_version(&conn, 21, "没来源的旧记录", None);
        }
        let page = get(&st, "").await;
        let items = page["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["actor"], serde_json::Value::Null);
        assert_eq!(items[0]["reason"], serde_json::Value::Null);
        assert_eq!(items[0]["title"], "没来源的旧记录");
    }

    /// 空库：不是错误，回 0 条 + total 0（界面据此显示空状态）。
    #[tokio::test]
    async fn timeline_is_empty_on_fresh_library() {
        let st = state();
        let page = get(&st, "").await;
        assert_eq!(page["total"], 0);
        assert_eq!(page["items"].as_array().expect("items 数组").len(), 0);
        assert_eq!(page["limit"], DEFAULT_LIMIT);
    }

    /// 鉴权：路由必须挂在 `require_auth` 层**之内** —— 没有会话头一律 401。
    /// 反例（验证会话实测）：把 `.route("/api/versions", …)` 挪到 `.layer(require_auth)` 之后，
    /// 本机任意进程都能读全库写入历史，而上面三条用例仍然全绿。
    #[tokio::test]
    async fn timeline_requires_auth() {
        let st = state();
        let app = crate::routes::build(st);
        let res = app
            .oneshot(
                axum::http::Request::get("/api/versions")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
}
