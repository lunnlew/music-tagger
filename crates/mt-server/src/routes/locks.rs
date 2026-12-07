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
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    /// 走**真实路由**取锁列表：`AppState` + 内存库（完整 schema）。
    ///
    /// 必须带会话头：`routes::build` 外面套着 `AuthGate`，无凭据一律 401。
    /// 这里开的是「设置了密码」的 Auth，并带匹配的 Bearer——与 e2e 走同一条鉴权路径。
    async fn list_locks(st: &AppState, query: &str) -> serde_json::Value {
        let app = crate::routes::build(st.clone());
        let res = app
            .oneshot(
                axum::http::Request::get(format!("/api/locks{query}"))
                    .header("authorization", "Bearer t")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        serde_json::from_slice(body.as_ref()).unwrap()
    }

    fn state() -> AppState {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir: std::path::PathBuf::from("."),
            db_path: std::path::PathBuf::from(":memory:"),
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(crate::auth::Auth::new(Some("t".into()), None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// #492：锁管理台要显示「加锁时间」，所以列表必须带 `acquired_at`。
    ///
    /// 断言的是**响应字段**（用户看到的时间来自这里），不是 SQL 文本：
    /// 把这一列从 SELECT 里删掉、或换了别名没映射，用例都会红。
    #[tokio::test]
    async fn lock_list_exposes_acquired_at_for_each_row() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path)
                 VALUES (7, 1, 'k', 'a.flac')",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO tag (track_id, title) VALUES (7, '晴天')", [])
                .unwrap();
            // 固定的加锁时间：用例自己给值，不从被测实现里读（避免把 bug 固化成契约）
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, acquired_at)
                 VALUES ('business', 'readonly', 'track', '7', 'ui', 1760000000)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('business', 'nomove', 'dir', 'a', 'ui')",
                [],
            )
            .unwrap();
        }

        let json = list_locks(&st, "").await;
        let items = json["items"].as_array().expect("items 数组");
        assert_eq!(items.len(), 2, "两条业务锁都要返回：{json:?}");

        let track_lock = items
            .iter()
            .find(|v| v["scope"] == "track")
            .expect("曲目锁");
        assert_eq!(
            track_lock["acquired_at"].as_i64(),
            Some(1_760_000_000),
            "显式写入的加锁时间要原样返回（界面按它显示墙钟）：{track_lock:?}"
        );
        assert_eq!(track_lock["track_title"], "晴天", "曲目锁要 join 出歌名");

        // 没有显式时间的那一行走表默认值 `unixepoch()`：仍然必须是**秒**级数字，
        // 且落在 2020 年之后——若被当成毫秒，前端会显示成 1970 年。
        let dir_lock = items.iter().find(|v| v["scope"] == "dir").expect("目录锁");
        let ts = dir_lock["acquired_at"]
            .as_i64()
            .expect("目录锁也要有加锁时间");
        assert!(ts > 1_600_000_000, "加锁时间应是 unix 秒，实际：{ts}");
    }

    /// #492：传 `library_id` 时，别的库的曲目锁不该出现（列表就是「这个库的锁」）。
    /// 目录/专辑键是跨库稳定键，按库过滤时一并显示——这条口径也钉住。
    #[tokio::test]
    async fn lock_list_filters_by_library_but_keeps_cross_library_keys() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'A', '/a')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (2, 'B', '/b')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path)
                 VALUES (1, 1, 'k1', 'a.flac'), (2, 2, 'k2', 'b.flac')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('business', 'readonly', 'track', '1', 'ui'),
                        ('business', 'readonly', 'track', '2', 'ui'),
                        ('business', 'readonly', 'library', '2', 'ui'),
                        ('business', 'nomove', 'dir', 'x', 'ui')",
                [],
            )
            .unwrap();
        }

        let json = list_locks(&st, "?library_id=1").await;
        let items = json["items"].as_array().expect("items 数组");
        let targets: Vec<(String, String)> = items
            .iter()
            .map(|v| {
                (
                    v["scope"].as_str().unwrap_or("").to_string(),
                    v["target_key"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        assert!(
            targets.contains(&("track".into(), "1".into())),
            "本库曲目锁要在列表里：{targets:?}"
        );
        assert!(
            !targets.contains(&("track".into(), "2".into())),
            "别的库的曲目锁不该混进来：{targets:?}"
        );
        assert!(
            !targets.contains(&("library".into(), "2".into())),
            "别的库的库级锁不该混进来：{targets:?}"
        );
        assert!(
            targets.contains(&("dir".into(), "x".into())),
            "目录锁是跨库稳定键，按库过滤时也要显示：{targets:?}"
        );
    }

    /// #641：TTL 到期的锁不该再出现在锁管理台。
    ///
    /// `expires_at` 是**毫秒**（写入时 `now_ms() + ttl_ms`）。这条用例直接塞两行：
    /// 一行已经过期、一行还有效，断言列表里只剩有效那条。
    ///
    /// 变异方向：把 `expires_at > ?2` 换成 `expires_at > unixepoch()`（秒）——
    /// 毫秒数永远大于秒数 ⇒ 过期行也会返回 ⇒ 用例红。
    #[tokio::test]
    async fn lock_list_hides_expired_ttl_locks() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path)
                 VALUES (1, 1, 'k1', 'a.flac'), (2, 1, 'k2', 'b.flac')",
                [],
            )
            .unwrap();
            // 过期：一分钟前到期。**必须用真实量级的毫秒值**——若写成 `1` 这类
            // 远小于 `unixepoch()` 的哨兵，秒/毫秒搞反也照样被过滤，用例就钉不住 #641。
            let dead_since = locks::now_ms() - 60_000;
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'track', '1', 'ui', ?1)",
                params![dead_since],
            )
            .unwrap();
            // 有效：一小时后到期
            let alive_until = locks::now_ms() + 3_600_000;
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'track', '2', 'ui', ?1)",
                params![alive_until],
            )
            .unwrap();
        }

        let json = list_locks(&st, "").await;
        let items = json["items"].as_array().expect("items 数组");
        let targets: Vec<String> = items
            .iter()
            .map(|v| v["target_key"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(
            !targets.contains(&"1".to_string()),
            "已过期的锁不该再列出：{targets:?}"
        );
        assert!(
            targets.contains(&"2".to_string()),
            "未过期的锁必须仍然列出：{targets:?}"
        );

        // **#646 R2**：前端（`LocksDrawer` / `client.ts`）调 `/api/locks` 时**始终**带
        // `?library_id=`，所以真实调用路径恰好是带过滤那条 —— 不带它的断言钉不住任何东西。
        // 变异方向：让过期过滤只在「无 library_id」时生效 ⇒ 下面这组立刻红。
        let json = list_locks(&st, "?library_id=1").await;
        let items = json["items"].as_array().expect("items 数组");
        let targets: Vec<String> = items
            .iter()
            .map(|v| v["target_key"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(
            !targets.contains(&"1".to_string()),
            "按库过滤时已过期的锁同样不该列出：{targets:?}"
        );
        assert!(
            targets.contains(&"2".to_string()),
            "按库过滤时未过期的锁必须仍然列出：{targets:?}"
        );
    }

    /// #662：`/api/locks` 的过期过滤必须对**所有 scope** 生效，不能只对 `track`。
    ///
    /// #641（PR #645）补的 `lock_list_hides_expired_ttl_locks` 只造了 `scope='track'` 的锁，
    /// 而 `scope='dir'` 的那行是永久锁（`expires_at IS NULL`，根本不过期分支）
    /// ⇒ 「**非 track scope 的过期锁**」这一格是空的。
    ///
    /// 变异方向：把过期过滤加上 `AND l.scope = 'track'`
    /// ⇒ 「未过期的专辑锁必须仍然列出」立刻红。
    ///
    /// #690 补两格：① `scope='library'` 的**过期**锁也必须被过滤（把 library 从过期分支豁免 ⇒ 红）；
    /// ② 「有效锁仍要列出」的正向断言补齐 `dir` / `field`（`AND l.scope <> 'field'` 这类
    /// 误伤让字段锁整个消失 ⇒ 红）。
    #[tokio::test]
    async fn lock_list_hides_expired_ttl_locks_for_non_track_scopes() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
                [],
            )
            .unwrap();
            // 库 #2：给下面那条**有效的库级锁**一个真实存在的归属库（#709 R1）
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (2, 'L2', '/m2')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path)
                 VALUES (1, 1, 'k1', 'a.flac')",
                [],
            )
            .unwrap();
            // **必须用真实量级的毫秒值**（#641 的教训）：哨兵值小到连秒级 now 都比不过时，
            // 「秒/毫秒搞反」这类变异照样被过滤，用例就钉不住东西。
            let dead_since = locks::now_ms() - 60_000;
            let alive_until = locks::now_ms() + 3_600_000;
            // 已过期的目录锁（目录键是跨库稳定键）
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'dir', 'D:/m/dir', 'ui', ?1)",
                params![dead_since],
            )
            .unwrap();
            // 已过期的专辑锁
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'album', 'D:/m/album', 'ui', ?1)",
                params![dead_since],
            )
            .unwrap();
            // 已过期的字段锁（`target_key` 是「<曲目id>:<字段>」）
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'field', '1:title', 'ui', ?1)",
                params![dead_since],
            )
            .unwrap();
            // 已过期的库级锁（`target_key` 是库 id）—— #690 R1：library 这一格此前是空的
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'library', '1', 'ui', ?1)",
                params![dead_since],
            )
            .unwrap();
            // **仍然有效的专辑锁** —— 这条钉住「过滤没有把非 track scope 误伤成一律不列」
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'album', 'D:/m/album2', 'ui', ?1)",
                params![alive_until],
            )
            .unwrap();
            // **仍然有效的目录锁与字段锁** —— #690 R2：正向断言此前只有 album 一格
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'dir', 'D:/m/dir2', 'ui', ?1)",
                params![alive_until],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'field', '1:album', 'ui', ?1)",
                params![alive_until],
            )
            .unwrap();
            // **仍然有效的库级锁** —— #709 R1。
            //
            // 此前全文件对 `scope='library'` 的断言**全是否定式**（「过期的别列」「别库的别混进来」），
            // 缺「有效的库级锁必须列出」这一条**正向**断言 ⇒ 列表 WHERE 加
            // `AND l.scope <> 'library'`（库级锁整个从锁台消失）时，全部 `lock_list_*` 用例**仍全绿**。
            //
            // `target_key` 用 '2'（库 #2）而不是 '1'：同一条用例里已有一条 `target_key='1'`
            // 的**过期**库级锁（否定断言），同键会互相打架。
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
                 VALUES ('business', 'readonly', 'library', '2', 'ui', ?1)",
                params![alive_until],
            )
            .unwrap();
        }

        // 不带过滤与按库过滤两条真实路径都要验：前端 `LocksDrawer` 始终带 `?library_id=`
        for query in ["", "?library_id=1"] {
            let json = list_locks(&st, query).await;
            let items = json["items"].as_array().expect("items 数组");
            // 收 **(scope, target_key) 对**而不是光收 target_key：
            // 只看键分不清「库级锁 #2」和「曲目 #2」——库级锁的正向断言必须把 scope 一起钉住。
            let targets: Vec<(String, String)> = items
                .iter()
                .map(|v| {
                    (
                        v["scope"].as_str().unwrap_or("").to_string(),
                        v["target_key"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect();
            assert!(
                !targets.contains(&("dir".into(), "D:/m/dir".into())),
                "已过期的目录锁不该再列出（query={query}）：{targets:?}"
            );
            assert!(
                !targets.contains(&("album".into(), "D:/m/album".into())),
                "已过期的专辑锁不该再列出（query={query}）：{targets:?}"
            );
            assert!(
                !targets.contains(&("field".into(), "1:title".into())),
                "已过期的字段锁不该再列出（query={query}）：{targets:?}"
            );
            assert!(
                !targets.contains(&("library".into(), "1".into())),
                "已过期的库级锁不该再列出（query={query}）：{targets:?}"
            );
            assert!(
                targets.contains(&("album".into(), "D:/m/album2".into())),
                "未过期的专辑锁必须仍然列出（query={query}）：{targets:?}"
            );
            assert!(
                targets.contains(&("dir".into(), "D:/m/dir2".into())),
                "未过期的目录锁必须仍然列出（query={query}）：{targets:?}"
            );
            assert!(
                targets.contains(&("field".into(), "1:album".into())),
                "未过期的字段锁必须仍然列出（query={query}）：{targets:?}"
            );
            // #709 R1：**有效的库级锁必须列出**。
            // 变异方向：列表 WHERE 加 `AND l.scope <> 'library'` ⇒ 库级锁整个从锁台消失 ⇒ 这里红。
            //
            // 「必须出现」只写在**不带过滤**那一支：`?library_id=1` 按
            // `l.scope = 'library' AND l.target_key = ?1` 过滤，库 #2 的锁被正确挡住
            // —— 那是 #492 的契约（列表就是「这个库的锁」），不是缺陷。
            // 带过滤那一支改钉反面：别库的库级锁不该混进来（同一对断言，两种走向）。
            if query.is_empty() {
                assert!(
                    targets.contains(&("library".into(), "2".into())),
                    "未过期的库级锁必须仍然列出（query={query}）：{targets:?}"
                );
            } else {
                assert!(
                    !targets.contains(&("library".into(), "2".into())),
                    "按库过滤时别的库的库级锁不该混进来（query={query}）：{targets:?}"
                );
            }
        }

        // #709 R1 的另一半：走**它自己的库**的过滤路径（`?library_id=2`）时，
        // 这条有效库级锁同样必须出现。
        // 少了这一支，「库级锁在按库过滤下永远不出现」这类回归照样能过上面那组断言。
        let json = list_locks(&st, "?library_id=2").await;
        let items = json["items"].as_array().expect("items 数组");
        let targets: Vec<(String, String)> = items
            .iter()
            .map(|v| {
                (
                    v["scope"].as_str().unwrap_or("").to_string(),
                    v["target_key"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        assert!(
            targets.contains(&("library".into(), "2".into())),
            "按它自己的库过滤时，未过期的库级锁必须仍然列出：{targets:?}"
        );
    }

    /// #641 的反面：`expires_at IS NULL` 是「永久锁」，永远不该被过滤掉。
    #[tokio::test]
    async fn lock_list_keeps_locks_without_expiry() {
        let st = state();
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('business', 'nomove', 'dir', 'x', 'ui')",
                [],
            )
            .unwrap();
        }
        let json = list_locks(&st, "").await;
        let items = json["items"].as_array().expect("items 数组");
        assert_eq!(
            items.len(),
            1,
            "永久锁（expires_at IS NULL）要保留：{json:?}"
        );
    }
}
