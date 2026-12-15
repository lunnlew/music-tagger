//! 锁（locks）域：列表/获取/释放。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
#[allow(unused_imports)]
use crate::{
    acoustid, albumsource, automation, config, coversource, discogssource, duplicates,
    encoding_scan, fingerprint, io, jobs, libraries, library_rules, locks, matcher, musicbrainz,
    notify, organize, patches, policy, qqsource, review, scanim, sources, textsource, trash, watch,
};

pub(crate) async fn api_locks_list(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let library_id: Option<i64> = q.get("library_id").and_then(|v| v.parse().ok());
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        // track/field 两种 scope 的 target_key 都指向曲目：
        //   track → 就是曲目 id
        //   field → "<曲目id>:<字段>"，取冒号前那段
        // 只暴露业务锁（Q8）：工程锁/自保锁是内部概念，不与用户沟通。
        let mut stmt = conn.prepare(
            // acquired_at 必须带上（#492）：锁管理台要显示「什么时候加的」，
            // 缺这一列时界面只能猜，或者干脆不显示时间。
            "SELECT l.id, l.kind, l.scope, l.effect, l.target_key, l.owner, l.expires_at,
                    t.id AS track_id, t.library_id AS track_lib, g.title, l.acquired_at
             FROM lock l
             LEFT JOIN track t
               ON (l.scope = 'track' AND CAST(t.id AS TEXT) = l.target_key)
               OR (l.scope = 'field'
                   AND CAST(t.id AS TEXT) = substr(l.target_key, 1, instr(l.target_key, ':') - 1))
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE l.kind = 'business'
               -- 过期锁不列出（#641）：`expires_at` 是**毫秒**，与写入侧同一个时钟。
               -- 以前这里完全没有过滤，TTL 到期后锁管理台仍能看到一条「已经失效的锁」，
               -- 用户会以为有东西一直锁着。purge_expired 只在写入路径触发，
               -- 没人写的时候过期行会一直躺在库里，所以判定必须在读侧做。
               AND (l.expires_at IS NULL OR l.expires_at > ?2)
               AND (?1 IS NULL
                    OR (l.scope = 'library' AND l.target_key = CAST(?1 AS TEXT))
                    -- 目录/专辑键是跨库的稳定键，按库过滤时一并显示（条目本身仍按 key 精确生效）
                    OR l.scope IN ('dir', 'album')
                    OR (t.library_id = ?1))
             ORDER BY l.id DESC",
        )?;
        let it = stmt.query_map(params![library_id, locks::now_ms()], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "scope": r.get::<_, String>(2)?,
                "effect": r.get::<_, String>(3)?,
                "target_key": r.get::<_, Option<String>>(4)?,
                "owner": r.get::<_, String>(5)?,
                "expires_at": r.get::<_, Option<i64>>(6)?,
                "track_id": r.get::<_, Option<i64>>(7)?,
                "library_id": r.get::<_, Option<i64>>(8)?,
                "track_title": r.get::<_, Option<String>>(9)?,
                // unix 秒（表默认 `unixepoch()`）；前端按本机墙钟格式化
                "acquired_at": r.get::<_, i64>(10)?,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AcquireLockReq {
    kind: String,
    scope: String,
    /// 禁止什么（ADR-0002）；缺省 readonly 兼容存量调用方。
    #[serde(default)]
    effect: Option<String>,
    target_key: Option<String>,
    owner: String,
    ttl_ms: Option<i64>,
}

pub(crate) async fn api_lock_acquire(
    State(st): State<AppState>,
    Json(req): Json<AcquireLockReq>,
) -> Response {
    use locks::{Effect, LockKind, LockScope};
    let kind = match LockKind::parse(&req.kind) {
        Some(k) => k,
        None => return api_err(StatusCode::BAD_REQUEST, 2, "未知锁类型"),
    };
    // 未指定 effect 时按存量语义 readonly；写错则明确拒绝，不静默加严/放松。
    let effect = match req.effect.as_deref() {
        None | Some("") => Effect::Readonly,
        Some(s) => match Effect::parse(s) {
            Some(e) => e,
            None => return api_err(StatusCode::BAD_REQUEST, 2, "未知锁效果"),
        },
    };
    let scope = match req.scope.as_str() {
        "library" => LockScope::Library,
        "dir" => LockScope::Dir,
        "album" => LockScope::Album,
        "track" => LockScope::Track,
        // 字段级锁（SPEC-field-lock）：target_key 必须是 `<track_id>:<field>`
        "field" => LockScope::Field,
        _ => return api_err(StatusCode::BAD_REQUEST, 2, "未知锁范围"),
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());

    // 字段级锁的 target_key 必须能解析成 `<曲目id>:<字段>`。
    //
    // 不校验的话，一条格式不对的 key（`title`、`1:`、`abc:title`）会造出
    // **永远匹配不上任何曲目**的锁——用户以为锁住了，其实一点作用都没有，
    // 比没有锁更糟（虚假的安全感）。
    // 另外用 `locks::field_key` 重建，避免 `1:title` 与 `01:title`
    // 被当成两条不同的锁。
    let normalized_key: Option<String> = match scope {
        LockScope::Field => {
            let Some(key) = req.target_key.as_deref() else {
                return api_err(StatusCode::BAD_REQUEST, 2, "字段锁必须指定 target_key");
            };
            let Some((tid, field)) = key.split_once(':') else {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    2,
                    "字段锁的 target_key 应为「曲目id:字段」",
                );
            };
            let Ok(tid) = tid.parse::<i64>() else {
                return api_err(StatusCode::BAD_REQUEST, 2, "字段锁的曲目 id 不是数字");
            };
            if field.trim().is_empty() {
                return api_err(StatusCode::BAD_REQUEST, 2, "字段锁缺少字段名");
            }
            let exists: bool = conn
                .query_row("SELECT 1 FROM track WHERE id=?1", params![tid], |_| Ok(()))
                .is_ok();
            if !exists {
                return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
            }
            Some(locks::field_key(tid, field))
        }
        // 目录：只接受相对库根的目录路径，统一分隔符与首尾斜杠
        LockScope::Dir => {
            let key = req.target_key.as_deref().unwrap_or("");
            let normalized = locks::dir_key(key);
            if normalized.is_empty() {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    2,
                    "目录锁必须指定相对库根的目录路径",
                );
            }
            Some(normalized)
        }
        // 专辑：接受 `专辑艺术家|专辑` 或单个专辑名，归一化为稳定 key
        LockScope::Album => {
            let key = req.target_key.as_deref().unwrap_or("");
            if key.trim().is_empty() {
                return api_err(StatusCode::BAD_REQUEST, 2, "专辑锁必须指定专辑");
            }
            let normalized =
                if let Some((a, b)) = key.split_once('\u{1f}').or_else(|| key.split_once('|')) {
                    locks::album_key(Some(a), Some(b))
                } else {
                    locks::album_key(None, Some(key))
                };
            Some(normalized)
        }
        _ => req.target_key.clone(),
    };

    match locks::acquire_with_effect(
        &conn,
        kind,
        scope,
        effect,
        normalized_key.as_deref(),
        &req.owner,
        req.ttl_ms,
    ) {
        Ok(true) => (StatusCode::CREATED, Json(serde_json::json!({ "ok": true }))).into_response(),
        Ok(false) => api_err(StatusCode::CONFLICT, 2, "同目标已有锁"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseLockReq {
    owner: String,
}

pub(crate) async fn api_lock_release(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<ReleaseLockReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match locks::release(&conn, id, &req.owner) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => api_err(StatusCode::NOT_FOUND, 1, "锁不存在或 owner 不匹配"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
#[path = "locks_tests.rs"]
mod tests;
