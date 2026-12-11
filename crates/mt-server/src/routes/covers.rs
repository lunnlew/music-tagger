//! 封面（cover）域：嵌入/候选/URL/删除/库级填充。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::{JobFlow, spawn_job};
#[allow(unused_imports)]
use crate::{
    acoustid, albumsource, automation, config, coversource, discogssource, duplicates,
    encoding_scan, fingerprint, io, jobs, libraries, library_rules, locks, matcher, musicbrainz,
    notify, organize, patches, policy, qqsource, review, scanim, sources, textsource, trash, watch,
};

#[derive(Debug, Deserialize)]
pub(crate) struct EmbeddedQuery {
    /// 强制重新读一次音频文件（外部工具改过封面时用）
    #[serde(default)]
    refresh: Option<u8>,
}

/// 一批曲目 id → 只挑**真缺封面**的那些（`cover_at IS NULL` 且没有内嵌封面）。
///
/// 不做「先把整张 track 表读进内存再逐条过滤」：真实库 7 万首，整表读进来
/// 既慢又占内存（docs/08-quality.md §12：禁止把全表读进内存再逐条处理），
/// 再用 `ids.contains(id)` 过滤还是 O(N·M)。这里把 ids 变成 SQL 的
/// `IN (...)`，让数据库自己过滤，并按 SQLite 的绑定变量上限分批。
fn select_missing_cover_ids(
    conn: &rusqlite::Connection,
    ids: &[i64],
) -> rusqlite::Result<Vec<i64>> {
    /// 一批最多绑定多少个 id：SQLite 默认上限 999 个变量，留足余量。
    const CHUNK: usize = 400;
    let mut out = Vec::new();
    for chunk in ids.chunks(CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT id FROM track
             WHERE cover_at IS NULL AND COALESCE(cover_embedded, 0) = 0
               AND id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, i64>(0))?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

/// 匹配收尾后的自动补封面（backlog「cover auto-start after match」）。
///
/// 由 scrape 批量接受完成时调用：只补这批曲目里**缺封面**的（`only_missing` 语义
/// 由 coversource::fill 自带——有封面就跳过）。`cover.auto_after_match` 可关。
/// 已有补封面任务在跑时不重复起（避免同一专辑下载两遍）。
pub(crate) fn autofill_after_match(
    data_dir: &std::path::Path,
    db_path: &std::path::Path,
    ids: &[i64],
) {
    if ids.is_empty() {
        return;
    }
    if config::cached_i64("cover.auto_after_match").unwrap_or(1) == 0 {
        tracing::debug!("cover.auto_after_match=0，跳过自动补封面");
        return;
    }
    let result: Result<(), String> = (|| {
        let conn = rusqlite::Connection::open(db_path).map_err(|e| e.to_string())?;
        let running: i64 = conn
            .query_row(
                "SELECT count(*) FROM job WHERE kind='cover-fill' AND status='running'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if running > 0 {
            tracing::info!(count = running, "已有补封面任务在跑，跳过自动补");
            return Ok(());
        }
        // 只挑真正缺封面的，别为已有多余封面再查一次网
        let missing = select_missing_cover_ids(&conn, ids).map_err(|e| e.to_string())?;
        if missing.is_empty() {
            tracing::debug!("本批曲目不缺封面，跳过自动补");
            return Ok(());
        }
        conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES ('cover-fill', 'running', 0, ?1, unixepoch())",
            params![missing.len() as i64],
        )
        .map_err(|e| e.to_string())?;
        let job_id = conn.last_insert_rowid();
        tracing::info!(job_id, tracks = missing.len(), "匹配收尾，自动补封面");
        let rep = coversource::fill_with(
            data_dir,
            &conn,
            &missing,
            true,
            false,
            false,
            |done, total| {
                let _ = conn.execute(
                    "UPDATE job SET progress=?2, message=?3, heartbeat_at=unixepoch() WHERE id=?1",
                    rusqlite::params![
                        job_id,
                        done as i64,
                        format!("自动补封面（{done}/{total} 个专辑）")
                    ],
                );
                true // 不响应暂停/取消以外的中断；任务行 status 由收尾写
            },
        );
        let status = if rep.cancelled { "cancelled" } else { "done" };
        conn.execute(
            "UPDATE job SET status=?2, progress=?3, updated_at=unixepoch() WHERE id=?1",
            rusqlite::params![job_id, status, missing.len() as i64],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = result {
        tracing::warn!("自动补封面失败: {e}");
    }
}

pub(crate) async fn api_embedded_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Query(q): Query<EmbeddedQuery>,
) -> Response {
    let force = q.refresh.unwrap_or(0) != 0;
    if !force {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = coversource::embedded_cached(&conn, id) {
            return Json(serde_json::json!({ "cover_front": n, "cached": true })).into_response();
        }
    }
    // 解析路径**不能**在全局 `db` 锁里做：`resolve_path` 对 `root_id` 为空的老数据
    // 会逐个根 `Path::exists()`，库根在网络盘且盘不可达时单次就卡 60~70 秒。
    // 那把锁是所有 `db.lock()` 接口共用的，一卡住整台服务就没响应（实测：
    // 曲目页每打开一首就会发这条请求，点两下「下一首」之后连 `/api/libraries`
    // 都超时，底栏退化成「第 — / — 首」、按钮变灰，用户看到的就是「点不动」）。
    // 这里用独立只读连接 + spawn_blocking：慢也只慢这一条请求。
    let db_path = st.db_path.clone();
    let music = st.music_dir.clone();
    let path = match tokio::task::spawn_blocking(move || {
        let conn = mt_db::open(&db_path).ok()?;
        let _ = conn.execute_batch("PRAGMA query_only = ON;");
        patches::resolve_path(&conn, id, music.as_deref())
    })
    .await
    {
        Ok(Some(p)) => p,
        _ => return api_err(StatusCode::NOT_FOUND, 2, "曲目文件不存在"),
    };
    let p2 = path.clone();
    let res =
        tokio::task::spawn_blocking(move || mt_tagger::write::embedded_cover_count(&p2)).await;
    match res {
        Ok(Ok(n)) => {
            // 回填缓存：下次直接命中
            if let Ok(conn) = st.db.lock() {
                let _ = coversource::set_embedded(&conn, id, Some(n as i32));
            }
            Json(serde_json::json!({ "cover_front": n, "cached": false })).into_response()
        }
        Ok(Err(e)) => {
            let msg = e.to_string();
            // 「容器能解析、但没有内嵌标签」不是服务端错误：这类文件（如网易云
            // 下载的 wma，ASF 的 Content Description 为空）本来就没有封面可读，
            // 返回 0 并缓存，别让详情页弹 500。
            if is_no_readable_tags(&msg) {
                if let Ok(conn) = st.db.lock() {
                    let _ = coversource::set_embedded(&conn, id, Some(0));
                }
                return Json(serde_json::json!({ "cover_front": 0, "cached": false }))
                    .into_response();
            }
            // 文件不在（离线根/被移动）是「找不到」，不是 500；调用方据此显示
            // 「文件缺失」而不是「服务器错误」（多根库曾经全落到这里）。
            if is_missing_file(&msg) {
                return api_err(StatusCode::NOT_FOUND, 2, "曲目文件不存在或不可读");
            }
            api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, msg)
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 文件能打开但没有可识别标签/封面（lofty 的 UnknownFormat 一类）。
fn is_no_readable_tags(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("no format could be determined")
        || m.contains("unsupported")
        || m.contains("没有可识别的标签")
}

/// 路径不存在 / 盘符或共享不可达。
fn is_missing_file(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("os error 2")
        || m.contains("os error 3")
        || m.contains("no such file")
        || m.contains("system cannot find")
        || m.contains("找不到")
        || m.contains("不存在")
}

#[derive(Debug, Deserialize)]
pub(crate) struct CoverFillReq {
    /// 明确指定曲目；不传则用 library_id 取该库全部曲目
    #[serde(default)]
    track_ids: Option<Vec<i64>>,
    #[serde(default)]
    library_id: Option<i64>,
    /// 已有封面就跳过（默认 true）：重复点不会重复下载
    #[serde(default)]
    only_missing: Option<bool>,
    /// 只预览能补多少，不下载不写盘
    #[serde(default)]
    dry_run: Option<bool>,
    /// 是否顺便写进音频（默认 false：批量写 30MB 文件很慢，建议之后逐首确认）
    #[serde(default)]
    embed: Option<bool>,
    /// 最多处理多少首（默认 200，防止误点整库）
    #[serde(default)]
    limit: Option<u32>,
}

pub(crate) async fn api_covers_fill(
    State(st): State<AppState>,
    Json(req): Json<CoverFillReq>,
) -> Response {
    let ids: Vec<i64> = match req.track_ids {
        Some(mut v) if !v.is_empty() => {
            v.sort_unstable();
            v.dedup();
            v
        }
        _ => {
            let Some(lib) = req.library_id else {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    2,
                    "要么给 track_ids，要么给 library_id",
                );
            };
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = match conn.prepare(
                "SELECT id FROM track WHERE library_id = ?1 AND status = 'active' ORDER BY id",
            ) {
                Ok(s) => s,
                Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
            };
            let rows = stmt.query_map(params![lib], |r| r.get::<_, i64>(0));
            match rows {
                Ok(it) => it.flatten().collect(),
                Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
            }
        }
    };
    let limit = req.limit.unwrap_or(200).clamp(1, 2000) as usize;
    let mut ids = ids;
    let truncated = ids.len() > limit;
    ids.truncate(limit);

    let only_missing = req.only_missing.unwrap_or(true);
    let dry_run = req.dry_run.unwrap_or(false);
    let embed = req.embed.unwrap_or(false);
    if embed && st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "只读模式不允许写入音频封面");
    }
    let data_dir = st.data_dir.clone();
    let db_path = st.db_path.clone();

    // 预览不下载，几毫秒就回，保持同步（界面要立刻看到"能补多少"）。
    // 真跑要联网下载，大库上几分钟——一律进后台任务，接口只回 job_id。
    if dry_run {
        let out = tokio::task::spawn_blocking(move || {
            let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
            Ok::<_, String>(coversource::fill(
                &data_dir,
                &conn,
                &ids,
                only_missing,
                true,
                embed,
            ))
        })
        .await;
        return match out {
            Ok(Ok(rep)) => Json(serde_json::json!({
                "ok": true,
                "truncated": truncated,
                "report": rep,
            }))
            .into_response(),
            Ok(Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e),
            Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
    }

    let job_id = match spawn_job(&st, "cover-fill", ids.len() as i64, move |ctx| {
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let rep = coversource::fill_with(
            &data_dir,
            &conn,
            &ids,
            only_missing,
            false,
            embed,
            |done, total| {
                ctx.progress(done as i64, total as i64);
                ctx.message(&format!("正在补封面（{done}/{total} 个专辑）"));
                matches!(ctx.tick(), JobFlow::Continue)
            },
        );
        let status = if rep.cancelled { "cancelled" } else { "done" };
        let payload = serde_json::json!({ "truncated": truncated, "report": rep });
        ctx.finish(status, &payload.to_string());
    }) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    Json(serde_json::json!({ "ok": true, "job_id": job_id, "truncated": truncated }))
        .into_response()
}

#[allow(dead_code)]
pub(crate) async fn api_cover_candidates(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    // 网络请求不能持主锁：开一条独立只读连接（DB 是 WAL，多连接没问题）
    let db_path = st.db_path.clone();
    let out = tokio::task::spawn_blocking(move || {
        let conn = rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        coversource::lookup(&conn, id)
    })
    .await;
    match out {
        Ok(Ok(items)) => Json(serde_json::json!({ "items": items })).into_response(),
        // 没有专辑名属于用户可修复的前提缺失，给 400 而不是网关错误
        Ok(Err(e)) if e.contains("没有专辑名") => api_err(StatusCode::BAD_REQUEST, 2, e),
        Ok(Err(e)) => api_err(StatusCode::BAD_GATEWAY, 3, e),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CoverFromUrlReq {
    url: String,
    /// 是否顺便写入音频（只读模式会拒绝）
    #[serde(default)]
    embed: bool,
}

/// 从给定 URL 下载封面存到数据目录；可选直接写入音频。
pub(crate) async fn api_cover_from_url(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<CoverFromUrlReq>,
) -> Response {
    // 允许用户/源给 http://（CAA 常见），实际下载一律走 https
    let url = match req.url.trim() {
        u if u.starts_with("http://") => format!("https://{}", &u["http://".len()..]),
        u => u.to_string(),
    };
    if !url.starts_with("https://") {
        return api_err(StatusCode::BAD_REQUEST, 2, "只接受 http(s) 图片地址");
    }
    if req.embed && st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "只读模式不允许写入音频封面");
    }
    let data_dir = st.data_dir.clone();
    let db_path = st.db_path.clone();
    // 独立写连接必须走 mt_db::open（30s busy_timeout），不能裸开 SQLite 连接。
    let dl = tokio::task::spawn_blocking(move || {
        let conn = mt_db::open(&db_path).map_err(|e| e.to_string())?;
        coversource::download_to_covers(&data_dir, &conn, id, &url)
    })
    .await;
    let stored = match dl {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return api_err(StatusCode::BAD_GATEWAY, 3, e),
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let bytes = std::fs::metadata(&stored).map(|m| m.len()).unwrap_or(0);
    // 索引已在 download_to_covers 的同一把 per-track 锁内写入，不能在这里补写 Some。
    if !req.embed {
        return Json(serde_json::json!({
            "ok": true,
            "stored": stored.file_name().map(|f| f.to_string_lossy().to_string()),
            "bytes": bytes,
            "embedded": false,
        }))
        .into_response();
    }
    let path = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::resolve_path(&conn, id, st.music_dir.as_deref()) {
            Some(p) => p,
            None => {
                return api_err(
                    StatusCode::NOT_FOUND,
                    2,
                    "曲目文件不存在，已保存封面但未写入",
                );
            }
        }
    };
    let mime = match stored.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    }
    .to_string();
    let data = match std::fs::read(&stored) {
        Ok(d) => d,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let before = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let p2 = path.clone();
    let res =
        tokio::task::spawn_blocking(move || mt_tagger::write::set_cover(&p2, data, &mime)).await;
    match res {
        Ok(Ok(())) => {
            let after = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if let Ok(conn) = st.db.lock() {
                let _ = coversource::set_embedded(&conn, id, Some(1));
            }
            Json(serde_json::json!({
                "ok": true,
                "bytes": bytes,
                "embedded": true,
                "bytes_before": before,
                "bytes_after": after,
            }))
            .into_response()
        }
        Ok(Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_embed_cover(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "只读模式不允许写音频封面");
    }
    let dir = st.data_dir.join("covers");
    let mut picked: Option<(Vec<u8>, String)> = None;
    for ext in ["jpg", "png", "webp"] {
        let p = dir.join(id.to_string()).with_extension(ext);
        if let Ok(bytes) = std::fs::read(&p) {
            let mime = match ext {
                "png" => "image/png",
                "webp" => "image/webp",
                _ => "image/jpeg",
            };
            picked = Some((bytes, mime.to_string()));
            break;
        }
    }
    let Some((data, mime)) = picked else {
        return api_err(StatusCode::NOT_FOUND, 2, "先上传封面再写入音频");
    };
    let path = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::resolve_path(&conn, id, st.music_dir.as_deref()) {
            Some(p) => p,
            None => return api_err(StatusCode::NOT_FOUND, 2, "曲目文件不存在"),
        }
    };
    let before = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let p2 = path.clone();
    let res =
        tokio::task::spawn_blocking(move || mt_tagger::write::set_cover(&p2, data, &mime)).await;
    match res {
        Ok(Ok(())) => {
            let after = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if let Ok(conn) = st.db.lock() {
                let _ = coversource::set_embedded(&conn, id, Some(1));
            }
            Json(serde_json::json!({ "ok": true, "bytes_before": before, "bytes_after": after }))
                .into_response()
        }
        Ok(Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn
    }

    fn track(conn: &rusqlite::Connection, id: i64, cover_at: Option<i64>, embedded: Option<i64>) {
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at, cover_embedded)
             VALUES (?1, 1, ?1, ?1, ?2, ?3)",
            params![id, cover_at, embedded],
        )
        .unwrap();
    }

    /// F10：只挑「传入批次里 + 真缺封面」的曲目；全表其它曲目一律不碰。
    #[test]
    fn missing_cover_selection_only_returns_requested_and_really_missing() {
        let conn = db();
        track(&conn, 1, None, None); // 缺封面 → 要
        track(&conn, 2, Some(1000), None); // 已有封面 → 不要
        track(&conn, 3, None, Some(1)); // 有内嵌封面 → 不要
        track(&conn, 4, None, None); // 缺封面，但不在本批 → 不要

        let got = select_missing_cover_ids(&conn, &[1, 2, 3]).unwrap();
        assert_eq!(got, vec![1], "只该返回本批里真缺封面的曲目");
    }

    /// F10：批次大于 SQLite 绑定变量上限时要分批，且不重不漏。
    #[test]
    fn missing_cover_selection_handles_large_batches() {
        let conn = db();
        for id in 1..=1000i64 {
            track(&conn, id, None, None);
        }
        let ids: Vec<i64> = (1..=1000).collect();
        let got = select_missing_cover_ids(&conn, &ids).unwrap();
        let mut sorted = got.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ids, "分批过滤后要一个不少");
    }

    /// 「没有内嵌标签」不是服务端错误：wma（ASF Content Description 为空）
    /// 读封面应返回 cover_front=0，而不是 500（D3）。
    #[test]
    fn no_tag_formats_are_not_server_errors() {
        for msg in [
            "读取失败: No format could be determined from the provided file",
            "unsupported format",
            "文件没有可识别的标签",
        ] {
            assert!(is_no_readable_tags(msg), "{msg}");
        }
        assert!(!is_no_readable_tags("Permission denied"));
    }

    /// 文件不可达（离线根、被移走）应映射成 404，不是 500。
    #[test]
    fn missing_paths_map_to_not_found() {
        for msg in [
            "读取失败: 系统找不到指定的路径。 (os error 3)",
            "读取失败: 系统找不到指定的文件。 (os error 2)",
            "No such file or directory",
        ] {
            assert!(is_missing_file(msg), "{msg}");
        }
        assert!(!is_missing_file("No format could be determined"));
    }
}
