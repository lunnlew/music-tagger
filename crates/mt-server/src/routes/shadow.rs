//! 影子汇总路由（#795 裁决 C）：`GET /api/libraries/{id}/shadow-report`。
//!
//! 只读：handler 只做一次 SELECT（`shadow_report::collect`），
//! 唯一写入是 data dir 下 `<data>/shadow/*.json` 的报告副本。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};

use crate::shadow_report;
use crate::{AppState, api_err};

/// 对一个库现算影子汇总，落一份报告文件，并把它返回给界面。
///
/// 落盘失败不让请求失败：界面要的是那行数字，文件只是「可复核」的副本。
pub(crate) async fn api_library_shadow_report(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    // 库不存在 → 404：报告是对「指定库」的结论，不能拿 0 条冒充「这库没有问题」。
    let exists = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT 1 FROM library WHERE id=?1", [id], |_| Ok(()))
            .is_ok()
    };
    if !exists {
        return api_err(StatusCode::NOT_FOUND, 1, "曲库不存在");
    }
    let report = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        shadow_report::collect(&conn, id, shadow_report::now_unix())
    };
    match report {
        Ok(report) => {
            if let Err(e) = shadow_report::write_report(&st.data_dir, &report) {
                tracing::warn!(
                    target: "mt_server::shadow_report",
                    error = %e,
                    "影子汇总报告落盘失败（界面仍按内存结果展示）"
                );
            }
            Json(report).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "shadow_tests.rs"]
mod tests;
