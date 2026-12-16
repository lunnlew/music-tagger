//! 托盘（M7）：显示主窗口 / 退出；关闭窗口默认最小化到托盘。
//!
//! #1044：托盘多一格「任务状态」——每 2 秒读内嵌服务的 `/api/jobs`，
//! 有 running 任务时在菜单项和 tooltip 上显示任务数与首条进度；
//! 点「退出」时若仍有 running 任务，弹系统确认框，取消则不退出。
//!
//! 约定：托盘只在桌面端可用；退出走 app.exit(0)，不阻断内嵌服务器线程
//! （进程退出时线程随之结束，SQLite 由 OS 清理 WAL）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tauri::{
    AppHandle, Manager, Runtime,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// 最近一次轮询到的 running 任务数（退出确认读它；托盘线程每 2 秒刷新）。
static ACTIVE_TASKS: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayJobProgress {
    pub kind: String,
    pub progress: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayJobSummary {
    pub active: usize,
    pub first: Option<TrayJobProgress>,
}

pub fn setup(app: &tauri::App) -> tauri::Result<()> {
    let status = MenuItem::with_id(
        app,
        "status",
        status_text(&TrayJobSummary {
            active: 0,
            first: None,
        }),
        false,
        None::<&str>,
    )?;
    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 音橱", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&status, &show, &quit])?;

    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "缺少默认窗口图标"))?;

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("音橱 Music Shelf")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app: &AppHandle, event| match event.id.as_ref() {
            "show" => reveal(app),
            "quit" => request_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click { button, .. } = event
                && button == tauri::tray::MouseButton::Left
            {
                reveal(tray.app_handle());
            }
        })
        .build(app)?;

    spawn_status_poller(app.handle().clone(), status);
    Ok(())
}

fn spawn_status_poller<R: Runtime>(handle: AppHandle<R>, status_item: MenuItem<R>) {
    let _ = std::thread::Builder::new()
        .name("tray-status".into())
        .spawn(move || {
            loop {
                if let Some(summary) = fetch_summary() {
                    ACTIVE_TASKS.store(summary.active, Ordering::SeqCst);
                    let _ = status_item.set_text(status_text(&summary));
                    if let Some(tray) = handle.tray_by_id("main-tray") {
                        let _ = tray.set_tooltip(Some(tooltip_text(&summary)));
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
}

fn fetch_summary() -> Option<TrayJobSummary> {
    let value = get_json(crate::EMBED_PORT, "/api/jobs")?;
    summarize_jobs(&value)
}

/// 退出前即时查一次（R146）：本机内嵌服务正常毫秒级返回；用短超时避免退出被拖住。
fn fetch_summary_quick() -> Option<TrayJobSummary> {
    let value = get_json_with_timeout(
        crate::EMBED_PORT,
        "/api/jobs",
        Duration::from_millis(150),
        Duration::from_millis(400),
    )?;
    summarize_jobs(&value)
}

/// 退出确认用的 running 数：即时查成功优先，失败回退轮询快照（R146）。
fn quit_active_count(fetched: Option<&TrayJobSummary>, cached: usize) -> usize {
    fetched.map(|s| s.active).unwrap_or(cached)
}

/// 极简本机 HTTP GET（内嵌服务在 127.0.0.1:18081，同进程；不引入 reqwest）。
fn get_json(port: u16, path: &str) -> Option<serde_json::Value> {
    get_json_with_timeout(
        port,
        path,
        Duration::from_millis(500),
        Duration::from_secs(2),
    )
}

fn get_json_with_timeout(
    port: u16,
    path: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Option<serde_json::Value> {
    use std::io::{Read, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&addr, connect_timeout).ok()?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(read_timeout));
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    let response = String::from_utf8_lossy(&raw);
    let (head, body) = response.split_once("\r\n\r\n")?;
    let code = head.lines().next()?.split_whitespace().nth(1)?;
    if code != "200" {
        return None;
    }
    serde_json::from_str(body.trim()).ok()
}

/// `/api/jobs` 响应 → running 任务摘要（只看 status == "running"）。
fn summarize_jobs(value: &serde_json::Value) -> Option<TrayJobSummary> {
    let items = value.get("items")?.as_array()?;
    let running: Vec<&serde_json::Value> = items
        .iter()
        .filter(|i| i.get("status").and_then(|s| s.as_str()) == Some("running"))
        .collect();
    let first = running.first().and_then(|i| {
        let kind = i.get("kind")?.as_str()?.to_string();
        let progress = i.get("progress").and_then(|n| n.as_i64()).unwrap_or(0);
        let total = i.get("total").and_then(|n| n.as_i64()).unwrap_or(0);
        Some(TrayJobProgress {
            kind,
            progress,
            total,
        })
    });
    Some(TrayJobSummary {
        active: running.len(),
        first,
    })
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "scan" => "扫描",
        "scrape" => "刮削",
        "fingerprint" | "fp" => "指纹",
        "tags" | "tag_backfill" => "补标签",
        "import" => "导入",
        "purge" | "trash_purge" => "清理",
        "sidecar" => "侧车",
        "covers" => "封面",
        other => other,
    }
}

fn status_text(summary: &TrayJobSummary) -> String {
    if summary.active == 0 {
        return "当前没有运行中的任务".to_string();
    }
    match &summary.first {
        Some(p) if p.total > 0 => format!(
            "运行中：{} 个任务 · {} {}/{}",
            summary.active,
            kind_label(&p.kind),
            p.progress,
            p.total
        ),
        Some(p) => format!(
            "运行中：{} 个任务 · {}",
            summary.active,
            kind_label(&p.kind)
        ),
        None => format!("运行中：{} 个任务", summary.active),
    }
}

fn tooltip_text(summary: &TrayJobSummary) -> String {
    if summary.active == 0 {
        "音橱 Music Shelf".to_string()
    } else {
        format!("音橱 Music Shelf · {}", status_text(summary))
    }
}

fn quit_confirm_message(active: usize) -> String {
    format!("还有 {active} 个后台任务在运行。现在退出会中断它们，确定退出吗？")
}

fn request_quit<R: Runtime>(app: &AppHandle<R>) {
    // R146/#1087：退出前即时查一次 /api/jobs，避免任务刚启动的 2s 窗口内直接退出；
    // 查询失败（服务不可达/超时）时回退最近一次轮询快照。
    let cached = ACTIVE_TASKS.load(Ordering::SeqCst);
    let fetched = fetch_summary_quick();
    let active = quit_active_count(fetched.as_ref(), cached);
    if let Some(summary) = fetched {
        ACTIVE_TASKS.store(summary.active, Ordering::SeqCst);
    }
    if active == 0 {
        app.exit(0);
        return;
    }
    let handle = app.clone();
    app.dialog()
        .message(quit_confirm_message(active))
        .title("退出 音橱")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "退出".to_string(),
            "取消".to_string(),
        ))
        .show(move |confirmed| {
            if confirmed {
                handle.exit(0);
            }
        });
}

fn reveal(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summarize_counts_only_running_and_keeps_first_progress() {
        let v = json!({
            "items": [
                { "id": 3, "kind": "scan", "status": "done", "progress": 10, "total": 10 },
                { "id": 2, "kind": "scrape", "status": "running", "progress": 12, "total": 100 },
                { "id": 1, "kind": "tags", "status": "running", "progress": 0, "total": 0 },
                { "id": 0, "kind": "fp", "status": "paused", "progress": 5, "total": 10 }
            ]
        });
        let s = summarize_jobs(&v).unwrap();
        assert_eq!(s.active, 2);
        assert_eq!(
            s.first,
            Some(TrayJobProgress {
                kind: "scrape".into(),
                progress: 12,
                total: 100
            })
        );
        assert_eq!(status_text(&s), "运行中：2 个任务 · 刮削 12/100");
        assert_eq!(
            tooltip_text(&s),
            "音橱 Music Shelf · 运行中：2 个任务 · 刮削 12/100"
        );
    }

    #[test]
    fn idle_and_missing_fields_render_safely() {
        let idle = summarize_jobs(&json!({ "items": [] })).unwrap();
        assert_eq!(idle.active, 0);
        assert_eq!(status_text(&idle), "当前没有运行中的任务");
        assert_eq!(tooltip_text(&idle), "音橱 Music Shelf");

        let no_progress = summarize_jobs(&json!({
            "items": [{ "kind": "scan", "status": "running" }]
        }))
        .unwrap();
        assert_eq!(status_text(&no_progress), "运行中：1 个任务 · 扫描");

        assert!(summarize_jobs(&json!({ "unexpected": 1 })).is_none());
    }

    #[test]
    fn quit_confirm_message_contains_running_count() {
        assert!(quit_confirm_message(3).contains('3'));
        assert!(quit_confirm_message(3).contains("后台任务"));
    }

    #[test]
    fn get_json_reads_jobs_from_local_http() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let body = r#"{"items":[]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes());
        });
        let v = get_json(port, "/api/jobs").expect("应读到 JSON");
        assert_eq!(v["items"].as_array().unwrap().len(), 0);
        server.join().unwrap();
    }

    #[test]
    fn get_json_rejects_non_200() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            let _ = sock.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        });
        assert!(get_fail(port));
        server.join().unwrap();
    }

    #[test]
    fn get_json_with_timeout_returns_none_when_server_stalls() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = sock.read(&mut req);
            // 接受连接但不响应：短超时必须让退出路径及时返回 None。
            std::thread::sleep(Duration::from_millis(600));
        });
        let t0 = std::time::Instant::now();
        let v = get_json_with_timeout(
            port,
            "/api/jobs",
            Duration::from_millis(150),
            Duration::from_millis(100),
        );
        assert!(v.is_none(), "服务不响应时应超时返回 None");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "短超时查询不应长时间阻塞退出：{:?}",
            t0.elapsed()
        );
        server.join().unwrap();
    }

    #[test]
    fn quit_active_count_prefers_fresh_fetch_and_falls_back_to_cache() {
        let fresh = TrayJobSummary {
            active: 2,
            first: None,
        };
        assert_eq!(
            quit_active_count(Some(&fresh), 0),
            2,
            "即时查成功应覆盖旧快照"
        );
        assert_eq!(quit_active_count(None, 3), 3, "查询失败应回退旧快照");
        assert_eq!(quit_active_count(None, 0), 0);
    }

    fn get_fail(port: u16) -> bool {
        get_json(port, "/api/jobs").is_none()
    }
}
