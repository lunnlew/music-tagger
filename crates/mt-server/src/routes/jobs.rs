//! 任务（jobs）的 HTTP handlers：列表、详情、建任务、暂停/恢复/取消、SSE 进度流。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动，handler 改为 `pub(crate)`
//! 供 router 引用。`phase` 字段是 T93 的进度口径修复。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::{AppState, api_err, notify};

pub(crate) async fn get_job(State(st): State<AppState>, AxumPath(id): AxumPath<i32>) -> Response {
    // 只读查询走独立连接：全局那把 Mutex 被扫描/补标签的写事务占住时，
    // 前端轮询任务会被拖到 3~11 秒（真实 NAS 复测踩过）；WAL 下读写本可并发。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    let row = conn.query_row(
        "SELECT id, kind, status, progress, total, error, created_at, heartbeat_at, payload_json,
                message
         FROM job WHERE id = ?1",
        rusqlite::params![id],
        |r| {
            Ok(mt_api::JobDto {
                id: r.get(0)?,
                kind: r.get(1)?,
                status: r.get(2)?,
                progress: r.get(3)?,
                total: r.get(4)?,
                error: r.get(5)?,
                created_at: r.get(6)?,
                heartbeat_at: r.get(7)?,
                payload: r.get(8)?,
                message: r.get(9)?,
            })
        },
    );
    match row {
        Ok(job) => Json(job).into_response(),
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            api_err(StatusCode::NOT_FOUND, 1, "任务不存在")
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreateJobReq {
    kind: String,
    steps: Option<i64>,
}

pub(crate) async fn create_job(
    State(st): State<AppState>,
    Json(req): Json<CreateJobReq>,
) -> Response {
    if req.kind != "demo" {
        return api_err(StatusCode::BAD_REQUEST, 2, "未知任务类型");
    }
    let steps = req.steps.unwrap_or(100).clamp(1, 10_000);
    let hub = st.jobs.clone();
    let spawned = hub.spawn("demo", steps, move |ctl| async move {
        for _ in 0..steps {
            ctl.checkpoint().await?;
            ctl.advance(1);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Ok(())
    });
    match spawned {
        Ok(id) => Json(serde_json::json!({ "id": id })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn job_pause(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i32>,
) -> StatusCode {
    st.jobs.pause(id);
    StatusCode::NO_CONTENT
}

pub(crate) async fn job_resume(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i32>,
) -> StatusCode {
    st.jobs.resume(id);
    StatusCode::NO_CONTENT
}

pub(crate) async fn job_cancel(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i32>,
) -> StatusCode {
    st.jobs.cancel(id);
    if let Ok(conn) = st.db.lock() {
        let _ = notify::push(&conn, "warn", "任务已取消", Some(&format!("任务 #{id}")));
    }
    // 后台扫描线程每 20 个文件检查一次该标记，置位后尽快退出
    if let Some(flag) = st
        .cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(id as i64))
    {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    StatusCode::NO_CONTENT
}

/// SSE 进度流（100ms 节流来自 JobCtl）。
pub(crate) async fn events(
    State(st): State<AppState>,
) -> axum::response::sse::Sse<
    impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
> {
    use tokio_stream::StreamExt;
    let rx = st.jobs.subscribe();
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(|r| match r {
        Ok(ev) => serde_json::to_string(&ev)
            .ok()
            .map(|json| Ok(axum::response::sse::Event::default().data(json))),
        Err(_) => None,
    });
    axum::response::sse::Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

pub(crate) async fn api_jobs_list(State(st): State<AppState>) -> Response {
    // 只读查询走独立连接（理由同 get_job）
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            // 带 payload（截断 4KB）：任务中心要显示结果摘要
            "SELECT id, kind, status, progress, total, error, created_at,
                    substr(coalesce(payload_json, ''), 1, 4000), message, heartbeat_at FROM job
             ORDER BY id DESC LIMIT 100",
        )?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "status": r.get::<_, String>(2)?,
                "progress": r.get::<_, i64>(3)?,
                "total": r.get::<_, i64>(4)?,
                "error": r.get::<_, Option<String>>(5)?,
                "created_at": r.get::<_, i64>(6)?,
                "payload": r.get::<_, Option<String>>(7)?,
                "message": r.get::<_, Option<String>>(8)?,
                "heartbeat_at": r.get::<_, Option<i64>>(9)?,
                // 扫描阶段：total=0 表示还在遍历目录，>0 表示在入库。
                // 前端据此换文案，避免把 113299/0 跳到 320/70772 误读成进度倒退。
                "phase": if r.get::<_, String>(1)? == "scan" {
                    if r.get::<_, i64>(4)? == 0 {
                        Some("walk")
                    } else {
                        Some("ingest")
                    }
                } else {
                    None::<&str>
                },
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
