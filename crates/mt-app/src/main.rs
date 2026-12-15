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

/// IPC 连通性自检用（MT_CHECK_IPC=1）：前端调用它，落一个文件。
///
/// 落地而不是只返回字符串：前端可能自己覆盖 document.title，
/// 外部没法区分「没调通」和「被覆盖」。
#[tauri::command]
fn app_ping() -> String {
    let path = std::env::temp_dir().join("mt-ipc-ping.txt");
    let _ = std::fs::write(&path, format!("pong {}", std::process::id()));
    "pong".to_string()
}

/// IPC 自检用：把前端看到的信息落盘（外部读不到 webview 控制台）。
#[tauri::command]
fn app_note(msg: String) -> String {
    let path = std::env::temp_dir().join("mt-ipc-ping.txt");
    let _ = std::fs::write(&path, msg);
    "ok".to_string()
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
    // 窗口操作也走宿主回调：前端是内嵌服务提供的页面，Tauri IPC 对它不可用
    let window_slot: Arc<std::sync::OnceLock<mt_server::WindowControl>> =
        Arc::new(std::sync::OnceLock::new());
    let window_slot_for_server = window_slot.clone();
    let window_ctl: mt_server::WindowControl = Arc::new(move |action: &str| {
        let Some(ctl) = window_slot_for_server.get() else {
            return false;
        };
        ctl(action)
    });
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
            let data_for_msg = data.clone();
            let dist = dist_dir();
            if let Err(e) = rt.block_on(mt_server::run_server_with_hooks(
                addr,
                data,
                None,
                false,
                dist,
                Some(assets),
                Some(window_ctl),
            )) {
                eprintln!("embedded mt-server failed: {e}");
                // 兜底：把失败原因直接显示在窗口里。
                // 真实事故：安全软件按「程序所在位置」拦截未签名程序写 AppData，
                // 数据库打不开 -> 窗口里只有「无法连接」，用户完全无从下手。
                let html = error_page(&e.to_string(), &data_for_msg.display().to_string());
                let _ = rt.block_on(serve_error_page(addr, html));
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
        // 系统目录选择器（#1042）：前端通过 plugin:dialog|open 调用
        .plugin(tauri_plugin_dialog::init())
        // 系统桌面通知（#1046）：前端通过 plugin:notification|notify 调用
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            win_minimize,
            win_maximize,
            win_close,
            updater::check_update,
            updater::install_update,
            app_ping,
            app_note
        ])
        .setup(move |app| {
            let handle_for_window = app.handle().clone();
            // 把窗口操作接到内嵌服务：前端 POST /__app/window/{action}
            let wctl = Arc::new(move |action: &str| -> bool {
                let Some(w) = handle_for_window.get_webview_window("main") else {
                    return false;
                };
                match action {
                    "minimize" => w.minimize().is_ok(),
                    "maximize" => {
                        if w.is_maximized().unwrap_or(false) {
                            w.unmaximize().is_ok()
                        } else {
                            w.maximize().is_ok()
                        }
                    }
                    "close" => w.close().is_ok(),
                    _ => false,
                }
            });
            let _ = window_slot.set(wctl);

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

            // IPC 自检：前端调用 app_ping，把结果写进窗口标题，便于外部确认
            // 「窗口按钮点了没反应」到底是 IPC 没通还是命令本身的问题。
            if std::env::var("MT_CHECK_IPC").is_ok() {
                // setup() 里窗口刚建好，页面还没加载完 —— 这时候 eval 会被丢掉。
                // 所以另起一个线程，等页面加载完再执行。
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    for attempt in 0..40 {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        let windows = handle.webview_windows();
                        if attempt == 0 {
                            eprintln!(
                                "[ipc-probe] 窗口 label: {:?}",
                                windows.keys().collect::<Vec<_>>()
                            );
                        }
                        let Some(w) = windows.values().next() else {
                            continue;
                        };
                        let js = r#"(function(){
                        try {
                            var btn = document.querySelector('.win-controls button[aria-label="最小化"]');
                            if (!btn) {
                                window.__TAURI_INTERNALS__.invoke('app_note', { msg: 'BUTTON_NOT_FOUND' });
                                return;
                            }
                            // 用「用户级」事件序列：pointerdown -> mousedown -> mouseup -> click
                            var r = btn.getBoundingClientRect();
                            var opts = { bubbles: true, cancelable: true, view: window,
                                         clientX: r.left + r.width/2, clientY: r.top + r.height/2 };
                            btn.dispatchEvent(new PointerEvent('pointerdown', opts));
                            btn.dispatchEvent(new MouseEvent('mousedown', opts));
                            btn.dispatchEvent(new PointerEvent('pointerup', opts));
                            btn.dispatchEvent(new MouseEvent('mouseup', opts));
                            btn.click();
                        } catch(e) {
                            try {
                                window.__TAURI_INTERNALS__.invoke('app_note', { msg: 'CLICK_THROW:' + e });
                            } catch(e2) {}
                        }
                    })()"#;
                        // 不管 eval 成功与否都继续重试：页面没加载完时 eval 会
                        // 「成功但什么也没做」，只试一次等于没试。
                        if attempt % 6 == 0 {
                            match w.eval(js) {
                                Ok(()) => eprintln!("[ipc-probe] eval ok (attempt {attempt})"),
                                Err(e) => eprintln!("[ipc-probe] eval 失败: {e}"),
                            }
                        } else {
                            let _ = w.eval(js);
                        }
                    }
                });
            }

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
    // 显式指定数据目录（便携模式 / 数据目录被安全软件拦时的逃生口）
    if let Ok(dir) = std::env::var("MT_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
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

/// 兜底错误页：服务起不来时，至少让用户看见「为什么」和「怎么办」。
fn error_page(err: &str, data_dir: &str) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8">
<title>Music Shelf 启动失败</title>
<style>
 body{{font:14px/1.7 system-ui,"Microsoft YaHei",sans-serif;margin:0;background:#f6f7f9;color:#1c1e21}}
 .box{{max-width:760px;margin:48px auto;background:#fff;border:1px solid #e3e5e8;border-radius:12px;padding:28px 32px}}
 h1{{font-size:19px;margin:0 0 14px}} code{{background:#f0f2f5;padding:2px 6px;border-radius:4px}}
 pre{{background:#fff5f5;border:1px solid #ffd6d6;padding:12px 14px;border-radius:8px;overflow:auto;white-space:pre-wrap}}
 li{{margin:6px 0}} .muted{{color:#65676b}}
</style></head><body><div class="box">
<h1>Music Shelf 没能启动内嵌服务</h1>
<p class="muted">下面是具体原因和处理办法：</p>
<pre>{}</pre>
<p><b>常见原因</b></p>
<ul>
 <li><b>安全软件按「程序所在位置」拦截</b>：某些杀软会阻止未签名程序从工作区/下载目录往
     <code>%LOCALAPPDATA%</code> 写数据。把程序放到用户目录下再运行即可
     （例如 <code>C:\Users\&lt;用户名&gt;\AppData\Local\MusicShelf\</code>）。</li>
 <li><b>数据目录不可写</b>：用环境变量 <code>MT_DATA_DIR</code> 指定一个可写目录，
     例如 <code>MT_DATA_DIR=D:\MusicShelfData</code>。</li>
 <li><b>数据库版本比程序新</b>：用新版本程序打开同一个数据目录即可（不要用旧版回退）。</li>
</ul>
<p class="muted">数据目录：<code>{}</code></p>
</div></body></html>"#,
        esc(err),
        esc(data_dir)
    )
}

/// 极简 HTTP 服务：只回一页 HTML（不引新依赖，够用即可）。
async fn serve_error_page(addr: SocketAddr, html: String) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let body = html.into_bytes();
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            continue;
        };
        let body = body.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(&body).await;
            let _ = sock.flush().await;
        });
    }
}
