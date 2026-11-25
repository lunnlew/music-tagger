//! 复核（review）域：待确认队列、重复项、自动化状态、抽检裁决。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::automation;
use crate::duplicates;
use crate::review;
use crate::review::ReviewError;

pub(crate) async fn api_duplicates(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match (
        duplicates::groups(&conn, 200),
        duplicates::exact_groups(&conn, 200),
        duplicates::acoustic_groups(&conn, 200),
    ) {
        (Ok(g), Ok(exact), Ok(acoustic)) => {
            let total: i64 = g.iter().map(|x| x.count).sum();
            let exact_total: i64 = exact.iter().map(|x| x.count).sum();
            let acoustic_total: i64 = acoustic.iter().map(|x| x.count).sum();
            Json(serde_json::json!({
                "groups": g,
                "total": total,
                "exact": exact,
                "exact_total": exact_total,
                "acoustic": acoustic,
                "acoustic_total": acoustic_total,
            }))
            .into_response()
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string())
        }
    }
}

pub(crate) async fn list_review(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match review::open_list(&conn, 200) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ResolveReviewReq {
    state: String,
}

pub(crate) async fn resolve_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<ResolveReviewReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match review::resolve(&conn, id, &req.state) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => api_err(StatusCode::NOT_FOUND, 1, "评审项不存在"),
        Err(ReviewError::BadState(s)) => {
            api_err(StatusCode::BAD_REQUEST, 2, format!("非法状态 {s}"))
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn automation_state(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::state_after(&conn) {
        Ok(snap) => Json(snap).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 待抽检列表：自动写入里被抽中的那些曲目，人工判「对/错」。
///
/// 闭环：自动写入（每 N 次抽一条）→ 这里列出 → 用户判定 →
/// precision_stat → Wilson 下界 → 熔断状态机 → 反过来拦住自动写入。
pub(crate) async fn api_audit_pending(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items = automation::pending_audit(&conn);
    let snap = automation::state_after(&conn).ok();
    Json(serde_json::json!({ "items": items, "state": snap })).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuditVerdictReq {
    track_id: i64,
    /// true = 这条自动写入是对的
    correct: bool,
}

pub(crate) async fn api_audit_verdict(
    State(st): State<AppState>,
    Json(req): Json<AuditVerdictReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::judge(&conn, req.track_id, req.correct) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ExportReq {
    pub(crate) format: String,
}
