//! 运维域：备份（列表/创建/清理）与日志读取。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::api_err;

#[derive(Serialize)]
pub(crate) struct BackupFileDto {
    name: String,
    bytes: u64,
}

pub(crate) fn list_backups(data_dir: &Path) -> Vec<BackupFileDto> {
    let dir = data_dir.join("backups");
    let mut out: Vec<BackupFileDto> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let name = p.file_name()?.to_string_lossy().to_string();
                    if !name.ends_with(".db") {
                        return None;
                    }
                    let bytes = e.metadata().ok()?.len();
                    Some(BackupFileDto { name, bytes })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

pub(crate) async fn api_backup_list(State(st): State<AppState>) -> Response {
    Json(serde_json::json!({ "files": list_backups(&st.data_dir) })).into_response()
}

pub(crate) async fn api_backup_create(State(st): State<AppState>) -> Response {
    let dir = st.data_dir.join("backups");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = dir.join(format!("mt-{secs}.db"));
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let sql = format!(
        "VACUUM INTO '{}'",
        dest.to_string_lossy().replace('\'', "''")
    );
    match conn.execute_batch(&sql) {
        Ok(()) => {
            let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            Json(serde_json::json!({ "name": dest.file_name().map(|s| s.to_string_lossy().to_string()), "bytes": bytes })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_backup_cleanup(State(st): State<AppState>) -> Response {
    let files = list_backups(&st.data_dir);
    let mut removed = 0;
    for f in files.iter().skip(7) {
        if std::fs::remove_file(st.data_dir.join("backups").join(&f.name)).is_ok() {
            removed += 1;
        }
    }
    Json(serde_json::json!({ "removed": removed, "kept": files.len().min(7) })).into_response()
}

/// 读日志尾部（默认 300 行）。统一入口，界面/脚本都走这里。
pub(crate) async fn api_logs(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<LogsQuery>,
) -> Response {
    let n = q.lines.unwrap_or(300).clamp(1, 5000) as usize;
    let dir = st.data_dir.join("logs");
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.filter_map(Result::ok) {
            let Ok(meta) = e.metadata() else { continue };
            let Ok(mtime) = meta.modified() else { continue };
            if newest.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                newest = Some((mtime, e.path()));
            }
        }
    }
    let Some((_, path)) = newest else {
        return Json(serde_json::json!({ "file": null, "lines": [], "note": "还没有日志文件" }))
            .into_response();
    };
    let body = tokio::fs::read_to_string(&path).await.unwrap_or_default();
    let lines = tail_lines(&body, n);
    Json(serde_json::json!({
        "file": path.file_name().map(|f| f.to_string_lossy().into_owned()),
        "lines": lines,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct LogsQuery {
    lines: Option<u32>,
}

/// 取最后 n 行（纯函数，便于测试）
pub(crate) fn tail_lines(text: &str, n: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(n);
    all[start..].iter().map(|s| s.to_string()).collect()
}
