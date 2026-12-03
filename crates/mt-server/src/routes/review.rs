//! 复核（review）域：重复项、自动化状态、抽检裁决。
//!
//! review_item 表与 /api/review 已删除（Q9 裁决：生产代码无人写入、恒空，
//! 复核队列由 `scrape_proposal` 承担，见 SPEC-migrate-accept-semantics）。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::automation;
use crate::duplicates;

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

pub(crate) async fn automation_state(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::state_after(&conn) {
        Ok(snap) => {
            // 全局快照 + 分源/分档明细（#10 AC1/AC3）：设置页据此定位
            // 「哪个源 / 哪一档在失准」，而不是只看一个全局数字。
            let mut body = serde_json::to_value(snap).unwrap_or_default();
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "breakdown".to_string(),
                    serde_json::to_value(automation::breakdown(&conn)).unwrap_or_default(),
                );
                // 已降级档（#10 AC3 选项 A / #474-5）：直接回服务端的判定结果，
                // 客户端不再自己复算「样本够 + Wilson 下界跌破阈值」——
                // 阈值与 `BreakCfg` 只该有一处定义，页面只负责展示。
                obj.insert(
                    "degraded".to_string(),
                    serde_json::to_value(automation::degraded_strata(&conn)).unwrap_or_default(),
                );
            }
            Json(body).into_response()
        }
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

/// 人工确认一批抽检：`Suspended` 靠它攒够批次数才能进 `Probation`。
///
/// 设置页的「确认恢复资格」按钮一直 POST 这个路径，但路由表里从来没有它 ——
/// 按钮恒定 404，而 `circuit.manual_required` 默认是开的，于是**一旦熔断，
/// 自动写入就再也恢复不了**，界面上也没有第二个入口。这里把 handler 补上。
pub(crate) async fn api_automation_manual_check(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::record_manual_check(&conn) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ExportReq {
    pub(crate) format: String,
}
