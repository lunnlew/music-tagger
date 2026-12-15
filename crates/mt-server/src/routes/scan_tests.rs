//! 从 `scan.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;

/// 可达 → true；不存在/不可达 → false（且不会拖过超时窗口）。
#[test]
fn probe_root_distinguishes_reachable_and_missing() {
    let dir = std::env::temp_dir().join(format!("mt-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(probe_root(&dir, Duration::from_secs(2)), "存在的目录应可达");
    let missing = dir.join("does-not-exist");
    let t0 = std::time::Instant::now();
    assert!(
        !probe_root(&missing, Duration::from_millis(800)),
        "不存在的根不可达"
    );
    assert!(t0.elapsed() < Duration::from_secs(2), "探测不能拖住调用方");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 离线标记必须真的写进 library.offline_at（此前只有读没有写，#1006）。
#[test]
fn mark_library_offline_roundtrips() {
    let dir = std::env::temp_dir().join(format!("mt-offline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
    conn.execute(
        "INSERT INTO library(name, base_dir) VALUES('t', '/tmp')",
        [],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    let read = |c: &rusqlite::Connection| -> Option<i64> {
        c.query_row(
            "SELECT offline_at FROM library WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(read(&conn), None, "新建库默认不是离线");
    mark_library_offline(&conn, Some(id), true);
    assert!(read(&conn).is_some(), "应写入离线标记");
    mark_library_offline(&conn, Some(id), false);
    assert_eq!(read(&conn), None, "扫描成功后应清掉离线标记");
    let _ = std::fs::remove_dir_all(&dir);
}
