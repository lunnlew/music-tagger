//! 只用于测试的 MB 桩：前 N 秒返回 503，之后返回一个最小的合法 release 响应。
//! 无第三方依赖，rustc 直接编译。
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn main() {
    let port = std::env::var("STUB_PORT").unwrap_or_else(|_| "9999".into());
    let busy_secs: u64 = std::env::var("STUB_BUSY_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("bind");
    eprintln!("stub 监听 {port}，前 {busy_secs}s 返回 503");
    let start = Instant::now();

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);

        if start.elapsed() < Duration::from_secs(busy_secs) {
            let body = "{}";
            let resp = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        } else {
            // 一条最小可用的 MB release 搜索结果
            let body = r#"{"releases":[{"id":"11111111-2222-3333-4444-555555555555","title":"Harbour Road","artist-credit":[{"name":"The Pebbles"}],"date":"1969-09-26","track-count":17}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
        let _ = stream.flush();
    }
}
