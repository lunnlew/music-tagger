#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

/// 内嵌服务端口：固定本机回环端口，后续（T28）改为随机端口 + token 注入。
const EMBED_PORT: u16 = 18081;

fn main() {
    // 内嵌 mt-server：独立线程 + 自己的 tokio runtime，随进程启停。
    std::thread::Builder::new()
        .name("mt-server".into())
        .spawn(|| {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, EMBED_PORT));
            let data = PathBuf::from("data");
            let dist = PathBuf::from("web/dist");
            if let Err(e) = rt.block_on(mt_server::run_server(addr, data, None, false, dist)) {
                eprintln!("embedded mt-server failed: {e}");
            }
        })
        .expect("spawn embedded server");

    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
