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
    // #1036：只读查询走独立连接，扫描/写入持全局锁时不再排队。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    // 用户标过「不重复」的组不再返回（#491 验收 2）——否则界面每次刷新又会把它们列出来。
    let ignored = duplicates::ignored(&conn);
    let keep = |key: &str| !ignored.iter().any(|k| k == key);
    match (
        duplicates::groups(&conn, 200),
        duplicates::exact_groups(&conn, 200),
        duplicates::acoustic_groups(&conn, 200),
    ) {
        (Ok(g), Ok(exact), Ok(acoustic)) => {
            let g: Vec<_> = g.into_iter().filter(|x| keep(&x.key)).collect();
            let exact: Vec<_> = exact.into_iter().filter(|x| keep(&x.key)).collect();
            let acoustic: Vec<_> = acoustic.into_iter().filter(|x| keep(&x.key)).collect();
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
                // 已忽略条数：界面要能说清「我标过的不见了」，而不是让用户以为数据丢了。
                // 组键一起给出（#573 第 3 项）：只给条数的话界面只能「全部恢复」，
                // 用户标错一组就得清空全部再重标其余组。组键是 `<档位>:<成员 id>`，
                // 不含路径/标题，原样给出去不泄露内容。
                "ignored_total": ignored.len(),
                "ignored_keys": ignored,
            }))
            .into_response()
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string())
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct IgnoreDuplicatesReq {
    /// 组键（`meta:` / `exact:` / `acoustic:` + 成员 id），由 `/api/duplicates` 原样给出。
    keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RestoreDuplicatesReq {
    /// 要恢复的组键；空数组（或省略）= 全部恢复（界面的「全部恢复」入口）。
    #[serde(default)]
    keys: Vec<String>,
}

/// 「标记为不重复」（#491 验收 2）：只写一个偏好键，不动任何文件与曲目。
///
/// 为什么不是「写入某张表」：这是用户对**这一组**的判断，不是曲目的属性；
/// 组由成员 id 集合定义，副本增删后应重新提示。
///
/// 只读挂载不设 403（#313 / ADR-0003）：只读只拦「改音频文件」的写动作，
/// 这里只动偏好键，标签与文件一个都不碰。
pub(crate) async fn api_duplicates_ignore(
    State(st): State<AppState>,
    Json(req): Json<IgnoreDuplicatesReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match duplicates::ignore(&conn, &req.keys) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "added": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 撤销「标记为不重复」（#571 第 6 条）：把组键从忽略列表里删掉，组重新回到列表。
///
/// 与「标记」对称：只动展示偏好，不动文件、不动曲目、不碰标签；空 keys = 全部恢复。
/// 界面上「已忽略 N 组 · 恢复」就是这里的入口——忽略不能只加不撤。
/// 只读挂载同样不设 403（#313 / ADR-0003）。
pub(crate) async fn api_duplicates_restore(
    State(st): State<AppState>,
    Json(req): Json<RestoreDuplicatesReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match duplicates::unignore(&conn, &req.keys) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "removed": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;

pub(crate) async fn automation_state(State(st): State<AppState>) -> Response {
    // state_after 会把新状态写回偏好表（状态机迁移），所以这里仍需写锁；
    // #1036 只迁纯读 handler（api_duplicates）。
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
    // pending_audit 会先把过期的在途批次落成待办（写），不能用只读连接。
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

/// 人工「立即熔断」：不用等抽检精度跌破阈值，也不用把级别降到 L1。
///
/// 与 `manual-check`（恢复）互为对偶：#1 §10/§14 要求两个写入口都在，但
/// `automation::force_suspend` 之前只有库函数与单测，**路由表里没有它** ——
/// 用户在界面上没有任何「现在立刻停止自动写入」的入口，只能等阈值自己跌破
/// 或者把级别降到 L1（而 L1 仍然会补空字段）。
pub(crate) async fn api_automation_force_suspend(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::force_suspend(&conn) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ExportReq {
    pub(crate) format: String,
    /// #901：导出页的列勾选以前是纯摆设（后端恒用 CSV_FIELDS）。
    /// 缺省 / 空数组 ⇒ 全部列（老调用方不受影响）；每项必须是 `io::CSV_FIELDS` 的键，
    /// 未知键由路由层转 400；列序按 `CSV_FIELDS` 归一，不按请求顺序。
    #[serde(default)]
    pub(crate) fields: Option<Vec<String>>,
}
