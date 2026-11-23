#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use tauri::Manager;

/// 内嵌服务端口：本地回环，仅本机可访问。
const EMBED_PORT: u16 = 18081;

/// 无边框窗口控制：Web 侧通过 __TAURI_INTERNALS__.invoke 调用。
#[tauri::command]
fn win_minimize(app: tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("main") {
        w.minimize()?;
    }
    Ok(())
}

#[tauri::command]
fn win_maximize(app: tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("main") {
        if w.is_maximized()? {
            w.unmaximize()?;
        } else {
            w.maximize()?;
        }
    }
    Ok(())
}

#[tauri::command]
fn win_close(app: tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("main") {
        w.close()?;
    }
    Ok(())
}

fn main() {
    // 内嵌 mt-server：独立线程 + 自己的 tokio runtime，随进程启停。
    // 前端由 mt-server 直接服务（同源 API，避免 tauri:// 协议下 /api 打不到后端）。
    std::thread::Builder::new()
        .name("mt-server".into())
        .spawn(|| {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, EMBED_PORT));
            let data = data_dir();
            let dist = dist_dir();
            if let Err(e) = rt.block_on(mt_server::run_server(addr, data, None, false, dist)) {
                eprintln!("embedded mt-server failed: {e}");
            }
        })
        .expect("spawn embedded server");

    tauri::Builder::default()
        // 单实例：再次启动时把已有窗口拉到前台，不新开进程
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        // 自动更新：从 GitHub Releases 取清单，minisign 验签后下载安装
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            win_minimize,
            win_maximize,
            win_close,
            updater::check_update,
            updater::install_update
        ])
        .setup(|app| {
            // MT_NO_TRAY=1 跳过托盘（无 Explorer 会话下托盘创建会 Access denied）
            if std::env::var_os("MT_NO_TRAY").is_none()
                && let Err(e) = tray::setup(app)
            {
                eprintln!("tray setup failed (continuing without tray): {e}");
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // 关闭窗口 → 收进托盘；真正退出走托盘菜单或 Cmd/Ctrl+Q
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

fn app_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn data_dir() -> PathBuf {
    for key in ["LOCALAPPDATA", "APPDATA", "XDG_DATA_HOME", "HOME"] {
        if let Ok(base) = std::env::var(key) {
            return PathBuf::from(base).join("MusicShelf");
        }
    }
    app_root().join("data")
}

fn dist_dir() -> PathBuf {
    let bundled = app_root().join("web/dist");
    if bundled.exists() {
        bundled
    } else {
        PathBuf::from("web/dist")
    }
}

mod tray;
mod updater;
