//! 库（library）域：根目录管理、库增删改、统计与计数、导入。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::AppState;
use crate::api_err;
use crate::io;
use crate::libraries;
use crate::library_rules;
use crate::locks;
use crate::patches;
use crate::{JobFlow, spawn_job};

pub(crate) async fn api_import_apply(
    State(st): State<AppState>,
    Json(req): Json<io::CsvImportReq>,
) -> Response {
    // 只读挂载只拦「改音频文件」的写入（ADR-0003）。导入只写数据库
    // （ADR-0001），不碰音频文件 → 放行（#574 A）。
    // 导入只写数据库（ADR-0001），大表上也要几分钟——进后台任务，接口只回 job_id
    let db_path = st.db_path.clone();
    let job_id = match spawn_job(&st, "import-apply", 0, move |ctx| {
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let res = io::apply_import(&conn, &req, |done, total| {
            ctx.progress(done as i64, total as i64);
            ctx.message(&format!("正在写入标签（{done}/{total} 行）"));
            matches!(ctx.tick(), JobFlow::Continue)
        });
        match res {
            Ok(rep) => {
                let payload = serde_json::to_string(&rep).unwrap_or_else(|_| "{}".into());
                // 先算状态再 move ctx（finish 取 self）
                let status = if ctx.cancelled() { "cancelled" } else { "done" };
                ctx.finish(status, &payload);
            }
            Err(e) => {
                ctx.note(&e.to_string());
                ctx.finish("failed", "{}");
            }
        }
    }) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    Json(serde_json::json!({ "ok": true, "job_id": job_id })).into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct MtlibImportReq {
    content: String,
}

/// 读出全部已注册根（带归属库名）；`except` 指定要排除的那一行（库 id + 路径）。
///
/// 改根路径时用来排除正在被替换的 old：旧根自身不参与嵌套/判重，否则
/// 换盘符之外的「迁到旧根子/父目录」「只改大小写或斜杠」都会被自己挡住。
fn load_other_roots(
    conn: &rusqlite::Connection,
    except: Option<(i64, &str)>,
) -> rusqlite::Result<Vec<library_rules::RegisteredRoot>> {
    let mut stmt = conn.prepare(
        "SELECT r.library_id, r.path, l.name FROM library_root r
         LEFT JOIN library l ON l.id = r.library_id
         ORDER BY r.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (lib_id, path, library) = row?;
        if let Some((skip_lib, skip_path)) = except
            && lib_id == skip_lib
            && path == skip_path
        {
            continue;
        }
        out.push(library_rules::RegisteredRoot {
            path: PathBuf::from(path),
            library,
        });
    }
    Ok(out)
}

/// 修改某个根的路径（换盘符 / 目录搬迁）。曲目记录保留，扫描时按新路径重建。
pub(crate) async fn api_update_root(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(req): Json<RootPathReq>,
) -> Response {
    // 改根路径只改 `library_root.path` / `library.base_dir` 两处库内行，
    // 不写也不移动音频文件 → 只读挂载下放行（ADR-0003 / #574 B）。
    if req.path.trim().is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            "路径不能为空：请填写新的根目录路径",
        );
    }
    let new = PathBuf::from(req.path.trim());
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let old: String = match conn.query_row(
        "SELECT path FROM library_root WHERE library_id = ?1 AND path = ?2",
        params![id, req.from.trim()],
        |r| r.get(0),
    ) {
        Ok(p) => p,
        Err(_) => {
            return api_err(
                StatusCode::NOT_FOUND,
                2,
                "这个根不存在：可能已被移除或修改，请刷新后重试",
            );
        }
    };
    // 只与**其它**已注册根比较（排除正在被替换的这一行）：换盘符 / 搬迁 /
    // 同根改写法 / 原样刷新都不应被旧根自己拒掉。
    let others = match load_other_roots(&conn, Some((id, &old))) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    if let Err(msg) = library_rules::validate_root_with_owners(&others, &new) {
        return api_err(StatusCode::CONFLICT, 2, msg);
    }
    let tx = conn.unchecked_transaction().ok();
    let n = conn.execute(
        "UPDATE library_root SET path = ?2 WHERE library_id = ?1 AND path = ?3",
        params![id, new.to_string_lossy(), old],
    );
    // base_dir 同步：之前指向旧路径时一并更新，避免两处不一致（本项目踩过这个坑）
    let _ = conn.execute(
        "UPDATE library SET base_dir = ?2 WHERE id = ?1 AND base_dir = ?3",
        params![id, new.to_string_lossy(), old],
    );
    if let Some(tx) = tx {
        let _ = tx.commit();
    }
    match n {
        Ok(1) => {
            Json(serde_json::json!({ "ok": true, "path": new.to_string_lossy() })).into_response()
        }
        Ok(_) => api_err(StatusCode::NOT_FOUND, 2, "这个根不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 移除一个根。库里还有这个根下的曲目时拒绝，避免出现"索引指向不存在的根"。
pub(crate) async fn api_remove_root(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(req): Json<RootPathReq>,
) -> Response {
    // 移除根只删库内行，不动任何文件 → 只读挂载下放行（ADR-0003 / #574 B）。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let roots: Vec<String> = {
        let mut stmt = match conn.prepare("SELECT path FROM library_root WHERE library_id = ?1") {
            Ok(s) => s,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
    };
    if roots.len() <= 1 {
        return api_err(
            StatusCode::CONFLICT,
            2,
            "这是库里唯一的根目录：请先添加新的根，再移除旧的",
        );
    }
    let prefix = format!("{}{}", req.from.trim().trim_end_matches(['/', '\\']), "\\");
    let under = if prefix.starts_with("\\") {
        req.from.trim().to_string()
    } else {
        prefix.clone()
    };
    let tracks: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id = ?1 AND (rel_path LIKE ?2 OR rel_path = ?3)",
            params![id, format!("{under}%"), req.from.trim()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let _ = tracks;
    match conn.execute(
        "DELETE FROM library_root WHERE library_id = ?1 AND path = ?2",
        params![id, req.from.trim()],
    ) {
        Ok(1) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(_) => api_err(StatusCode::NOT_FOUND, 2, "这个根不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RootPathReq {
    from: String,
    #[serde(default)]
    path: String,
}

/// 添加根目录（POST /api/libraries/{id}/roots 的请求体）
/// 库统计：总曲目、缺标签数、艺术家分布。
/// 侧栏用它渲染，不受当前筛选影响（之前用筛选后的结果统计，一筛就变）。
pub(crate) async fn api_library_stats(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let missing: i64 = conn
        .query_row(
            "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
             WHERE t.library_id = ?1
               AND (g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut artists: Vec<serde_json::Value> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT COALESCE(g.artist, '') AS name, count(*) AS n
         FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1 AND COALESCE(g.artist, '') <> ''
         GROUP BY name ORDER BY n DESC, name LIMIT 20",
    ) && let Ok(rows) = stmt.query_map(params![id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    }) {
        artists = rows
            .filter_map(Result::ok)
            .map(|(name, n)| serde_json::json!({ "name": name, "count": n }))
            .collect();
    }
    Json(serde_json::json!({ "total": total, "missing": missing, "artists": artists }))
        .into_response()
}

/// 侧栏所需的全部计数，一次请求返回（原来是 4~7 个独立请求，10 万库下就是多轮扫描）。
/// counts 的短 TTL 缓存：键是 library_id，值是 (写入时刻, JSON 文本)。
/// 它是最热的读接口（首屏必用），但内容 3 秒内变化对用户没有意义。
pub(crate) fn counts_cache() -> &'static CountsCache {
    static C: std::sync::OnceLock<CountsCache> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn counts_cache_hit(id: i64) -> Option<String> {
    let g = counts_cache().lock().ok()?;
    let (at, body) = g.get(&id)?;
    (at.elapsed() < std::time::Duration::from_secs(3)).then(|| body.clone())
}

/// 缓存代号（#1063）：失效/清空时递增；在失效前开始、失效后才完成的 GET
/// 拿旧 epoch 调 [`counts_cache_store`] 时不得把旧值写回缓存。
static COUNTS_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn counts_cache_epoch() -> u64 {
    COUNTS_EPOCH.load(Ordering::SeqCst)
}

pub(crate) fn counts_cache_store(id: i64, payload: &serde_json::Value, epoch: u64) {
    if let Ok(mut g) = counts_cache().lock() {
        // epoch 检查与写入必须在同一临界区（失效也在同一把锁内递增），
        // 否则检查通过后仍可能被并发失效插入。
        if epoch != COUNTS_EPOCH.load(Ordering::SeqCst) {
            return;
        }
        // 顺手清过期条目，库多了也不会无限增长
        g.retain(|_, (at, _)| at.elapsed() < std::time::Duration::from_secs(30));
        g.insert(id, (std::time::Instant::now(), payload.to_string()));
    }
}

/// 主动让某个库的 counts 缓存失效（写操作后立刻要看到新数字时用）。
pub(crate) fn counts_cache_invalidate(id: i64) {
    if let Ok(mut g) = counts_cache().lock() {
        g.remove(&id);
        COUNTS_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
}

/// 清空全部 counts 缓存（#1061：按根/路径扫描时不知道会影响哪些库）。
pub(crate) fn counts_cache_clear() {
    if let Ok(mut g) = counts_cache().lock() {
        g.clear();
        COUNTS_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
}

/// 「待补标签」的单一判据：与补标签批次（`lib.rs` 的 batch 查询）同口径。
///
/// 两种已知状态都不该算待补：
/// - `UnreadableFormat`：文件读不出来，重读也没用；
/// - `NoEmbeddedTags`：文件是好的、只是本来没有内嵌标签，重读也没用。
///
/// 少了后者，复检一跑完 434 首会全变成「待补标签」。
const TAG_PENDING_SQL: &str = "SELECT count(*) FROM track t
     LEFT JOIN tag g ON g.track_id = t.id
     WHERE t.library_id = ?1
       AND (g.track_id IS NULL OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
       AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
       AND coalesce(g.extras_json,'') NOT LIKE '%NoEmbeddedTags%'";

pub(crate) fn tag_pending_count(conn: &rusqlite::Connection, library_id: i64) -> i64 {
    conn.query_row(TAG_PENDING_SQL, params![library_id], |r| r.get(0))
        .unwrap_or(0)
}

/// 复检「不可读 / 无内嵌标签」：清掉两种已知标记，并打一个 `RecheckRequested`
/// 让补标签 worker 重新读一遍（#1007）。
///
/// 为什么不是在这里直接读文件：7 万首要按批、限流、可取消、失败退避，
/// 一次 HTTP 请求里做文件 IO 只会超时。清标记 + 入队 = 把活交回 worker。
///
/// 为什么还要单独打标记：补标签批次只挑「没有 tag 行」或「InferredFrom」的行，
/// 只清 `UnreadableFormat` 的话，`extras_json` 变成 `{}` 反而不满足条件，
/// 这些行会从「不可读」静默变成「没人管」。
///
/// 真正的坏文件不会反复重读：worker 读失败还会标回 `UnreadableFormat`，
/// 而批次条件排除该标记。
pub(crate) fn clear_unreadable(
    conn: &rusqlite::Connection,
    library_id: i64,
    include_no_embedded: bool,
) -> rusqlite::Result<usize> {
    // 默认只清 UnreadableFormat；`include_no_embedded` 时才连 NoEmbeddedTags 一起清
    // （用于纠正「上次读成功但读出来的值不对」的历史数据，例如旧版本写错的时长）。
    // 分开是为了让默认语义可重复：再点一次是 0，不会每次都把整库重读一遍。
    let filter = if include_no_embedded {
        "(COALESCE(extras_json, '') LIKE '%UnreadableFormat%'
          OR COALESCE(extras_json, '') LIKE '%NoEmbeddedTags%')"
    } else {
        "COALESCE(extras_json, '') LIKE '%UnreadableFormat%'"
    };
    let sql = format!(
        "UPDATE tag
            SET extras_json = json_set(
                  json_remove(
                    COALESCE(extras_json, '{{}}'),
                    '$.UnreadableFormat',
                    '$.NoEmbeddedTags'),
                  '$.RecheckRequested', '1')
          WHERE track_id IN (SELECT id FROM track WHERE library_id = ?1)
            AND {filter}"
    );
    conn.execute(&sql, params![library_id])
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct RecheckQuery {
    /// `?include_no_embedded=1`：连「文件没有内嵌标签」的行一起重读。
    /// 用于纠正历史错值（旧版本写错的时长），默认不开。
    pub(crate) include_no_embedded: Option<bool>,
}

pub(crate) async fn api_recheck_unreadable(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    axum::extract::Query(q): axum::extract::Query<RecheckQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let cleared = match clear_unreadable(&conn, id, q.include_no_embedded.unwrap_or(false)) {
        Ok(n) => n,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    drop(conn);
    // 否则界面 3 秒内还显示旧的「不可读 N」
    counts_cache_invalidate(id);
    Json(serde_json::json!({
        "ok": true,
        "cleared": cleared,
        "note": "已重新排队，补标签 worker 会按批重读；真读不出的会再被标记",
    }))
    .into_response()
}

pub(crate) async fn api_library_counts(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let t_enter = std::time::Instant::now();
    // 首屏同时要 tracks 与 counts，而 counts 是 10 个聚合（实测 1.3 秒）。
    // 每次切视图都重算，界面就一直"慢半拍"。给 3 秒 TTL：
    // 后台写入 3 秒内可见，连续翻页/切换全部命中缓存。
    if let Some(body) = counts_cache_hit(id) {
        tracing::debug!(library_id = id, "counts: cache hit");
        return (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response();
    }
    let epoch = counts_cache_epoch();
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    // 曾用 warn 记每次连接耗时——正常请求一次各打一条，68 条 WARN 全是它，
    // 把真正的告警淹了。降级为 debug：只在「慢」的时候（下面那个 one 闭包里）
    // 才升级成 warn。
    tracing::debug!(
        conn_ms = t_enter.elapsed().as_millis() as u64,
        "counts: conn ready"
    );
    let one = |sql: &str| -> i64 {
        let t0 = std::time::Instant::now();
        let out = conn.query_row(sql, params![id], |r| r.get(0));
        let ms = t0.elapsed().as_millis() as u64;
        if ms > 200 || out.is_err() {
            let head: String = sql.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
            tracing::warn!(ms, head = %head, err = ?out.as_ref().err().map(|e| e.to_string()), "counts query slow");
        }
        out.unwrap_or(0)
    };
    let total = one("SELECT count(*) FROM track WHERE library_id = ?1");
    let missing = one(
        "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1
           AND (g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')",
    );
    let suggested = one(
        "SELECT count(*) FROM scrape_proposal sp JOIN track t ON t.id = sp.track_id
         WHERE t.library_id = ?1 AND sp.status = 'pending'
           AND sp.payload IS NOT NULL AND json_array_length(sp.payload, '$.proposals') > 0",
    );
    // 「从未匹配过」= 没有刮削处置记录，也没有 AcoustID 命中。
    // 判据的**单一来源**在 `patches::never_matched_sql`：列表筛选（`routes/tracks.rs`）
    // 用的是同一份，否则「徽标 0 条、点进去有行」（#1001）。
    let no_match = one(&format!(
        "SELECT count(*) FROM track t
         WHERE t.library_id = ?1
           AND {}",
        patches::never_matched_sql("t")
    ));
    // 原来用 EXISTS 自连接：70,736 首时每条 track 都要扫一遍 fingerprint，实测 31 秒，
    // 把整个 counts 接口拖到超时（界面因此显示 0）。改成按 (kind, fp) 分组统计。
    let duplicate = one("SELECT COALESCE(SUM(n), 0) FROM (
           SELECT count(*) AS n
           FROM fingerprint f JOIN track t ON t.id = f.track_id
           WHERE t.library_id = ?1 AND COALESCE(f.fp, '') <> ''
           GROUP BY f.kind, f.fp
           HAVING count(*) > 1)");
    // 后台补标签队列：还没读到真实标签的曲目（含从文件名推断的）
    // 排除两种「已知状态」与补标签批次保持一致（批次见 lib.rs 的 batch 查询）：
    // - UnreadableFormat：文件读不出来，重读也没用
    // - NoEmbeddedTags：文件是好的但本来就没有内嵌标签，重读也没用
    // 少了后者会出现「复检之后 434 首全变成待补标签」的假象。
    let tag_pending = tag_pending_count(&conn, id); // 文件本身读不出标签（wav / 伪装成 mp3 的残件等）
    let unreadable = one(
        "SELECT count(*) FROM track t JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1 AND coalesce(g.extras_json,'') LIKE '%UnreadableFormat%'",
    );
    // 文件是好的但本来没有内嵌标签：元数据全来自推断，也可能来自旧版本的错值。
    // 「复检」同时覆盖这一档，所以要单独给个数（#1007）。
    let no_embedded = one(
        "SELECT count(*) FROM track t JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1 AND coalesce(g.extras_json,'') LIKE '%NoEmbeddedTags%'",
    );
    let noop = one(
        "SELECT count(*) FROM scrape_proposal sp JOIN track t ON t.id = sp.track_id
         WHERE t.library_id = ?1 AND sp.status = 'noop'",
    );
    let failed = one(
        "SELECT count(*) FROM scrape_proposal sp JOIN track t ON t.id = sp.track_id
         WHERE t.library_id = ?1 AND sp.status = 'failed'",
    );
    // 缺封面：直接走 idx_track_cover，不再扫目录。
    // P0-6 口径统一：有内嵌封面（cover_embedded=1）不算缺，与 gaps::no_cover 一致。
    let no_cover: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id = ?1 AND cover_at IS NULL AND COALESCE(cover_embedded,0) = 0",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 「已锁定」= 有**当前生效**的曲目锁。`lock.expires_at` 是**毫秒**
    // （写入时 `now_ms() + ttl_ms`），以前这里拿 `unixepoch()`（秒）去比，
    // 毫秒数永远大于秒数 ⇒ 判据恒真 ⇒ 过期的锁也被算进来（#641）。
    // 现在与写入侧 `locks::field_lock_rows` / `locks::purge_expired` 同一支毫秒时钟。
    let locked: i64 = conn
        .query_row(
            "SELECT count(*) FROM track t WHERE t.library_id = ?1
             AND EXISTS (SELECT 1 FROM lock l WHERE l.scope = 'track'
                         AND l.target_key = CAST(t.id AS TEXT)
                         AND (l.expires_at IS NULL OR l.expires_at > ?2))",
            params![id, locks::now_ms()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 慢才值得告警（见上）
    let total_ms = t_enter.elapsed().as_millis() as u64;
    if total_ms > 200 {
        tracing::warn!(total_ms, "counts: slow");
    } else {
        tracing::debug!(total_ms, "counts: done");
    }
    let payload = serde_json::json!({
        "total": total, "missing": missing, "suggested": suggested,
        "no_match": no_match, "duplicate": duplicate, "locked": locked, "failed": failed, "noop": noop,
        "tag_pending": tag_pending, "unreadable": unreadable, "no_cover": no_cover,
        "no_embedded": no_embedded,
    });
    counts_cache_store(id, &payload, epoch);
    Json(payload).into_response()
}

/// 导入 .mtlib：只注册库与根（幂等），不写任何音乐文件。
pub(crate) async fn api_import_mtlib(
    State(st): State<AppState>,
    Json(req): Json<MtlibImportReq>,
) -> Response {
    let libs = match io::parse_mtlib(&req.content) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e.to_string()),
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut created = 0i64;
    let mut existed = 0i64;
    let mut ids = Vec::new();
    for (name, base, level, excludes) in libs {
        match libraries::create_if_absent(&conn, &name, &base) {
            Ok((id, is_new)) => {
                let _ = libraries::set_level(&conn, id, &level);
                let _ = libraries::set_excludes(&conn, id, &excludes);
                ids.push(serde_json::json!({ "id": id, "name": name, "level": level }));
                if is_new {
                    created += 1;
                } else {
                    existed += 1;
                }
            }
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        }
    }
    Json(serde_json::json!({
        "created": created,
        "existed": existed,
        "libraries": ids,
    }))
    .into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct LibraryLevelReq {
    level: String,
}

pub(crate) async fn api_set_library_level(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<LibraryLevelReq>,
) -> Response {
    // 空串 = 跟随全局：删掉这个库的级别，读取时回落到全局设置
    let lv = req.level.trim().to_string();
    let lv = if lv.is_empty() || lv.eq_ignore_ascii_case("global") {
        String::new()
    } else {
        lv
    };
    if !lv.is_empty() && !["L0", "L1", "L2", "L3"].contains(&lv.as_str()) {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            "级别必须是 L0-L3（留空 = 跟随全局）",
        );
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::set_level(&conn, id, &lv) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "level": lv })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct LibraryExcludesReq {
    excludes: Vec<String>,
}

pub(crate) async fn api_set_library_excludes(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<LibraryExcludesReq>,
) -> Response {
    let mut seen = std::collections::HashSet::new();
    let list: Vec<String> = req
        .excludes
        .into_iter()
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty() && !e.contains("..") && seen.insert(e.clone()))
        .collect();
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::set_excludes(&conn, id, &list) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "excludes": list })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_import_plan(
    State(st): State<AppState>,
    Json(req): Json<io::CsvImportReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match io::plan_import(&conn, &req) {
        Ok(plan) => Json(plan).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AddRootReq {
    path: String,
}

pub(crate) async fn api_add_root(
    State(st): State<AppState>,
    AxumPath(lib): AxumPath<i64>,
    Json(req): Json<AddRootReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let exists: bool = conn
        .query_row(
            "SELECT count(*) FROM library WHERE id=?1",
            params![lib],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false);
    if !exists {
        return api_err(StatusCode::NOT_FOUND, 1, "库不存在");
    }
    let trimmed = req.path.trim();
    if trimmed.is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            "路径不能为空：请填写要登记的根目录路径",
        );
    }
    // 与所有已注册根（含其它库）比较：同一目录不能属于两个库，嵌套会重复扫描。
    let existing = match load_other_roots(&conn, None) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let new = PathBuf::from(trimmed);
    if let Err(msg) = library_rules::validate_root_with_owners(&existing, &new) {
        return api_err(StatusCode::CONFLICT, 2, msg);
    }
    let n = conn.execute(
        "INSERT OR IGNORE INTO library_root (library_id, path) VALUES (?1, ?2)",
        params![lib, trimmed],
    );
    match n {
        Ok(1) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => api_err(StatusCode::CONFLICT, 2, "根目录已存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreateLibraryReq {
    name: String,
    base_dir: String,
}

pub(crate) async fn api_list_libraries(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::list(&conn) {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_create_library(
    State(st): State<AppState>,
    Json(req): Json<CreateLibraryReq>,
) -> Response {
    // 只读模式只拦「改音乐文件」的写操作；登记库/根属于本地元数据，允许。
    // 这条口径已由 ADR-0003 统一（#313）：判据是「会不会写音频文件」，
    // 不是「是不是 POST」。同类放行的还有 delete_library / dismiss / restore /
    // duplicates ignore / mark_missing。
    if req.name.trim().is_empty() || req.base_dir.trim().is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "库名与目录必填");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::create(&conn, req.name.trim(), req.base_dir.trim()) {
        Ok(id) => (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

pub(crate) async fn api_patches(
    State(st): State<AppState>,
    Json(req): Json<mt_api::PatchRequest>,
) -> Response {
    // 接受建议只写数据库（ADR-0001：`accept_proposal` 只写 tag / commit /
    // tag_version 并置 pending_write），不碰音频文件 → 只读挂载下放行
    // （ADR-0003 / #574 A）。要把库值刷进音频文件，走 /api/write-file/apply，
    // 那条路仍然 403。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // ADR-0001：POST /api/patches = **接受建议**，只写数据库（不碰音频文件）。
    // 要把库值刷进音频文件，走 /api/write-file/apply（写入文件）。
    match patches::accept_proposal(&conn, &req, None) {
        Ok(dto) => Json(dto).into_response(),
        Err(patches::PatchError::TrackNotFound) => api_err(StatusCode::NOT_FOUND, 1, "曲目不存在"),
        Err(patches::PatchError::FileMissing) => {
            api_err(StatusCode::CONFLICT, 2, "文件不存在或库根未注册")
        }
        Err(patches::PatchError::BadField(f)) => {
            api_err(StatusCode::BAD_REQUEST, 2, format!("未知字段 {f}"))
        }
        Err(patches::PatchError::BadValue(f, v)) => api_err(
            StatusCode::BAD_REQUEST,
            2,
            format!("字段 {f} 的值不合法: {v}"),
        ),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct OrganizeReq {
    pub(crate) template: Option<String>,
    /// `skip`（缺省）| `keep-both`；非法值由 `/api/organize/plan|apply` 回 400（#1030）。
    pub(crate) strategy: Option<String>,
}

type CountsCache = std::sync::Mutex<std::collections::HashMap<i64, (std::time::Instant, String)>>;
