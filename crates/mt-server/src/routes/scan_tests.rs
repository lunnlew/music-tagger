//! 从 `scan.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;

/// counts 缓存/epoch 是进程级共享状态（#1063）：这两个用例会清空缓存并递增
/// 全局 epoch，必须串行，避免并行测试互相把对方的 store 判成旧 epoch（R170）。
static COUNTS_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

/// #1061：带 library_id 只失效该库；无 library_id 清空全部。
#[test]
fn invalidate_counts_cache_clears_library_or_all() {
    let _guard = COUNTS_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let a = 909_971i64;
    let b = 909_972i64;
    let empty = serde_json::json!({ "total": 0 });
    let e = crate::routes::library::counts_cache_epoch();
    crate::routes::library::counts_cache_store(a, &empty, e);
    crate::routes::library::counts_cache_store(b, &empty, e);
    invalidate_counts_cache(Some(a));
    assert!(
        crate::routes::library::counts_cache_hit(a).is_none(),
        "带 library_id 应失效该库"
    );
    assert!(
        crate::routes::library::counts_cache_hit(b).is_some(),
        "带 library_id 不应误伤其它库"
    );

    let e = crate::routes::library::counts_cache_epoch();
    crate::routes::library::counts_cache_store(a, &empty, e);
    invalidate_counts_cache(None);
    assert!(crate::routes::library::counts_cache_hit(a).is_none());
    assert!(crate::routes::library::counts_cache_hit(b).is_none());
}

/// #1063 / R167：失效前开始的 GET 在失效后完成时不得把旧值写回缓存。
#[test]
fn stale_counts_store_after_invalidate_is_rejected() {
    let _guard = COUNTS_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let id = 909_973i64;
    let old = crate::routes::library::counts_cache_epoch();
    crate::routes::library::counts_cache_store(id, &serde_json::json!({ "total": 0 }), old);
    assert!(crate::routes::library::counts_cache_hit(id).is_some());
    crate::routes::library::counts_cache_invalidate(id);
    // 模拟失效前开始、失效后才完成的旧 GET
    crate::routes::library::counts_cache_store(id, &serde_json::json!({ "total": 0 }), old);
    assert!(
        crate::routes::library::counts_cache_hit(id).is_none(),
        "旧 epoch 的 store 不得写回缓存"
    );
    // 新 epoch 正常写入
    let now = crate::routes::library::counts_cache_epoch();
    crate::routes::library::counts_cache_store(id, &serde_json::json!({ "total": 13 }), now);
    assert_eq!(
        crate::routes::library::counts_cache_hit(id).as_deref(),
        Some("{\"total\":13}")
    );
    // clear 同样递增 epoch，旧 epoch 不能再写回
    crate::routes::library::counts_cache_clear();
    crate::routes::library::counts_cache_store(id, &serde_json::json!({ "total": 13 }), now);
    assert!(crate::routes::library::counts_cache_hit(id).is_none());
}
