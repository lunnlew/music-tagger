//! 封面（cover）域：读取/写入封面、历史归档与恢复。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use std::path::Path;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::coversource;

pub(crate) fn cover_file(data_dir: &Path, id: i64) -> std::path::PathBuf {
    data_dir.join("covers").join(id.to_string())
}

pub(crate) fn cover_history_dir(data_dir: &Path, id: i64) -> std::path::PathBuf {
    data_dir.join("covers").join("history").join(id.to_string())
}

/// 覆盖前把上一版封面归档，最多保留 10 版（超出按时间淘汰）。
/// 封面写进音频文件后原图就没了，没有这一步就再也回不去。
pub(crate) fn archive_cover(data_dir: &Path, id: i64) {
    let mut current: Option<(std::path::PathBuf, String)> = None;
    for ext in ["jpg", "png", "webp"] {
        let p = cover_file(data_dir, id).with_extension(ext);
        if p.exists() {
            current = Some((p, ext.to_string()));
            break;
        }
    }
    let Some((path, ext)) = current else { return };
    let dir = cover_history_dir(data_dir, id);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dst = dir.join(format!("{ts}.{ext}"));
    let _ = std::fs::copy(&path, &dst);

    // 只留最近 10 版
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    while entries.len() > 10 {
        if let Some(old) = entries.first() {
            let _ = std::fs::remove_file(old.path());
            entries.remove(0);
        }
    }
}

pub(crate) async fn api_get_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
    for ext in ["jpg", "png", "webp", "img"] {
        let p = cover_file(&st.data_dir, id).with_extension(ext);
        if let Ok(meta) = tokio::fs::metadata(&p).await
            && let Ok(bytes) = tokio::fs::read(&p).await
        {
            let ctype = match ext {
                "png" => "image/png",
                "webp" => "image/webp",
                _ => "image/jpeg",
            };
            // 版本号已经拼在 URL 里（?t=mtime），所以可以放心长缓存：
            // 换封面后 mtime 变、URL 变，浏览器自然会重新取。列表翻页/来回切视图
            // 不再重复读同一个文件。
            let ver = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            return (
                [
                    (CONTENT_TYPE, ctype.to_string()),
                    (
                        CACHE_CONTROL,
                        "private, max-age=31536000, immutable".to_string(),
                    ),
                    (ETAG, format!("\"{id}-{ver}-{ext}\"")),
                ],
                bytes,
            )
                .into_response();
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

pub(crate) async fn api_put_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "封面内容为空");
    }
    if body.len() > 8 * 1024 * 1024 {
        return api_err(StatusCode::PAYLOAD_TOO_LARGE, 2, "封面超过 8MB");
    }
    let ext = match headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
    {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let dir = st.data_dir.join("covers");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    let mime = match ext {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };
    // 覆盖前先归档旧封面，方便回退
    archive_cover(&st.data_dir, id);
    // 统一走原子写盘：临时文件 + rename + 只清理 mtime 严格更早的其它扩展名。
    // 手写 remove_file + fs::write 会删掉并发请求刚写好的封面（R55-3 / #200）。
    let path = match coversource::store_bytes(&st.data_dir, id, &body, mime) {
        Ok(p) => p,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 索引：记下「有封面」+ 版本号（mtime 秒）
    {
        let ver = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = coversource::set_cover_at(&conn, id, Some(ver));
    }

    // 写回音频文件本身：换播放器、搬走文件后封面依然在。
    // 只读模式只存封面库，不碰音频文件。
    let audio = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::patches::resolve_path(&conn, id, st.music_dir.as_deref())
    };
    let mut embedded = false;
    let mut note = String::new();
    match audio {
        Some(audio_path) if audio_path.exists() => {
            if st.read_only {
                note = "只读模式：封面只存入封面库，未写入音频文件".into();
            } else {
                let snap = st.data_dir.join("snapshots");
                let _ = std::fs::create_dir_all(&snap);
                match mt_tagger::write::set_cover_protected(
                    &audio_path,
                    body.to_vec(),
                    mime,
                    Some(&snap),
                ) {
                    Ok(()) => {
                        embedded = true;
                        // 刚写入一张前缀封面：缓存记 1，后续 /cover/embedded 不必读文件
                        if let Ok(conn) = st.db.lock() {
                            let _ = coversource::set_embedded(&conn, id, Some(1));
                        }
                    }
                    Err(e) => note = format!("封面已入库，但写入音频文件失败：{e}"),
                }
            }
        }
        _ => note = "找不到音频文件，封面只存入封面库".into(),
    }
    Json(serde_json::json!({
        "ok": true,
        "bytes": body.len(),
        "embedded": embedded,
        "note": if note.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(note) },
    }))
    .into_response()
}

pub(crate) async fn api_cover_history(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let dir = cover_history_dir(&st.data_dir, id);
    let mut items: Vec<serde_json::Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(meta) = e.metadata() else { continue };
            items.push(serde_json::json!({
                "version": name,
                "bytes": meta.len(),
                "modified_at": meta.modified().ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64),
            }));
        }
    }
    // 新到旧
    items.sort_by(|a, b| {
        b["version"]
            .as_str()
            .unwrap_or("")
            .cmp(a["version"].as_str().unwrap_or(""))
    });
    Json(serde_json::json!({ "items": items })).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct CoverRestoreReq {
    /// 历史版本文件名（时间戳.扩展名），来自 history 列表
    version: String,
}

pub(crate) async fn api_restore_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<CoverRestoreReq>,
) -> Response {
    // 只认本曲目历史目录里的文件名，避免路径穿越
    let name = req.version.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return api_err(StatusCode::BAD_REQUEST, 2, "非法的历史版本名");
    }
    let dir = cover_history_dir(&st.data_dir, id);
    let src = dir.join(name);
    let Ok(bytes) = std::fs::read(&src) else {
        return api_err(StatusCode::NOT_FOUND, 2, "历史封面不存在");
    };
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_string();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };

    // 当前封面先归档，恢复本身也可再回退
    archive_cover(&st.data_dir, id);
    // 与上传走同一条原子写盘路径：只清理 mtime 严格更早的其它扩展名（R55-3 / #200）
    if let Err(e) = coversource::store_bytes(&st.data_dir, id, &bytes, mime) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }

    // 写回音频文件（只读模式跳过）
    let audio = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::patches::resolve_path(&conn, id, st.music_dir.as_deref())
    };
    let mut embedded = false;
    let mut note: Option<String> = None;
    match audio {
        Some(p) if p.exists() => {
            if st.read_only {
                note = Some("只读模式：封面已恢复到封面库，未写入音频文件".into());
            } else {
                let snap = st.data_dir.join("snapshots");
                let _ = std::fs::create_dir_all(&snap);
                match mt_tagger::write::set_cover_protected(&p, bytes.clone(), mime, Some(&snap)) {
                    Ok(()) => {
                        embedded = true;
                        if let Ok(conn) = st.db.lock() {
                            let _ = coversource::set_embedded(&conn, id, Some(1));
                        }
                    }
                    Err(e) => note = Some(format!("已恢复到封面库，写入音频失败：{e}")),
                }
            }
        }
        _ => note = Some("找不到音频文件，封面只恢复到封面库".into()),
    }
    Json(serde_json::json!({
        "ok": true,
        "bytes": bytes.len(),
        "embedded": embedded,
        "note": note,
    }))
    .into_response()
}

pub(crate) async fn api_delete_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let mut removed = false;
    {
        // R59 / #230：DELETE 的文件删除与索引清理必须和写入方的 store_bytes
        // 共用同一把 per-track 写锁。否则无条件 remove_file 会插进写入方的
        // rename→旧扩展名检查→删除窗口，或删掉对方刚提交的新鲜封面。
        // 锁一直覆盖到 set_cover_at：让「文件已删」与「索引记无封面」成为
        // 同一个原子步骤，不被并发写入的 set_cover_at(Some) 插队。
        let key = st.data_dir.join("covers").join(id.to_string());
        let lock = coversource::cover_write_lock(key);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        for ext in ["jpg", "png", "webp", "img"] {
            if std::fs::remove_file(cover_file(&st.data_dir, id).with_extension(ext)).is_ok() {
                removed = true;
            }
        }
        // 索引同步清掉，「缺封面」筛选立刻能看到它
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = coversource::set_cover_at(&conn, id, None);
        // 内嵌封面也一并移除了（下面会 unembed），缓存记 0
        let _ = coversource::set_embedded(&conn, id, Some(0));
    }
    // 同步清掉音频文件里的内嵌封面
    let audio = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::patches::resolve_path(&conn, id, st.music_dir.as_deref())
    };
    let mut unembedded = 0usize;
    let mut note: Option<String> = None;
    match audio {
        Some(audio_path) if audio_path.exists() => {
            if st.read_only {
                note = Some("只读模式：未改动音频文件内嵌封面".into());
            } else {
                let snap = st.data_dir.join("snapshots");
                match mt_tagger::write::remove_cover(&audio_path, Some(&snap)) {
                    Ok(n) => unembedded = n,
                    Err(e) => note = Some(format!("清理内嵌封面失败：{e}")),
                }
            }
        }
        _ => {}
    }
    Json(serde_json::json!({
        "removed": removed,
        "unembedded": unembedded,
        "note": note,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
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

    /// R59 / #230（DELETE 绕过 per-track 写锁）回归：写入方在锁内刚完成 rename、
    /// 仍处于临界区时，并发 DELETE 不得把这张新鲜封面删掉；DELETE 只能在写入方
    /// 释放锁后完成自己的删除与索引清理。用 channel + 有界 yield 编排，不依赖 sleep。
    #[test]
    fn delete_cover_route_cannot_delete_fresh_cover_while_writer_holds_lock() {
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let dir = temp_cover_dir("cover-route-delete-race");
        let st = test_state(&dir);
        let cover = dir.join("covers").join("42.jpg");

        // 写入方已在自己的临界区完成 rename：42.jpg 是刚写好的新鲜封面。
        std::fs::write(&cover, b"fresh-from-writer").unwrap();

        // 测试线程模拟写入方继续持有同一把 per-track 锁（清理旧扩展名阶段）。
        let lock = coversource::cover_write_lock(dir.join("covers").join("42"));
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());

        let (done_tx, done_rx) = mpsc::channel();
        let st_delete = st.clone();
        thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let _ = rt.block_on(api_delete_cover(State(st_delete), AxumPath(42)));
            let _ = done_tx.send(());
        });

        // 有界 yield：未加锁的 DELETE 几轮内就删完并结束；加锁后不会提前结束。
        let mut delete_ran_early = false;
        for _ in 0..100_000 {
            if done_rx.try_recv().is_ok() {
                delete_ran_early = true;
                break;
            }
            thread::yield_now();
        }

        // 先读再断言：RED 输出直接显示被 DELETE 误删的新鲜封面内容。
        let observed = std::fs::read(&cover).ok();
        assert_eq!(
            observed.as_deref(),
            Some(&b"fresh-from-writer"[..]),
            "写入方持锁期间并发 DELETE 误删了刚提交的新鲜封面；实际内容：{observed:?}"
        );
        assert!(
            !delete_ran_early,
            "DELETE 必须进入 per-track 写锁，与写入方串行（#230 / R59）"
        );

        drop(guard); // 写入方释放锁，DELETE 现在才能删除
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("DELETE 应在锁释放后完成");
        assert!(!cover.exists(), "锁释放后 DELETE 应完成自己的删除");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
