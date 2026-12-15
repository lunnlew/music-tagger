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
#[path = "history_tests.rs"]
mod tests;
