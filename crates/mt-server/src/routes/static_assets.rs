//! 静态资源与桌面窗口控制：SPA 托管、index 回退、MIME、窗口按钮。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use std::path::Path;

use crate::api_err;

/// 宿主提供的窗口控制：动作名（minimize/maximize/close）-> 是否成功。
///
/// 为什么走 HTTP 而不是 Tauri IPC：桌面端的前端由内嵌服务提供
/// （http://127.0.0.1:18081），不是 Tauri 自己的协议，
/// 那边的 IPC 请求会被 ACL 按来源拒掉 —— 标题栏的缩小/放大/关闭就点了没反应。
/// 同源请求没有这个问题。
pub type WindowControl = std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub(crate) fn serve_bytes(path: &str, bytes: Vec<u8>) -> Response {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            mime_of(std::path::Path::new(path)),
        )],
        bytes,
    )
        .into_response()
}

/// 窗口控制端点：POST /__app/window/{minimize|maximize|close}
pub(crate) async fn api_window_control(
    axum::Extension(ctl): axum::Extension<WindowControl>,
    axum::extract::Path(action): axum::extract::Path<String>,
) -> Response {
    match action.as_str() {
        "minimize" | "maximize" | "close" => {
            if ctl(&action) {
                Json(serde_json::json!({ "ok": true })).into_response()
            } else {
                api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "窗口操作失败")
            }
        }
        _ => api_err(StatusCode::BAD_REQUEST, 1, "未知动作"),
    }
}

pub(crate) async fn serve_index(dist: &Path) -> Response {
    match tokio::fs::read(dist.join("index.html")).await {
        Ok(bytes) => (
            [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// 目录可写探测：创建并删除临时探针文件（不存在的目录直接判不可写）。
pub(crate) fn dir_writable(p: &std::path::Path) -> bool {
    if !p.is_dir() {
        return false;
    }
    let probe = p.join(".mt-write-probe");
    match std::fs::write(&probe, b"probe") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}
