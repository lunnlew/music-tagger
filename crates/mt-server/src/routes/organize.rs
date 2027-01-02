//! 整理（organize）与回收站（trash）域。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;

use crate::AppState;
use crate::api_err;
use crate::organize::OrganizeStrategy;
use crate::routes::library::OrganizeReq;
use crate::trash;
use crate::{JobFlow, spawn_job};

/// 解析整理策略：未提供 = 旧调用方默认 `Skip`；只认 `skip` / `keep-both`。
///
/// 返回 Err 时由调用方回 400（非法值不能静默回落到跳过）。
fn strategy_of(req: &OrganizeReq) -> Result<OrganizeStrategy, String> {
    match req.strategy.as_deref() {
        None => Ok(OrganizeStrategy::Skip),
        Some(raw) => OrganizeStrategy::parse(raw)
            .ok_or_else(|| format!("不支持的整理策略：{raw}（支持 skip / keep-both）")),
    }
}

pub(crate) async fn api_list_trash(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match trash::list(&conn, 200) {
        Ok(items) => Json(serde_json::json!({ "items": items })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_organize_plan(
    State(st): State<AppState>,
    Json(req): Json<OrganizeReq>,
) -> Response {
    let strategy = match strategy_of(&req) {
        Ok(s) => s,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, 2, msg),
    };
    let tpl = req
        .template
        .as_deref()
        .unwrap_or(crate::organize::DEFAULT_TEMPLATE)
        .to_string();
    // 只读预演**不能**拿全局 `db` 锁：大库（94k 首实测 55–327 秒）建计划期间要逐首读
    // 标签、查锁、探测目标路径，握着那把锁会让所有 `db.lock()` 接口（`/healthz`
    // 深检、曲库、任务中心）一起排队，界面看起来就是整站卡死。
    // 用独立只读连接（WAL 多连接可读）+ spawn_blocking：慢也只慢这一条请求，
    // 且计算不占 tokio worker 线程。
    let st_bg = st.clone();
    let planned = tokio::task::spawn_blocking(move || {
        let conn = st_bg.read_conn()?;
        let rows = match strategy {
            OrganizeStrategy::Skip => crate::organize::plan_organize(&conn, &tpl),
            OrganizeStrategy::KeepBoth => {
                crate::organize::plan_organize_with_strategy(&conn, &tpl, strategy)
            }
        };
        Some(rows.map_err(|e| e.to_string()))
    })
    .await;
    match planned {
        Ok(Some(Ok(rows))) => {
            let ok = rows.iter().filter(|r| r.status == "ok").count();
            // #487 验收 1 后半：「恢复上次」是否有内容可撤销由反向清单决定。
            let reversible = crate::organize::has_reverse_journal(&st.data_dir);
            Json(serde_json::json!({ "rows": rows, "ok": ok, "reversible": reversible }))
                .into_response()
        }
        Ok(Some(Err(e))) => api_err(StatusCode::BAD_REQUEST, 2, e),
        Ok(None) => api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_organize_apply(
    State(st): State<AppState>,
    Json(req): Json<OrganizeReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝移动");
    }
    let strategy = match strategy_of(&req) {
        Ok(s) => s,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, 2, msg),
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let tpl = req
        .template
        .as_deref()
        .unwrap_or(crate::organize::DEFAULT_TEMPLATE);
    let planned = match strategy {
        OrganizeStrategy::Skip => crate::organize::plan_organize(&conn, tpl),
        OrganizeStrategy::KeepBoth => {
            crate::organize::plan_organize_with_strategy(&conn, tpl, strategy)
        }
    };
    let rows = match planned {
        Ok(r) => r,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e.to_string()),
    };
    let applied = match strategy {
        OrganizeStrategy::Skip => crate::organize::apply_organize(&conn, &st.data_dir, &rows),
        OrganizeStrategy::KeepBoth => {
            crate::organize::apply_organize_with_strategy(&conn, &st.data_dir, &rows, strategy)
        }
    };
    match applied {
        Ok(rep) => Json(rep).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_organize_reverse(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝移动");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match crate::organize::reverse_organize(&conn, &st.data_dir) {
        Ok(rep) => Json(rep).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) fn trash_root_of(
    conn: &rusqlite::Connection,
    trash_id: i64,
) -> Option<std::path::PathBuf> {
    let lib: Option<i64> = conn
        .query_row(
            "SELECT library_id FROM trash WHERE id=?1",
            params![trash_id],
            |r| r.get(0),
        )
        .ok();
    let lib = lib?;
    conn.query_row(
        "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
        params![lib],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(std::path::PathBuf::from)
}

pub(crate) async fn api_restore_trash(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝恢复");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let exists: bool = conn
        .query_row("SELECT count(*) FROM trash WHERE id=?1", params![id], |r| {
            r.get::<_, i64>(0)
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if !exists {
        return api_err(StatusCode::NOT_FOUND, 1, "条目不存在");
    }
    let root = match trash_root_of(&conn, id).or_else(|| st.music_dir.clone()) {
        Some(r) => r,
        None => return api_err(StatusCode::CONFLICT, 2, "找不到该条目的库根"),
    };
    match trash::restore(&conn, &root, id) {
        Ok(row) => Json(row).into_response(),
        Err(trash::TrashError::NotFound) => api_err(StatusCode::NOT_FOUND, 1, "条目或文件不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_purge_trash(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝清理");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut roots: Vec<std::path::PathBuf> = {
        let mut stmt =
            match conn.prepare("SELECT DISTINCT path FROM library_root WHERE is_active=1") {
                Ok(s) => s,
                Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
            };
        match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(rows) => rows
                .filter_map(Result::ok)
                .map(std::path::PathBuf::from)
                .collect(),
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        }
    };
    if let Some(m) = &st.music_dir {
        roots.push(m.clone());
    }
    drop(conn);

    // 真删文件，SMB 上可能很慢——进后台任务，按根回报进度、可取消
    let db_path = st.db_path.clone();
    let total_roots = roots.len() as i64;
    let job_id = match spawn_job(&st, "trash-purge", total_roots, move |ctx| {
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let mut purged = 0usize;
        let mut errors: Vec<String> = Vec::new();
        for (i, r) in roots.iter().enumerate() {
            ctx.message(&format!("正在清理 {}/{}", i + 1, roots.len()));
            if matches!(ctx.tick(), JobFlow::Cancelled) {
                let payload = serde_json::json!({ "purged": purged, "cancelled": true });
                ctx.finish("cancelled", &payload.to_string());
                return;
            }
            match trash::purge_expired(&conn, r) {
                Ok(n) => purged += n,
                Err(e) => {
                    if errors.len() < 10 {
                        errors.push(format!("{}: {e}", r.display()));
                    }
                }
            }
            ctx.progress(i as i64 + 1, total_roots);
        }
        let payload = serde_json::json!({ "purged": purged, "errors": errors });
        ctx.finish("done", &payload.to_string());
    }) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    Json(serde_json::json!({ "ok": true, "job_id": job_id })).into_response()
}
