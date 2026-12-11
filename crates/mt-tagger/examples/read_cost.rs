//! 读标签的**传输成本**测量：同一份音频，头尾读实际读了多少字节。
//!
//! 用法：`cargo run --release -p mt-tagger --example read_cost -- <目录>`
//!
//! 为什么按字节而不是按时间：本机 SSD 上 20 MB 顺序读只要 20 ms，SMB 上要 600 ms；
//! 扫描的成本几乎只由「每文件传多少」决定（时间还受缓存/网络抖动影响）。
//! 输出 TSV：`文件名 大小 头尾读字节 结果`。

use std::io::Write;

fn main() {
    let Some(dir) = std::env::args().nth(1) else {
        eprintln!("用法: read_cost <目录>");
        std::process::exit(2);
    };
    let mut rows: Vec<(String, u64, u64, String)> = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("读目录 {dir} 失败: {e}"))
        .flatten()
        .filter(|e| e.path().is_file())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for e in entries {
        let p = e.path();
        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
        let t = std::time::Instant::now();
        let out = std::fs::File::open(&p)
            .map_err(|e| (mt_tagger::ReadError::Io(e), 0u64))
            .and_then(mt_tagger::read_head_tail_counted_open);
        let elapsed = t.elapsed();
        let (bytes, note) = match out {
            Ok((r, bytes)) => (
                bytes,
                format!(
                    "{} {}s {:?} {:.1}ms",
                    r.format,
                    r.duration_sec,
                    r.tags.title.as_deref().unwrap_or("-"),
                    elapsed.as_secs_f64() * 1000.0
                ),
            ),
            Err((e, bytes)) => (bytes, format!("ERR {e}（已读 {bytes} 字节）")),
        };
        rows.push((
            e.file_name().to_string_lossy().into_owned(),
            size,
            bytes,
            note,
        ));
    }

    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "file\tsize\thead_tail_bytes\tratio\tresult");
    for (name, size, bytes, note) in &rows {
        let ratio = if *size > 0 {
            *bytes as f64 / *size as f64
        } else {
            0.0
        };
        let _ = writeln!(out, "{name}\t{size}\t{bytes}\t{ratio:.3}\t{note}");
    }
}
