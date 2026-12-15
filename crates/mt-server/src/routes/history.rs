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
    // #1036：只读查询走独立连接，避免被扫描/写入的全局写锁拖住。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    match timeline(
        &conn,
        q.limit.unwrap_or(DEFAULT_LIMIT),
        q.offset.unwrap_or(0),
    ) {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 两个版本的 `tags_json` 之间**变化了哪些字段 key**（#984）。
///
/// 判定口径刻意与界面一致（`web/src/features/history/HistoryPage.tsx` 的 `val()`）：
/// `null`、缺键、空串都算「没有值」，互相之间**不算**变化；
/// 数字与字符串按文本比较（`year: 1999` 与 `"1999"` 是同一个值，老版本把数字存成字符串）。
///
/// 只比 `tags_json` 的键——`created_at` / `tags_hash` 之类不在里面，写入时间变了不算字段变化。
/// 未知 key 原样返回（界面决定怎么显示），**不静默丢弃**：漏报比显示一个原始 key 更糟。
fn changed_fields(prev: &serde_json::Value, cur: &serde_json::Value) -> Vec<String> {
    fn norm(v: Option<&serde_json::Value>) -> String {
        match v {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        }
    }
    let empty = serde_json::Map::new();
    let prev_obj = prev.as_object().unwrap_or(&empty);
    let cur_obj = cur.as_object().unwrap_or(&empty);
    let mut keys: Vec<&String> = cur_obj.keys().chain(prev_obj.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| norm(prev_obj.get(*k)) != norm(cur_obj.get(*k)))
        .cloned()
        .collect()
}

/// 纯查询：把 `limit` 夹到 `1..=MAX_LIMIT`、`offset` 负值归 0 后取一页。
///
/// `actor`/`reason` 来自 `commit_log`；老数据/导入数据没有 commit 行时是 `null`，
/// 界面按 `versionOrigin` 的既有口径兜底，不让整页报错。
///
/// 每行还带 `changed`（相对**同一曲目上一版**变了的字段 key）与 `baseline`
/// （该曲目没有更早的版本）：界面靠它回答「这次写入改了什么」，不用点进单曲版本链（#984）。
pub(crate) fn timeline(
    conn: &Connection,
    limit: i64,
    offset: i64,
) -> rusqlite::Result<serde_json::Value> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let offset = offset.max(0);
    let total: i64 = conn.query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))?;
    // 上一版用**同一曲目 id 更小**的那一行（`created_at` 秒级会撞，id 才严格有序）。
    let mut stmt = conn.prepare(
        "SELECT v.id, v.track_id, v.created_at, v.tags_json, l.actor, l.reason,
                (SELECT p.tags_json FROM tag_version p
                  WHERE p.track_id = v.track_id AND p.id < v.id
                  ORDER BY p.id DESC LIMIT 1) AS prev_tags_json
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
        let prev_json: Option<String> = r.get(6)?;
        let (changed, baseline) = match prev_json {
            // 更早的版本被清理掉了也走这一支：界面说「首次写入」而不是「无字段变化」，
            // 与「两版确实一模一样」区分开。
            None => (Vec::new(), true),
            Some(raw) => {
                let prev: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
                (changed_fields(&prev, &tags), false)
            }
        };
        Ok(serde_json::json!({
            "version_id": r.get::<_, i64>(0)?,
            "track_id": r.get::<_, i64>(1)?,
            "created_at": r.get::<_, i64>(2)?,
            "title": text("title"),
            "artist": text("artist"),
            "actor": r.get::<_, Option<String>>(4)?,
            "reason": r.get::<_, Option<String>>(5)?,
            "changed": changed,
            "baseline": baseline,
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
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // read_conn 会按 db_path 另开连接；测试库必须是文件（`:memory:` 打不开同一份库）。
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!(
                "mt-history-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir: dir,
            db_path,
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
        seed_track(conn, track_id);
        let tags = serde_json::json!({ "title": title, "artist": "E2E Artist" });
        seed_version_tags(conn, track_id, &tags, commit);
    }

    /// 只补 library/track 行（同一曲目要插第二条版本时用——`track` 主键不能重复插）。
    fn seed_track(conn: &Connection, track_id: i64) {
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
    }

    /// 按给定 `tags_json` 插一条版本（字段级 diff 的用例要自己控制标签内容）。
    fn seed_version_tags(
        conn: &Connection,
        track_id: i64,
        tags: &serde_json::Value,
        commit: Option<i64>,
    ) {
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

    /// #984 验收 1/2：同一曲目连写两版 ⇒ 最新一条的 `changed` 只含真正变化的 key，
    /// 更早那条是首版（`baseline=true`，`changed=[]`）。
    ///
    /// 反例（会打红本用例）：把 `p.id < v.id` 改成 `p.id <= v.id`（自己跟自己比 ⇒ 恒 `changed=[]`），
    /// 或去掉 `p.track_id = v.track_id`（拿别的曲目比 ⇒ 出现不该有的 key）。
    #[tokio::test]
    async fn timeline_reports_changed_fields_against_previous_version() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            seed_track(&conn, 31);
            seed_version_tags(
                &conn,
                31,
                &serde_json::json!({ "title": "旧标题", "artist": "E2E Artist" }),
                None,
            );
            seed_version_tags(
                &conn,
                31,
                &serde_json::json!({ "title": "新标题", "artist": "E2E Artist" }),
                None,
            );
        }

        let page = get(&st, "").await;
        let items = page["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0]["changed"],
            serde_json::json!(["title"]),
            "只有标题变了：{}",
            items[0]
        );
        assert_eq!(items[0]["baseline"], false, "有上一版不算首版");
        assert_eq!(
            items[1]["changed"],
            serde_json::json!([]),
            "首版没有上一版可 diff：{}",
            items[1]
        );
        assert_eq!(items[1]["baseline"], true, "首版要能和「无字段变化」区分开");
    }

    /// #984 验收 4：`null` / 缺键 / 空串都当「没有值」，互相之间不算变化；
    /// 数字与字符串按文本比（老版本把 `year` 存成字符串）。另一个曲目的版本不串味。
    #[tokio::test]
    async fn timeline_changed_fields_ignore_blank_and_missing_values() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            seed_track(&conn, 41);
            seed_version_tags(
                &conn,
                41,
                &serde_json::json!({ "title": "歌", "genre": null }),
                None,
            );
            seed_version_tags(
                &conn,
                41,
                &serde_json::json!({ "title": "歌", "genre": "", "year": 1999 }),
                None,
            );
            seed_version_tags(
                &conn,
                41,
                &serde_json::json!({ "title": "歌", "genre": "", "year": "1999" }),
                None,
            );
            // 另一首曲目：它的版本不该被拿来跟 41 比。
            seed_version(&conn, 42, "另一首", None);
        }

        let page = get(&st, "").await;
        let items = page["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 4);

        let by_track = |track: i64| -> Vec<&serde_json::Value> {
            items.iter().filter(|r| r["track_id"] == track).collect()
        };
        let t41 = by_track(41);
        assert_eq!(t41.len(), 3);
        assert_eq!(
            t41[0]["changed"],
            serde_json::json!([]),
            "1999 与 \"1999\" 同值、空串与缺键同值 ⇒ 没有字段变化：{}",
            t41[0]
        );
        assert_eq!(t41[0]["baseline"], false, "有上一版，只是没有变化");
        assert_eq!(
            t41[1]["changed"],
            serde_json::json!(["year"]),
            "genre: null → \"\" 不算变化，只有新增的 year 算：{}",
            t41[1]
        );
        assert_eq!(t41[2]["baseline"], true);

        let t42 = by_track(42);
        assert_eq!(t42.len(), 1);
        assert_eq!(
            t42[0]["baseline"], true,
            "另一个曲目的版本不能被当成它的上一版：{}",
            t42[0]
        );
    }

    /// #984：未知 key（老版本没有、界面也不认识）也要报出来，不能静默丢弃。
    #[test]
    fn changed_fields_reports_unknown_keys_and_ignores_order() {
        let prev = serde_json::json!({ "title": "同一首", "barcode": "111" });
        let cur = serde_json::json!({ "barcode": "222", "title": "同一首" });
        assert_eq!(changed_fields(&prev, &cur), vec!["barcode".to_string()]);
        assert_eq!(changed_fields(&cur, &cur), Vec::<String>::new());
        // 非法/非对象的值按「没有标签」处理，不 panic。
        assert_eq!(
            changed_fields(&serde_json::Value::Null, &cur),
            vec!["barcode".to_string(), "title".to_string()]
        );
    }
}
