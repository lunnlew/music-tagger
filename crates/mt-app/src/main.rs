#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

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
    // Tauri 上下文（含内嵌前端资源）只生成一次：自检与正常运行共用
    let context = tauri::generate_context!();

    // 自检：内嵌前端资源在不在。
    // 真实事故：安装后的桌面端没带 web/dist，服务直接 404，窗口里是
    // 「找不到此 127.0.0.1 页」。这个开关让 CI/本地能直接验证资源可取。
    if std::env::var("MT_CHECK_ASSETS").is_ok() {
        // AssetKey 会自动补上根路径（"index.html" -> "/index.html"）
        let plain = context
            .assets
            .get(&tauri::utils::assets::AssetKey::from("index.html"));
        let slash = context
            .assets
            .get(&tauri::utils::assets::AssetKey::from("/index.html"));
        // 把资源表里的键打出来，方便判断是「没嵌入」还是「键名不对」
        let mut keys: Vec<String> = Vec::new();
        let mut total = 0usize;
        for (k, v) in context.assets.iter() {
            total += 1;
            if keys.len() < 8 {
                keys.push(format!("{} ({} B)", k, v.len()));
            }
        }
        println!("ASSETS total = {total}");
        println!("ASSETS keys = {keys:?}");
        println!("ASSETS index.html = {:?}", plain.as_ref().map(|b| b.len()));
        println!("ASSETS /index.html = {:?}", slash.as_ref().map(|b| b.len()));
        if plain.is_none() && slash.is_none() {
            eprintln!("ASSETS_MISSING：内嵌前端取不到，窗口会白屏/404");
            std::process::exit(1);
        }
        println!("ASSETS_OK");
        return;
    }

    // 内嵌前端：Tauri 会把 frontendDist 编译进二进制，装到任何目录都能取到。
    //
    // 真实事故：安装后的桌面端没带 web/dist，服务直接 404，窗口里是
    // 「找不到此 127.0.0.1 页」。改成直接从二进制取资源，不依赖安装目录布局。
    //
    // 窗口比 setup() 先创建，第一次请求可能早于资源解析器就绪 -> 这里等一下。
    let resolver_slot: Arc<std::sync::OnceLock<mt_server::AssetProvider>> =
        Arc::new(std::sync::OnceLock::new());
    let slot_for_server = resolver_slot.clone();
    let assets: mt_server::AssetProvider = Arc::new(move |rel: &str| {
        let mut waited_ms = 0u32;
        loop {
            if let Some(p) = slot_for_server.get() {
                return p(rel);
            }
            if waited_ms >= 10_000 {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            waited_ms += 50;
        }
    });

    // 内嵌 mt-server：独立线程 + 自己的 tokio runtime，随进程启停。
    // 前端由 mt-server 直接服务（同源 API，避免 tauri:// 协议下 /api 打不到后端）。
    std::thread::Builder::new()
        .name("mt-server".into())
        .spawn(|| {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, EMBED_PORT));
            let data = data_dir();
            let dist = dist_dir();
            if let Err(e) = rt.block_on(mt_server::run_server_with_assets(
                addr,
                data,
                None,
                false,
                dist,
                Some(assets),
            )) {
                eprintln!("embedded mt-server failed: {e}");
            }
        })
        .expect("spawn embedded server");

    // 等内嵌服务真的在监听，再开窗口。
    // 否则窗口会先加载 http://127.0.0.1:18081/，拿到的是「无法连接」，
    // 而且窗口不会自动刷新 —— 用户看到的就是一个打不开的页面。
    {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, EMBED_PORT));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut ready = false;
        while std::time::Instant::now() < deadline {
            if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200))
                .is_ok()
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !ready {
            eprintln!("内嵌服务 30 秒内没有监听 {addr}，窗口可能会打不开");
        }
    }

    let resolver_slot_for_setup = resolver_slot.clone();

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
        .setup(move |app| {
            // 把「二进制内嵌前端」的解析器交给内嵌服务（窗口比 setup 先创建，
            // 所以第一次请求可能稍晚一点到，服务端那边会等）
            let handle = app.handle().clone();
            let _ = resolver_slot_for_setup.set(Arc::new(move |rel: &str| {
                let resolver = handle.asset_resolver();
                // 内嵌资源的键名在不同 Tauri 版本里可能是 "index.html" 或 "/index.html"，
                // 两种都试一次，省得因为一个前导斜杠就白屏。
                resolver
                    .get(rel.to_string())
                    .or_else(|| resolver.get(format!("/{rel}")))
                    .map(|asset| asset.bytes().to_vec())
            }));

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
        .run(context)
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
