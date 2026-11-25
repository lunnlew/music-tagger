//! 文件监听（watch）域：状态、配置、事件与确认。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;

use crate::AppState;
use crate::api_err;
use rusqlite::Connection;

/// 跑一轮文件监听：每个库根 readdir 一遍，与库里的记录比对。
///
/// 返回新记录的事件数。只写 watch_event，不动 track 表。
pub(crate) fn watch_tick(db: &Arc<std::sync::Mutex<Connection>>, exts: &[String]) -> usize {
    let roots: Vec<(i64, String)> = {
        let Ok(conn) = db.lock() else { return 0 };
        let mut out = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT library_id, path FROM library_root ORDER BY library_id")
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            out = rows.flatten().collect();
        }
        out
    };
    // 新增文件必须「连续稳定」才记录：正在拷贝的半个文件不该被报成新增。
    // 这里接上已有的 PollWatcher（它本来就是干这个的，之前一直没人用）。
    static WATCHER: std::sync::OnceLock<std::sync::Mutex<crate::watch::PollWatcher>> =
        std::sync::OnceLock::new();
    let watcher =
        WATCHER.get_or_init(|| std::sync::Mutex::new(crate::watch::PollWatcher::default()));
    let cfg = crate::watch::WatchCfg { settle_ms: 5000 };

    let mut total = 0usize;
    for (lib, root) in roots {
        let root_path = std::path::Path::new(&root);
        let disk = crate::watch::snapshot_root(root_path, exts);
        let known = {
            let Ok(conn) = db.lock() else { return total };
            crate::watch::db_paths(&conn, lib)
        };
        let mut d = crate::watch::diff(&disk, &known);
        if d.added.is_empty() && d.missing.is_empty() {
            continue;
        }

        // 只把「候选新增」喂给 PollWatcher（数量少，stat 得起），
        // 返回 Stable 的才是真的落定，可以记录。
        if !d.added.is_empty() {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_millis() as i64)
                .unwrap_or(0);
            let snap: Vec<(std::path::PathBuf, u64, i64)> = d
                .added
                .iter()
                .filter_map(|rel| {
                    let abs = root_path.join(rel);
                    let m = std::fs::metadata(&abs).ok()?;
                    let mt = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|x| x.as_millis() as i64)
                        .unwrap_or(0);
                    Some((abs, m.len(), mt))
                })
                .collect();
            let stable: Vec<String> = {
                let Ok(mut w) = watcher.lock() else { continue };
                w.poll(now_ms, &snap, cfg)
                    .into_iter()
                    .filter_map(|e| match e {
                        crate::watch::WatchEvent::Stable(abs) => {
                            abs.strip_prefix(root_path).ok().map(|r| {
                                r.components()
                                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                                    .collect::<Vec<_>>()
                                    .join("/")
                            })
                        }
                        _ => None,
                    })
                    .collect()
            };
            d.added = stable;
            if d.added.is_empty() && d.missing.is_empty() {
                continue;
            }
        }
        let Ok(conn) = db.lock() else { return total };
        match crate::watch::record(&conn, lib, std::path::Path::new(&root), &d) {
            Ok(n) => total += n,
            Err(e) => tracing::warn!(error = %e, lib, "watch: 写入事件失败"),
        }
    }
    // 记最后活动时间：界面要显示「上次检查」
    if let Ok(conn) = db.lock() {
        let _ = conn.execute(
            "INSERT INTO preference (key, value, updated_at)
             VALUES ('watch.last_run', CAST(unixepoch() AS TEXT), unixepoch())
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            [],
        );
    }
    total
}

/// 监听状态：开关、间隔、上次检查、待处理事件数。
pub(crate) async fn api_watch_status(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let open = count("SELECT count(*) FROM watch_event WHERE status='open'");
    let new_n = count("SELECT count(*) FROM watch_event WHERE status='open' AND kind='new'");
    let missing = count("SELECT count(*) FROM watch_event WHERE status='open' AND kind='missing'");
    let last_run: Option<i64> = conn
        .query_row(
            "SELECT value FROM preference WHERE key='watch.last_run'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| s.parse().ok());
    Json(serde_json::json!({
        "enabled": crate::config::cached_bool("watch.enabled"),
        "interval_sec": crate::config::cached_i64("watch.interval_sec").unwrap_or(300),
        "last_run": last_run,
        "open": open,
        "new": new_n,
        "missing": missing,
    }))
    .into_response()
}

/// 改监听开关 / 间隔。
pub(crate) async fn api_watch_config(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = req.get("enabled").and_then(|v| v.as_bool())
        && let Err(e) = crate::config::save(&conn, "watch.enabled", Some(if v { "1" } else { "0" }))
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(v) = req.get("interval_sec").and_then(|v| v.as_i64()) {
        // 下限 30 秒：一轮要遍历所有库根，太密会把网络盘打满
        let v = v.clamp(30, 86_400);
        if let Err(e) = crate::config::save(&conn, "watch.interval_sec", Some(&v.to_string())) {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
        }
    }
    crate::config::reload(&conn);
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// 监听发现的变化清单。`?status=open|all`。
pub(crate) async fn api_watch_events(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let all = q.get("status").map(|s| s == "all").unwrap_or(false);
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let sql = if all {
        "SELECT id, library_id, rel_path, kind, size, mtime, status, created_at
         FROM watch_event ORDER BY id DESC LIMIT 300"
    } else {
        "SELECT id, library_id, rel_path, kind, size, mtime, status, created_at
         FROM watch_event WHERE status='open' ORDER BY id DESC LIMIT 300"
    };
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(sql)?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "library_id": r.get::<_, i64>(1)?,
                "rel_path": r.get::<_, String>(2)?,
                "kind": r.get::<_, String>(3)?,
                "size": r.get::<_, Option<i64>>(4)?,
                "mtime": r.get::<_, Option<i64>>(5)?,
                "status": r.get::<_, String>(6)?,
                "created_at": r.get::<_, i64>(7)?,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 确认一条变化（不再提示）。
pub(crate) async fn api_watch_ack(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE watch_event SET status='acked' WHERE id=?1",
        params![id],
    ) {
        Ok(0) => api_err(StatusCode::NOT_FOUND, 1, "记录不存在"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 全部确认。
pub(crate) async fn api_watch_ack_all(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE watch_event SET status='acked' WHERE status='open'",
        [],
    ) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "acked": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
