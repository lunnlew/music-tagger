//! 临时诊断工具：打开一个 SQLite 文件并打印原始错误（带错误码）。
//! 用法：cargo run -p mt-db --example probe_open -- <db 路径>

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("用法: probe_open <db 路径>");
            std::process::exit(2);
        }
    };
    println!("sqlite 版本: {}", rusqlite::version());
    match rusqlite::Connection::open(&path) {
        Ok(conn) => {
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap_or_else(|e| format!("<查询失败: {e:?}>"));
            let uv: i32 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap_or(-1);
            println!("打开成功: journal_mode={mode} user_version={uv}");
            match conn.pragma_update(None, "journal_mode", "WAL") {
                Ok(()) => println!("设置 journal_mode=WAL: 成功"),
                Err(e) => println!("设置 journal_mode=WAL: 失败 -> {e}"),
            }
        }
        Err(e) => {
            println!("打开失败: {e:?}");
            if let rusqlite::Error::SqliteFailure(err, msg) = &e {
                println!(
                    "  code={:?} extended={} msg={msg:?}",
                    err.code, err.extended_code
                );
            }
            std::process::exit(1);
        }
    }
}
