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

/// 宿主资源取不到时的兜底页（#1009）。
///
/// 真实事故：受限会话里启动桌面端，窗口出现但**全白**——内嵌服务的静态兜底
/// 回的是一个 `content-length: 0` 的 404，用户看不出是「资源没就绪」「启动方式
/// 受限」还是「二进制缺资源」。这里回一页能照着做的说明，而不是一张白纸。
pub(crate) fn assets_missing_page(data_dir: &Path) -> Response {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<title>音橱没能加载界面</title>
<style>
 body{{font:14px/1.7 system-ui,"Microsoft YaHei",sans-serif;margin:0;background:#f6f7f9;color:#1c1e21}}
 .box{{max-width:760px;margin:48px auto;background:#fff;border:1px solid #e3e5e8;border-radius:12px;padding:28px 32px}}
 h1{{font-size:19px;margin:0 0 14px}} code{{background:#f0f2f5;padding:2px 6px;border-radius:4px}}
 li{{margin:6px 0}} .muted{{color:#65676b}}
</style></head><body><div class="box">
<h1>音橱没能加载界面</h1>
<p class="muted">本地服务已经在运行，但它拿不到内嵌的前端资源。常见原因与处理办法：</p>
<ul>
 <li><b>启动方式受限</b>：某些终端/沙箱会话会拒绝桌面端读取自己的资源与数据目录。
     请从<b>资源管理器双击</b>或在开始菜单里启动「音橱 Music Shelf」。</li>
 <li><b>安全软件拦截</b>：把程序与其数据目录加入白名单后重试。</li>
 <li><b>安装包缺资源</b>：用 <code>MT_CHECK_ASSETS=1</code> 启动可自检，期望输出
     <code>ASSETS_OK</code>；若提示 <code>ASSETS_MISSING</code> 请重新安装。</li>
</ul>
<p class="muted">数据目录：<code>{}</code></p>
</div></body></html>"#,
        esc(&data_dir.display().to_string())
    );
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response()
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
