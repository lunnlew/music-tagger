//! 从 `cover.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use axum::http::HeaderMap;

/// 封面写入竞态回归（R55-3 / #200）：上传与历史恢复两条手写路径必须在
/// 原子替换后只清理 mtime 严格更早的其它扩展名。这里把「并发请求刚写好
/// 的另一种扩展名」表示成 mtime 在未来的文件（与 coversource 的 F-69-2
/// 回归同构），走真实 handler 断言本次写入不会删掉它。
fn test_state(dir: &Path) -> AppState {
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    AppState {
        data_dir: dir.to_path_buf(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    }
}

fn temp_cover_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("tmp-test")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("covers")).unwrap();
    dir
}

fn set_future_mtime(path: &Path) {
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(future)
        .unwrap();
}

#[tokio::test]
async fn put_cover_route_keeps_fresh_concurrent_cover_file() {
    let dir = temp_cover_dir("cover-route-put-race");
    let st = test_state(&dir);
    // 并发请求刚写好的 42.png（mtime 在未来），本次上传写 jpg 不能删它
    let concurrent = dir.join("covers").join("42.png");
    std::fs::write(&concurrent, b"concurrent-png").unwrap();
    set_future_mtime(&concurrent);

    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        "image/jpeg".parse().unwrap(),
    );
    let res = api_put_cover(
        State(st),
        AxumPath(42),
        headers,
        Bytes::from_static(b"uploaded-jpeg"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(dir.join("covers").join("42.jpg")).unwrap(),
        b"uploaded-jpeg"
    );
    assert!(
        concurrent.exists(),
        "上传封面不能删掉并发请求刚写好的 42.png（R55-3）"
    );
    assert_eq!(std::fs::read(&concurrent).unwrap(), b"concurrent-png");

    let _ = std::fs::remove_dir_all(&dir);
}

/// R253-L1 行为侧守卫：把阻塞段挪进 spawn_blocking 后，PUT 仍必须落封面文件，
/// 并在同一路径写入 cover_at(Some(真实文件 mtime))。与下面的源码守卫互补。
#[tokio::test]
async fn put_cover_route_stores_file_and_cover_at_with_real_mtime() {
    const TRACK_ID: i64 = 4243;
    let dir = temp_cover_dir("cover-route-put-cover-at");
    let st = test_state(&dir);
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (?1, 1, ?2, ?2, 0)",
            rusqlite::params![TRACK_ID, "put-cover-at"],
        )
        .unwrap();
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        "image/png".parse().unwrap(),
    );
    let res = api_put_cover(
        State(st.clone()),
        AxumPath(TRACK_ID),
        headers,
        Bytes::from_static(b"put-png"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let stored = dir.join("covers").join(format!("{TRACK_ID}.png"));
    assert_eq!(std::fs::read(&stored).unwrap(), b"put-png");
    let at: Option<i64> = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT cover_at FROM track WHERE id = ?1",
            [TRACK_ID],
            |r| r.get(0),
        )
        .unwrap()
    };
    let version = std::fs::metadata(&stored)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert_eq!(at, Some(version), "cover_at 必须取写入文件的真实 mtime");
    assert!(at.is_some_and(|v| v > 0));

    let _ = std::fs::remove_dir_all(&dir);
}

/// R253-L1 结构侧守卫：阻塞段必须整段经 spawn_blocking，async handler 内
/// 不得再同步开库/写盘。源码守卫沿用 repo 既有 include_str! 风格；用 concat!
/// 拆 needle，避免守卫自身文本造成误命中。
#[test]
fn put_cover_blocking_work_runs_through_spawn_blocking() {
    let src = include_str!("cover.rs");
    let handler_at = src
        .find("pub(crate) async fn api_put_cover(")
        .expect("api_put_cover 必须存在");
    let tail = &src[handler_at..];
    let handler = &tail[..tail.find("\npub(crate) async fn ").unwrap_or(tail.len())];
    assert!(
        handler.contains(concat!("tokio", "::task::spawn_blocking")),
        "PUT 阻塞段必须走 spawn_blocking：\n{handler}"
    );
    assert!(
        !handler.contains(concat!("mt_db", "::open(")),
        "async handler 内不得同步开库：\n{handler}"
    );
    assert!(
        !handler.contains(concat!("store_bytes_with_cover_at", "(")),
        "async handler 内不得同步调用封面写盘 helper：\n{handler}"
    );

    let helper_at = src
        .find("fn store_put_cover_blocking(")
        .expect("阻塞段 helper 必须存在");
    let tail = &src[helper_at..];
    let helper = &tail[..tail.find("\n}\n").unwrap_or(tail.len())];
    assert!(
        helper.contains(concat!("mt_db", "::open("))
            && helper.contains(concat!("store_bytes_with_cover_at", "(")),
        "开库 + 写盘 + 记索引必须同在阻塞段 helper 内：\n{helper}"
    );
}

#[tokio::test]
async fn restore_cover_route_keeps_fresh_concurrent_cover_file() {
    let dir = temp_cover_dir("cover-route-restore-race");
    let st = test_state(&dir);
    // 一条历史版本，供恢复接口读取
    let history = cover_history_dir(&dir, 42);
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(history.join("1000.png"), b"restored-png").unwrap();
    // 并发请求刚写好的 42.webp（mtime 在未来），本次恢复写 png 不能删它
    let concurrent = dir.join("covers").join("42.webp");
    std::fs::write(&concurrent, b"concurrent-webp").unwrap();
    set_future_mtime(&concurrent);

    let res = api_restore_cover(
        State(st),
        AxumPath(42),
        Json(CoverRestoreReq {
            version: "1000.png".into(),
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read(dir.join("covers").join("42.png")).unwrap(),
        b"restored-png"
    );
    assert!(
        concurrent.exists(),
        "恢复封面不能删掉并发请求刚写好的 42.webp（R55-3）"
    );
    assert_eq!(std::fs::read(&concurrent).unwrap(), b"concurrent-webp");

    let _ = std::fs::remove_dir_all(&dir);
}

/// R59/#230 + PR235-M01/M02：写方的文件与 `cover_at(Some)` 必须同在
/// per-track 锁内，DELETE 才能与它真正串行。测试用两枚 cfg(test) 信号同步：
/// 写方落盘后停在「准备写元数据」处，DELETE 明确到达锁入口后父线程才观察；
/// 因此「DELETE 尚未完成」不再可能是线程还没调度造成的假通过。
#[test]
fn delete_cover_route_serializes_writer_metadata_under_lock() {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    struct HookGuard {
        release_tx: mpsc::Sender<()>,
    }
    impl Drop for HookGuard {
        fn drop(&mut self) {
            // 失败路径也要放行写方，否则测试线程会挂在钩子里。
            let _ = self.release_tx.send(());
            coversource::test_hooks::clear();
        }
    }

    const TRACK_ID: i64 = 4242;
    let dir = temp_cover_dir("cover-route-delete-lock-metadata-race");
    let st = test_state(&dir);
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (?1, 1, ?2, ?2, 1234)",
            rusqlite::params![TRACK_ID, "delete-lock-metadata-race"],
        )
        .unwrap();
    }
    let cover = dir.join("covers").join(format!("{TRACK_ID}.jpg"));
    std::fs::write(&cover, b"old-cover").unwrap();

    let (stored_tx, stored_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    coversource::test_hooks::install_store_gate(TRACK_ID, stored_tx, release_rx);
    let (delete_lock_tx, delete_lock_rx) = mpsc::channel();
    coversource::test_hooks::install_delete_signal(TRACK_ID, delete_lock_tx);
    let _hooks = HookGuard {
        release_tx: release_tx.clone(),
    };

    let db_cover_at = || -> Option<i64> {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT cover_at FROM track WHERE id = ?1",
            [TRACK_ID],
            |r| r.get(0),
        )
        .unwrap()
    };

    let st_writer = st.clone();
    let (writer_done_tx, writer_done_rx) = mpsc::channel();
    let writer = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            "image/jpeg".parse().unwrap(),
        );
        let res = rt.block_on(api_put_cover(
            State(st_writer),
            AxumPath(TRACK_ID),
            headers,
            Bytes::from_static(b"writer-jpeg"),
        ));
        let _ = writer_done_tx.send(res.status());
    });

    stored_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("写方应到达落盘钩子");
    assert_eq!(db_cover_at(), Some(1234), "钩子应在写元数据之前到达");

    let st_delete = st.clone();
    let (delete_done_tx, delete_done_rx) = mpsc::channel();
    let deleter = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let res = rt.block_on(api_delete_cover(State(st_delete), AxumPath(TRACK_ID)));
        let _ = delete_done_tx.send(res.status());
    });

    delete_lock_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("DELETE 必须发出到达锁入口的信号");
    assert!(
        delete_done_rx
            .recv_timeout(Duration::from_millis(200))
            .is_err(),
        "写方持锁准备写 Some 时，已到达锁点的 DELETE 不得抢先完成"
    );
    assert_eq!(
        db_cover_at(),
        Some(1234),
        "写方放行前 DELETE 不得先把元数据清成 None"
    );
    assert_eq!(
        std::fs::read(&cover).unwrap(),
        b"writer-jpeg",
        "写方刚落盘的新封面在持锁期间不能被 DELETE 删掉"
    );

    release_tx.send(()).expect("应能放行写方继续写元数据");

    let delete_status = delete_done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("锁释放后 DELETE 应完成");
    assert_eq!(delete_status, StatusCode::OK);
    let writer_status = writer_done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("写方应在锁释放后完成");
    assert_eq!(writer_status, StatusCode::OK);
    writer.join().expect("写方线程 panic");
    deleter.join().expect("DELETE 线程 panic");

    assert_eq!(db_cover_at(), None, "释放后 DELETE 应把 cover_at 清成 None");
    assert!(!cover.exists(), "释放后 DELETE 应删掉封面文件");
    for _ in 0..1000 {
        thread::yield_now();
    }
    assert_eq!(
        db_cover_at(),
        None,
        "写方与 DELETE 都结束后不得出现 Some-after-None"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
