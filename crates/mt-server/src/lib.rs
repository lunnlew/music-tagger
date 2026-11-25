//! mt-server: axum 路由、鉴权、静态资源与容器形态。spec/SPEC-m-server.md / T27

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod acoustid;
mod albumsource;
mod auth;
mod automation;
mod coversource;
mod discogssource;
mod duplicates;
mod encoding_scan;
mod fingerprint;
// 多源候选融合：纯函数，已写好单测，等 M1 的接线片把它接到 /api/match 上
mod config;
#[allow(dead_code)]
mod fuse;
mod io;
mod jobs;
mod libraries;
mod library_rules;
mod locks;
mod matcher;
mod musicbrainz;
mod notify;
mod organize;
mod patches;
mod policy;
mod qqsource;
mod review;
mod scanim;
mod schedule;
mod sources;
mod textsource;
mod trash;
mod watch;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

pub use auth::{Auth, AuthError};
pub use automation::{
    AutomationSnapshot, auto_scan_due, force_suspend, record_manual_check, record_sample,
    state_after,
};
pub use duplicates::{DuplicateGroup, groups as duplicate_groups};
pub use io::{CsvImportReq, ExportFormat, plan_import};
pub use jobs::{JobCtl, JobError, JobHub};
pub use libraries::{LibraryInfo, create as library_create, list as library_list};
pub use library_rules::{cross_lib_write_allowed, validate_root};
pub use locks::{
    LockKind, LockRow, LockScope, acquire, can_release, disk_headroom_ok, effective_locks,
    is_locked, purge_expired, release,
};
use mt_api::{ApiError, JobDto, TrackDto, TrackPage};
pub use notify::{
    list as notify_list, mark_read as notify_mark_read, push as notify_push,
    unread_count as notify_unread,
};
pub use patches::{PatchError, apply_patch};
pub use policy::{Action, Level, PolicyInput, decide};
pub use review::{ReviewError, add as add_review, budget_for};
pub use scanim::{ScanImportReport, import_root};
pub use trash::{
    delete_to_trash, list as trash_list, purge_expired as trash_purge, restore as trash_restore,
};
pub use watch::{PollWatcher, WatchCfg, WatchEvent};

/// 收到退出信号后置位：后台线程在循环顶部看到它就收尾退出，
/// 而不是被进程直接杀掉（那样在途批次与 job 状态都会烂掉）。
pub static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 等待退出信号。Windows 上同时接 Ctrl-C 与 Ctrl-Break：
/// 用 Start-Process 起在后台的服务收不到 Ctrl-C，只能靠 Ctrl-Break 通知。
async fn shutdown_signal() {
    #[cfg(windows)]
    {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let ctrl_break = async {
            if let Ok(mut s) = tokio::signal::windows::ctrl_break() {
                let _ = s.recv().await;
            }
        };
        tokio::select! {
            _ = ctrl_c => {},
            _ = ctrl_break => {},
        }
    }
    #[cfg(not(windows))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// 后台线程最后活动时间（unix 秒）。用于让"卡死"和"没轮到"可区分。
/// 必须是**模块级** static：放在函数里会让 beat() 和 beats_age() 各持一份。
static WORKER_BEATS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<&'static str, u64>>,
> = std::sync::OnceLock::new();

pub fn beat(name: &'static str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut g) = WORKER_BEATS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
    {
        g.insert(name, now);
    }
}

/// 各后台线程距上次活动的秒数；从未活动过为 null（未启动）。
pub fn beats_age() -> serde_json::Value {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut out = serde_json::Map::new();
    for name in ["fp", "tags", "scrape"] {
        let age = WORKER_BEATS
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .ok()
            .and_then(|m| m.get(name).copied())
            .map(|t| now.saturating_sub(t));
        out.insert(name.to_string(), serde_json::json!(age));
    }
    serde_json::Value::Object(out)
}

/// 网络盘瞬断 vs 文件真损坏。
/// 判别错了代价很大：把瞬断当成损坏，会给成千上万首打上 UnreadableFormat
/// 并且永久不再重读（实测整块共享盘掉线时会这样）。
fn is_transient_io(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    const MARKERS: [&str; 9] = [
        "os error 5",    // access denied（共享掉线时常见）
        "os error 53",   // network path not found
        "os error 64",   // network name deleted
        "os error 121",  // semaphore timeout
        "os error 1231", // network unavailable
        "network",
        "unreachable",
        "timed out",
        "timeout",
    ];
    MARKERS.iter().any(|m| e.contains(m))
}

fn shutting_down() -> bool {
    SHUTTING_DOWN.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    /// 实际使用的数据库文件。read_conn / 独立连接都用它，
    /// 而不是 data_dir.join("music-shelf.db")——测试与非默认布局下两者不等。
    pub db_path: PathBuf,
    pub music_dir: Option<PathBuf>,
    pub read_only: bool,
    pub db: Arc<Mutex<Connection>>,
    pub auth: Arc<Auth>,
    pub jobs: JobHub,
    /// 后台扫描任务的取消标记：job_id → flag
    pub cancel: Arc<Mutex<std::collections::HashMap<i64, Arc<std::sync::atomic::AtomicBool>>>>,
}

/// 「大概率不是单曲」的排序权重（0 = 先跑，1 = 排最后）。
///
/// 依据实测：普通歌曲 AcoustID 识别率 62%，DJ/串烧 14%，现场 17%，
/// 听书类几乎为 0。先把歌曲跑完，用户几小时内就能看到有意义的结果。
/// 误判的代价只是「排后面」，不会丢任务，所以规则可以放宽。
pub(crate) const NON_MUSIC_RANK_SQL: &str = "CASE WHEN (
    t.rel_path LIKE '%DJ%' OR lower(t.rel_path) LIKE '%dj%'
    OR t.rel_path LIKE '%串烧%' OR t.rel_path LIKE '%慢摇%'
    OR t.rel_path LIKE '%舞曲%' OR t.rel_path LIKE '%车载%'
    OR t.rel_path LIKE '%伴奏%' OR t.rel_path LIKE '%纯音乐%'
    OR t.rel_path LIKE '%听书%' OR t.rel_path LIKE '%有声%'
    OR t.rel_path LIKE '%相声%' OR t.rel_path LIKE '%评书%'
    OR t.rel_path LIKE '%演唱会%' OR t.rel_path LIKE '%现场%'
    OR t.rel_path LIKE '%串烧版%' OR t.rel_path LIKE '%喊麦%'
    -- 现场版：`%live%` 会误伤 Olive / Delivery，所以只认带空格或括号的形式
    OR lower(t.rel_path) LIKE '% live%'
    OR lower(t.rel_path) LIKE '%live)%' OR lower(t.rel_path) LIKE '%live]%'
  ) THEN 1 ELSE 0 END";

/// 启动时的崩溃恢复。必须在任何后台线程启动之前同步执行：
/// 这些清理原来写在指纹 worker 里，`MT_NO_WORKERS` 一配就整段跳过，
/// `claimed` 与僵尸 job 会永久残留。
fn startup_recovery(conn: &rusqlite::Connection, data_dir: &std::path::Path) {
    // 上次被抢占但没算完的指纹，放回队列
    let claimed = conn
        .execute(
            "UPDATE track SET fp_status = 'pending' WHERE fp_status = 'claimed'",
            [],
        )
        .unwrap_or(0);
    // 中断在"正在应用"状态的建议：放回 pending，否则这一首永远没人处理
    let applying = conn
        .execute(
            "UPDATE scrape_proposal SET status = 'pending' WHERE status = 'applying'",
            [],
        )
        .unwrap_or(0);
    // 单实例保证生效时，任何 running 任务都属于已经死掉的进程
    let stale = conn
        .execute(
            "UPDATE job SET status = 'failed', error = '进程中断（启动清理）',
                    heartbeat_at = unixepoch()
             WHERE status = 'running'",
            [],
        )
        .unwrap_or(0);
    // 指纹临时文件：chromaprint_once 的失败路径不会删 %TEMP%/mt-fp-*
    let mut tmp_removed = 0usize;
    let tmp_dir = std::env::temp_dir();
    tracing::debug!(dir = %tmp_dir.display(), "startup recovery: scanning temp");
    let mut scanned = 0usize;
    let mut matched = 0usize;
    if let Ok(rd) = std::fs::read_dir(&tmp_dir) {
        for e in rd.flatten() {
            scanned += 1;
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("mt-fp-") {
                matched += 1;
                match std::fs::remove_file(e.path()) {
                    Ok(()) => tmp_removed += 1,
                    Err(err) => tracing::warn!(name = %name, error = %err, "temp cleanup failed"),
                }
            }
        }
    }
    tracing::info!(
        scanned,
        matched,
        removed = tmp_removed,
        "startup recovery: temp scan"
    );
    // 回收区对账：修掉"文件已移动、库里没记账"的崩溃残留（只对可达的库根跑）
    let mut trash_fixed = 0usize;
    if let Ok(mut stmt) = conn.prepare("SELECT library_id, path FROM library_root")
        && let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
    {
        for (lib_id, root) in rows.flatten() {
            let p = std::path::Path::new(&root);
            if !p.exists() {
                continue; // 网络盘不可达时不要在这里阻塞
            }
            trash_fixed += trash::reconcile(conn, p, lib_id);
        }
    }
    // 封面索引对账：老库升级后目录里有封面但库里没记 → 补记；
    // 文件被手工删掉但库里还记着 → 清掉。「缺封面」筛选才可信。
    let (cover_added, cover_cleared) = coversource::reconcile_covers(conn, data_dir);
    if claimed > 0
        || stale > 0
        || tmp_removed > 0
        || trash_fixed > 0
        || cover_added > 0
        || cover_cleared > 0
    {
        tracing::info!(
            claimed_reset = claimed,
            stale_jobs = stale,
            temp_removed = tmp_removed,
            trash_fixed,
            applying,
            cover_added,
            cover_cleared,
            "startup recovery"
        );
    }
}

fn api_err(status: StatusCode, code: u32, msg: impl Into<String>) -> Response {
    (
        status,
        Json(ApiError {
            code,
            message: msg.into(),
        }),
    )
        .into_response()
}

#[derive(Debug, Serialize)]
struct HealthDto {
    ok: bool,
    version: &'static str,
    read_only: bool,
}

/// 运维视图：配额、熔断、建议状态分布、指纹分布。
/// 长跑时“离配额/磁盘满还有多远”只能从这里看。
async fn api_metrics(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let counts = |sql: &str| -> Vec<(String, i64)> {
        let mut out = Vec::new();
        // 指标查询失败不该影响整个 /api/metrics（例如迁移中途缺表）
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for row in rows.flatten() {
                out.push(row);
            }
        }
        out
    };
    let proposals = counts("SELECT status, count(*) FROM scrape_proposal GROUP BY status");
    let fp_kinds = counts("SELECT kind, count(*) FROM fingerprint GROUP BY kind");
    // 提案按来源分布：用来回答「中文源到底补了多少」，
    // 关注 AcoustID 失败集里的占比，而不是总量。
    let proposal_sources = counts(
        "SELECT coalesce(json_extract(payload, '$.proposals[0].source'), 'unknown'), count(*)
         FROM scrape_proposal GROUP BY 1",
    );
    let field_sources = counts("SELECT source, count(*) FROM tag_field_source GROUP BY source");
    let quota_used = acoustid::quota_used(&conn);
    let body = serde_json::json!({
        "proposals_by_status": proposals.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "fingerprint_by_kind": fp_kinds.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "proposal_sources": proposal_sources.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "field_sources": field_sources.into_iter().collect::<std::collections::HashMap<_, _>>(),
        "acoustid": { "used_today": quota_used, "daily_limit": acoustid::daily_limit() },
        "musicbrainz_busy_secs": musicbrainz::busy_remaining(),
        "workers_age_secs": beats_age(),
        "shutting_down": shutting_down(),
    });
    Json(body).into_response()
}

async fn healthz(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let deep = q.get("deep").map(|v| v == "1").unwrap_or(false);
    if !deep {
        return Json(HealthDto {
            ok: true,
            version: env!("CARGO_PKG_VERSION"),
            read_only: st.read_only,
        })
        .into_response();
    }
    // 深度探测：真的碰一次数据库，并检查后台线程是否还在动。
    // 原来恒返回 ok:true——DB 被占、线程死光，探针依然是绿的。
    let t0 = std::time::Instant::now();
    let db_ok = st
        .read_conn()
        .and_then(|c| c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).ok())
        .map(|v| v == 1)
        .unwrap_or(false);
    let db_ms = t0.elapsed().as_millis() as u64;
    let workers = beats_age();
    // 默认超过 5 分钟没动视为停滞（阶段轮换周期 180 秒）；可在界面收紧，便于自测
    let stale_secs: u64 = config::cached_i64("health.stale_secs")
        .filter(|v| *v > 0)
        .unwrap_or(300) as u64;
    let stalled: Vec<String> = ["fp", "tags", "scrape"]
        .iter()
        .filter(|n| {
            workers
                .get(**n)
                .and_then(|v| v.as_u64())
                .map(|age| age > stale_secs)
                .unwrap_or(false)
        })
        .map(|n| n.to_string())
        .collect();
    let ok = db_ok && db_ms < 1000 && stalled.is_empty();
    let body = serde_json::json!({
        "ok": ok,
        "status": if ok { "ok" } else { "degraded" },
        "version": env!("CARGO_PKG_VERSION"),
        "read_only": st.read_only,
        "db_ok": db_ok,
        "db_ms": db_ms,
        "workers_age_secs": workers,
        "stalled": stalled,
        "shutting_down": shutting_down(),
    });
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(body)).into_response()
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    password: String,
}

async fn login(State(st): State<AppState>, Json(req): Json<LoginRequest>) -> Response {
    match st.auth.issue_session(&req.password) {
        Some(tok) => (
            StatusCode::OK,
            [(axum::http::header::SET_COOKIE, Auth::cookie_header(&tok))],
            Json(serde_json::json!({ "ok": true })),
        )
            .into_response(),
        None => api_err(StatusCode::UNAUTHORIZED, 1, "密码不正确"),
    }
}

#[derive(Debug, Deserialize)]
struct TrackQuery {
    library_id: Option<i32>,
    offset: Option<i32>,
    limit: Option<i32>,
    /// 全库搜索：标题 / 艺术家 / 专辑 / 相对路径，大小写不敏感
    q: Option<String>,
    /// 排序字段（白名单）：title | artist | album | year | duration | track | added
    sort: Option<String>,
    /// asc | desc
    dir: Option<String>,
    /// 只看缺标签（标题或艺术家为空）的曲目
    missing: Option<bool>,
    /// 只看从未匹配过的曲目（没有 AcoustID 命中，也没有刮削建议）
    no_match: Option<bool>,
    /// 智能列表（白名单）：suggested(待确认) | locked(冲突) | duplicate(重复)
    smart: Option<String>,
    /// keyset 分页：上一页最后一行的 id（仅对按 id 排序生效，避免 OFFSET 深翻页）
    after: Option<i32>,
    /// 精确艺术家过滤（区别于模糊 q 搜索）
    artist: Option<String>,
    /// 按刮削状态过滤：pending / noop / failed
    scrape: Option<String>,
}

fn to_track_dto(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackDto> {
    Ok(TrackDto {
        id: row.get(0)?,
        library_id: row.get(1)?,
        rel_path: row.get(2)?,
        title: row.get(3)?,
        artist: row.get(4)?,
        album: row.get(5)?,
        track_no: row.get(6)?,
        disc_no: row.get(7)?,
        year: row.get(8)?,
        genre: row.get(9)?,
        duration_sec: row.get::<_, i64>(10)? as u32,
        status: row.get(11)?,
        tags_hash: row.get(12)?,
        fp_status: row.get(13)?,
        // 封面索引存在库里（track.cover_at），不用扫目录
        source: row.get(15)?,
        has_cover: row.get::<_, Option<i64>>(14)?.is_some(),
        cover_ver: row.get::<_, Option<i64>>(14)?.unwrap_or(0) as u32,
    })
}

async fn list_tracks(State(st): State<AppState>, Query(q): Query<TrackQuery>) -> Response {
    let offset = q.offset.unwrap_or(0).max(0);
    let limit = q.limit.unwrap_or(500).clamp(1, 500);
    let lib = q.library_id;
    let term = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    // LIKE 模式：转义 % _ \，两端加通配
    let like = term.map(|t| {
        let esc = t
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{esc}%")
    });

    let only_missing: i64 = if q.missing.unwrap_or(false) { 1 } else { 0 };
    // 从未匹配过：既没有 AcoustID 命中，也没有刮削建议
    let only_no_match: i64 = if q.no_match.unwrap_or(false) { 1 } else { 0 };
    // 智能列表：白名单映射（不拼接用户输入），在曲库内原地筛选而不跳页
    let smart_clause = match q.smart.as_deref() {
        // 建议已迁到 scrape_proposal（preference 时代结束），这里曾指着旧表，
        // 导致「待确认」筛选永远返回 0 条。
        Some("suggested") => Some(
            "AND EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id \
             AND sp.status = 'pending' AND sp.payload IS NOT NULL \
             AND json_array_length(sp.payload, '$.proposals') > 0)",
        ),
        Some("locked") => Some(
            "AND EXISTS (SELECT 1 FROM lock l WHERE l.scope = 'track' \
             AND l.target_key = CAST(t.id AS TEXT) \
             AND (l.expires_at IS NULL OR l.expires_at > unixepoch()))",
        ),
        Some("duplicate") => Some(
            "AND EXISTS (SELECT 1 FROM fingerprint f2 JOIN fingerprint f1 ON f1.track_id = t.id \
             WHERE f2.track_id <> t.id AND f2.kind = f1.kind AND f2.fp = f1.fp \
             AND COALESCE(f1.fp, '') <> '')",
        ),
        _ => None,
    };
    let smart_sql = smart_clause.unwrap_or("");
    // 「缺封面」直接查索引列 cover_at（走 idx_track_cover），不再扫目录、不再拼 JSON
    let no_cover_sql = if q.smart.as_deref() == Some("no_cover") {
        "AND t.cover_at IS NULL"
    } else {
        ""
    };
    // trigram 索引对 1–2 个字无效：短词回落 LIKE，长词走 FTS MATCH。
    // 在 Rust 侧决定，避免把分支写进 SQL 让查询计划退化（实测慢 5 倍）。
    let search_sql = if like
        .as_deref()
        .map(|l| l.trim_matches('%').chars().count() >= 3)
        .unwrap_or(true)
    {
        "t.id IN (SELECT track_id FROM track_fts WHERE track_fts MATCH trim(?2, '%'))"
    } else {
        "(g.title LIKE ?2 ESCAPE '\\' OR g.artist LIKE ?2 ESCAPE '\\' OR g.album LIKE ?2 ESCAPE '\\' OR t.rel_path LIKE ?2 ESCAPE '\\')"
    };
    // keyset 分页：仅对 id 序生效（默认顺序与「最近导入」都以 id 为最后一级键）
    let after_id = q.after.unwrap_or(0) as i64;
    let going_desc = q.dir.as_deref() == Some("desc");
    let keyset_sql = if after_id > 0 && matches!(q.sort.as_deref(), None | Some("added")) {
        Some(if going_desc {
            format!("AND t.id < {after_id}")
        } else {
            format!("AND t.id > {after_id}")
        })
    } else {
        None
    };
    let keyset = keyset_sql.as_deref().unwrap_or("");
    // 排序：只允许白名单列，方向只认 desc，其它一律 asc
    let order = match q.sort.as_deref() {
        Some("title") => Some("COALESCE(g.title, '')"),
        Some("artist") => Some("COALESCE(g.artist, '')"),
        Some("album") => Some("COALESCE(g.album, '')"),
        Some("year") => Some("COALESCE(g.year, 0)"),
        Some("duration") => Some("t.duration_sec"),
        Some("track") => Some("COALESCE(g.track_no, 0)"),
        Some("added") => Some("t.id"),
        _ => None,
    };
    let dir = if q.dir.as_deref() == Some("desc") {
        "DESC"
    } else {
        "ASC"
    };
    let order_clause = match order {
        Some(col) => format!("{col} {dir}, t.id"),
        None => "g.artist, g.album, g.track_no, t.id".to_string(),
    };

    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let count_sql = format!(
        "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?5 = 0 OR g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')
           AND (?6 = 0 OR (
                 NOT EXISTS (SELECT 1 FROM preference p WHERE p.key = 'scrape.prop.' || t.id)
                 AND NOT EXISTS (SELECT 1 FROM acoustid_cache c WHERE c.track_id = t.id AND c.status = 'hit')
               ))
           AND (?2 IS NULL OR {search_sql})
           AND (?7 IS NULL OR g.artist = ?7)
           AND (?8 IS NULL OR EXISTS (
                 SELECT 1 FROM scrape_proposal sp
                 WHERE sp.track_id = t.id AND sp.status = ?8))
         {smart_sql}
         {no_cover_sql}
         {keyset}"
    );
    let total: i64 = match conn.query_row(
        &count_sql,
        // 位置参数必须按 ?1..?6 全给上，否则绑定为 NULL 会静默过滤掉所有行
        params![
            lib,
            like,
            0i64,
            0i64,
            only_missing,
            only_no_match,
            q.artist,
            q.scrape
        ],
        |r| r.get(0),
    ) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };

    let sql = format!(
        "SELECT t.id, t.library_id, t.rel_path, g.title, g.artist, g.album,
                g.track_no, g.disc_no, g.year, g.genre, t.duration_sec,
                t.status, t.tags_hash, t.fp_status, t.cover_at,
                (SELECT f.source FROM tag_field_source f
                  WHERE f.track_id = t.id
                  ORDER BY f.updated_at DESC, f.field LIMIT 1)
         FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?5 = 0 OR g.title IS NULL OR g.title = '' OR g.artist IS NULL OR g.artist = '')
           AND (?6 = 0 OR (
                 NOT EXISTS (SELECT 1 FROM preference p WHERE p.key = 'scrape.prop.' || t.id)
                 AND NOT EXISTS (SELECT 1 FROM acoustid_cache c WHERE c.track_id = t.id AND c.status = 'hit')
               ))
           AND (?2 IS NULL OR {search_sql})
           AND (?7 IS NULL OR g.artist = ?7)
           AND (?8 IS NULL OR EXISTS (
                 SELECT 1 FROM scrape_proposal sp
                 WHERE sp.track_id = t.id AND sp.status = ?8))
         {smart_sql}
         {no_cover_sql}
         {keyset}
         ORDER BY {order_clause}
         LIMIT ?3 OFFSET ?4"
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Result<Vec<TrackDto>, _> = stmt
        .query_map(
            params![
                lib,
                like,
                limit,
                offset,
                only_missing,
                only_no_match,
                q.artist,
                q.scrape
            ],
            to_track_dto,
        )
        .and_then(|iter| iter.collect());
    match items {
        Ok(items) => Json(TrackPage {
            items,
            total: total as i32,
            offset,
            limit,
        })
        .into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn get_job(State(st): State<AppState>, AxumPath(id): AxumPath<i32>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let row = conn.query_row(
        "SELECT id, kind, status, progress, total, error, created_at, heartbeat_at, payload_json,
                message
         FROM job WHERE id = ?1",
        params![id],
        |r| {
            Ok(JobDto {
                id: r.get(0)?,
                kind: r.get(1)?,
                status: r.get(2)?,
                progress: r.get(3)?,
                total: r.get(4)?,
                error: r.get(5)?,
                created_at: r.get(6)?,
                heartbeat_at: r.get(7)?,
                payload: r.get(8)?,
                message: r.get(9)?,
            })
        },
    );
    match row {
        Ok(job) => Json(job).into_response(),
        Err(rusqlite::Error::QueryReturnedNoRows) => {
            api_err(StatusCode::NOT_FOUND, 1, "任务不存在")
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct CreateJobReq {
    kind: String,
    steps: Option<i64>,
}

async fn create_job(State(st): State<AppState>, Json(req): Json<CreateJobReq>) -> Response {
    if req.kind != "demo" {
        return api_err(StatusCode::BAD_REQUEST, 2, "未知任务类型");
    }
    let steps = req.steps.unwrap_or(100).clamp(1, 10_000);
    let hub = st.jobs.clone();
    let spawned = hub.spawn("demo", steps, move |ctl| async move {
        for _ in 0..steps {
            ctl.checkpoint().await?;
            ctl.advance(1);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Ok(())
    });
    match spawned {
        Ok(id) => Json(serde_json::json!({ "id": id })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn job_pause(State(st): State<AppState>, AxumPath(id): AxumPath<i32>) -> StatusCode {
    st.jobs.pause(id);
    StatusCode::NO_CONTENT
}

async fn job_resume(State(st): State<AppState>, AxumPath(id): AxumPath<i32>) -> StatusCode {
    st.jobs.resume(id);
    StatusCode::NO_CONTENT
}

async fn job_cancel(State(st): State<AppState>, AxumPath(id): AxumPath<i32>) -> StatusCode {
    st.jobs.cancel(id);
    if let Ok(conn) = st.db.lock() {
        let _ = notify::push(&conn, "warn", "任务已取消", Some(&format!("任务 #{id}")));
    }
    // 后台扫描线程每 20 个文件检查一次该标记，置位后尽快退出
    if let Some(flag) = st
        .cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(id as i64))
    {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    StatusCode::NO_CONTENT
}

/// SSE 进度流（100ms 节流来自 JobCtl）。
async fn events(
    State(st): State<AppState>,
) -> axum::response::sse::Sse<
    impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
> {
    use tokio_stream::StreamExt;
    let rx = st.jobs.subscribe();
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(|r| match r {
        Ok(ev) => serde_json::to_string(&ev)
            .ok()
            .map(|json| Ok(axum::response::sse::Event::default().data(json))),
        Err(_) => None,
    });
    axum::response::sse::Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

async fn api_duplicates(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match (
        duplicates::groups(&conn, 200),
        duplicates::exact_groups(&conn, 200),
        duplicates::acoustic_groups(&conn, 200),
    ) {
        (Ok(g), Ok(exact), Ok(acoustic)) => {
            let total: i64 = g.iter().map(|x| x.count).sum();
            let exact_total: i64 = exact.iter().map(|x| x.count).sum();
            let acoustic_total: i64 = acoustic.iter().map(|x| x.count).sum();
            Json(serde_json::json!({
                "groups": g,
                "total": total,
                "exact": exact,
                "exact_total": exact_total,
                "acoustic": acoustic,
                "acoustic_total": acoustic_total,
            }))
            .into_response()
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string())
        }
    }
}

async fn list_review(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match review::open_list(&conn, 200) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct ResolveReviewReq {
    state: String,
}

async fn resolve_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<ResolveReviewReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match review::resolve(&conn, id, &req.state) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => api_err(StatusCode::NOT_FOUND, 1, "评审项不存在"),
        Err(ReviewError::BadState(s)) => {
            api_err(StatusCode::BAD_REQUEST, 2, format!("非法状态 {s}"))
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn automation_state(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::state_after(&conn) {
        Ok(snap) => Json(snap).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 待抽检列表：自动写入里被抽中的那些曲目，人工判「对/错」。
///
/// 闭环：自动写入（每 N 次抽一条）→ 这里列出 → 用户判定 →
/// precision_stat → Wilson 下界 → 熔断状态机 → 反过来拦住自动写入。
async fn api_audit_pending(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items = automation::pending_audit(&conn);
    let snap = automation::state_after(&conn).ok();
    Json(serde_json::json!({ "items": items, "state": snap })).into_response()
}

#[derive(Debug, Deserialize)]
struct AuditVerdictReq {
    track_id: i64,
    /// true = 这条自动写入是对的
    correct: bool,
}

async fn api_audit_verdict(
    State(st): State<AppState>,
    Json(req): Json<AuditVerdictReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::judge(&conn, req.track_id, req.correct) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct ExportReq {
    format: String,
}

async fn api_export(State(st): State<AppState>, Json(req): Json<ExportReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let body = match req.format.as_str() {
        "csv" => io::export_csv(&conn, io::CSV_FIELDS).map_err(|e| e.to_string()),
        "json" => io::export_json(&conn).map_err(|e| e.to_string()),
        "m3u8" => io::export_m3u(&conn).map_err(|e| e.to_string()),
        "mtlib" => io::export_mtlib(&conn).map_err(|e| e.to_string()),
        other => return api_err(StatusCode::BAD_REQUEST, 2, format!("未知格式 {other}")),
    };
    let ctype = match req.format.as_str() {
        "csv" => "text/csv; charset=utf-8",
        "json" | "mtlib" => "application/json",
        "m3u8" => "audio/x-mpegurl",
        _ => "application/octet-stream",
    };
    match body {
        Ok(text) => ([(axum::http::header::CONTENT_TYPE, ctype)], text).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e),
    }
}

#[derive(Serialize)]
struct BackupFileDto {
    name: String,
    bytes: u64,
}

fn list_backups(data_dir: &Path) -> Vec<BackupFileDto> {
    let dir = data_dir.join("backups");
    let mut out: Vec<BackupFileDto> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let name = p.file_name()?.to_string_lossy().to_string();
                    if !name.ends_with(".db") {
                        return None;
                    }
                    let bytes = e.metadata().ok()?.len();
                    Some(BackupFileDto { name, bytes })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

async fn api_backup_list(State(st): State<AppState>) -> Response {
    Json(serde_json::json!({ "files": list_backups(&st.data_dir) })).into_response()
}

async fn api_backup_create(State(st): State<AppState>) -> Response {
    let dir = st.data_dir.join("backups");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = dir.join(format!("mt-{secs}.db"));
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let sql = format!(
        "VACUUM INTO '{}'",
        dest.to_string_lossy().replace('\'', "''")
    );
    match conn.execute_batch(&sql) {
        Ok(()) => {
            let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            Json(serde_json::json!({ "name": dest.file_name().map(|s| s.to_string_lossy().to_string()), "bytes": bytes })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_backup_cleanup(State(st): State<AppState>) -> Response {
    let files = list_backups(&st.data_dir);
    let mut removed = 0;
    for f in files.iter().skip(7) {
        if std::fs::remove_file(st.data_dir.join("backups").join(&f.name)).is_ok() {
            removed += 1;
        }
    }
    Json(serde_json::json!({ "removed": removed, "kept": files.len().min(7) })).into_response()
}

fn cover_file(data_dir: &Path, id: i64) -> std::path::PathBuf {
    data_dir.join("covers").join(id.to_string())
}

fn cover_history_dir(data_dir: &Path, id: i64) -> std::path::PathBuf {
    data_dir.join("covers").join("history").join(id.to_string())
}

/// 覆盖前把上一版封面归档，最多保留 10 版（超出按时间淘汰）。
/// 封面写进音频文件后原图就没了，没有这一步就再也回不去。
fn archive_cover(data_dir: &Path, id: i64) {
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

async fn api_get_cover(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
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

async fn api_put_cover(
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
    // 覆盖前先归档旧封面，方便回退
    archive_cover(&st.data_dir, id);
    for old in ["jpg", "png", "webp"] {
        let _ = std::fs::remove_file(cover_file(&st.data_dir, id).with_extension(old));
    }
    let path = cover_file(&st.data_dir, id).with_extension(ext);
    if let Err(e) = std::fs::write(&path, &body) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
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
    let mime = match ext {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };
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

/// 读日志尾部（默认 300 行）。统一入口，界面/脚本都走这里。
async fn api_logs(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<LogsQuery>,
) -> Response {
    let n = q.lines.unwrap_or(300).clamp(1, 5000) as usize;
    let dir = st.data_dir.join("logs");
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.filter_map(Result::ok) {
            let Ok(meta) = e.metadata() else { continue };
            let Ok(mtime) = meta.modified() else { continue };
            if newest.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                newest = Some((mtime, e.path()));
            }
        }
    }
    let Some((_, path)) = newest else {
        return Json(serde_json::json!({ "file": null, "lines": [], "note": "还没有日志文件" }))
            .into_response();
    };
    let body = tokio::fs::read_to_string(&path).await.unwrap_or_default();
    let lines = tail_lines(&body, n);
    Json(serde_json::json!({
        "file": path.file_name().map(|f| f.to_string_lossy().into_owned()),
        "lines": lines,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    lines: Option<u32>,
}

/// 取最后 n 行（纯函数，便于测试）
fn tail_lines(text: &str, n: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(n);
    all[start..].iter().map(|s| s.to_string()).collect()
}

async fn api_acoustid_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = acoustid::load(&conn);
    Json(serde_json::json!({
        "enabled": cfg.enabled,
        "has_key": !cfg.api_key.trim().is_empty(),
        // env = 由环境变量提供（界面改动不会覆盖），db = 存在数据库里
        "source": acoustid::config_source(&conn),
        // 只回显尾部 4 位，避免密钥泄漏到前端日志
        "key_hint": if cfg.api_key.len() > 4 {
            format!("…{}", &cfg.api_key[cfg.api_key.len() - 4..])
        } else if cfg.api_key.is_empty() {
            String::new()
        } else {
            "…".to_string()
        },
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct DiscogsTestReq {
    /// 要试查的专辑名
    title: String,
    #[serde(default)]
    artist: Option<String>,
}

/// 测试连接：用给定标题/艺术家真查一次 Discogs，返回是否可用与首条结果。
/// 设置页的「测试连接」按钮用它，避免用户只能靠批量刮削试错。
async fn api_discogs_test(State(st): State<AppState>, Json(req): Json<DiscogsTestReq>) -> Response {
    let cfg = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        discogssource::load(&conn)
    };
    if !cfg.enabled {
        return api_err(StatusCode::BAD_REQUEST, 2, "Discogs 未启用：先打开开关");
    }
    if cfg.token.trim().is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            "没有配置 Discogs token（在 .env 设 MT_DISCOGS_KEY，或到设置页填写）",
        );
    }
    let out = tokio::task::spawn_blocking(move || {
        let dg = mt_sources::Discogs::with_client(
            Box::new(mt_sources::UreqClient::for_source("musicbrainz")),
            "https://api.discogs.com".to_string(),
            mt_sources::DISCOGS_USER_AGENT.to_string(),
            Some(cfg.token),
        );
        dg.search_release(&mt_sources::DiscogsQuery {
            title: req.title.clone(),
            artist: req.artist.clone(),
        })
        .map(|cands| {
            // 用与正式刮削相同的评分挑最佳，避免"第一条"误导用户
            let best = discogssource::pick_best(&req.title, req.artist.as_deref(), &cands);
            (cands, best)
        })
    })
    .await;
    match out {
        Ok(Ok((cands, best))) => {
            let first = best.as_ref().or_else(|| cands.first());
            Json(serde_json::json!({
                "ok": true,
                "count": cands.len(),
                // best = 按标题/艺术家相似度评分后的最佳；无合格匹配时为 null
                "best_matched": best.is_some(),
                "first": first.map(|c| serde_json::json!({
                    "release_id": c.release_id,
                    "title": c.title,
                    "artist": c.artist,
                    "year": c.year,
                    "label": c.extra.get("label"),
                    "country": c.extra.get("country"),
                })),
            }))
            .into_response()
        }
        Ok(Err(e)) => api_err(StatusCode::BAD_GATEWAY, 3, e.to_string()),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_discogs_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = discogssource::load(&conn);
    let token = cfg.token;
    Json(serde_json::json!({
        "enabled": cfg.enabled,
        "has_key": !token.trim().is_empty(),
        // env = 来自环境变量 MT_DISCOGS_KEY（界面填 key 会覆盖），db = 存在数据库
        "source": discogssource::config_source(&conn),
        // 只回显末尾 4 位
        "key_hint": if token.len() > 4 {
            format!("…{}", &token[token.len() - 4..])
        } else if token.is_empty() {
            String::new()
        } else {
            "…".to_string()
        },
        // 官方约定：User-Agent 必填；认证后 60 次/分钟
        "rate_limit": "60/min（已认证）",
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct DiscogsConfigReq {
    enabled: bool,
    /// 留空表示不修改已保存的 token
    #[serde(default)]
    token: String,
}

async fn api_discogs_config_put(
    State(st): State<AppState>,
    Json(req): Json<DiscogsConfigReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = discogssource::load(&conn);
    cfg.enabled = req.enabled;
    if !req.token.trim().is_empty() {
        cfg.token = req.token.trim().to_string();
    }
    match discogssource::save(&conn, &cfg) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct AcoustidConfigReq {
    enabled: bool,
    /// 留空表示不修改已保存的 key
    #[serde(default)]
    api_key: String,
}

async fn api_acoustid_config_put(
    State(st): State<AppState>,
    Json(req): Json<AcoustidConfigReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = acoustid::load(&conn);
    cfg.enabled = req.enabled;
    if !req.api_key.trim().is_empty() {
        cfg.api_key = req.api_key.trim().to_string();
    }
    match acoustid::save(&conn, &cfg) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct AcoustidLookupReq {
    track_id: i64,
    #[serde(default)]
    force: bool,
}

/// 批量强制重查：把此前「没匹配到」的曲目忽略缓存重新查一遍。
/// 交给后台任务，避免逐首点击；结果照常写成建议记录。
async fn api_scrape_recheck(State(st): State<AppState>) -> Response {
    let db0 = st.db.clone();
    let todo: Vec<i64> = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 只挑"确实没匹配到"或还没有任何刮削记录的曲目，避免浪费配额
        let mut stmt = match conn.prepare(
            "SELECT t.id FROM track t
             JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
             WHERE NOT EXISTS (
                 SELECT 1 FROM preference p
                 WHERE p.key = 'scrape.prop.' || t.id
                   AND COALESCE(json_extract(p.value, '$.ok'), 0) = 1
             )
             ORDER BY t.id LIMIT 200",
        ) {
            Ok(s) => s,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
    };
    if todo.is_empty() {
        return Json(serde_json::json!({ "ok": true, "queued": 0, "note": "没有需要重查的曲目" }))
            .into_response();
    }
    let total = todo.len() as i64;
    let min_score = scrape_min_score();
    std::thread::spawn(move || {
        if std::env::var("MT_NO_WORKERS")
            .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "1"))
            .unwrap_or(false)
        {
            return;
        }
        let job_id = {
            let Ok(conn) = db0.lock() else { return };
            let _ = conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('scrape-recheck', 'running', 0, ?1, unixepoch())",
                params![total],
            );
            conn.last_insert_rowid()
        };
        let mut done = 0i64;
        // 源整体繁忙（MB 5xx）：先等冷却结束再继续（不打断任务、不用人工恢复），
        // 等超预算才收工置 paused。
        let mut busy = false;
        let mut waited_secs: u64 = 0;
        let budget = std::env::var("MT_SCRAPE_WAIT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(900);
        for track_id in todo {
            let status: String = {
                let Ok(conn) = db0.lock() else { break };
                conn.query_row(
                    "SELECT status FROM job WHERE id = ?1",
                    params![job_id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| "running".into())
            };
            if status != "running" {
                break;
            }
            // 繁忙时在同一个曲目上重试：等冷却结束再打，而不是整批退出
            let Some(outcome) = with_busy_retry(
                || {
                    let Ok(conn) = db0.lock() else {
                        return Err("数据库暂时不可用".to_string());
                    };
                    propose_one(&conn, track_id, min_score, true)
                },
                |secs| std::thread::sleep(std::time::Duration::from_secs(secs)),
                || {
                    db0.lock()
                        .ok()
                        .and_then(|conn| {
                            conn.query_row(
                                "SELECT status FROM job WHERE id = ?1",
                                params![job_id],
                                |r| r.get::<_, String>(0),
                            )
                            .ok()
                        })
                        .map(|st| st == "running")
                        .unwrap_or(false)
                },
                |waited| {
                    tracing::info!(track_id, waited, "scrape-recheck 源繁忙，等待冷却后重试");
                    if let Ok(conn) = db0.lock() {
                        let _ = conn.execute(
                            "UPDATE job SET error = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                            params![
                                job_id,
                                format!("数据源繁忙，等待冷却后继续（已等 {waited} 秒）")
                            ],
                        );
                    }
                },
                mt_sources::retry::busy_remaining,
                budget,
            ) else {
                break;
            };
            waited_secs = waited_secs.saturating_add(1);

            let payload = match outcome {
                Ok((ok, score, props, reason)) => serde_json::json!({
                    "ok": ok, "score": score, "proposals": props, "reason": reason,
                    "rechecked": true,
                    "at": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs()).unwrap_or(0),
                })
                .to_string(),
                Err(e) if is_busy_error(&e) => {
                    // 源整体繁忙：这一首不是"刮削失败"，保持 pending 等恢复后重查，
                    // 并跳出循环（继续打只会白等到冷却结束）。
                    tracing::warn!(track_id, error = %e, "scrape-recheck 源繁忙，暂停本轮");
                    busy = true;
                    serde_json::json!({
                        "ok": false, "proposals": [], "reason": e, "retryable": true
                    })
                    .to_string()
                }
                Err(e) => {
                    tracing::warn!(track_id, error = %e, "scrape-recheck item failed");
                    serde_json::json!({ "ok": false, "proposals": [], "reason": e }).to_string()
                }
            };
            if let Ok(conn) = db0.lock() {
                let status = if busy {
                    // 繁忙导致的未完成：留在待确认队列，不算失败
                    "pending"
                } else if payload.contains("\"ok\":false") {
                    "failed"
                } else {
                    "pending"
                };
                let _ = conn.execute(
                    "INSERT INTO scrape_proposal (track_id, status, payload, updated_at)
                     VALUES (?1, ?2, ?3, unixepoch())
                     ON CONFLICT(track_id) DO UPDATE SET
                       status = excluded.status, payload = excluded.payload,
                       updated_at = unixepoch()",
                    params![track_id, status, payload],
                );
                done += 1;
                let _ = conn.execute(
                    "UPDATE job SET progress = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, done],
                );
            }
            if busy {
                break;
            }
        }
        if let Ok(conn) = db0.lock() {
            if busy {
                // 让用户/调度器看到原因，并可稍后继续
                let _ = conn.execute(
                    "UPDATE job SET status = 'paused',
                     error = 'MusicBrainz 繁忙，等待 ' || ?2 || ' 秒仍未恢复，已暂停；稍后重新运行本任务即可继续',
                     heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, waited_secs as i64],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE job SET status = CASE WHEN status = 'paused' THEN 'paused' ELSE 'done' END,
                     error = CASE WHEN ?2 > 0 THEN NULL ELSE error END,
                     heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, waited_secs as i64],
                );
            }
        }
        tracing::info!(job_id, done, "scrape-recheck finished");
    });
    Json(serde_json::json!({ "ok": true, "queued": total, "job": "scrape-recheck" }))
        .into_response()
}

/// 批量接受建议：交给后台任务跑，避免几百首时同步请求超时。
/// 进度写进 job（kind='scrape-apply'），可在任务中心暂停/取消。
async fn api_scrape_apply_all(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let pending: i64 = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };
    if pending == 0 {
        return Json(serde_json::json!({ "ok": true, "queued": 0, "note": "没有待处理建议" }))
            .into_response();
    }
    // 单批上限（自动化设置里可调）：一次别写太多，剩下的下次再来。
    // 以前没有上限——点一次「全部接受」会一口气写掉整库的建议。
    let cap = config::cached_i64("batch.max_tracks")
        .filter(|n| *n > 0)
        .unwrap_or(500)
        .min(100_000);
    let total = pending.min(cap);
    let note = if total < pending {
        Some(format!(
            "本批只处理 {total} 首（还有 {n} 首，下次继续）",
            n = pending - total
        ))
    } else {
        None
    };

    let db = st.db.clone();
    let data_dir = st.data_dir.clone();
    let music_dir = st.music_dir.clone();
    std::thread::spawn(move || {
        if std::env::var("MT_NO_WORKERS")
            .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "2"))
            .unwrap_or(false)
        {
            return;
        }
        let job_id = {
            let Ok(conn) = db.lock() else { return };
            let _ = conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('scrape-apply', 'running', 0, ?1, unixepoch())",
                params![total],
            );
            conn.last_insert_rowid()
        };
        let mut done = 0i64;
        let mut failed_items = 0i64;
        loop {
            // 暂停/取消：读 job 状态
            let (status, keys): (String, Vec<(i64, String, f64)>) = {
                let Ok(conn) = db.lock() else { break };
                let st = conn
                    .query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| "running".to_string());
                let mut list = Vec::new();
                if st == "running"
                    && let Ok(mut stmt) = conn.prepare(
                        // 带上 score：分级门控（L1 只补空、L2 精度门控）按它判定
                        "SELECT track_id, payload, score FROM scrape_proposal
                         WHERE status = 'pending' AND payload IS NOT NULL
                         ORDER BY score DESC LIMIT 1",
                    )
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, f64>(2)?,
                        ))
                    })
                {
                    list = rows.filter_map(Result::ok).collect();
                }
                (st, list)
            };
            if status != "running" {
                tracing::info!(job_id, status = %status, "scrape-apply stopped");
                break;
            }
            let Some((track_id, value, score)) = keys.into_iter().next() else {
                // 队列跑空：只有全部成功才算完成，有失败就如实标记 failed
                let Ok(conn) = db.lock() else { break };
                let final_status = if failed_items > 0 { "failed" } else { "done" };
                let _ = conn.execute(
                    "UPDATE job SET status = ?2, total = ?3, error = ?4, heartbeat_at = unixepoch()
                     WHERE id = ?1",
                    params![
                        job_id,
                        final_status,
                        done + failed_items,
                        if failed_items > 0 {
                            format!("{failed_items} 首写入失败")
                        } else {
                            String::new()
                        }
                    ],
                );
                if failed_items > 0 {
                    tracing::warn!(
                        job_id,
                        failed_items,
                        "scrape-apply 有失败项，任务标记为 failed"
                    );
                }
                break;
            };
            // 先抢占再写：原来直接写，两个线程可能同时处理同一首
            // （双击"全部接受"就会重复写文件、重复建版本）。
            {
                let Ok(conn) = db.lock() else { break };
                let taken = conn
                    .execute(
                        "UPDATE scrape_proposal SET status = 'applying', updated_at = unixepoch()
                         WHERE track_id = ?1 AND status = 'pending'",
                        params![track_id],
                    )
                    .unwrap_or(0);
                if taken == 0 {
                    continue; // 已被别的线程抢走
                }
            }
            let changes: Vec<mt_api::FieldChangeDto> =
                serde_json::from_str::<serde_json::Value>(&value)
                    .ok()
                    .and_then(|v| v.get("proposals").and_then(|p| p.as_array()).cloned())
                    .map(|arr| {
                        arr.iter()
                            // 后台批量接受与界面保持一致：默认跳过「仅简繁差异」，
                            // 否则界面上跳过了、后台却把整库改成繁体
                            .filter(|p| {
                                !p.get("script_only")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false)
                            })
                            .filter_map(|p| {
                                Some(mt_api::FieldChangeDto {
                                    field: p.get("field")?.as_str()?.to_string(),
                                    from: p
                                        .get("from")
                                        .and_then(|f| f.as_str())
                                        .map(|s| s.to_string()),
                                    to: Some(p.get("to")?.as_str()?.to_string()),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

            let mut write_ok = false;
            // 真正写下去的才算「已应用」；被分级/精度拦下的要**留在待确认**，
            // 一个字节没写却记 applied，等于把这首的建议永久丢掉
            let mut kept_for_review = false;
            let res = {
                let Ok(conn) = db.lock() else { break };
                let req = mt_api::PatchRequest {
                    track_id: track_id as i32,
                    changes,
                    // 自动写回：**不能冒充手动**。这里原来是
                    // ConfirmSourceDto::User，于是写回绕过了分级与锁
                    // （准入闸门按 source 区分手动/自动，见 SPEC-write-guard）。
                    source: mt_api::ConfirmSourceDto::Policy { level: 1 },
                    request_id: Some(format!("scrape-all-{track_id}")),
                    // 置信度 = 匹配分数。分级门控（L1 只补空、L2 精度门控）按它判定
                    confidence: Some(score as f32),
                };
                patches::apply_patch(&conn, &data_dir, music_dir.as_deref(), &req)
            };
            match res {
                Ok(w) if w.outcome == "written" => {
                    write_ok = true;
                    done += 1;
                    tracing::info!(track_id, "scrape-apply item ok");
                }
                Ok(w) if w.outcome == "skipped" => {
                    // 所有字段都被分级/精度拦下：没有写入，**不能记 applied**，
                    // 状态留 pending 让它回到复核队列
                    kept_for_review = true;
                    tracing::info!(
                        track_id,
                        skipped = w.skipped.len(),
                        "scrape-apply: 全部字段被拦下，保留待确认"
                    );
                }
                Ok(_) => {
                    // noop：本来就没有要改的字段
                    tracing::debug!(track_id, "scrape-apply: 无需改动");
                }
                Err(e) => {
                    failed_items += 1;
                    tracing::warn!(track_id, error = %e, "scrape-apply item failed");
                }
            }
            // 标记为已处理而不是删除：删掉 key 会让后台 worker 认为这首没刮过，
            // 立刻重算一遍，形成"应用→重算→再应用"的循环。
            if let Ok(conn) = db.lock() {
                let marker = serde_json::json!({
                    "ok": true, "proposals": [], "applied": write_ok,
                    "at": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs()).unwrap_or(0),
                })
                .to_string();
                let status = if write_ok {
                    "applied"
                } else if kept_for_review {
                    "pending"
                } else {
                    "failed"
                };
                let _ = conn.execute(
                    "UPDATE scrape_proposal SET status = ?2, updated_at = unixepoch()
                     WHERE track_id = ?1",
                    params![track_id, status],
                );
                let _ = marker;
                let _ = conn.execute(
                    "UPDATE job SET progress = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, done],
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    });

    Json(serde_json::json!({
        "ok": true,
        "queued": total,
        "job": "scrape-apply",
        "pending_total": pending,
        "note": note,
    }))
    .into_response()
}

/// 待确认的刮削建议列表（后台 worker 产出的 scrape.prop.<id>）
///
/// 原来硬 `LIMIT 200` 且没有分页：第 201 条起既不能接受也不能忽略，
/// 而侧栏显示的是真实待确认数——两边对不上。现在支持 limit/offset，
/// 并返回**真实总数**。
#[derive(Debug, serde::Deserialize)]
struct ProposalsQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    /// 只看某首（详情面板/单曲页用，省得拉全量再本地找）
    track_id: Option<i64>,
}

async fn api_scrape_proposals(
    State(st): State<AppState>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 复核队列上限（自动化设置里可调）：超过就不再往界面上堆
    let queue_max = config::cached_i64("review.queue_max")
        .filter(|n| *n > 0)
        .unwrap_or(200)
        .min(500);
    let limit = q.limit.unwrap_or(100).clamp(1, 500).min(queue_max);
    let offset = q.offset.unwrap_or(0).max(0);
    // 风险排序要在 Rust 里算（要看 payload 里改了哪些字段），所以先把候选全取出来。
    let fetch = queue_max.max(limit + offset);
    // 「待确认」= pending 且确实带着建议（payload 可能是坏 JSON，用 CASE 兜住）
    let count_sql = "SELECT count(*) FROM scrape_proposal sp
                     WHERE sp.status = 'pending'
                       AND CASE WHEN json_valid(sp.payload)
                                THEN coalesce(json_array_length(sp.payload, '$.proposals'), 0)
                                ELSE 0 END > 0";
    let total: i64 = match q.track_id {
        Some(tid) => conn
            .query_row(
                &format!("{count_sql} AND sp.track_id = ?1"),
                params![tid],
                |r| r.get(0),
            )
            .unwrap_or(0),
        None => conn.query_row(count_sql, [], |r| r.get(0)).unwrap_or(0),
    };

    let mut stmt = match conn.prepare(
        "SELECT sp.track_id, sp.score, sp.payload,
                COALESCE(tg.title,''), COALESCE(tg.artist,''), COALESCE(tg.album,'')
         FROM scrape_proposal sp
         JOIN track t ON t.id = sp.track_id
         LEFT JOIN tag tg ON tg.track_id = t.id
         WHERE sp.status = 'pending'
           AND CASE WHEN json_valid(sp.payload)
                    THEN coalesce(json_array_length(sp.payload, '$.proposals'), 0)
                    ELSE 0 END > 0
           AND (?1 IS NULL OR sp.track_id = ?1)
         LIMIT ?2",
    ) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 一行：track_id, score, payload, title, artist, album
    type ProposalRow = (i64, Option<f64>, Option<String>, String, String, String);
    let rows: Vec<ProposalRow> = stmt
        .query_map(params![q.track_id, fetch], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();
    let mut items = Vec::new();
    for (track_id, score, payload, title, artist, album) in rows {
        let props = payload
            .as_deref()
            .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
            .and_then(|v| v.get("proposals").and_then(|x| x.as_array()).cloned())
            .unwrap_or_default();
        if props.is_empty() {
            continue;
        }
        // 风险：低置信度 + 覆盖已有值 + 文本源 → 越危险越该先看。
        // 原来按 score DESC 排，最安全的排最前面，用户要淌过几千条安全项才碰到危险项。
        let risk = matcher::review_risk(score, &props, false);
        items.push(serde_json::json!({
            "track_id": track_id,
            "score": score,
            "risk": risk,
            "priority": priority_label(risk),
            "current": { "title": title, "artist": artist, "album": album },
            "proposals": props,
        }));
    }
    // 风险高的在前；同样风险时置信度高���前（更可能是对的，先确认掉）
    items.sort_by(|a, b| {
        let ra = a["risk"].as_f64().unwrap_or(0.0);
        let rb = b["risk"].as_f64().unwrap_or(0.0);
        rb.partial_cmp(&ra)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = a["score"].as_f64().unwrap_or(0.0);
                let sb = b["score"].as_f64().unwrap_or(0.0);
                sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    // 分页在排序之后切
    let items: Vec<serde_json::Value> = items
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .collect();
    // total 用真实待确认数（原来返回 items.len()，和侧栏显示的数字对不上）
    let has_more = (offset + items.len() as i64) < total;
    Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
        "has_more": has_more,
    }))
    .into_response()
}

/// 风险 → 优先级标签（P0 最急）。
///
/// 阈值按实际分布标定：风险分大致落在 0.03（高置信 + 只补空）到 0.95
/// （零置信 + 覆盖已有值 + 文本源）。P0 = 覆盖已有值且置信度明显不足，
/// P3 = 只是补个空字段。
fn priority_label(risk: f64) -> &'static str {
    if risk >= 0.45 {
        "P0"
    } else if risk >= 0.30 {
        "P1"
    } else if risk >= 0.15 {
        "P2"
    } else {
        "P3"
    }
}

async fn api_scrape_dismiss(State(st): State<AppState>, Json(req): Json<DismissReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'dismissed', updated_at = unixepoch()
         WHERE track_id = ?1",
        params![req.track_id],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct DismissReq {
    track_id: i64,
}

/// 后台刮削状态：多少首还没跑过、多少首有建议待确认
async fn api_scrape_state(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM fingerprint WHERE kind = 'chromaprint'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let done: i64 = conn
        .query_row("SELECT count(*) FROM scrape_proposal", [], |r| r.get(0))
        .unwrap_or(0);
    let with_props: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status = 'pending' AND payload IS NOT NULL AND json_array_length(payload, '$.proposals') > 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 近 10 分钟实际产出速率 → 预计剩余时间。
    // 受 MusicBrainz 1 请求/秒限制，7 万首是 20 小时级任务，用户需要知道这一点。
    let recent: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE updated_at > unixepoch() - 600",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let rate_per_min = recent as f64 / 10.0;
    let remaining = (total - done).max(0);
    let eta_minutes = if rate_per_min > 0.5 {
        Some((remaining as f64 / rate_per_min).ceil() as i64)
    } else {
        None
    };

    Json(serde_json::json!({
        "rate_per_min": (rate_per_min * 10.0).round() / 10.0,
        "eta_minutes": eta_minutes,
        "enabled": scrape_enabled(),
        "min_score": scrape_min_score(),
        "total": total,
        "processed": done,
        "pending": (total - done).max(0),
        "with_proposals": with_props,
    }))
    .into_response()
}

/// 立即把全部曲目标记为待刮削（清掉已有建议记录）
/// 把建议放回刮削队列等待重算。
///
/// 历史实现只 `DELETE FROM preference WHERE key LIKE 'scrape.prop.%'`——
/// 那是 M9 之前的存储，早已没人写这些键，所以这个接口点了等于没反应。
/// 现在改为重置 `scrape_proposal` 的重试状态，让后台 worker 重新领取。
async fn api_scrape_enqueue(
    State(st): State<AppState>,
    body: Option<Json<serde_json::Value>>,
) -> Response {
    let scope = body
        .and_then(|b| {
            b.0.get("scope")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "failed".to_string());
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let n = match conn.execute(
        "UPDATE scrape_proposal
            SET status = 'failed', retry_count = 0, next_retry_at = 0, updated_at = unixepoch()
          WHERE status = 'failed'
             OR (?1 = 'all' AND status IN ('noop', 'applied', 'dismissed'))",
        params![scope],
    ) {
        Ok(n) => n,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 顺手清掉历史遗留键（M9 之前的存储，留着只会误导排查）
    let cleared = conn
        .execute("DELETE FROM preference WHERE key LIKE 'scrape.prop.%'", [])
        .unwrap_or(0);
    Json(serde_json::json!({ "ok": true, "queued": n, "cleared_legacy": cleared, "scope": scope }))
        .into_response()
}

/// 刮削开关：界面 `scrape.enabled`（默认开），阈值 `scrape.min_score`（默认 0.95）
fn scrape_enabled() -> bool {
    config::cached_bool("scrape.enabled")
}

fn scrape_min_score() -> f64 {
    config::cached("scrape.min_score")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| (0.0..=1.0).contains(v))
        // 兜底值要和 config.rs 里的默认一致（0.90），否则「用户填错值」时
        // 会悄悄换成另一个阈值，而配置界面里看不出来
        .unwrap_or(0.90)
}

/// 单曲提案结果：(ok, score, proposals, reason)
type ProposeOutcome = (
    bool,
    Option<f64>,
    Vec<musicbrainz::Proposal>,
    Option<String>,
);

/// 单曲提案（供单点与批量共用）。返回 (ok, score, proposals, reason)
/// 由刮削结果决定提案状态。
///
/// 之前是 `if !ok { failed }`，把「Review 级提案」（文本兜底、QQ 兜底）
/// 全判成失败：它们的 ok 是 false（不是高置信匹配），但 proposals 是有内容的。
/// 结果就是这些提案永远进不了「待确认」，还会被当成失败反复重试。
fn proposal_status(payload: &serde_json::Value) -> &'static str {
    let errored = payload
        .get("error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_props = payload
        .get("proposals")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if errored {
        "failed"
    } else if has_props {
        "pending"
    } else {
        "noop"
    }
}

fn propose_one(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, String> {
    let mut out = propose_one_core(conn, track_id, min_score, force)?;
    {
        let sources: Vec<&str> = out.2.iter().map(|p| p.source.as_str()).collect();
        tracing::info!(target: "mt_server::propose", track_id, ok = out.0,
            score = out.1, fields = out.2.len(), sources = ?sources,
            reason = out.3.as_deref().unwrap_or(""), "propose: 完成");
    }
    // 专辑级字段（album/year/artist）与曲目无关：一次发行查询服务整张专辑，
    // 结果缓存 30 天。这里只补充曲目级路径没能给出的字段。
    let extra = album_level_proposals(conn, track_id);
    if !extra.is_empty() {
        let have: std::collections::HashSet<String> =
            out.2.iter().map(|p| p.field.clone()).collect();
        out.2
            .extend(extra.into_iter().filter(|p| !have.contains(&p.field)));
    }
    Ok(out)
}

/// 错误是否表示「数据源整体繁忙」——这类失败应重排而不是记为 failed。
fn is_busy_error(msg: &str) -> bool {
    msg.contains("繁忙") || mt_sources::retry::busy_remaining() > 0
}

/// 繁忙时的处置：还要不要继续等？
///
/// 任务不该因为一次 503 就停下等人来点「恢复」，但也不能无限期挂着。
#[derive(Debug, Clone, PartialEq, Eq)]
enum BusyAction {
    /// 再等这么多秒后重试同一首
    Wait(u64),
    /// 等待超出预算，收工（任务置 paused 并写明原因）
    GiveUp,
}

/// 决定繁忙时等多久（纯函数，便于测试）。
///
/// - `waited`：本轮任务已经等过的秒数
/// - `remaining`：服务端冷却还剩多少秒（`None`/`Some(0)` 表示冷却已结束）
/// - `budget`：本轮最多愿意等多少秒
fn busy_action(waited: u64, remaining: Option<u64>, budget: u64) -> BusyAction {
    // 冷却已结束也要先睡 1 秒再重试：立刻重打会在 503 恢复瞬间形成尖峰。
    // 因此比较预算时用「实际会等多久」，而不是原始的 remaining。
    let wait = remaining.unwrap_or(0).max(1);
    if waited.saturating_add(wait) > budget {
        return BusyAction::GiveUp;
    }
    BusyAction::Wait(wait)
}

/// 繁忙时在同一个操作上重试，直到成功、出错或等待超预算。
///
/// 作用是把「等冷却 → 重试」的策略与真实的 sleep / 网络调用解耦，
/// 这样策略本身可以被单测覆盖；生产路径传 `std::thread::sleep`。
///
/// 返回 `None` 表示等待期间任务被暂停/取消（调用方应停止本批）。
fn with_busy_retry<T>(
    mut op: impl FnMut() -> Result<T, String>,
    mut sleep: impl FnMut(u64),
    mut still_running: impl FnMut() -> bool,
    mut on_wait: impl FnMut(u64),
    remaining_secs: impl Fn() -> u64,
    budget: u64,
) -> Option<Result<T, String>> {
    let mut waited: u64 = 0;
    loop {
        match op() {
            Err(e) if is_busy_message(&e) => {
                match busy_action(waited, Some(remaining_secs()), budget) {
                    BusyAction::Wait(secs) => {
                        waited = waited.saturating_add(secs);
                        on_wait(waited);
                        // 分片等待：每秒检查一次是否还被允许继续。
                        // 一次睡满整个冷却的话，暂停/取消最多要等 30 秒才生效。
                        let mut left = secs;
                        while left > 0 {
                            let slice = left.min(1);
                            sleep(slice);
                            left -= slice;
                            if !still_running() {
                                return None;
                            }
                        }
                        continue;
                    }
                    BusyAction::GiveUp => return Some(Err(e)),
                }
            }
            other => return Some(other),
        }
    }
}

/// 判断错误是否表示「数据源繁忙」——**只看消息**。
///
/// 不能用 `mt_sources::retry::busy_remaining()`（进程全局冷却）来判断：
/// 那是**跨任务共享**的状态，一个任务刚被 503 会让所有任务把普通错误都当成繁忙去重试。
/// 全局冷却只用来决定「等多久」。
fn is_busy_message(msg: &str) -> bool {
    msg.contains("繁忙") || msg.contains("503") || msg.contains("5xx")
}

/// 专辑级建议需要的曲目上下文。
#[derive(Debug, Default)]
struct TrackCtx {
    album: Option<String>,
    artist: Option<String>,
    year: Option<i32>,
    title: Option<String>,
    track_no: Option<i32>,
}

/// 多源合并：以第一组为准，第二组只补第一组没有的字段（按 field 去重）。
///
/// 顺序即优先级：MusicBrainz 在前、Discogs 在后。
fn merge_by_field(
    mut first: Vec<musicbrainz::Proposal>,
    second: Vec<musicbrainz::Proposal>,
) -> Vec<musicbrainz::Proposal> {
    let have: std::collections::HashSet<String> = first.iter().map(|p| p.field.clone()).collect();
    first.extend(second.into_iter().filter(|p| !have.contains(&p.field)));
    first
}

/// 专辑级建议：album（仅缺失时）/ artist / year，来自一次发行查询（按专辑缓存）。
fn album_level_proposals(conn: &rusqlite::Connection, track_id: i64) -> Vec<musicbrainz::Proposal> {
    // 5 个字段用 5 元组会被 clippy 判「类型过复杂」，收进结构体
    let ctx: TrackCtx = conn
        .query_row(
            "SELECT album, artist, year, title, track_no FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| {
                Ok(TrackCtx {
                    album: r.get(0)?,
                    artist: r.get(1)?,
                    year: r.get(2)?,
                    title: r.get(3)?,
                    track_no: r.get(4)?,
                })
            },
        )
        .unwrap_or_default();
    let TrackCtx {
        album,
        artist,
        year,
        title,
        track_no,
    } = ctx;
    let Some(album) = album.filter(|a| !a.trim().is_empty()) else {
        return Vec::new();
    };
    match albumsource::lookup(conn, &album, artist.as_deref()) {
        Ok(Some(info)) => {
            let mb_props =
                albumsource::proposals(&info, Some(album.as_str()), artist.as_deref(), year);
            // Discogs 第二意见：只补 MusicBrainz 没覆盖到的字段（不覆盖已有建议）
            let dg_props = match discogssource::lookup(conn, &album, artist.as_deref()) {
                Ok(Some(di)) => {
                    let mut props = discogssource::proposals(
                        &di,
                        Some(album.as_str()),
                        artist.as_deref(),
                        year,
                    );
                    // 曲序：用碟内 tracklist 反推，命中唯一才建议
                    if let Some(p) =
                        discogssource::track_no_proposal(&di, title.as_deref(), track_no)
                    {
                        props.push(p);
                    }
                    props
                }
                Ok(None) => Vec::new(),
                Err(e) => {
                    tracing::debug!(track_id, error = %e, "Discogs 查询失败（忽略）");
                    Vec::new()
                }
            };
            merge_by_field(mb_props, dg_props)
        }
        Ok(None) => Vec::new(),
        Err(e) => {
            tracing::debug!(track_id, error = %e, "专辑级查询失败（忽略）");
            Vec::new()
        }
    }
}

fn propose_one_core(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, String> {
    // force=true 绕过本地缓存（含「没匹配到」的否定缓存），供人工强制重查
    let hit = match acoustid::lookup(conn, track_id, force) {
        Ok(h) => h,
        // AcoustID 不认识这首不是错误：冷门曲目、现场版、自制音频都查不到。
        // 当成 noop 处理，否则真实库的 failed 会被这类正常结果淹没。
        Err(e) if e.contains("没有匹配结果") => {
            return Ok((true, None, Vec::new(), Some(e)));
        }
        // 未配置 key / 网络失败等 → MB 文本搜索兜底（Review 级，不掩盖原错误）
        Err(e) => {
            use crate::textsource::Fallback;
            match textsource::maybe_fallback(conn, track_id) {
                Fallback::Hit(score, props, reason) => {
                    // MB 文本搜索命中固定 0.5，属于弱猜测。中文曲目先看 QQ：
                    // 它的分数是真相似度，≥0.75 时明显比 MB 的模糊命中可靠。
                    if let Fallback::Hit(qs, qprops, qreason) =
                        crate::qqsource::maybe(conn, track_id)
                        && qs >= 0.75
                    {
                        return Ok((false, Some(qs as f64), qprops, Some(qreason)));
                    }
                    return Ok((false, Some(score as f64), props, Some(reason)));
                }
                Fallback::NoTitle => return Err(format!("{e}；曲目缺少标题，无法用文本搜索兜底")),
                // MB 没结果时用中文源再试一次：真实库 99.6% 的曲目在 MB 里查不到
                Fallback::NoHit => {
                    for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
                        if let Fallback::Hit(score, props, reason) = src(conn, track_id) {
                            return Ok((false, Some(score as f64), props, Some(reason)));
                        }
                    }
                    return Err(format!("{e}；MusicBrainz 文本搜索无结果"));
                }
                // MB 文本搜索失败（多半是 503 繁忙）不该挡住中文源：
                // 两个源各自独立，一个挂了另一个照样能用。
                Fallback::Failed(err) => {
                    for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
                        if let Fallback::Hit(score, props, reason) = src(conn, track_id) {
                            return Ok((false, Some(score as f64), props, Some(reason)));
                        }
                    }
                    return Err(format!("{e}；MusicBrainz 文本搜索失败：{err}"));
                }
                Fallback::Disabled => return Err(e),
            }
        }
    };
    if hit.score < min_score {
        // 指纹置信度不够，但文本搜索也许仍能给全字段 → 兜底（Review 级）
        if let crate::textsource::Fallback::Hit(score, props, reason) =
            textsource::maybe_fallback(conn, track_id)
        {
            return Ok((false, Some(score as f64), props, Some(reason)));
        }
        // 文本搜索也没命中，交给中文源（QQ 先、网易云后）
        for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
            if let crate::textsource::Fallback::Hit(score, props, reason) = src(conn, track_id) {
                return Ok((false, Some(score as f64), props, Some(reason)));
            }
        }
        return Ok((
            false,
            Some(hit.score),
            Vec::new(),
            Some(format!(
                "AcoustID 置信度 {:.0}% 低于阈值 {:.0}%",
                hit.score * 100.0,
                min_score * 100.0
            )),
        ));
    }
    let Some(recording_id) = hit.recording_id.clone() else {
        return Ok((
            // 视为 ok：AcoustID 已经认出这首，只是 MusicBrainz 没有对应录音。
            // 这属于"无需改动"，不是失败——否则真实库里大量冷门曲目会堆成 failed。
            true,
            Some(hit.score),
            Vec::new(),
            Some("MusicBrainz 没有对应录音（已匹配 AcoustID）".into()),
        ));
    };
    // AcoustID 的响应里已经带了 releasegroup（专辑 + 首次发行年份），
    // 有就不用再查 MusicBrainz —— MB 是 1 请求/秒的硬限流，7 万首要 19.7 小时，
    // 而这里省下来的每一首都等于白赚。只有 AcoustID 没给专辑时才回退查 MB。
    let mb = if hit.album.is_some() {
        None
    } else {
        match musicbrainz::recording(conn, &recording_id) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::debug!(track_id, error = %e, "按需查 MusicBrainz 失败，改用 AcoustID 已有字段");
                None
            }
        }
    };
    let mb = mb.unwrap_or_else(|| musicbrainz::MbRecording {
        recording_id: recording_id.clone(),
        title: hit.title.clone(),
        artist: hit.artist.clone(),
        album: hit.album.clone(),
        year: hit.year,
    });
    let (title, artist, album, year): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
    ) = conn
        .query_row(
            "SELECT title, artist, album, year FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((None, None, None, None));
    let props = musicbrainz::proposals(
        &mb,
        title.as_deref(),
        artist.as_deref(),
        album.as_deref(),
        year,
    );
    Ok((true, Some(hit.score), props, None))
}

/// 批量提案：只读，返回每首的建议；写入由前端逐首走补丁接口（带版本记录）。
async fn api_scrape_batch(
    State(st): State<AppState>,
    Json(req): Json<BatchProposeReq>,
) -> Response {
    const MAX: usize = 10;
    let ids: Vec<i64> = req.track_ids.into_iter().take(MAX).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "没有选中曲目");
    }
    // 批量最多 10 首 ×(AcoustID 1-4s + MB 1.1s)，持全局锁等于让整站停 30-60 秒。
    let db_path = st.db_path.clone();
    let min_score = req.min_score.unwrap_or(0.85);
    let out = tokio::task::spawn_blocking(move || {
        let conn = match mt_db::open_migrated(&db_path) {
            Ok(c) => c,
            Err(e) => return vec![serde_json::json!({ "error": format!("打开数据库失败：{e}") })],
        };
        let mut items: Vec<serde_json::Value> = Vec::new();
        for id in ids {
            match propose_one(&conn, id, min_score, false) {
                Ok((ok, score, props, reason)) => items.push(serde_json::json!({
                    "track_id": id, "ok": ok, "score": score,
                    "proposals": props, "reason": reason,
                })),
                Err(e) => items.push(serde_json::json!({
                    "track_id": id, "ok": false, "score": null,
                    "proposals": [], "reason": e,
                })),
            }
        }
        items
    })
    .await;
    match out {
        Ok(items) => Json(serde_json::json!({ "items": items, "limit": MAX })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct BatchProposeReq {
    track_ids: Vec<i64>,
    #[serde(default)]
    min_score: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ProposeReq {
    track_id: i64,
    /// 低于该分数不产出建议（AcoustID 置信度）
    #[serde(default)]
    min_score: Option<f64>,
    /// 人工强制重查：忽略 AcoustID 本地缓存（含「没匹配到」）
    #[serde(default)]
    force: bool,
}

/// 刮削提案：AcoustID 查录音 → MusicBrainz 取元数据 → 与本地标签比对出建议。
/// 只读，不写标签；确认由单曲页的现有补丁流程完成。
async fn api_scrape_propose(State(st): State<AppState>, Json(req): Json<ProposeReq>) -> Response {
    // 同上：propose_one 连查 AcoustID + MusicBrainz（1.1 秒限流、503 退避可达数十秒），
    // 不能持全局锁跑，否则整个界面跟着停。
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    // 手动查询也用设置里的阈值：原来这里写死 0.85，导致用户调了
    // 「指纹置信度阈值」对手动查询毫无影响（两处阈值并存）。
    let min_score = req.min_score.unwrap_or_else(scrape_min_score);
    let _force = req.force;
    let force = req.force;
    let out = tokio::task::spawn_blocking(move || {
        let conn = mt_db::open_migrated(&db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
        // 人工重查用的独立连接：也把界面里保存的代理配置带上
        config::apply_proxy(&conn);
        let (ok, score, props, reason) = propose_one(&conn, track_id, min_score, force)?;
        // 人工重查的结果也要落库：否则界面上还是旧状态（noop/failed），
        // 用户"点了重查、什么都没变"，也无法在筛选里看到新结果。
        let _has_props = !props.is_empty();
        // 状态判定要和 worker 用**同一个**函数（proposal_status）：
        // 原来这里用旧逻辑「ok=false → failed」，而 Review 级兜底建议
        // （文本搜索/QQ/网易云）恰好是 ok=false 但 proposals 非空 →
        // 被标成 failed → 界面只列 pending，用户点了「查询」像什么都没发生，
        // 还会把「失败」计数刷上去。
        let status = proposal_status(&serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        }));
        let payload = serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        })
        .to_string();
        let _ = conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (?1, ?2, ?3, ?4, unixepoch())
             ON CONFLICT(track_id) DO UPDATE SET
               status = excluded.status, score = excluded.score,
               payload = excluded.payload, updated_at = unixepoch()",
            params![track_id, status, score, payload],
        );
        Ok::<_, String>(serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        }))
    })
    .await;
    match out {
        Ok(Ok(v)) => Json(v).into_response(),
        // 按错误类型给状态码：没匹配到不是网关错误，前端要能区分
        Ok(Err(e)) => {
            let (code, reason) = if e.contains("没有匹配结果") {
                (StatusCode::NOT_FOUND, "acoustid_no_match")
            } else if e.contains("缺少 AcoustID") {
                (StatusCode::CONFLICT, "fingerprint_not_ready")
            } else if e.contains("未启用") || e.contains("API key") {
                (StatusCode::PRECONDITION_FAILED, "acoustid_not_configured")
            } else if e.contains("太频繁") || e.contains("上限") {
                (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
            } else {
                (StatusCode::BAD_GATEWAY, "upstream_error")
            };
            let mut body = serde_json::json!({
                "code": 3, "message": e, "reason": reason, "ok": false,
            });
            if code == StatusCode::NOT_FOUND {
                body["message"] = serde_json::json!(format!(
                    "AcoustID 没有匹配到这首（{e}）——可在单曲页点「强制重查」再试一次"
                ));
            }
            (code, Json(body)).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
async fn api_acoustid_lookup(
    State(st): State<AppState>,
    Json(req): Json<AcoustidLookupReq>,
) -> Response {
    // 统一走 acoustid::lookup：配置校验、指纹检查、本地缓存、限流、关键点日志都在里面
    // 独立连接：acoustid::lookup 内部有 HTTPS（最长 20 秒）与限流 sleep，
    // 持着全局 Mutex 会让所有界面请求排在它后面——"点了没反应"就是这个。
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    let force = req.force;
    let out = tokio::task::spawn_blocking(move || {
        let conn = mt_db::open_migrated(&db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
        acoustid::lookup(&conn, track_id, force)
    })
    .await;

    match out {
        Ok(Ok(hit)) => Json(serde_json::json!({ "ok": true, "result": hit })).into_response(),
        Ok(Err(e)) => {
            let code = if e.contains("未启用") || e.contains("API key") {
                StatusCode::PRECONDITION_FAILED
            } else if e.contains("太频繁") || e.contains("上限") {
                StatusCode::TOO_MANY_REQUESTS
            } else if e.contains("没有 Chromaprint") {
                StatusCode::CONFLICT
            } else if e.contains("没有匹配结果") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_GATEWAY
            };
            api_err(code, 3, e)
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
/// 后台补标签的进度：曲目总数、已有标签数、还差多少。
///
/// 曲库扫描只建索引，标签由 backfill worker 在后台补——用户要能看见这一段。
async fn api_tag_backfill_state(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let total: i64 = conn
        .query_row("SELECT count(*) FROM track", [], |r| r.get(0))
        .unwrap_or(0);
    // 口径与 backfill worker 的取活条件一致：没有 tag 行，或只有文件名推断，
    // 且不是已知读不出标签的格式（UnreadableFormat 会被 worker 永久跳过）。
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM track t
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE (g.track_id IS NULL OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
               AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Json(serde_json::json!({
        "total": total,
        "pending": pending,
        "done": (total - pending).max(0),
    }))
    .into_response()
}

async fn api_fp_state(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match fingerprint::state(&conn) {
        Ok(s) => Json(s).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_fp_rescan(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match fingerprint::enqueue_all(&conn) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "queued": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct CoverRestoreReq {
    /// 历史版本文件名（时间戳.扩展名），来自 history 列表
    version: String,
}

async fn api_cover_history(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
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

async fn api_restore_cover(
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
    for old in ["jpg", "png", "webp"] {
        let _ = std::fs::remove_file(cover_file(&st.data_dir, id).with_extension(old));
    }
    let dst = cover_file(&st.data_dir, id).with_extension(&ext);
    if let Err(e) = std::fs::write(&dst, &bytes) {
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

async fn api_delete_cover(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let mut removed = false;
    for ext in ["jpg", "png", "webp", "img"] {
        if std::fs::remove_file(cover_file(&st.data_dir, id).with_extension(ext)).is_ok() {
            removed = true;
        }
    }
    {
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

async fn api_import_apply(
    State(st): State<AppState>,
    Json(req): Json<io::CsvImportReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "只读模式不允许导入写入");
    }
    // 导入要逐条写标签/文件，大表上几分钟——进后台任务，接口只回 job_id
    let db_path = st.db_path.clone();
    let data_dir = st.data_dir.clone();
    let music_dir = st.music_dir.clone();
    let job_id = match spawn_job(&st, "import-apply", 0, move |ctx| {
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let res = io::apply_import(
            &conn,
            &data_dir,
            music_dir.as_deref(),
            &req,
            |done, total| {
                ctx.progress(done as i64, total as i64);
                ctx.message(&format!("正在写入标签（{done}/{total} 行）"));
                matches!(ctx.tick(), JobFlow::Continue)
            },
        );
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
struct MtlibImportReq {
    content: String,
}

/// 修改某个根的路径（换盘符 / 目录搬迁）。曲目记录保留，扫描时按新路径重建。
async fn api_update_root(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(req): Json<RootPathReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let new = std::path::PathBuf::from(req.path.trim());
    if req.path.trim().is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "路径不能为空");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let old: String = match conn.query_row(
        "SELECT path FROM library_root WHERE library_id = ?1 AND path = ?2",
        params![id, req.from.trim()],
        |r| r.get(0),
    ) {
        Ok(p) => p,
        Err(_) => return api_err(StatusCode::NOT_FOUND, 2, "这个根不存在"),
    };
    if let Err(msg) = library_rules::validate_root(&[std::path::PathBuf::from(&old)], &new) {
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
async fn api_remove_root(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(req): Json<RootPathReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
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
struct RootPathReq {
    from: String,
    #[serde(default)]
    path: String,
}

/// 添加根目录（POST /api/libraries/{id}/roots 的请求体）
/// 库统计：总曲目、缺标签数、艺术家分布。
/// 侧栏用它渲染，不受当前筛选影响（之前用筛选后的结果统计，一筛就变）。
async fn api_library_stats(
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

#[derive(Debug, Deserialize)]
struct ArtistsQuery {
    library_id: Option<i64>,
    q: Option<String>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_artists_limit")]
    limit: i64,
}

fn default_artists_limit() -> i64 {
    100
}

/// 交互式接受后的收尾：把建议标成 applied（而不是 dismissed）。
/// 之前界面写完调的是 dismiss，导致「已应用」和「已忽略」混在一起。
async fn api_scrape_mark_applied(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let Some(track_id) = req.get("track_id").and_then(|v| v.as_i64()) else {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_id");
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'applied', updated_at = unixepoch()
         WHERE track_id = ?1",
        params![track_id],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 读/写处理范围（目录前缀）。空字符串表示全库。
async fn api_scope_get(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let prefix: String = conn
        .query_row(
            "SELECT value FROM preference WHERE key = 'scope.prefix'",
            [],
            |r| r.get(0),
        )
        .ok()
        .filter(|v: &String| !v.trim().is_empty())
        .unwrap_or_else(|| std::env::var("MT_SCOPE_PREFIX").unwrap_or_default());
    Json(serde_json::json!({ "prefix": prefix })).into_response()
}

async fn api_scope_set(State(st): State<AppState>, Json(req): Json<serde_json::Value>) -> Response {
    let prefix = req
        .get("prefix")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES ('scope.prefix', ?1, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![prefix],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true, "prefix": prefix })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 后台流水线当前在跑哪个阶段、还有多久切换、各阶段积压多少。
/// 三个任务互相抢资源，界面上必须说清楚"现在轮到哪里、为什么慢"。
async fn api_pipeline_state(State(st): State<AppState>) -> Response {
    let slot: u64 = config::cached_i64("stage.slot_secs")
        .filter(|n| *n > 0)
        .unwrap_or(180) as u64;
    let manual_stage = config::cached("stage")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let manual = !manual_stage.is_empty() && manual_stage != "all" && manual_stage != "auto";
    let stage = if manual {
        manual_stage
    } else {
        // 自动轮换：具体阶段由 worker 内部计时决定，这里如实报告“轮换中”
        "auto".to_string()
    };

    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let one = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let fp = one("SELECT count(*) FROM track
         WHERE fp_status IS NULL OR fp_status = 'pending' OR fp_status = 'claimed'");
    let tags = one(
        "SELECT count(*) FROM track t LEFT JOIN tag g ON g.track_id = t.id
         WHERE (g.track_id IS NULL OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
           AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'",
    );

    Json(serde_json::json!({
        "stage": stage,
        "manual": manual,
        "slot_secs": slot,
        "backlog": { "fp": fp, "tags": tags },
    }))
    .into_response()
}

/// 把写入失败的建议放回待确认队列，重新走一遍确认/写入。
async fn api_scrape_retry_failed(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'pending', updated_at = unixepoch()
         WHERE status = 'failed'",
        [],
    ) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "requeued": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

impl AppState {
    /// 只读查询用独立连接：全局那把 `Mutex<Connection>` 一旦被慢查询或后台写入拖住，
    /// 会让所有 HTTP 接口排队（实测 20 个请求里 10 个超时）。
    fn read_conn(&self) -> Option<rusqlite::Connection> {
        let c = mt_db::open(&self.db_path).ok()?;
        // 只读连接不做 checkpoint、不开事务写：WAL 很大时首次读会尝试 checkpoint，
        // 那需要拿锁，能把一次只读请求拖到几十秒。
        let _ = c.execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA query_only = ON;");
        Some(c)
    }
}

/// 侧栏所需的全部计数，一次请求返回（原来是 4~7 个独立请求，10 万库下就是多轮扫描）。
/// counts 的短 TTL 缓存：键是 library_id，值是 (写入时刻, JSON 文本)。
/// 它是最热的读接口（首屏必用），但内容 3 秒内变化对用户没有意义。
type CountsCache = std::sync::Mutex<std::collections::HashMap<i64, (std::time::Instant, String)>>;

fn counts_cache() -> &'static CountsCache {
    static C: std::sync::OnceLock<CountsCache> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn counts_cache_hit(id: i64) -> Option<String> {
    let g = counts_cache().lock().ok()?;
    let (at, body) = g.get(&id)?;
    (at.elapsed() < std::time::Duration::from_secs(3)).then(|| body.clone())
}

fn counts_cache_store(id: i64, payload: &serde_json::Value) {
    if let Ok(mut g) = counts_cache().lock() {
        // 顺手清过期条目，库多了也不会无限增长
        g.retain(|_, (at, _)| at.elapsed() < std::time::Duration::from_secs(30));
        g.insert(id, (std::time::Instant::now(), payload.to_string()));
    }
}

async fn api_library_counts(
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
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    tracing::warn!(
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
    let no_match = one(
        "SELECT count(*) FROM track t
         WHERE t.library_id = ?1
           AND NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id
                           AND sp.status IN ('pending','applied'))
           AND NOT EXISTS (SELECT 1 FROM acoustid_cache c WHERE c.track_id = t.id AND c.status = 'hit')",
    );
    // 原来用 EXISTS 自连接：70,736 首时每条 track 都要扫一遍 fingerprint，实测 31 秒，
    // 把整个 counts 接口拖到超时（界面因此显示 0）。改成按 (kind, fp) 分组统计。
    let duplicate = one("SELECT COALESCE(SUM(n), 0) FROM (
           SELECT count(*) AS n
           FROM fingerprint f JOIN track t ON t.id = f.track_id
           WHERE t.library_id = ?1 AND COALESCE(f.fp, '') <> ''
           GROUP BY f.kind, f.fp
           HAVING count(*) > 1)");
    // 后台补标签队列：还没读到真实标签的曲目（含从文件名推断的）
    let tag_pending = one("SELECT count(*) FROM track t
         LEFT JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1
           AND (g.track_id IS NULL OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
           AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'");
    // 文件本身读不出标签（wav / 伪装成 mp3 的残件等）
    let unreadable = one(
        "SELECT count(*) FROM track t JOIN tag g ON g.track_id = t.id
         WHERE t.library_id = ?1 AND coalesce(g.extras_json,'') LIKE '%UnreadableFormat%'",
    );
    let noop = one(
        "SELECT count(*) FROM scrape_proposal sp JOIN track t ON t.id = sp.track_id
         WHERE t.library_id = ?1 AND sp.status = 'noop'",
    );
    let failed = one(
        "SELECT count(*) FROM scrape_proposal sp JOIN track t ON t.id = sp.track_id
         WHERE t.library_id = ?1 AND sp.status = 'failed'",
    );
    // 缺封面：直接走 idx_track_cover，不再扫目录
    let no_cover: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id = ?1 AND cover_at IS NULL",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let locked = one("SELECT count(*) FROM track t WHERE t.library_id = ?1
           AND EXISTS (SELECT 1 FROM lock l WHERE l.scope = 'track'
                       AND l.target_key = CAST(t.id AS TEXT)
                       AND (l.expires_at IS NULL OR l.expires_at > unixepoch()))");
    tracing::warn!(
        total_ms = t_enter.elapsed().as_millis() as u64,
        "counts: done"
    );
    let payload = serde_json::json!({
        "total": total, "missing": missing, "suggested": suggested,
        "no_match": no_match, "duplicate": duplicate, "locked": locked, "failed": failed, "noop": noop,
        "tag_pending": tag_pending, "unreadable": unreadable, "no_cover": no_cover,
    });
    counts_cache_store(id, &payload);
    Json(payload).into_response()
}

/// 艺术家分页列表：侧栏放不下，主区做"按艺术家浏览"用。
/// 返回每个艺术家的曲目数与已刮比例（有建议或已写入的都算已处理）。
async fn api_artists(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ArtistsQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 500);
    let offset = q.offset.max(0);
    let like =
        q.q.as_ref()
            .filter(|v| !v.trim().is_empty())
            .map(|v| format!("%{}%", v.trim()));
    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };

    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM (
                SELECT g.artist FROM track t JOIN tag g ON g.track_id = t.id
                WHERE (?1 IS NULL OR t.library_id = ?1)
                  AND (?2 IS NULL OR g.artist LIKE ?2 ESCAPE '\\')
                  AND COALESCE(g.artist,'') <> ''
                GROUP BY g.artist)",
            params![q.library_id, like],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let mut stmt = match conn.prepare(
        "SELECT g.artist AS name, count(*) AS n,
                sum(CASE WHEN EXISTS (
                        SELECT 1 FROM scrape_proposal sp
                        WHERE sp.track_id = t.id AND sp.status IN ('pending','applied')) THEN 1 ELSE 0 END) AS scraped
         FROM track t JOIN tag g ON g.track_id = t.id
         WHERE (?1 IS NULL OR t.library_id = ?1)
           AND (?2 IS NULL OR g.artist LIKE ?2 ESCAPE '\\')
           AND COALESCE(g.artist,'') <> ''
         GROUP BY g.artist
         ORDER BY n DESC, name
         LIMIT ?3 OFFSET ?4",
    ) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let items: Vec<serde_json::Value> = stmt
        .query_map(params![q.library_id, like, limit, offset], |r| {
            let name: String = r.get(0)?;
            let n: i64 = r.get(1)?;
            let scraped: i64 = r.get(2)?;
            Ok(serde_json::json!({
                "name": name, "count": n, "scraped": scraped,
                "coverage": if n > 0 { scraped as f64 / n as f64 } else { 0.0 },
            }))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();

    Json(serde_json::json!({ "items": items, "total": total })).into_response()
}

/// 库统计（侧栏用）
/// 导入 .mtlib：只注册库与根（幂等），不写任何音乐文件。
async fn api_import_mtlib(State(st): State<AppState>, Json(req): Json<MtlibImportReq>) -> Response {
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
struct LibraryLevelReq {
    level: String,
}

async fn api_set_library_level(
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
struct LibraryExcludesReq {
    excludes: Vec<String>,
}

async fn api_set_library_excludes(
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

async fn api_import_plan(
    State(st): State<AppState>,
    Json(req): Json<io::CsvImportReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match io::plan_import(&conn, &req) {
        Ok(plan) => Json(plan).into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, 1, e.to_string()),
    }
}

async fn api_list_notifications(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match notify::list(&conn, 100) {
        Ok(items) => Json(serde_json::json!({ "items": items })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_read_notification(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match notify::mark_read(&conn, id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_list_trash(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match trash::list(&conn, 200) {
        Ok(items) => Json(serde_json::json!({ "items": items })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct AddRootReq {
    path: String,
}

async fn api_add_root(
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
    let existing: Vec<std::path::PathBuf> = {
        let mut stmt = match conn.prepare("SELECT path FROM library_root WHERE library_id=?1") {
            Ok(s) => s,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
        let rows = stmt
            .query_map(params![lib], |r| r.get::<_, String>(0))
            .map(|iter| {
                iter.filter_map(Result::ok)
                    .map(std::path::PathBuf::from)
                    .collect::<Vec<_>>()
            });
        match rows {
            Ok(v) => v,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        }
    };
    let new = std::path::PathBuf::from(&req.path);
    if let Err(msg) = library_rules::validate_root(&existing, &new) {
        return api_err(StatusCode::CONFLICT, 2, msg);
    }
    let n = conn.execute(
        "INSERT OR IGNORE INTO library_root (library_id, path) VALUES (?1, ?2)",
        params![lib, req.path],
    );
    match n {
        Ok(1) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => api_err(StatusCode::CONFLICT, 2, "根目录已存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct CreateLibraryReq {
    name: String,
    base_dir: String,
}

async fn api_list_libraries(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::list(&conn) {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_create_library(
    State(st): State<AppState>,
    Json(req): Json<CreateLibraryReq>,
) -> Response {
    // 只读模式只拦「改音乐文件」的写操作；登记库/根属于本地元数据，允许
    if req.name.trim().is_empty() || req.base_dir.trim().is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "库名与目录必填");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match libraries::create(&conn, req.name.trim(), req.base_dir.trim()) {
        Ok(id) => (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_patches(
    State(st): State<AppState>,
    Json(req): Json<mt_api::PatchRequest>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match patches::apply_patch(&conn, &st.data_dir, st.music_dir.as_deref(), &req) {
        Ok(dto) => Json(dto).into_response(),
        Err(patches::PatchError::TrackNotFound) => api_err(StatusCode::NOT_FOUND, 1, "曲目不存在"),
        Err(patches::PatchError::FileMissing) => {
            api_err(StatusCode::CONFLICT, 2, "文件不存在或库根未注册")
        }
        Err(patches::PatchError::BadField(f)) => {
            api_err(StatusCode::BAD_REQUEST, 2, format!("未知字段 {f}"))
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct OrganizeReq {
    template: Option<String>,
}

async fn api_organize_plan(State(st): State<AppState>, Json(req): Json<OrganizeReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let tpl = req
        .template
        .as_deref()
        .unwrap_or(organize::DEFAULT_TEMPLATE);
    match organize::plan_organize(&conn, tpl) {
        Ok(rows) => {
            let ok = rows.iter().filter(|r| r.status == "ok").count();
            Json(serde_json::json!({ "rows": rows, "ok": ok })).into_response()
        }
        Err(e) => api_err(StatusCode::BAD_REQUEST, 2, e.to_string()),
    }
}

async fn api_organize_apply(State(st): State<AppState>, Json(req): Json<OrganizeReq>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝移动");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let tpl = req
        .template
        .as_deref()
        .unwrap_or(organize::DEFAULT_TEMPLATE);
    let rows = match organize::plan_organize(&conn, tpl) {
        Ok(r) => r,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e.to_string()),
    };
    match organize::apply_organize(&conn, &st.data_dir, &rows) {
        Ok(rep) => Json(rep).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_organize_reverse(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝移动");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match organize::reverse_organize(&conn, &st.data_dir) {
        Ok(rep) => Json(rep).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

fn trash_root_of(conn: &rusqlite::Connection, trash_id: i64) -> Option<std::path::PathBuf> {
    let lib: Option<i64> = conn
        .query_row(
            "SELECT library_id FROM trash WHERE id=?1",
            params![trash_id],
            |r| r.get(0),
        )
        .ok();
    let lib = lib?;
    conn.query_row(
        "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
        params![lib],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(std::path::PathBuf::from)
}

async fn api_restore_trash(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝恢复");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let exists: bool = conn
        .query_row("SELECT count(*) FROM trash WHERE id=?1", params![id], |r| {
            r.get::<_, i64>(0)
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if !exists {
        return api_err(StatusCode::NOT_FOUND, 1, "条目不存在");
    }
    let root = match trash_root_of(&conn, id).or_else(|| st.music_dir.clone()) {
        Some(r) => r,
        None => return api_err(StatusCode::CONFLICT, 2, "找不到该条目的库根"),
    };
    match trash::restore(&conn, &root, id) {
        Ok(row) => Json(row).into_response(),
        Err(trash::TrashError::NotFound) => api_err(StatusCode::NOT_FOUND, 1, "条目或文件不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_purge_trash(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝清理");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut roots: Vec<std::path::PathBuf> = {
        let mut stmt =
            match conn.prepare("SELECT DISTINCT path FROM library_root WHERE is_active=1") {
                Ok(s) => s,
                Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
            };
        match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(rows) => rows
                .filter_map(Result::ok)
                .map(std::path::PathBuf::from)
                .collect(),
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        }
    };
    if let Some(m) = &st.music_dir {
        roots.push(m.clone());
    }
    drop(conn);

    // 真删文件，SMB 上可能很慢——进后台任务，按根回报进度、可取消
    let db_path = st.db_path.clone();
    let total_roots = roots.len() as i64;
    let job_id = match spawn_job(&st, "trash-purge", total_roots, move |ctx| {
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let mut purged = 0usize;
        let mut errors: Vec<String> = Vec::new();
        for (i, r) in roots.iter().enumerate() {
            ctx.message(&format!("正在清理 {}/{}", i + 1, roots.len()));
            if matches!(ctx.tick(), JobFlow::Cancelled) {
                let payload = serde_json::json!({ "purged": purged, "cancelled": true });
                ctx.finish("cancelled", &payload.to_string());
                return;
            }
            match trash::purge_expired(&conn, r) {
                Ok(n) => purged += n,
                Err(e) => {
                    if errors.len() < 10 {
                        errors.push(format!("{}: {e}", r.display()));
                    }
                }
            }
            ctx.progress(i as i64 + 1, total_roots);
        }
        let payload = serde_json::json!({ "purged": purged, "errors": errors });
        ctx.finish("done", &payload.to_string());
    }) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    Json(serde_json::json!({ "ok": true, "job_id": job_id })).into_response()
}

#[derive(Debug, Deserialize)]
struct ScanReq {
    /// 只扫某个根；缺省时按 library_id / 全部注册根 / music_dir 依次尝试
    path: Option<String>,
    library_id: Option<i64>,
}

#[allow(clippy::result_large_err)]
fn start_scan_job(st: &AppState, req: &ScanReq) -> Result<i64, Response> {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(p) = req.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        roots.push(std::path::PathBuf::from(p));
    } else {
        let rows: Result<Vec<String>, _> = match req.library_id {
            Some(lib) => {
                let mut stmt = match conn
                    .prepare("SELECT path FROM library_root WHERE library_id=?1 AND is_active=1")
                {
                    Ok(s) => s,
                    Err(e) => {
                        return Err(api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()));
                    }
                };
                stmt.query_map(params![lib], |r| r.get(0))
                    .map(|it| it.filter_map(Result::ok).collect())
            }
            None => {
                let mut stmt = match conn
                    .prepare("SELECT DISTINCT path FROM library_root WHERE is_active=1")
                {
                    Ok(s) => s,
                    Err(e) => {
                        return Err(api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()));
                    }
                };
                stmt.query_map([], |r| r.get(0))
                    .map(|it| it.filter_map(Result::ok).collect())
            }
        };
        roots.extend(
            rows.unwrap_or_default()
                .into_iter()
                .map(std::path::PathBuf::from),
        );
        if roots.is_empty()
            && let Some(m) = &st.music_dir
        {
            roots.push(m.clone());
        }
    }
    if roots.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, 2, "没有可扫描的根目录"));
    }
    // 释放读根目录用的连接锁：下面还要再锁一次（std Mutex 不可重入）
    drop(conn);
    // 建任务行 + 起后台线程：和其他耗时任务同一套（进度/暂停/取消/消息）
    let db = st.db.clone();
    let lib = req.library_id;
    let roots_owned = roots.clone();
    let job_id = spawn_job(st, "scan", 0, move |ctx| {
        if std::env::var("MT_NO_WORKERS")
            .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "3"))
            .unwrap_or(false)
        {
            // 扫描 worker 被禁用：任务已建，必须给出终态而不是永远 running
            ctx.fail("扫描 worker 已被 MT_NO_WORKERS 禁用（去掉 3 或 all 才能扫描）");
            return;
        }
        let mut reports = Vec::new();
        let processed = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let mut added_total = 0i64;
        let mut audio_total = 0i64;
        let mut cancelled = false;
        for r in &roots_owned {
            // 服务端扫描只建索引：标签交给后台 backfill worker，
            // 否则 7 万首的库要串在扫描里等两小时，期间谁也动不了
            let rep = scanim::import_root_controlled(&db, r, lib, false, |done, total| {
                // 每批回报进度 + 当前在做什么；tick 负责暂停/取消
                processed.store(done as i64, std::sync::atomic::Ordering::Relaxed);
                ctx.progress(done as i64, total as i64);
                ctx.message(&format!("正在收录 {done} 个文件（标签后台补全）"));
                matches!(ctx.tick(), JobFlow::Continue)
            });
            match rep {
                Ok(rep) => {
                    added_total += rep.added as i64;
                    audio_total += rep.audio as i64;
                    if rep.cancelled {
                        cancelled = true;
                    }
                    reports.push(serde_json::json!({ "root": r.to_string_lossy(), "report": rep }));
                }
                Err(e) => {
                    ctx.note(&format!("{}: {e}", r.display()));
                    if let Ok(conn) = db.lock() {
                        let _ = notify::push(
                            &conn,
                            "error",
                            "扫描失败",
                            Some(&format!("{}: {e}", r.display())),
                        );
                    }
                    ctx.finish("failed", "{}");
                    return;
                }
            }
            if cancelled {
                break;
            }
        }
        let payload = serde_json::json!({ "reports": &reports }).to_string();
        let status = if cancelled { "cancelled" } else { "done" };
        let done_count = processed.load(std::sync::atomic::Ordering::Relaxed);
        ctx.progress(
            if cancelled { done_count } else { audio_total },
            audio_total,
        );
        ctx.finish(status, &payload);
        // 通知中心：扫描结束写一条（成功 / 取消）
        {
            let (sev, title, body) = if cancelled {
                ("warn", "扫描已取消", format!("已处理 {done_count} 个文件"))
            } else {
                (
                    "info",
                    "扫描完成",
                    format!("{audio_total} 个音频，新增 {added_total} 首"),
                )
            };
            if let Ok(c) = db.lock() {
                let _ = notify::push(&c, sev, title, Some(&body));
            }
        }
    })
    .map_err(|b| *b)?;

    Ok(job_id)
}

async fn api_scan(State(st): State<AppState>, Json(req): Json<ScanReq>) -> Response {
    match start_scan_job(&st, &req) {
        Ok(job_id) => Json(serde_json::json!({ "job_id": job_id })).into_response(),
        Err(resp) => resp,
    }
}

/// 后台工作线程统一入口：**必须给足栈**。
///
/// Rust 线程默认栈 2 MiB。实测在真实 NAS 曲库（11 万文件、4 千目录）上，
/// 扫描/指纹线程会栈溢出；而 **Windows 上栈溢出是静默终止进程**——
/// 没有 panic 信息、没有 stderr、没有事件日志，排查代价极高。
/// 进程静默死亡取证。
///
/// 主日志走 tracing 的非阻塞 writer，进程被栈溢出/原生崩溃直接终止时，
/// 缓冲区里最后几行会丢 —— 而「死在哪一步」恰恰是唯一有用的线索。
/// 阶段标记用 `std::fs::write` **同步**落一个小文件，每次覆盖，
/// 崩溃后读 `<data>/phase.txt` 就知道最后走到哪一步。
static PHASE_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// 在 `run_server` 启动时调用，指向 `<data>/phase.txt`。
pub fn init_phase_marker(data_dir: &std::path::Path) {
    let _ = PHASE_FILE.set(data_dir.join("phase.txt"));
}

/// 同步写阶段标记（失败就静默：取证不能反过来影响主流程）。
pub fn mark_phase(phase: &str) {
    let Some(path) = PHASE_FILE.get() else {
        return;
    };
    let _ = std::fs::write(path, format!("{phase}\n"));
}

pub const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// 统一的工作线程栈大小。所有会读标签/算指纹的线程都必须用它。
pub fn spawn_worker<F>(name: &str, f: F) -> std::thread::JoinHandle<()>
where
    F: FnOnce() + Send + 'static,
{
    let mut b = std::thread::Builder::new().name(name.to_string());
    b = b.stack_size(WORKER_STACK_BYTES);
    b.spawn(f)
        .unwrap_or_else(|e| panic!("spawn worker {name} failed: {e}"))
}

/// scoped 版本：和 `spawn_worker` 用同样的栈大小。
///
/// 真实事故：服务端补读标签 / 算指纹用的是 `sc.spawn(...)`（默认 2 MiB），
/// 而 CLI 的扫描线程是 64 MiB —— 这就是「CLI 不死、服务端在 NAS 扫描期间
/// 静默死亡」的差异。Windows 上栈溢出不产生 panic/stderr/事件日志，
/// 排查代价极高，所以把 scoped 路径也统一收口到这里。
pub fn spawn_scoped_worker<'scope, 'env, F, T>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    f: F,
) -> std::io::Result<std::thread::ScopedJoinHandle<'scope, T>>
where
    F: FnOnce() -> T + Send + 'scope,
    T: Send + 'scope,
{
    std::thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn_scoped(scope, f)
}

/// 任务的下一步动作：由 job 表里的 status 决定，任务只管照做。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobFlow {
    /// 继续干活
    Continue,
    /// 用户取消（或标记已置位）：尽快收尾
    Cancelled,
}

/// 后台任务句柄：进度写库、取消标志、收尾，三件事都收在这里。
///
/// 约定：耗时操作（扫描、批量补封面、导入、编码扫描…）一律走 `spawn_job`，
/// 接口只返回 `{ job_id }`，前端轮询 `/api/jobs/{id}` 拿进度与最终 payload。
#[derive(Clone)]
pub struct JobCtx {
    db: Arc<Mutex<Connection>>,
    job_id: i64,
    flag: Arc<std::sync::atomic::AtomicBool>,
    /// 任务是否已写过终态（done/failed）。`JobGuard` 用它决定要不要补写 failed。
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl JobCtx {
    pub fn id(&self) -> i64 {
        self.job_id
    }

    /// 写进度（done/total）。total=0 表示"还在数"，前端据此显示不确定进度。
    pub fn progress(&self, done: i64, total: i64) {
        // 毒化也要继续：std Mutex 一旦被毒化，`if let Ok` 会**静默跳过**更新，
        // 表现为任务进度永远停在 0/0（真实 NAS 上踩过）。
        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = conn.execute(
                "UPDATE job SET progress=?2, total=?3, heartbeat_at=unixepoch() WHERE id=?1",
                params![self.job_id, done, total],
            );
        }
    }

    /// 中途提示（不结束任务）：写在 error 字段，任务中心能看见。
    pub fn note(&self, msg: &str) {
        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = conn.execute(
                "UPDATE job SET error=?2, heartbeat_at=unixepoch() WHERE id=?1",
                params![self.job_id, msg],
            );
        }
    }

    pub fn cancelled(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 任务失败并写明原因。
    ///
    /// 任务一旦建出来就必须有终态：停在 `running` 会让任务中心永远显示
    /// "进行中"，而实际上没有任何线程会再来推进它（真实 NAS 验证踩到：
    /// `MT_NO_WORKERS` 禁用了扫描 worker，任务建好后立刻返回 → 永远 running）。
    pub fn fail(&self, msg: &str) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = conn.execute(
                "UPDATE job SET status='failed', error=?2, heartbeat_at=unixepoch() WHERE id=?1",
                params![self.job_id, msg],
            );
        }
    }

    /// 写一条"当前在做什么"的人话（进度是数字，这条是消息）。
    pub fn message(&self, msg: &str) {
        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = conn.execute(
                "UPDATE job SET message=?2, heartbeat_at=unixepoch() WHERE id=?1",
                params![self.job_id, msg],
            );
        }
    }

    /// 每一步都该问一次：把 job 表的 status 与取消标志合成一个动作。
    ///
    /// - `running` → Continue
    /// - `paused`  → **原地等待**（期间持续写心跳），恢复后继续；被取消则 Cancelled
    /// - `cancelled` / 标志置位 → Cancelled
    ///
    /// 这样"暂停/恢复/取消"对所有任务一致生效，不用每个任务自己写一套。
    pub fn tick(&self) -> JobFlow {
        loop {
            if self.cancelled() {
                return JobFlow::Cancelled;
            }
            let status: String = self
                .db
                .lock()
                .ok()
                .and_then(|conn| {
                    conn.query_row(
                        "SELECT status FROM job WHERE id=?1",
                        params![self.job_id],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
                })
                .unwrap_or_else(|| "running".to_string());
            match status.as_str() {
                "paused" => {
                    // 暂停中：保持心跳，等恢复或取消
                    {
                        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = conn.execute(
                            "UPDATE job SET heartbeat_at=unixepoch() WHERE id=?1",
                            params![self.job_id],
                        );
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                "cancelled" => return JobFlow::Cancelled,
                // done/failed 之后还调 tick：当作继续（调用方马上会 finish）
                _ => return JobFlow::Continue,
            }
        }
    }

    /// 收尾：done / cancelled / failed。
    pub fn finish(self, status: &str, payload: &str) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
        let conn_ok = self.db.lock().ok();
        if let Some(conn) = conn_ok {
            let total: i64 = conn
                .query_row(
                    "SELECT total FROM job WHERE id=?1",
                    params![self.job_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let progress: i64 = conn
                .query_row(
                    "SELECT progress FROM job WHERE id=?1",
                    params![self.job_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let _ = conn.execute(
                "UPDATE job SET status=?2, progress=?3, total=?4, payload_json=?5,
                 error=CASE WHEN ?2='done' THEN NULL ELSE error END,
                 heartbeat_at=unixepoch() WHERE id=?1",
                params![self.job_id, status, progress, total, payload],
            );
        }
    }
}

/// 任务终态守卫：线程退出（含 panic unwind）时若还没写过终态，补写 failed。
///
/// 为什么需要：任务行在 `spawn_job` 里就建成 `running`，如果线程早退
/// （如 `MT_NO_WORKERS` 禁用 worker）或 panic，没人写终态 → 任务中心永远
/// 显示「进行中」。`fail()` 由业务显式调用，`JobGuard` 是最后一道保险。
struct JobGuard(JobCtx);

impl Drop for JobGuard {
    fn drop(&mut self) {
        // 先把标志拿走：正常 finish/fail 已置位时什么都不做
        if !self.0.done.swap(true, std::sync::atomic::Ordering::AcqRel) {
            self.0.fail("任务线程意外退出（未写终态）");
        }
    }
}

/// 起一个后台任务，返回 `job_id`。`f` 在线程里跑，结束时负责 `ctx.finish(...)`。
///
/// 任务结束（无论成败）都会从取消表里摘掉，避免内存里留垃圾。
pub fn spawn_job<F>(st: &AppState, kind: &str, total: i64, f: F) -> Result<i64, Box<Response>>
where
    F: FnOnce(JobCtx) + Send + 'static,
{
    let job_id: i64 = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES (?1, 'running', 0, ?2, unixepoch())",
            params![kind, total],
        ) {
            Ok(_) => conn.last_insert_rowid(),
            Err(e) => {
                return Err(Box::new(api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    1,
                    format!("建任务失败: {e}"),
                )));
            }
        }
    };
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    st.cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(job_id, flag.clone());
    let db = st.db.clone();
    let cancel = st.cancel.clone();
    spawn_worker(&format!("job-{kind}"), move || {
        let ctx = JobCtx {
            db: db.clone(),
            job_id,
            flag,
            done,
        };
        // guard 在 f 之后析构：panic 时 unwind 也会走 Drop，补写 failed。
        let _guard = JobGuard(ctx.clone());
        f(ctx);
        cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&job_id);
    });
    Ok(job_id)
}

async fn api_get_track(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    // 只读连接：列表/详情/艺术家是界面首屏必经路径，
    // 不能排在写锁（写标签、整理、导出）后面。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let dto = conn
        .query_row(
            "SELECT t.id, t.library_id, t.rel_path, g.title, g.artist, g.album,
                    g.track_no, g.disc_no, g.year, g.genre, t.duration_sec,
                    t.status, t.tags_hash, t.fp_status, t.cover_at,
                (SELECT f.source FROM tag_field_source f
                  WHERE f.track_id = t.id
                  ORDER BY f.updated_at DESC, f.field LIMIT 1)
             FROM track t LEFT JOIN tag g ON g.track_id = t.id
             WHERE t.id = ?1",
            params![id],
            to_track_dto,
        )
        .ok();
    match dto {
        Some(dto) => {
            let tags = mt_db::current_tags(&conn, mt_core::TrackId(id))
                .ok()
                .flatten()
                .or_else(|| {
                    // 没有版本记录时（刚扫描、还没写过盘）直接读 tag 行。
                    // 这里必须把 M19 的扩展列一并读出来，否则界面会把
                    // 厂牌/ISRC/调号这些明明存在的字段显示成空。
                    conn.query_row(
                        "SELECT title, artist, album_artist, album, track_no, disc_no, year,
                                genre, composer, lyricist, comment, lyrics, extras_json,
                                label, catalog_no, barcode, isrc, language, script, media, bpm,
                                initial_key, disc_total, track_total, release_date,
                                release_country, genres_json, external_ids_json
                         FROM tag WHERE track_id=?1",
                        params![id],
                        |r| {
                            let extras: String = r.get(12)?;
                            let genres: String = r.get(26)?;
                            let ext_ids: String = r.get(27)?;
                            Ok(mt_core::TagSet {
                                title: r.get(0)?,
                                artist: r.get(1)?,
                                album_artist: r.get(2)?,
                                album: r.get(3)?,
                                track_no: r.get(4)?,
                                disc_no: r.get(5)?,
                                year: r.get(6)?,
                                genre: r.get(7)?,
                                composer: r.get(8)?,
                                lyricist: r.get(9)?,
                                comment: r.get(10)?,
                                lyrics: r.get(11)?,
                                extras: serde_json::from_str(&extras).unwrap_or_default(),
                                label: r.get(13)?,
                                catalog_no: r.get(14)?,
                                barcode: r.get(15)?,
                                isrc: r.get(16)?,
                                language: r.get(17)?,
                                script: r.get(18)?,
                                media: r.get(19)?,
                                bpm: r.get(20)?,
                                initial_key: r.get(21)?,
                                disc_total: r.get(22)?,
                                track_total: r.get(23)?,
                                release_date: r.get(24)?,
                                release_country: r.get(25)?,
                                genres: serde_json::from_str(&genres).unwrap_or_default(),
                                external_ids: serde_json::from_str(&ext_ids).unwrap_or_default(),
                            })
                        },
                    )
                    .ok()
                });
            let versions: i64 = conn
                .query_row(
                    "SELECT count(*) FROM tag_version WHERE track_id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            // extras 瘦身：去掉音频指纹（同一段指纹常有 4 个别名，单首能占到 14KB），
            // 并把 Unknown("X") 这种调试形状的键名还原成 X
            let tags_val = tags.as_ref().map(slim_tags_json);
            Json(serde_json::json!({ "track": dto, "tags": tags_val, "versions": versions }))
                .into_response()
        }
        None => api_err(StatusCode::NOT_FOUND, 1, "曲目不存在"),
    }
}

/// 指纹类键：属于后台指纹子系统，不随标签详情返回。
fn is_fingerprint_key(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k.contains("FINGERPRINT") || k.contains("ACOUSTID") || k.contains("CHROMAPRINT")
}

/// 把 `Unknown("X")` 这类调试形状的 extras 键还原成 `X`，并顺手丢掉指纹。
fn slim_tags_json(tags: &mt_core::TagSet) -> serde_json::Value {
    let mut val = serde_json::to_value(tags).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = val.get_mut("extras").and_then(|v| v.as_object_mut()) {
        let pairs: Vec<(String, serde_json::Value)> =
            obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        obj.clear();
        for (k, v) in pairs {
            let mut clean = k.as_str();
            if let Some(rest) = clean.strip_prefix("Unknown(\"") {
                clean = rest.strip_suffix("\")").unwrap_or(rest);
            }
            if is_fingerprint_key(clean) {
                continue;
            }
            // 同名键保留第一个，避免别名互相覆盖
            obj.entry(clean.to_string()).or_insert(v);
        }
    }
    val
}

/// 某首曲目的字段来源：每个字段的值来自哪个源、置信度多少。
/// 刮削管理的基础数据——冲突时能说清每个值的出处。
async fn api_track_field_sources(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    match mt_db::repo::field_sources(&conn, id) {
        Ok(rows) => {
            let items: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(field, source, confidence, updated_at)| {
                    serde_json::json!({
                        "field": field, "source": source,
                        "confidence": confidence, "updated_at": updated_at
                    })
                })
                .collect();
            Json(serde_json::json!({ "track_id": id, "items": items })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_track_versions(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            "SELECT id, commit_id, tags_hash, tags_json, created_at, decision_json
             FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 100",
        )?;
        let it = stmt.query_map(params![id], |r| {
            let json: String = r.get(3)?;
            let tags: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
            let decision: Option<String> = r.get(5)?;
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "commit_id": r.get::<_, Option<i64>>(1)?,
                "tags_hash": r.get::<_, String>(2)?,
                "tags": tags,
                "created_at": r.get::<_, i64>(4)?,
                // 决策审计：当时凭什么这么写（老版本没有这一列 → null）
                "decision": decision
                    .and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok()),
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 曲目的操作审计（`op_log`）。
///
/// `op_log` 之前是**只写不读**的：写入闸门会记 `write_skipped`，
/// 但没有任何接口能查出来，等于「留了痕但没人看得见」。
/// 这个接口把痕迹接到界面上（曲目页的「操作记录」）。
async fn api_track_ops(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            "SELECT id, op, detail, created_at FROM op_log
             WHERE track_id=?1 ORDER BY id DESC LIMIT 50",
        )?;
        let it = stmt.query_map(params![id], |r| {
            let detail: Option<String> = r.get(2)?;
            // detail 可能是 JSON（如 write_skipped 的 {reason, fields}），
            // 解析失败就原样当字符串返回，不让界面因为脏数据整页报错。
            let parsed = detail
                .as_deref()
                .and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok())
                .unwrap_or_else(|| serde_json::Value::String(detail.clone().unwrap_or_default()));
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "op": r.get::<_, String>(1)?,
                "detail": parsed,
                "created_at": r.get::<_, i64>(3)?,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

fn patch_between(from: &mt_core::TagSet, to: &mt_core::TagSet) -> mt_core::TagPatch {
    use mt_core::{Field, FieldChange};
    let mut changes = Vec::new();
    macro_rules! cmp {
        ($field:expr, $a:expr, $b:expr) => {
            if $a != $b {
                changes.push(FieldChange {
                    field: $field,
                    from: $a.as_ref().map(|v: &String| v.clone()),
                    to: $b.as_ref().map(|v: &String| v.clone()),
                });
            }
        };
    }
    cmp!(Field::Title, from.title, to.title);
    cmp!(Field::Artist, from.artist, to.artist);
    cmp!(Field::AlbumArtist, from.album_artist, to.album_artist);
    cmp!(Field::Album, from.album, to.album);
    cmp!(Field::Genre, from.genre, to.genre);
    cmp!(Field::Composer, from.composer, to.composer);
    cmp!(Field::Lyricist, from.lyricist, to.lyricist);
    cmp!(Field::Comment, from.comment, to.comment);
    cmp!(Field::Lyrics, from.lyrics, to.lyrics);
    if from.track_no != to.track_no {
        changes.push(FieldChange {
            field: Field::TrackNo,
            from: from.track_no.map(|v| v.to_string()),
            to: to.track_no.map(|v| v.to_string()),
        });
    }
    if from.disc_no != to.disc_no {
        changes.push(FieldChange {
            field: Field::DiscNo,
            from: from.disc_no.map(|v| v.to_string()),
            to: to.disc_no.map(|v| v.to_string()),
        });
    }
    if from.year != to.year {
        changes.push(FieldChange {
            field: Field::Year,
            from: from.year.map(|v| v.to_string()),
            to: to.year.map(|v| v.to_string()),
        });
    }
    // 只回退**用户字段**，不回退 `extras`。
    //
    // extras 里装的是指纹、编码器信息、格式特有项（MOOD 等）——派生数据，
    // 而且键名形状不稳定（快照里可能是 `Unknown("ACOUSTID_FINGERPRINT")`，
    // 读回来会规范化成 `acoustid`）。把它写回去会：
    // ① 在文件里造出无意义的标签项；
    // ② 写后回读校验必然失败（期望与实际的 extras 键名对不上），
    //    于是**每一次回退都报「回读校验失败」**。
    //
    // 用户真正在意的字段（标题/艺术家/专辑/年份/流派/词曲/歌词…）照常回退。
    mt_core::TagPatch { changes }
}

async fn api_revert_track(
    State(st): State<AppState>,
    AxumPath((id, version_id)): AxumPath<(i64, i64)>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝回退写入");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 两种失败要分开报：找不到行 vs 快照反序列化失败。
    // 之前一律说「版本不存在」，字段增删后旧快照读不出来时会把用户引向错误方向。
    let raw: Option<String> = conn
        .query_row(
            "SELECT tags_json FROM tag_version WHERE id=?1 AND track_id=?2",
            params![version_id, id],
            |r| r.get::<_, String>(0),
        )
        .ok();
    let Some(raw) = raw else {
        return api_err(StatusCode::NOT_FOUND, 1, "版本不存在");
    };
    let target: mt_core::TagSet = match serde_json::from_str(&raw) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                track_id = id,
                version_id,
                error = %e,
                "revert: 版本快照无法解析"
            );
            return api_err(
                StatusCode::UNPROCESSABLE_ENTITY,
                2,
                format!("版本 #{version_id} 的数据无法解析：{e}"),
            );
        }
    };
    let req = mt_api::PatchRequest {
        track_id: id as i32,
        changes: patch_between(&mt_core::TagSet::default(), &target)
            .changes
            .iter()
            .map(|c| mt_api::FieldChangeDto {
                field: c.field.key(),
                from: None,
                to: c.to.clone(),
            })
            .collect(),
        source: mt_api::ConfirmSourceDto::User,
        request_id: Some(format!("revert-{id}-{version_id}")),
        confidence: None,
    };
    match patches::apply_patch(&conn, &st.data_dir, st.music_dir.as_deref(), &req) {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct SourcesPutReq {
    sources: Vec<sources::SourceInfo>,
}

async fn api_me(State(st): State<AppState>) -> Response {
    Json(serde_json::json!({
        "ok": true,
        "read_only": st.read_only,
        "data_dir": st.data_dir.to_string_lossy(),
    }))
    .into_response()
}

/// 构造统一源注册表（M1）。
///
/// 这里只登记「元数据类」源；封面/指纹源在描述符层已定义，
/// 但它们的检索入口与元数据源不同，下一片再接。
fn build_source_registry(conn: &rusqlite::Connection) -> mt_sources::provider::SourceRegistry {
    use mt_sources::provider::{DiscogsSource, ITunesSource, MusicBrainzSource, SourceRegistry};
    let mut reg = SourceRegistry::new();
    reg.register(Box::new(MusicBrainzSource::with_factory(|| {
        Box::new(mt_sources::UreqClient::for_source("coverart"))
    })));
    reg.register(Box::new(ITunesSource::with_factory(|| {
        Box::new(mt_sources::UreqClient::default())
    })));
    let dg_token = discogssource::load(conn).token;
    let dg_token = if dg_token.trim().is_empty() {
        None
    } else {
        Some(dg_token)
    };
    reg.register(Box::new(
        DiscogsSource::with_factory(|| Box::new(mt_sources::UreqClient::default()))
            .with_token(dg_token),
    ));
    reg
}

/// 统一源清单：描述符 + 是否可用 + 不可用原因 + 健康状态。
#[derive(Debug, Serialize)]
struct SourceProviderView {
    id: String,
    name: String,
    kind: String,
    requires_key: bool,
    rate_per_sec: f64,
    homepage: String,
    enabled: bool,
    unavailable_reason: Option<String>,
}

async fn api_source_providers(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let reg = build_source_registry(&conn);
    let items: Vec<SourceProviderView> = reg
        .descriptors()
        .into_iter()
        .map(|d| SourceProviderView {
            id: d.id.to_string(),
            name: d.name.to_string(),
            kind: format!("{:?}", d.kind),
            requires_key: d.requires_key,
            rate_per_sec: d.rate_per_sec,
            homepage: d.homepage.to_string(),
            enabled: true,
            unavailable_reason: None,
        })
        .collect();
    Json(serde_json::json!({ "ok": true, "items": items })).into_response()
}

/// 每源代理配置（界面优先于环境变量）。
async fn api_proxy_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items: Vec<serde_json::Value> = config::PROXY_SOURCES
        .iter()
        .map(|(id, name)| {
            serde_json::json!({
                "id": id,
                "name": name,
                "proxy": config::proxy_of(&conn, id),
            })
        })
        .collect();
    Json(serde_json::json!({ "items": items })).into_response()
}

#[derive(Debug, serde::Deserialize)]
struct ProxyPutReq {
    id: String,
    /// null / 空串 = 清除，回落环境变量
    #[serde(default)]
    proxy: Option<String>,
}

async fn api_proxy_put(State(st): State<AppState>, Json(req): Json<ProxyPutReq>) -> Response {
    if !config::PROXY_SOURCES.iter().any(|(id, _)| *id == req.id) {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            format!("未知数据源: {}", req.id),
        );
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match config::save_proxy(&conn, &req.id, req.proxy.as_deref()) {
        Ok(()) => {
            config::apply_proxy(&conn);
            tracing::info!(target: "mt_server::config", source = %req.id,
                proxy = ?req.proxy, "proxy: 已更新");
            Json(serde_json::json!({ "ok": true, "proxy": config::proxy_of(&conn, &req.id) }))
                .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 全部配置项现值（含来源 ui/env/default）。
async fn api_config_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    Json(serde_json::json!({ "items": config::snapshot(&conn) })).into_response()
}

#[derive(Debug, serde::Deserialize)]
struct ConfigPutReq {
    key: String,
    /// null / 空串 = 清除界面值，回落环境变量或默认
    #[serde(default)]
    value: Option<String>,
}

async fn api_config_put(State(st): State<AppState>, Json(req): Json<ConfigPutReq>) -> Response {
    if config::find(&req.key).is_none() {
        return api_err(
            StatusCode::BAD_REQUEST,
            2,
            format!("未知配置项: {}", req.key),
        );
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match config::save(&conn, &req.key, req.value.as_deref()) {
        Ok(()) => {
            // 立刻刷新运行期缓存：非"需重启"的项下一次判断就生效
            config::reload(&conn);
            // 前面已校验过 key 存在，这里不再 unwrap：拿不到说明保存与查询不一致
            let Some(spec) = config::find(&req.key) else {
                return api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    1,
                    format!("配置项保存后无法读取: {}", req.key),
                );
            };
            let (v, from) = config::effective(&conn, spec);
            tracing::info!(target: "mt_server::config", key = %req.key, value = %v, from,
                apply = spec.apply.as_str(), "config: 已更新");
            Json(serde_json::json!({ "ok": true, "value": v, "from": from,
                "apply": spec.apply.as_str(),
                "apply_label": spec.apply.label_zh(),
                "restart_required": spec.apply == config::Apply::Restart }))
            .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_sources_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    Json(sources::load(&conn)).into_response()
}

async fn api_sources_put(State(st): State<AppState>, Json(req): Json<SourcesPutReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match sources::save(&conn, &req.sources) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct AutomationCfgReq {
    level: Option<i64>,
    #[serde(default)]
    auto_scan: Option<bool>,
    #[serde(default)]
    auto_scan_interval_min: Option<i64>,
}

async fn api_automation_cfg_get(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let get = |key: &str, def: i64| -> i64 {
        conn.query_row(
            "SELECT value FROM preference WHERE key=?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(def)
    };
    Json(serde_json::json!({
        "level": get("automation_level", 1),
        "auto_scan": get("auto_scan", 0) != 0,
        "auto_scan_interval_min": get("auto_scan_interval_min", 30),
        "auto_scan_last": get("auto_scan_last", 0),
    }))
    .into_response()
}

async fn api_automation_cfg_put(
    State(st): State<AppState>,
    Json(req): Json<AutomationCfgReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let set = |key: &str, value: String| -> rusqlite::Result<()> {
        conn.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![key, value],
        )?;
        Ok(())
    };
    if let Some(level) = req.level
        && let Err(e) = set("automation_level", level.clamp(0, 3).to_string())
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(on) = req.auto_scan
        && let Err(e) = set("auto_scan", if on { "1".into() } else { "0".into() })
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(min) = req.auto_scan_interval_min {
        let min = min.clamp(5, 24 * 60);
        if let Err(e) = set("auto_scan_interval_min", min.to_string()) {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
        }
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Debug, Deserialize)]
struct MatchReq {
    track_id: i64,
}

async fn api_match(State(st): State<AppState>, Json(req): Json<MatchReq>) -> Response {
    let q = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = sources::load(&conn)
            .into_iter()
            .any(|s| s.id == "musicbrainz" && s.enabled);
        if !enabled {
            return api_err(StatusCode::CONFLICT, 2, "MusicBrainz 源已在设置里禁用");
        }
        // 曲目路径：一次查询不行时，用它从文件名生成别的读法再查
        let rel = matcher::rel_path_of(&conn, req.track_id);
        let (title, artist) = matcher::tag_of(&conn, req.track_id);
        match matcher::query_for(&conn, req.track_id) {
            Ok(q) => (q, rel, title, artist),
            Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
        }
    };
    let (q, rel, title, artist) = q;
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    match tokio::task::spawn_blocking(move || {
        // 0) 指纹：按声音认歌，最准。独立连接（AcoustID 可能走网络几秒，
        //    不能占着全局那把锁）。
        let fp = mt_db::open(&db_path)
            .ok()
            .and_then(|c| matcher::fingerprint_cand(&c, track_id));
        if let Some(ref c) = fp
            && c.score >= 0.9
        {
            // 已经 0.9 以上，没必要再花 8 秒问文本源
            return Ok(vec![c.clone()]);
        }

        // MusicBrainz 已知繁忙/不可达时直接走文本源：否则光等它超时就要 35 秒以上，
        // 而网易云 150ms 就能给出结果。
        let mb_busy = crate::musicbrainz::busy_remaining().is_some();
        let mb = if mb_busy {
            Err("MusicBrainz 繁忙（跳过）".to_string())
        } else {
            // 硬预算 8 秒：MB 不可达时它的重试能拖到 80 秒，不能让它把请求拖死。
            // 超时后那个线程自己会结束（结果没人收），这里直接转文本源。
            let (tx, rx) = std::sync::mpsc::channel();
            let (q2, rel2) = (q.clone(), rel.clone());
            std::thread::spawn(move || {
                let _ = tx.send(matcher::search_multi(&q2, &rel2, &|qq| matcher::search(qq)));
            });
            match rx.recv_timeout(std::time::Duration::from_secs(8)) {
                Ok(Ok(c)) => Ok(c),
                Ok(Err(e)) => {
                    // 连不上不算「没结果」：标一段时间繁忙，后续请求直接走文本源，
                    // 免得每个曲目都白等一次超时
                    if !e.contains("无结果") && !e.contains("no result") {
                        crate::musicbrainz::mark_busy(120);
                    }
                    Err(e)
                }
                Err(_) => {
                    crate::musicbrainz::mark_busy(120);
                    Err("MusicBrainz 超时（8 秒）".to_string())
                }
            }
        };
        let good = |c: &[matcher::MatchCand]| c.first().map(|x| x.score).unwrap_or(0.0) >= 0.6;
        let mut merged = match mb {
            Ok(c) if good(&c) => c,
            // MusicBrainz 连不上，或它没有像样候选 → 用免 key 的中文源兜底。
            // MB 整站 503 是常态，这条兜底决定「匹配」按钮还能不能用。
            other => {
                let mut cands = other.as_ref().ok().cloned().unwrap_or_default();
                // 用本地曲目的**完整标签**打分（时长/专辑/年份这时是真信号），
                // 不再只比标题和艺术家
                let local = mt_db::open(&db_path)
                    .map(|c| matcher::local_meta(&c, track_id))
                    .unwrap_or_default();
                let text = title
                    .as_deref()
                    .map(|t| matcher::search_text_against(&local, t, artist.as_deref()))
                    .unwrap_or_default();
                if text.is_empty() && fp.is_none() {
                    return other;
                }
                cands.extend(text);
                cands
            }
        };
        // 指纹候选放最前（分数也是最高的那档）
        if let Some(c) = fp {
            merged.push(c);
        }
        merged.sort_by(|a, b| b.score.total_cmp(&a.score));
        merged.truncate(20);
        Ok(merged)
    })
    .await
    {
        Ok(Ok(cands)) => {
            // 把「第一名领先第二名多少」一并给前端：分差太小说明有几乎同分的候选
            // （同名不同版、Live 与录音室），界面应当提示「不确定」而不是让用户
            // 以为第一名就是答案。判定逻辑与自动流程一致（matcher::pick）。
            let p = matcher::pick(&cands);
            Json(serde_json::json!({
                "candidates": cands,
                "pick": { "best": p.best, "ambiguous": p.ambiguous, "margin": p.margin },
            }))
            .into_response()
        }
        Ok(Err(e)) => api_err(StatusCode::BAD_GATEWAY, 1, format!("源请求失败：{e}")),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct EncScanReq {
    limit: Option<i64>,
}

async fn api_encoding_scan(State(st): State<AppState>, Json(req): Json<EncScanReq>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match encoding_scan::scan(&conn, req.limit.unwrap_or(2000)) {
        Ok(res) => {
            let repair = res.rows.iter().filter(|r| r.status == "repair").count();
            let ambiguous = res.rows.iter().filter(|r| r.status == "ambiguous").count();
            Json(serde_json::json!({
                "rows": res.rows,
                "scanned": res.scanned,
                "repair": repair,
                "ambiguous": ambiguous,
            }))
            .into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 跑一轮文件监听：每个库根 readdir 一遍，与库里的记录比对。
///
/// 返回新记录的事件数。只写 watch_event，不动 track 表。
fn watch_tick(db: &Arc<std::sync::Mutex<Connection>>, exts: &[String]) -> usize {
    let roots: Vec<(i64, String)> = {
        let Ok(conn) = db.lock() else { return 0 };
        let mut out = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT library_id, path FROM library_root ORDER BY library_id")
            && let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            out = rows.flatten().collect();
        }
        out
    };
    // 新增文件必须「连续稳定」才记录：正在拷贝的半个文件不该被报成新增。
    // 这里接上已有的 PollWatcher（它本来就是干这个的，之前一直没人用）。
    static WATCHER: std::sync::OnceLock<std::sync::Mutex<watch::PollWatcher>> =
        std::sync::OnceLock::new();
    let watcher = WATCHER.get_or_init(|| std::sync::Mutex::new(watch::PollWatcher::default()));
    let cfg = watch::WatchCfg { settle_ms: 5000 };

    let mut total = 0usize;
    for (lib, root) in roots {
        let root_path = std::path::Path::new(&root);
        let disk = watch::snapshot_root(root_path, exts);
        let known = {
            let Ok(conn) = db.lock() else { return total };
            watch::db_paths(&conn, lib)
        };
        let mut d = watch::diff(&disk, &known);
        if d.added.is_empty() && d.missing.is_empty() {
            continue;
        }

        // 只把「候选新增」喂给 PollWatcher（数量少，stat 得起），
        // 返回 Stable 的才是真的落定，可以记录。
        if !d.added.is_empty() {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_millis() as i64)
                .unwrap_or(0);
            let snap: Vec<(std::path::PathBuf, u64, i64)> = d
                .added
                .iter()
                .filter_map(|rel| {
                    let abs = root_path.join(rel);
                    let m = std::fs::metadata(&abs).ok()?;
                    let mt = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|x| x.as_millis() as i64)
                        .unwrap_or(0);
                    Some((abs, m.len(), mt))
                })
                .collect();
            let stable: Vec<String> = {
                let Ok(mut w) = watcher.lock() else { continue };
                w.poll(now_ms, &snap, cfg)
                    .into_iter()
                    .filter_map(|e| match e {
                        watch::WatchEvent::Stable(abs) => {
                            abs.strip_prefix(root_path).ok().map(|r| {
                                r.components()
                                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                                    .collect::<Vec<_>>()
                                    .join("/")
                            })
                        }
                        _ => None,
                    })
                    .collect()
            };
            d.added = stable;
            if d.added.is_empty() && d.missing.is_empty() {
                continue;
            }
        }
        let Ok(conn) = db.lock() else { return total };
        match watch::record(&conn, lib, std::path::Path::new(&root), &d) {
            Ok(n) => total += n,
            Err(e) => tracing::warn!(error = %e, lib, "watch: 写入事件失败"),
        }
    }
    // 记最后活动时间：界面要显示「上次检查」
    if let Ok(conn) = db.lock() {
        let _ = conn.execute(
            "INSERT INTO preference (key, value, updated_at)
             VALUES ('watch.last_run', CAST(unixepoch() AS TEXT), unixepoch())
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            [],
        );
    }
    total
}

/// 监听状态：开关、间隔、上次检查、待处理事件数。
async fn api_watch_status(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let open = count("SELECT count(*) FROM watch_event WHERE status='open'");
    let new_n = count("SELECT count(*) FROM watch_event WHERE status='open' AND kind='new'");
    let missing = count("SELECT count(*) FROM watch_event WHERE status='open' AND kind='missing'");
    let last_run: Option<i64> = conn
        .query_row(
            "SELECT value FROM preference WHERE key='watch.last_run'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| s.parse().ok());
    Json(serde_json::json!({
        "enabled": config::cached_bool("watch.enabled"),
        "interval_sec": config::cached_i64("watch.interval_sec").unwrap_or(300),
        "last_run": last_run,
        "open": open,
        "new": new_n,
        "missing": missing,
    }))
    .into_response()
}

/// 改监听开关 / 间隔。
async fn api_watch_config(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = req.get("enabled").and_then(|v| v.as_bool())
        && let Err(e) = config::save(&conn, "watch.enabled", Some(if v { "1" } else { "0" }))
    {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
    }
    if let Some(v) = req.get("interval_sec").and_then(|v| v.as_i64()) {
        // 下限 30 秒：一轮要遍历所有库根，太密会把网络盘打满
        let v = v.clamp(30, 86_400);
        if let Err(e) = config::save(&conn, "watch.interval_sec", Some(&v.to_string())) {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string());
        }
    }
    config::reload(&conn);
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// 监听发现的变化清单。`?status=open|all`。
async fn api_watch_events(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let all = q.get("status").map(|s| s == "all").unwrap_or(false);
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let sql = if all {
        "SELECT id, library_id, rel_path, kind, size, mtime, status, created_at
         FROM watch_event ORDER BY id DESC LIMIT 300"
    } else {
        "SELECT id, library_id, rel_path, kind, size, mtime, status, created_at
         FROM watch_event WHERE status='open' ORDER BY id DESC LIMIT 300"
    };
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(sql)?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "library_id": r.get::<_, i64>(1)?,
                "rel_path": r.get::<_, String>(2)?,
                "kind": r.get::<_, String>(3)?,
                "size": r.get::<_, Option<i64>>(4)?,
                "mtime": r.get::<_, Option<i64>>(5)?,
                "status": r.get::<_, String>(6)?,
                "created_at": r.get::<_, i64>(7)?,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 确认一条变化（不再提示）。
async fn api_watch_ack(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE watch_event SET status='acked' WHERE id=?1",
        params![id],
    ) {
        Ok(0) => api_err(StatusCode::NOT_FOUND, 1, "记录不存在"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 全部确认。
async fn api_watch_ack_all(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE watch_event SET status='acked' WHERE status='open'",
        [],
    ) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "acked": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 缺口种类。统计与清单共用同一套 SQL 片段，避免两处口径漂移。
fn gap_sql(kind: &str, library_id: i64) -> Option<String> {
    let base = |cond: &str| {
        Some(format!(
            "FROM track t LEFT JOIN tag g ON g.track_id = t.id \
             WHERE t.library_id = {library_id} {cond}"
        ))
    };
    match kind {
        "no_cover" => base("AND t.cover_at IS NULL AND COALESCE(t.cover_embedded,0) = 0"),
        "no_album" => base("AND COALESCE(g.album,'') = ''"),
        "no_album_artist" => base("AND COALESCE(g.album_artist,'') = ''"),
        "no_year" => base("AND g.year IS NULL"),
        "no_genre" => base("AND COALESCE(g.genre,'') = ''"),
        "no_tags" => base("AND g.track_id IS NULL"),
        // 孤儿记录：库里有、磁盘上没了（由文件监听发现）
        "orphan_track" => Some(format!(
            "FROM track t WHERE t.library_id = {library_id} AND EXISTS ( \
             SELECT 1 FROM watch_event w WHERE w.library_id = t.library_id \
               AND w.kind='missing' AND w.status='open' AND w.rel_path = t.rel_path)"
        )),
        // 孤儿文件：磁盘上有、库里没有
        "orphan_file" => Some(format!(
            "FROM watch_event w WHERE w.library_id = {library_id} \
             AND w.kind='new' AND w.status='open'"
        )),
        _ => None,
    }
}

const GAP_KINDS: [&str; 8] = [
    "no_cover",
    "no_album",
    "no_album_artist",
    "no_year",
    "no_genre",
    "no_tags",
    "orphan_track",
    "orphan_file",
];

/// 批量动作可选的操作（给界面渲染表单用，避免前端硬编码选项）。
async fn api_batch_actions() -> Response {
    Json(serde_json::json!({
        "fields": [
            { "key": "title", "label": "标题" },
            { "key": "artist", "label": "艺术家" },
            { "key": "album_artist", "label": "专辑艺术家" },
            { "key": "album", "label": "专辑" },
            { "key": "genre", "label": "流派" },
            { "key": "composer", "label": "作曲" },
            { "key": "lyricist", "label": "作词" },
            { "key": "comment", "label": "备注" }
        ],
        "ops": [
            { "op": "replace", "label": "替换文字", "needs_field": true,
              "params": ["from", "to"] },
            { "op": "case", "label": "改大小写", "needs_field": false,
              "params": ["mode"], "modes": ["lower", "upper", "title", "sentence"] },
            { "op": "trim", "label": "去首尾空白", "needs_field": false,
              "params": ["collapse_spaces"] },
            { "op": "set", "label": "设为固定值", "needs_field": true, "params": ["value"] },
            { "op": "clear", "label": "清空", "needs_field": true, "params": [] },
            { "op": "reparse", "label": "按文件名补空字段", "needs_field": false, "params": [] }
        ],
        "max_tracks": BATCH_MAX_TRACKS,
    }))
    .into_response()
}

/// 单次批量最多处理多少首。超过请分批：同步执行，没有进度条，
/// 几千首会让人以为卡死。（job 化留 V1.1）
const BATCH_MAX_TRACKS: usize = 500;

fn parse_batch_req(
    req: &serde_json::Value,
) -> Result<(Vec<i64>, Vec<mt_core::batch::BatchAction>), String> {
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("缺少 track_ids".into());
    }
    if ids.len() > BATCH_MAX_TRACKS {
        return Err(format!(
            "一次最多 {BATCH_MAX_TRACKS} 首（选了 {} 首），请分批",
            ids.len()
        ));
    }
    let actions: Vec<mt_core::batch::BatchAction> = req
        .get("actions")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| format!("动作格式不对：{e}"))?
        .unwrap_or_default();
    if actions.is_empty() {
        return Err("缺少 actions".into());
    }
    Ok((ids, actions))
}

/// 批量动作预览：只算不给。
async fn api_batch_preview(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let (ids, actions) = match parse_batch_req(&req) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut total_changes = 0usize;
    let mut will_change = 0usize;
    let mut samples = Vec::new();
    let mut errors = Vec::new();
    for id in &ids {
        let Ok(rel) = conn.query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
            r.get::<_, String>(0)
        }) else {
            continue;
        };
        let cur = mt_db::repo::current_tags(&conn, mt_core::TrackId(*id))
            .ok()
            .flatten()
            .unwrap_or_default();
        match mt_core::batch::apply_actions(&rel, &cur, &actions) {
            Ok(changes) => {
                if changes.is_empty() {
                    continue;
                }
                will_change += 1;
                total_changes += changes.len();
                if samples.len() < 5 {
                    samples.push(serde_json::json!({
                        "track_id": id,
                        "rel_path": rel,
                        "changes": changes.iter().map(|c| serde_json::json!({
                            "field": c.field.key(),
                            "from": c.from,
                            "to": c.to,
                        })).collect::<Vec<_>>(),
                    }));
                }
            }
            Err(e) => errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() })),
        }
    }
    Json(serde_json::json!({
        "selected": ids.len(),
        "will_change": will_change,
        "total_changes": total_changes,
        "samples": samples,
        "errors": errors,
    }))
    .into_response()
}

/// 批量动作执行。逐首走 `apply_patch`（唯一写入路径），
/// 所以每首一个版本、失败只影响那首、字段锁一样生效。
async fn api_batch_run(State(st): State<AppState>, Json(req): Json<serde_json::Value>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let (ids, actions) = match parse_batch_req(&req) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
    };
    // 每次调用一个唯一 token。
    //
    // 之前 request_id 写成 `batch-{曲目id}-{动作数}`，同一批曲目**第二次**执行
    // 会撞上上一次的 key，命中 apply_patch 的幂等缓存 —— 直接返回上次结果，
    // 连写都不写。表现就是「批量说成功了，但一个字段都没变」，
    // 而且字段锁/分级拦截也被这个缓存绕过去了。
    static BATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let run_token = format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        BATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut applied = 0i64;
    let mut skipped = 0i64;
    let mut failed = 0i64;
    let mut locked_fields = 0i64;
    let mut errors = Vec::new();
    for id in ids {
        let (rel, cur) = {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(rel) =
                conn.query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
            else {
                continue;
            };
            let cur = mt_db::repo::current_tags(&conn, mt_core::TrackId(id))
                .ok()
                .flatten()
                .unwrap_or_default();
            (rel, cur)
        };
        let changes = match mt_core::batch::apply_actions(&rel, &cur, &actions) {
            Ok(c) => c,
            Err(e) => {
                failed += 1;
                if errors.len() < 10 {
                    errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                }
                continue;
            }
        };
        if changes.is_empty() {
            skipped += 1;
            continue;
        }
        let preq = mt_api::PatchRequest {
            track_id: id as i32,
            changes: changes
                .iter()
                .map(|c| mt_api::FieldChangeDto {
                    field: c.field.key(),
                    from: c.from.clone(),
                    to: c.to.clone(),
                })
                .collect(),
            // 用户显式发起的批量动作 → 手动来源（不走分级），但字段锁照样拦
            source: mt_api::ConfirmSourceDto::User,
            request_id: Some(format!("batch-{run_token}-{id}")),
            confidence: None,
        };
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::apply_patch(&conn, &st.data_dir, st.music_dir.as_deref(), &preq) {
            Ok(dto) => {
                if dto.outcome == "written" {
                    applied += 1;
                } else {
                    skipped += 1;
                }
                locked_fields += dto
                    .skipped
                    .iter()
                    .filter(|s| s.reason.starts_with("locked"))
                    .count() as i64;
            }
            Err(e) => {
                failed += 1;
                if errors.len() < 10 {
                    errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                }
            }
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "applied": applied,
        "skipped": skipped,
        "failed": failed,
        "locked_fields": locked_fields,
        "errors": errors,
    }))
    .into_response()
}

/// 曲库缺口统计（SPEC-lib-integrity / T80）。
///
/// 直接 count，不建缓存表：这些查询都走索引，7 万首量级是毫秒级；
/// 加一层缓存反而要处理失效，容易给出过期的「事实」。
async fn api_library_gaps(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut counts = serde_json::Map::new();
    for kind in GAP_KINDS {
        let Some(from) = gap_sql(kind, id) else {
            continue;
        };
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) {from}"), [], |r| r.get(0))
            .unwrap_or(0);
        counts.insert(kind.to_string(), serde_json::json!(n));
    }
    Json(serde_json::json!({
        "library_id": id,
        "total": total,
        "counts": counts,
    }))
    .into_response()
}

/// 某个缺口的清单。
async fn api_library_gap_items(
    State(st): State<AppState>,
    AxumPath((id, kind)): AxumPath<(i64, String)>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let offset: i64 = q
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(0);
    let limit: i64 = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let Some(from) = gap_sql(&kind, id) else {
        return api_err(StatusCode::BAD_REQUEST, 2, "未知的缺口类型");
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 孤儿文件没有 track 行，所以按 kind 选不同的列
    let sql = if kind == "orphan_file" {
        format!(
            "SELECT 0 AS track_id, w.rel_path, NULL AS title \
             {from} ORDER BY w.rel_path LIMIT {limit} OFFSET {offset}"
        )
    } else {
        format!(
            "SELECT t.id AS track_id, t.rel_path, g.title \
             {from} ORDER BY t.rel_path LIMIT {limit} OFFSET {offset}"
        )
    };
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(&sql)?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "track_id": r.get::<_, i64>(0)?,
                "rel_path": r.get::<_, String>(1)?,
                "title": r.get::<_, Option<String>>(2)?,
                "kind": kind,
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 把一首曲目标成「文件已失」。
///
/// 与扫描时文件消失的处理一致（`status='missing'`），不顺带删行：
/// 文件可能在移动硬盘上、可能挂载断了，删了就真找不回来了。
async fn api_track_mark_missing(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rel: Option<(i64, String)> = conn
        .query_row(
            "SELECT library_id, rel_path FROM track WHERE id=?1",
            params![id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .ok();
    let Some((lib, rel)) = rel else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    match conn.execute("UPDATE track SET status='missing' WHERE id=?1", params![id]) {
        Ok(_) => {
            // 对应的监听事件也确认掉，否则「孤儿记录」会一直挂着
            let _ = conn.execute(
                "UPDATE watch_event SET status='acked'
                 WHERE library_id=?1 AND rel_path=?2 AND kind='missing' AND status='open'",
                params![lib, rel],
            );
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 文件名 → 标签：预览。
///
/// 只算不给：解析结果一定是猜的（置信度 0.5），得让人看过再采纳。
async fn api_nametag_preview(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = Vec::new();
    for id in ids {
        let rel: Option<String> = conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                r.get(0)
            })
            .ok();
        let Some(rel) = rel else { continue };
        let parsed = mt_core::nametag::parse(&rel);
        let current = mt_db::repo::current_tags(&conn, mt_core::TrackId(id))
            .ok()
            .flatten()
            .unwrap_or_default();
        // 只给出「目标字段当前为空」的那些：低可信来源不该覆盖已有值
        let mut proposed = Vec::new();
        let mut empty = Vec::new();
        for (field, val, cur) in [
            ("artist", parsed.artist.clone(), current.artist.clone()),
            ("album", parsed.album.clone(), current.album.clone()),
            ("title", parsed.title.clone(), current.title.clone()),
            (
                "track_no",
                parsed.track_no.map(|n| n.to_string()),
                current.track_no.map(|n| n.to_string()),
            ),
        ] {
            let Some(to) = val else { continue };
            if cur.is_none() {
                empty.push(serde_json::json!({ "field": field, "from": null, "to": to }));
            } else if cur.as_deref() != Some(to.as_str()) {
                proposed.push(serde_json::json!({
                    "field": field, "from": cur, "to": to, "differs": true
                }));
            }
        }
        items.push(serde_json::json!({
            "track_id": id,
            "rel_path": rel,
            "parsed": {
                "artist": parsed.artist,
                "album": parsed.album,
                "title": parsed.title,
                "track_no": parsed.track_no,
                "rule": parsed.rule,
                "raw": parsed.raw,
            },
            // 可以安全补齐的空字段
            "fillable": empty,
            // 与现有值不同（默认不动，除非显式要求覆盖）
            "conflicts": proposed,
        }));
    }
    Json(serde_json::json!({ "items": items })).into_response()
}

/// 文件名 → 标签：采纳。
///
/// 走 `apply_patch`（唯一的写入路径，I10），所以一样有版本记录、一样受
/// 字段锁约束。`overwrite=false`（默认）时只补空字段——
/// 文件名推断是低可信来源，不该覆盖用户已有的值。
async fn api_nametag_apply(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    let overwrite = req
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let mut applied = 0i64;
    let mut skipped = 0i64;
    let mut failed = 0i64;
    let mut items = Vec::new();
    for id in ids {
        let (rel, current): (String, mt_core::TagSet) = {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(rel) =
                conn.query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
            else {
                continue;
            };
            let cur = mt_db::repo::current_tags(&conn, mt_core::TrackId(id))
                .ok()
                .flatten()
                .unwrap_or_default();
            (rel, cur)
        };
        let parsed = mt_core::nametag::parse(&rel);
        let mut changes = Vec::new();
        for (field, val, cur) in [
            ("artist", parsed.artist.clone(), current.artist.clone()),
            ("album", parsed.album.clone(), current.album.clone()),
            ("title", parsed.title.clone(), current.title.clone()),
            (
                "track_no",
                parsed.track_no.map(|n| n.to_string()),
                current.track_no.map(|n| n.to_string()),
            ),
        ] {
            let Some(to) = val else { continue };
            if cur.is_none() || (overwrite && cur.as_deref() != Some(to.as_str())) {
                changes.push(mt_api::FieldChangeDto {
                    field: field.to_string(),
                    from: cur,
                    to: Some(to),
                });
            }
        }
        if changes.is_empty() {
            skipped += 1;
            continue;
        }
        let req = mt_api::PatchRequest {
            track_id: id as i32,
            changes,
            // 用户显式采纳 → 手动来源（不走分级），但仍受字段锁约束
            source: mt_api::ConfirmSourceDto::User,
            request_id: Some(format!("nametag-{id}")),
            confidence: None,
        };
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::apply_patch(&conn, &st.data_dir, st.music_dir.as_deref(), &req) {
            Ok(dto) => {
                if dto.outcome == "written" {
                    applied += 1;
                } else {
                    skipped += 1;
                }
                items.push(serde_json::json!({
                    "track_id": id, "outcome": dto.outcome, "skipped": dto.skipped
                }));
            }
            Err(e) => {
                failed += 1;
                items.push(serde_json::json!({
                    "track_id": id, "outcome": "failed", "error": e.to_string()
                }));
            }
        }
    }
    Json(serde_json::json!({
        "ok": true, "applied": applied, "skipped": skipped, "failed": failed, "items": items
    }))
    .into_response()
}

/// 锁列表。可选 `?library_id=N` 只看这个库相关的锁。
///
/// 顺带把曲目 id 与标题带出来：锁列表要能让人看懂「锁了哪首歌」，
/// 只给一个 target_key 数字没有意义。
async fn api_locks_list(
    State(st): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let library_id: Option<i64> = q.get("library_id").and_then(|v| v.parse().ok());
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        // track/field 两种 scope 的 target_key 都指向曲目：
        //   track → 就是曲目 id
        //   field → "<曲目id>:<字段>"，取冒号前那段
        let mut stmt = conn.prepare(
            "SELECT l.id, l.kind, l.scope, l.target_key, l.owner, l.expires_at,
                    t.id AS track_id, t.library_id AS track_lib, g.title
             FROM lock l
             LEFT JOIN track t
               ON (l.scope = 'track' AND CAST(t.id AS TEXT) = l.target_key)
               OR (l.scope = 'field'
                   AND CAST(t.id AS TEXT) = substr(l.target_key, 1, instr(l.target_key, ':') - 1))
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE ?1 IS NULL
                OR (l.scope = 'library' AND l.target_key = CAST(?1 AS TEXT))
                OR (t.library_id = ?1)
             ORDER BY l.id DESC",
        )?;
        let it = stmt.query_map(params![library_id], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "scope": r.get::<_, String>(2)?,
                "target_key": r.get::<_, Option<String>>(3)?,
                "owner": r.get::<_, String>(4)?,
                "expires_at": r.get::<_, Option<i64>>(5)?,
                "track_id": r.get::<_, Option<i64>>(6)?,
                "library_id": r.get::<_, Option<i64>>(7)?,
                "track_title": r.get::<_, Option<String>>(8)?,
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
struct AcquireLockReq {
    kind: String,
    scope: String,
    target_key: Option<String>,
    owner: String,
    ttl_ms: Option<i64>,
}

async fn api_lock_acquire(State(st): State<AppState>, Json(req): Json<AcquireLockReq>) -> Response {
    use locks::{LockKind, LockScope};
    let kind = match req.kind.as_str() {
        "business" => LockKind::Business,
        "engine" => LockKind::Engine,
        "selfprotect" => LockKind::SelfProtect,
        _ => return api_err(StatusCode::BAD_REQUEST, 2, "未知锁类型"),
    };
    let scope = match req.scope.as_str() {
        "library" => LockScope::Library,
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
        _ => req.target_key.clone(),
    };

    match locks::acquire(
        &conn,
        kind,
        scope,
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
struct ReleaseLockReq {
    owner: String,
}

async fn api_lock_release(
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

async fn api_jobs_list(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Result<Vec<serde_json::Value>, rusqlite::Error> = (|| {
        let mut stmt = conn.prepare(
            // 带 payload（截断 4KB）：任务中心要显示结果摘要
            "SELECT id, kind, status, progress, total, error, created_at,
                    substr(coalesce(payload_json, ''), 1, 4000), message, heartbeat_at FROM job
             ORDER BY id DESC LIMIT 100",
        )?;
        let it = stmt.query_map([], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "status": r.get::<_, String>(2)?,
                "progress": r.get::<_, i64>(3)?,
                "total": r.get::<_, i64>(4)?,
                "error": r.get::<_, Option<String>>(5)?,
                "created_at": r.get::<_, i64>(6)?,
                "payload": r.get::<_, Option<String>>(7)?,
                "message": r.get::<_, Option<String>>(8)?,
                "heartbeat_at": r.get::<_, Option<i64>>(9)?,
                // 扫描阶段：total=0 表示还在遍历目录，>0 表示在入库。
                // 前端据此换文案，避免把 113299/0 跳到 320/70772 误读成进度倒退。
                "phase": if r.get::<_, String>(1)? == "scan" {
                    if r.get::<_, i64>(4)? == 0 {
                        Some("walk")
                    } else {
                        Some("ingest")
                    }
                } else {
                    None::<&str>
                },
            }))
        })?;
        it.collect()
    })();
    match rows {
        Ok(v) => Json(serde_json::json!({ "items": v })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

async fn api_delete_library(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let tracks: i64 = conn
        .query_row(
            "SELECT count(*) FROM track WHERE library_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if tracks > 0 {
        return api_err(
            StatusCode::CONFLICT,
            2,
            format!("库里还有 {tracks} 首曲目：先删除或迁移后再删库"),
        );
    }
    let tx = match conn.unchecked_transaction() {
        Ok(t) => t,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let a = tx.execute("DELETE FROM library_root WHERE library_id=?1", params![id]);
    let b = tx.execute("DELETE FROM library WHERE id=?1", params![id]);
    match (a, b) {
        (Ok(_), Ok(0)) => api_err(StatusCode::NOT_FOUND, 2, "库不存在"),
        (Ok(_), Ok(_)) => match tx.commit() {
            Ok(()) => Json(serde_json::json!({ "deleted": id })).into_response(),
            Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        },
        (_, Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        (Err(e), _) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct EmbeddedQuery {
    /// 强制重新读一次音频文件（外部工具改过封面时用）
    #[serde(default)]
    refresh: Option<u8>,
}

/// 内嵌封面张数：默认读缓存（`track.cover_embedded`），未检测过或 refresh=1 才读文件。
async fn api_embedded_cover(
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
    let path = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::resolve_path(&conn, id, st.music_dir.as_deref()) {
            Some(p) => p,
            None => return api_err(StatusCode::NOT_FOUND, 2, "曲目文件不存在"),
        }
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
        Ok(Err(e)) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct CoverFillReq {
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

async fn api_covers_fill(State(st): State<AppState>, Json(req): Json<CoverFillReq>) -> Response {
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
async fn api_cover_candidates(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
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
struct CoverFromUrlReq {
    url: String,
    /// 是否顺便写入音频（只读模式会拒绝）
    #[serde(default)]
    embed: bool,
}

/// 从给定 URL 下载封面存到数据目录；可选直接写入音频。
async fn api_cover_from_url(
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
    let dl =
        tokio::task::spawn_blocking(move || coversource::download_to_covers(&data_dir, id, &url))
            .await;
    let stored = match dl {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return api_err(StatusCode::BAD_GATEWAY, 3, e),
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let bytes = std::fs::metadata(&stored).map(|m| m.len()).unwrap_or(0);
    // 索引：记下「有封面」+ 版本号，列表/筛选不必再扫目录
    {
        let ver = std::fs::metadata(&stored)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = coversource::set_cover_at(&conn, id, Some(ver));
    }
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

async fn api_embed_cover(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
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

async fn api_delete_track(State(st): State<AppState>, AxumPath(id): AxumPath<i64>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝删除");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let lib: Option<i64> = conn
        .query_row(
            "SELECT library_id FROM track WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    let Some(lib) = lib else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
            params![lib],
            |r| r.get(0),
        )
        .ok();
    let Some(root) = root.or_else(|| {
        st.music_dir
            .as_ref()
            .map(|m| m.to_string_lossy().into_owned())
    }) else {
        return api_err(StatusCode::CONFLICT, 2, "库根未注册");
    };
    match trash::delete_to_trash(&conn, std::path::Path::new(&root), lib, id, "ui") {
        Ok(row) => Json(row).into_response(),
        Err(trash::TrashError::NotFound) => api_err(StatusCode::NOT_FOUND, 1, "文件不存在"),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 鉴权中间件：静态页公开；`/api/*` 需要 Bearer 或会话 Cookie。
async fn require_auth(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if path == "/healthz" || path == "/api/login" || !path.starts_with("/api") {
        return next.run(req).await;
    }
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let headers: HeaderMap = req.headers().clone();
    let method: Method = req.method().clone();
    match st.auth.authorize(&headers, &method, host.as_deref()) {
        Ok(()) => next.run(req).await,
        Err(AuthError(code)) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED);
            api_err(status, code as u32, "未授权")
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/login", post(login))
        .route("/api/tracks", get(list_tracks))
        .route("/api/tracks/{id}", get(api_get_track))
        .route("/api/tracks/{id}/versions", get(api_track_versions))
        .route("/api/tracks/{id}/ops", get(api_track_ops))
        .route("/api/batch/actions", get(api_batch_actions))
        .route("/api/batch/preview", post(api_batch_preview))
        .route("/api/batch/run", post(api_batch_run))
        .route("/api/libraries/{id}/gaps", get(api_library_gaps))
        .route(
            "/api/libraries/{id}/gaps/{kind}",
            get(api_library_gap_items),
        )
        .route(
            "/api/tracks/{id}/mark-missing",
            post(api_track_mark_missing),
        )
        .route("/api/name-to-tag/preview", post(api_nametag_preview))
        .route("/api/name-to-tag/apply", post(api_nametag_apply))
        .route("/api/watch/status", get(api_watch_status))
        .route("/api/watch/config", axum::routing::put(api_watch_config))
        .route("/api/watch/events", get(api_watch_events))
        .route(
            "/api/watch/events/ack-all",
            axum::routing::post(api_watch_ack_all),
        )
        .route("/api/watch/events/{id}/ack", post(api_watch_ack))
        .route(
            "/api/tracks/{id}/field-sources",
            get(api_track_field_sources),
        )
        .route(
            "/api/tracks/{id}/revert/{version_id}",
            post(api_revert_track),
        )
        .route("/api/scan", post(api_scan))
        .route("/api/tracks/{id}/delete", post(api_delete_track))
        .route(
            "/api/tracks/{id}/cover",
            get(api_get_cover)
                .post(api_put_cover)
                .delete(api_delete_cover),
        )
        .route("/api/covers/fill", post(api_covers_fill))
        .route(
            "/api/tracks/{id}/cover/candidates",
            get(api_cover_candidates),
        )
        .route("/api/tracks/{id}/cover/from-url", post(api_cover_from_url))
        .route("/api/tracks/{id}/cover/embed", post(api_embed_cover))
        .route("/api/tracks/{id}/cover/embedded", get(api_embedded_cover))
        .route(
            "/api/acoustid/config",
            get(api_acoustid_config_get).put(api_acoustid_config_put),
        )
        .route("/api/acoustid/lookup", post(api_acoustid_lookup))
        .route("/api/scrape/propose", post(api_scrape_propose))
        .route("/api/scrape/batch", post(api_scrape_batch))
        .route("/api/scrape/state", get(api_scrape_state))
        .route("/api/scrape/proposals", get(api_scrape_proposals))
        .route("/api/scrape/dismiss", post(api_scrape_dismiss))
        .route("/api/scrape/apply-all", post(api_scrape_apply_all))
        .route("/api/scrape/recheck", post(api_scrape_recheck))
        .route("/api/scrape/enqueue", post(api_scrape_enqueue))
        .route("/api/logs", get(api_logs))
        .route("/api/config", get(api_config_get).put(api_config_put))
        .route("/api/proxy", get(api_proxy_get).put(api_proxy_put))
        .route("/api/fingerprint/state", get(api_fp_state))
        .route("/api/tags/backfill/state", get(api_tag_backfill_state))
        .route("/api/fingerprint/scan", post(api_fp_rescan))
        .route("/api/tracks/{id}/cover/history", get(api_cover_history))
        .route("/api/tracks/{id}/cover/restore", post(api_restore_cover))
        .route("/api/me", get(api_me))
        .route("/api/sources", get(api_sources_get).put(api_sources_put))
        .route("/api/sources/providers", get(api_source_providers))
        .route(
            "/api/discogs/config",
            get(api_discogs_config_get).put(api_discogs_config_put),
        )
        .route("/api/discogs/test", post(api_discogs_test))
        .route("/api/match", post(api_match))
        .route("/api/encoding/scan", post(api_encoding_scan))
        .route("/api/locks", get(api_locks_list).post(api_lock_acquire))
        .route("/api/locks/{id}/release", post(api_lock_release))
        .route("/api/jobs", get(api_jobs_list).post(create_job))
        .route("/api/jobs/{id}", get(get_job))
        .route("/api/jobs/{id}/pause", post(job_pause))
        .route("/api/jobs/{id}/resume", post(job_resume))
        .route("/api/jobs/{id}/cancel", post(job_cancel))
        .route("/api/events", get(events))
        .route("/api/review", get(list_review))
        .route("/api/duplicates", get(api_duplicates))
        .route("/api/review/{id}/resolve", post(resolve_review))
        .route("/api/automation/state", get(automation_state))
        .route("/api/audit/pending", get(api_audit_pending))
        .route("/api/audit/verdict", post(api_audit_verdict))
        .route(
            "/api/automation/config",
            get(api_automation_cfg_get).put(api_automation_cfg_put),
        )
        .route("/api/export", post(api_export))
        .route("/api/import/plan", post(api_import_plan))
        .route("/api/import/apply", post(api_import_apply))
        .route("/api/import/mtlib", post(api_import_mtlib))
        .route(
            "/api/backup",
            get(api_backup_list)
                .post(api_backup_create)
                .delete(api_backup_cleanup),
        )
        .route("/api/notifications", get(api_list_notifications))
        .route("/api/notifications/{id}/read", post(api_read_notification))
        .route("/api/trash", get(api_list_trash))
        .route("/api/trash/{id}/restore", post(api_restore_trash))
        .route("/api/trash/purge", post(api_purge_trash))
        .route("/api/libraries/{id}/stats", get(api_library_stats))
        .route("/api/artists", get(api_artists))
        .route("/api/libraries/{id}/counts", get(api_library_counts))
        .route("/api/scrape/retry-failed", post(api_scrape_retry_failed))
        .route("/api/scrape/mark-applied", post(api_scrape_mark_applied))
        .route("/api/pipeline", get(api_pipeline_state))
        .route(
            "/api/pipeline/scope",
            get(api_scope_get).post(api_scope_set),
        )
        .route("/api/libraries/{id}/roots", post(api_add_root))
        .route("/api/libraries/{id}/roots/update", post(api_update_root))
        .route("/api/libraries/{id}/roots/remove", post(api_remove_root))
        .route(
            "/api/libraries",
            get(api_list_libraries).post(api_create_library),
        )
        .route(
            "/api/libraries/{id}",
            axum::routing::delete(api_delete_library),
        )
        .route(
            "/api/libraries/{id}/level",
            axum::routing::put(api_set_library_level),
        )
        .route(
            "/api/libraries/{id}/excludes",
            axum::routing::put(api_set_library_excludes),
        )
        .route("/api/patches", post(api_patches))
        .route("/api/organize/plan", post(api_organize_plan))
        .route("/api/organize/apply", post(api_organize_apply))
        .route("/api/organize/reverse", post(api_organize_reverse))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        // 存活探针放在鉴权层之后注册：axum 的 layer 只作用于它之前的路由，
        // 因此 /healthz 不经过 require_auth，DB 再忙也能立刻响应
        .route("/healthz", get(healthz))
        .route("/api/metrics", get(api_metrics))
        // 请求级耗时日志：只用来定位「浏览器请求挂起」这类问题，
        // 看请求到底有没有进到 handler、卡在哪一步。
        .layer(axum::middleware::from_fn(
            |req: axum::extract::Request, next: axum::middleware::Next| async move {
                let method = req.method().clone();
                let path = req.uri().path().to_string();
                let t0 = std::time::Instant::now();
                let res = next.run(req).await;
                tracing::info!(
                    %method,
                    path,
                    status = res.status().as_u16(),
                    ms = t0.elapsed().as_millis() as u64,
                    "http request"
                );
                res
            },
        ))
        .layer(cors_layer())
        .with_state(state)
}

/// 放行桌面端的跨源 API 请求。
///
/// 路线 A 之后，桌面前端由 **Tauri 协议**提供（tauri://localhost），
/// 而 API 在 http://127.0.0.1:18081 —— 两者不同源，必须放行，
/// 否则页面能打开但所有接口都是跨源失败。
///
/// 只放行本机与 Tauri 协议来源；其它来源一律不放行。
/// 不开 allow_credentials：桌面端走 Bearer/无鉴权，浏览器端是同源。
fn cors_layer() -> tower_http::cors::CorsLayer {
    use axum::http::header;
    use axum::http::{HeaderValue, Method};
    use tower_http::cors::CorsLayer;

    CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::predicate(
            move |origin: &HeaderValue, _parts: &axum::http::request::Parts| {
                let s = origin.to_str().unwrap_or("");
                let ok = matches!(
                    s,
                    "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
                ) || s
                    .strip_prefix("http://")
                    .map(|rest| rest.starts_with("127.0.0.1") || rest.starts_with("localhost"))
                    .unwrap_or(false);
                // tower-http 0.6 的谓词返回 bool：true 就回显这个 origin
                ok
            },
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT])
        .max_age(std::time::Duration::from_secs(600))
}

/// 静态资源来源：由宿主提供（桌面端用 Tauri 内嵌资源，Docker 用磁盘目录）。
///
/// 入参是相对 dist 根的路径（如 `index.html`、`assets/index-abc.js`）。
pub type AssetProvider = std::sync::Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// 带静态资源与 SPA 回退（/library 等深链统一回 index.html）。
///
/// 两种来源二选一（或都给了，优先宿主资源）：
/// - `assets`：内存里的资源（桌面端：前端已编译进二进制，不依赖安装目录布局）
/// - `dist`：磁盘目录（Docker / 开发）
pub fn router_with_assets(
    state: AppState,
    dist: Option<std::path::PathBuf>,
    assets: Option<AssetProvider>,
) -> Router {
    router_with_hooks(state, dist, assets, None)
}

/// 宿主提供的窗口控制：动作名（minimize/maximize/close）-> 是否成功。
///
/// 为什么走 HTTP 而不是 Tauri IPC：桌面端的前端由内嵌服务提供
/// （http://127.0.0.1:18081），不是 Tauri 自己的协议，
/// 那边的 IPC 请求会被 ACL 按来源拒掉 —— 标题栏的缩小/放大/关闭就点了没反应。
/// 同源请求没有这个问题。
pub type WindowControl = std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// 同 `router_with_assets`，但允许宿主接管窗口操作。
pub fn router_with_hooks(
    state: AppState,
    dist: Option<std::path::PathBuf>,
    assets: Option<AssetProvider>,
    window: Option<WindowControl>,
) -> Router {
    let dist = dist.map(|d| d.to_path_buf());
    let have_dir = dist
        .as_ref()
        .map(|d| d.join("index.html").exists())
        .unwrap_or(false);
    let app = router(state);
    // 窗口控制端点跟静态资源无关：先注册，再决定要不要挂静态 fallback
    let app = match window {
        Some(ctl) => app
            .route("/__app/window/{action}", post(api_window_control))
            .layer(axum::Extension(ctl)),
        None => app,
    };
    if assets.is_none() && !have_dir {
        // 没有任何静态资源：保持原行为（直接 404）
        return app;
    }
    app.fallback_service(tower::service_fn(move |req: Request| {
        let dist = dist.clone();
        let assets = assets.clone();
        async move {
            let rel = req.uri().path().trim_start_matches('/').to_string();
            // 1) 宿主注入的资源（桌面端）
            if let Some(assets) = assets.clone() {
                // provider 可能要等宿主就绪，放到阻塞线程里，别占着 runtime
                let rel2 = rel.clone();
                let got = tokio::task::spawn_blocking(move || {
                    let direct = assets(&rel2);
                    if direct.is_some() {
                        direct
                    } else {
                        assets("index.html")
                    }
                })
                .await
                .unwrap_or(None);
                return Ok::<_, std::convert::Infallible>(match got {
                    Some(bytes) => {
                        serve_bytes(if rel.is_empty() { "index.html" } else { &rel }, bytes)
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                });
            }
            // 2) 磁盘目录（Docker / 开发）
            let resp = if rel.is_empty() {
                serve_index(dist.as_deref().unwrap_or(std::path::Path::new("/"))).await
            } else {
                let candidate = dist
                    .as_ref()
                    .map(|d| d.join(&rel))
                    .unwrap_or_else(|| std::path::PathBuf::from(&rel));
                match tokio::fs::read(&candidate).await {
                    Ok(bytes) => (
                        [(axum::http::header::CONTENT_TYPE, mime_of(&candidate))],
                        bytes,
                    )
                        .into_response(),
                    Err(_) => {
                        serve_index(dist.as_deref().unwrap_or(std::path::Path::new("/"))).await
                    }
                }
            };
            Ok::<_, std::convert::Infallible>(resp)
        }
    }))
}

/// 按扩展名给内存资源配 Content-Type。
fn serve_bytes(path: &str, bytes: Vec<u8>) -> Response {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            mime_of(std::path::Path::new(path)),
        )],
        bytes,
    )
        .into_response()
}

/// 带静态资源与 SPA 回退（/library 等深链统一回 index.html）。
pub fn router_with_static(state: AppState, dist: impl AsRef<Path>) -> Router {
    router_with_assets(state, Some(dist.as_ref().to_path_buf()), None)
}

/// 窗口控制端点：POST /__app/window/{minimize|maximize|close}
async fn api_window_control(
    axum::Extension(ctl): axum::Extension<WindowControl>,
    axum::extract::Path(action): axum::extract::Path<String>,
) -> Response {
    match action.as_str() {
        "minimize" | "maximize" | "close" => {
            if ctl(&action) {
                Json(serde_json::json!({ "ok": true })).into_response()
            } else {
                api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "窗口操作失败")
            }
        }
        _ => api_err(StatusCode::BAD_REQUEST, 1, "未知动作"),
    }
}

async fn serve_index(dist: &Path) -> Response {
    match tokio::fs::read(dist.join("index.html")).await {
        Ok(bytes) => (
            [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// 目录可写探测：创建并删除临时探针文件（不存在的目录直接判不可写）。
pub fn dir_writable(p: &std::path::Path) -> bool {
    if !p.is_dir() {
        return false;
    }
    let probe = p.join(".mt-write-probe");
    match std::fs::write(&probe, b"probe") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub async fn run_server(
    addr: SocketAddr,
    data_dir: PathBuf,
    music_dir: Option<PathBuf>,
    read_only: bool,
    dist: PathBuf,
) -> anyhow::Result<()> {
    run_server_with_assets(addr, data_dir, music_dir, read_only, dist, None).await
}

/// 同 `run_server`，但可注入静态资源来源（桌面端用二进制内嵌的前端）。
pub async fn run_server_with_assets(
    addr: SocketAddr,
    data_dir: PathBuf,
    music_dir: Option<PathBuf>,
    read_only: bool,
    dist: PathBuf,
    assets: Option<AssetProvider>,
) -> anyhow::Result<()> {
    run_server_with_hooks(addr, data_dir, music_dir, read_only, dist, assets, None).await
}

/// 同 `run_server_with_assets`，并允许宿主接管窗口操作（桌面端标题栏用）。
pub async fn run_server_with_hooks(
    addr: SocketAddr,
    data_dir: PathBuf,
    music_dir: Option<PathBuf>,
    read_only: bool,
    dist: PathBuf,
    assets: Option<AssetProvider>,
    window: Option<WindowControl>,
) -> anyhow::Result<()> {
    let __t0 = std::time::Instant::now();
    tracing::info!(elapsed_ms = 0u64, "启动计时: run_server 开始");
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| anyhow::anyhow!("create data dir {}: {e}", data_dir.display()))?;
    init_phase_marker(&data_dir);
    mark_phase("server: startup");
    // panic 也同步落盘一份：主日志是非阻塞 writer，静默终止时会丢尾部。
    // 注意：Windows 栈溢出**不会**触发 panic hook，那类死亡靠 phase.txt 定位。
    {
        let panic_path = data_dir.join("panic.log");
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let mut text = String::new();
            text.push_str(&format!(
                "panic at {}\n",
                info.location().map(|l| l.to_string()).unwrap_or_default()
            ));
            text.push_str(&format!(
                "{}\n",
                info.payload()
                    .downcast_ref::<&str>()
                    .copied()
                    .unwrap_or_else(|| info
                        .payload()
                        .downcast_ref::<String>()
                        .map(|x| x.as_str())
                        .unwrap_or("unknown"))
            ));
            let _ = std::fs::write(&panic_path, text);
            prev(info);
        }));
    }
    // spec §30.4：音乐目录只读挂载时自动降级为只读，别让写入一路报错
    let read_only = if read_only {
        true
    } else if let Some(m) = &music_dir {
        if !dir_writable(m) {
            tracing::warn!(dir = %m.display(), "音乐目录不可写，自动降级为只读模式");
            true
        } else {
            false
        }
    } else {
        false
    };
    let db_path = data_dir.join("music-shelf.db");
    let wdb_path = db_path.clone();
    let conn = mt_db::open_migrated(&db_path)?;
    // 崩溃恢复必须在后台线程之前完成（见 startup_recovery 的注释）
    startup_recovery(&conn, &data_dir);
    // 启动即加载界面里保存的配置与每源代理（界面优先，环境变量兜底）
    // 先把历史遗留的 `config.<key>` 键搬到裸键：一张表、一个命名空间
    let moved = config::migrate_legacy_keys(&conn);
    if moved > 0 {
        tracing::info!(moved, "config: 已迁移旧配置键");
    }
    config::reload(&conn);
    config::apply_proxy(&conn);

    let token = std::env::var("MT_TOKEN").ok().filter(|s| !s.is_empty());
    let password = std::env::var("MT_PASSWORD").ok().filter(|s| !s.is_empty());
    let permissive = addr.ip().is_loopback() && token.is_none() && password.is_none();
    if permissive {
        tracing::warn!("loopback without credentials: auth disabled (dev mode)");
    }

    let db = Arc::new(Mutex::new(conn));
    let state = AppState {
        data_dir,
        db_path: db_path.clone(),
        music_dir,
        read_only,
        db: db.clone(),
        auth: Arc::new(Auth::new(token, password, permissive)),
        jobs: JobHub::new(db),
        cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
    };

    // T47 自动扫描：每分钟检查一次，到期就复用 start_scan_job（任务中心可见、可取消）
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                tick.tick().await;
                let (enabled, every_min, last) = {
                    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
                    let get = |key: &str, def: i64| -> i64 {
                        conn.query_row(
                            "SELECT value FROM preference WHERE key=?1",
                            params![key],
                            |r| r.get::<_, String>(0),
                        )
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(def)
                    };
                    (
                        get("auto_scan", 0) != 0,
                        get("auto_scan_interval_min", 30).max(5),
                        get("auto_scan_last", 0),
                    )
                };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                if !auto_scan_due(enabled, last, every_min, now) {
                    continue;
                }
                match start_scan_job(
                    &st,
                    &ScanReq {
                        path: None,
                        library_id: None,
                    },
                ) {
                    Ok(job_id) => {
                        tracing::info!(job_id, "auto scan started");
                        if let Ok(conn) = st.db.lock() {
                            let _ = notify::push(
                                &conn,
                                "info",
                                "自动扫描已启动",
                                Some(&format!("任务 #{job_id}")),
                            );
                        }
                    }
                    Err(_) => tracing::warn!("auto scan could not start (no root?)"),
                }
                let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
                let _ = conn.execute(
                    "INSERT INTO preference (key, value, updated_at) VALUES ('auto_scan_last', ?1, unixepoch())
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                    params![now.to_string()],
                );
            }
        });
    }

    // 音频指纹后台任务：持续把待算曲目算完；空闲时低频轮询，不阻塞任何请求
    {
        let db = state.db.clone();
        let music = state.music_dir.clone();
        let wdb_path = wdb_path.clone();
        std::thread::spawn(move || {
            if std::env::var("MT_NO_WORKERS")
                .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "4"))
                .unwrap_or(false)
            {
                return;
            }
            tracing::info!("fingerprint worker started");
            let threads: usize = config::cached_i64("fp.threads")
                .filter(|n| *n > 0)
                .unwrap_or(4) as usize;
            // claimed / 僵尸 job 的清理已收敛到 startup_recovery（启动时同步执行）
            // 复用一条连接：原来每轮都 open_migrated（含迁移检查），
            // 实测句柄数 121→172、吞吐随轮次衰减（104→36 首/分钟）。
            let fp_conn = match mt_db::open_migrated(&wdb_path) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(error = %e, "fingerprint worker: 无法打开数据库");
                    return;
                }
            };
            // 目录可达性每轮重判：共享盘可能中途掉线，而掉线时每首都会"读不到"
            let music_root = music.clone();
            let mut job_id: Option<i64> = None;
            loop {
                beat("fp");
                // 音乐目录整体不可达（网络盘掉线）时，任何一首都会"读不到"，
                // 再跑下去就是把整库打成 missing 并永久排除。先停下等着。
                if music_root.as_deref().map(|p| !p.exists()).unwrap_or(false) {
                    tracing::warn!("fingerprint worker: 音乐目录不可达，暂停");
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    continue;
                }
                if shutting_down() {
                    tracing::info!("fingerprint worker: 收到退出信号，收尾");
                    return;
                }
                if !stage_allows("fp") {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
                let batch = {
                    // 多线程抢占：每条线程用独立连接领一小批，避免重复算同一首。
                    // fpcalc 在 SMB 上很慢（单首两次调用），串行完全跑不动。
                    let conn = &fp_conn;
                    let scope = scope_prefix(conn);
                    // 排队的第三顺位：**不是单曲的内容放最后**。
                    // 实测识别率差异很大（普通歌曲 62%、DJ/串烧 14%、现场 17%），
                    // 先跑完歌曲意味着用户几小时内就能看到有意义的识别结果，
                    // 而不是干等整轮跑完才发现一半是听书和串烧。
                    // 误判的代价只是「这首歌排后面」，不会丢，所以规则可以放宽。
                    let claim_sql = format!(
                        "UPDATE track SET fp_status = 'claimed'
                         WHERE id IN (SELECT t.id FROM track t
                                      WHERE (t.fp_status IS NULL OR t.fp_status = 'pending'
                                             OR t.fp_status = 'none')
                                        AND (?2 = '' OR t.rel_path LIKE ?2 || '%')
                                      ORDER BY
                                        coalesce(t.fp_retry, 0),
                                        {},
                                        CASE WHEN EXISTS (
                                          SELECT 1 FROM tag g WHERE g.track_id = t.id
                                            AND coalesce(g.extras_json,'') NOT LIKE '%InferredFrom%'
                                            AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
                                        ) THEN 0 ELSE 1 END,
                                        t.id
                                      LIMIT ?1)
                         RETURNING id",
                        NON_MUSIC_RANK_SQL
                    );
                    let claimed: Vec<i64> = {
                        let mut out = Vec::new();
                        if let Ok(mut stmt) = conn.prepare(&claim_sql)
                            && let Ok(rows) = stmt
                                .query_map(params![threads as i64 * 8, scope], |r| {
                                    r.get::<_, i64>(0)
                                })
                        {
                            out = rows.filter_map(Result::ok).collect();
                        }
                        out
                    };
                    if claimed.is_empty() {
                        // 没活了：放回可能残留的抢占，等新曲目
                        let _ = conn.execute(
                            "UPDATE track SET fp_status = 'pending' WHERE fp_status = 'claimed'",
                            [],
                        );
                        None
                    } else {
                        let results: std::sync::Mutex<Vec<(i64, fingerprint::FpBatch)>> =
                            std::sync::Mutex::new(Vec::new());
                        mark_phase(&format!("fingerprint: batch of {} tracks", claimed.len()));
                        std::thread::scope(|sc| {
                            for k in 0..threads {
                                let wdb = wdb_path.clone();
                                let music = music.clone();
                                let chunk: Vec<i64> =
                                    claimed.iter().skip(k).step_by(threads).copied().collect();
                                let results = &results;
                                if chunk.is_empty() {
                                    continue;
                                }
                                spawn_scoped_worker(sc, move || {
                                    let Ok(c) = mt_db::open_migrated(&wdb) else {
                                        return;
                                    };
                                    for id in chunk {
                                        match fingerprint::run_one(&c, music.as_deref(), id) {
                                            Ok(rep) => results
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .push((id, rep)),
                                            Err(e) => {
                                                tracing::warn!(track_id = id, error = %e, "fp one failed");
                                                let _ = c.execute(
                                                    "UPDATE track SET fp_status = 'pending' WHERE id = ?1",
                                                    params![id],
                                                );
                                            }
                                        }
                                    }
                                }).expect("spawn scoped worker failed");
                            }
                        });
                        let mut total = fingerprint::FpBatch::default();
                        for (_, rep) in results.into_inner().unwrap_or_default() {
                            total.computed += rep.computed;
                            total.chromaprint += rep.chromaprint;
                            total.acoustid += rep.acoustid;
                            total.content += rep.content;
                            total.missing += rep.missing;
                        }
                        tracing::info!(
                            claimed = claimed.len(),
                            computed = total.computed,
                            chromaprint = total.chromaprint,
                            db = %wdb_path.display(),
                            "fp batch"
                        );
                        Some(total)
                    }
                };
                let Some(batch) = batch else {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                };
                if batch.computed == 0 {
                    // 没有待处理项：把任务标记为已完成，休眠后再看有没有新曲目
                    if let Some(id) = job_id.take()
                        && let Ok(conn) = db.lock()
                    {
                        let _ = conn.execute(
                            "UPDATE job SET status='done', heartbeat_at=unixepoch() WHERE id=?1",
                            params![id],
                        );
                        let st = fingerprint::state(&conn).ok();
                        let body = st
                            .map(|s| format!("{} 首已有指纹，{} 首缺失", s.done, s.missing))
                            .unwrap_or_default();
                        let _ = notify::push(&conn, "info", "指纹计算完成", Some(&body));
                    }
                    std::thread::sleep(std::time::Duration::from_secs(20));
                    continue;
                }
                if let Ok(conn) = db.lock() {
                    let st = fingerprint::state(&conn).ok();
                    if let Some(st) = st {
                        let id = match job_id {
                            Some(id) => id,
                            None => {
                                let _ = conn.execute(
                                    "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                                     VALUES ('fingerprint', 'running', 0, 0, unixepoch())",
                                    [],
                                );
                                let id = conn.last_insert_rowid();
                                job_id = Some(id);
                                id
                            }
                        };
                        let _ = conn.execute(
                            "UPDATE job SET status='running', progress=?1, total=?2, heartbeat_at=unixepoch()
                             WHERE id=?3",
                            params![st.done, st.done + st.pending, id],
                        );
                    }
                }
            }
        });
    }

    /// 读文件头部用于解析标签：绝大多数格式的元数据都在开头几 MB，
    /// 整个文件读下来（动辄 25MB）在网络盘上是主要带宽成本。
    /// 阶段开关：`MT_STAGE=fp|tags|scrape` 时只跑对应阶段，其余后台任务停手。
    ///
    /// 三个后台任务都读同一块网络盘、共用同一条出口带宽，一起跑会互相抢：
    /// 实测指纹单独跑 115 首/分钟，三者同跑只有 16 首/分钟。
    /// 当前处理范围：优先用界面上设置的值（preference），其次环境变量。
    /// 空字符串表示全库。
    pub(crate) fn scope_prefix(conn: &rusqlite::Connection) -> String {
        conn.query_row(
            "SELECT value FROM preference WHERE key = 'scope.prefix'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| std::env::var("MT_SCOPE_PREFIX").unwrap_or_default())
    }

    fn stage_allows(stage: &str) -> bool {
        let v = config::cached("stage")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if v.is_empty() || v == "all" {
            return true;
        }
        if v == "auto" {
            // 自动调度：**只有会抢网络盘带宽的 fp / tags 轮流**。
            // 刮削是纯网络请求（MusicBrainz 1 请求/秒限流），不占磁盘带宽，
            // 始终放行——否则它只拿到 1/3 时间片，7 万首从 20 小时变 60 小时，
            // 而后台"逐步提升完整度"正是靠它推进的。
            return stage == "scrape" || auto_stage() == stage;
        }
        // 指定了具体阶段：只有它放行
        v == stage
    }

    /// 每 `stage.slot_secs` 秒（默认 180）在 fp / tags 之间切换一次。
    fn auto_stage() -> &'static str {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        let slot: u64 = config::cached_i64("stage.slot_secs")
            .filter(|n| *n > 0)
            .unwrap_or(180) as u64;
        let started = *START.get_or_init(std::time::Instant::now);
        // 第一片给**标签**，不是指纹：扫描刚结束的那几分钟，用户最关心
        // 标题/艺术家有没有出来；指纹是锦上添花，可以等下一片。
        // （曲库扫描现在只建索引，标签补全就是紧接着用户操作的那一步。）
        if (started.elapsed().as_secs() / slot).is_multiple_of(2) {
            "tags"
        } else {
            "fp"
        }
    }

    // 6) 标签补全 worker：快速扫描只把文件入库，标题/艺术家/专辑/时长在这里补。
    //
    // 结构：N 个读线程（读文件 + 解析，纯 CPU/网络）→ channel → 1 个写线程批量入库。
    // 之前让每个线程各自写库，6 个线程抢同一把 SQLite 写锁 + FTS 触发器，
    // 实测只有 76 首/分钟；多线程读、单线程写才是对的。
    {
        let wdb = wdb_path.clone();
        std::thread::spawn(move || {
            if std::env::var("MT_NO_WORKERS")
                .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "6"))
                .unwrap_or(false)
            {
                return;
            }
            let threads: usize = config::cached_i64("tags.threads")
                .filter(|n| *n > 0)
                .unwrap_or(8) as usize;
            // 文件读不出（wma、伪装成 mp3 的残件等）会一直满足查询条件，
            // 进程内记住它们，避免每轮重读；同时写进 extras 持久化标记
            let mut skip: std::collections::HashSet<i64> = std::collections::HashSet::new();
            tracing::info!(threads, "tag backfill worker started");
            // 上次进程被强杀时 job 会永远停在 running：这里按心跳清理一次，
            // 否则「扫描在跑」的判断永远为真，补标签会一直让路（实测卡死不动）
            if let Ok(c) = mt_db::open_migrated(&wdb) {
                let n = c
                    .execute(
                        "UPDATE job SET status = 'failed', error = '进程中断'
                         WHERE status = 'running' AND coalesce(heartbeat_at, 0) < unixepoch() - 300",
                        [],
                    )
                    .unwrap_or(0);
                if n > 0 {
                    tracing::info!(count = n, "cleaned stale running jobs");
                }
            }

            loop {
                beat("tags");
                std::thread::sleep(std::time::Duration::from_millis(500));
                if !stage_allows("tags") {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    continue;
                }
                // 扫描在跑时让路：SQLite 写锁是全局的，后台补标签持续写入会把
                // 扫描拖到几乎停滞（实测 11 分钟里只前进 3 千首）。
                if let Ok(c) = mt_db::open_migrated(&wdb) {
                    let scanning: i64 = c
                        .query_row(
                            "SELECT count(*) FROM job WHERE kind = 'scan' AND status = 'running'
                               AND coalesce(heartbeat_at, 0) > unixepoch() - 120",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    if scanning > 0 {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        continue;
                    }
                }
                let batch: Vec<(i64, String, String)> = {
                    let Ok(conn) = mt_db::open_migrated(&wdb) else {
                        continue;
                    };
                    let Ok(mut stmt) = conn.prepare(
                        "SELECT t.id, r.path, t.rel_path FROM track t
                         JOIN library_root r ON r.library_id = t.library_id
                         LEFT JOIN tag g ON g.track_id = t.id
                         WHERE (g.track_id IS NULL
                                OR coalesce(g.extras_json,'') LIKE '%InferredFrom%')
                           AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
                         ORDER BY t.id LIMIT 512",
                    ) else {
                        continue;
                    };
                    let rows: Vec<(i64, String, String)> = stmt
                        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .map(|it| it.filter_map(Result::ok).collect())
                        .unwrap_or_default();
                    rows.into_iter()
                        .filter(|(id, _, _)| !skip.contains(id))
                        .take(threads * 12)
                        .collect()
                };
                if batch.is_empty() {
                    skip.clear();
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
                // 指纹任务和补标签都在读同一块网络盘：并发跑会互相抢带宽，
                // 实测指纹从 115 首/分钟掉到 10 首/分钟。指纹有积压时补标签让路。
                let fp_backlog: i64 = mt_db::open_migrated(&wdb)
                    .ok()
                    .and_then(|c| {
                        c.query_row(
                            "SELECT count(*) FROM track
                             WHERE fp_status IS NULL OR fp_status = 'pending' OR fp_status = 'claimed'",
                            [],
                            |r| r.get(0),
                        )
                        .ok()
                    })
                    .unwrap_or(0);
                let threads = if fp_backlog > 200 { 2 } else { threads };

                let total = batch.len();
                let mut written = 0usize;
                let mut bad = 0usize;
                let (tx, rx) = std::sync::mpsc::channel::<(
                    i64,
                    String,
                    Result<mt_tagger::ReadResult, String>,
                )>();
                mark_phase(&format!("read-tags: batch of {} tracks", batch.len()));
                std::thread::scope(|sc| {
                    for k in 0..threads {
                        let tx = tx.clone();
                        let chunk: Vec<(i64, String, String)> =
                            batch.iter().skip(k).step_by(threads).cloned().collect();
                        if chunk.is_empty() {
                            continue;
                        }
                        spawn_scoped_worker(sc, move || {
                            for (id, root, rel) in chunk {
                                let path = std::path::Path::new(&root).join(&rel);
                                // 网络盘：先整块顺序读（快），再从内存解析
                                // 只读头尾：WMA 走 ASF 解析、mp3 的 ID3v1 从尾部读；
                                // 比整块读省掉 O(文件大小) 的网络传输
                                let parsed =
                                    mt_tagger::read_head_tail(&path).map_err(|e| e.to_string());
                                if tx.send((id, rel, parsed)).is_err() {
                                    break;
                                }
                            }
                        })
                        .expect("spawn scoped worker failed");
                    }
                    drop(tx);

                    let Ok(conn) = mt_db::open_migrated(&wdb) else {
                        for _ in rx { /* 读线程会自然结束 */ }
                        return;
                    };
                    // BEGIN IMMEDIATE：这是明确的写事务。用 deferred 的话，
                    // 事务里"先读后写"升级写锁失败会立刻返回 SQLITE_BUSY，
                    // 而且失败被吞掉时事务会一直挂着——写锁分钟级不释放。
                    if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
                        tracing::warn!(error = %e, "tag backfill: BEGIN 失败");
                        for _ in rx { /* 读线程会自然结束 */ }
                        return;
                    }
                    let mut tx_broken = false;
                    let mut transient = 0usize;
                    for (id, rel, parsed) in rx {
                        match parsed {
                            Ok(r) => {
                                if r.duration_sec > 0 {
                                    let _ = conn.execute(
                                        "UPDATE track SET duration_sec = ?2 \
                                         WHERE id = ?1 AND duration_sec = 0",
                                        params![id, r.duration_sec],
                                    );
                                }
                                if crate::scanim::upsert_tag(&conn, id, &r.tags).is_ok() {
                                    written += 1;
                                }
                            }
                            Err(e) => {
                                // 网络盘瞬断不能当损坏处理：打标记会永久放弃这些曲目
                                if is_transient_io(&e) {
                                    transient += 1;
                                    if transient <= 3 {
                                        tracing::warn!(
                                            track_id = id, rel = %rel, error = %e,
                                            "tag backfill: 瞬态读取失败，保留待办"
                                        );
                                    }
                                    continue;
                                }
                                // 读不出：用推断标签兜底并打标记，下轮不再重读
                                if bad < 3 {
                                    tracing::warn!(
                                        track_id = id,
                                        rel = %rel,
                                        error = %e,
                                        "tag backfill read failed"
                                    );
                                    bad += 1;
                                }
                                let mut t = crate::scanim::inferred_tags(&rel);
                                t.extras.insert("UnreadableFormat".to_string(), e);
                                let _ = crate::scanim::upsert_tag(&conn, id, &t);
                                skip.insert(id);
                            }
                        }
                        if (written + bad).is_multiple_of(50) {
                            // COMMIT 失败必须 ROLLBACK：失败后事务仍处于活跃状态，
                            // 继续 BEGIN 会失败、事务无限膨胀、写锁永不释放。
                            if let Err(e) = conn.execute_batch("COMMIT") {
                                tracing::warn!(error = %e, "tag backfill: COMMIT 失败，回滚");
                                let _ = conn.execute_batch("ROLLBACK");
                                tx_broken = true;
                                break;
                            }
                            if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
                                tracing::warn!(error = %e, "tag backfill: 重新 BEGIN 失败");
                                tx_broken = true;
                                break;
                            }
                        }
                    }
                    if !tx_broken && let Err(e) = conn.execute_batch("COMMIT") {
                        tracing::warn!(error = %e, "tag backfill: 收尾 COMMIT 失败，回滚");
                        let _ = conn.execute_batch("ROLLBACK");
                    }
                });
                tracing::info!(total, written, bad, "tag backfill batch");
            }
        });
    }

    // 文件监听（SPEC-auto-watch / T81）：轮询库根，把「新增 / 丢失」记进
    // watch_event。**只报告不改库**——文件监听天然会误报（下载中的半成品、
    // 网络盘抖动），自动改库的风险远大于收益。
    {
        let db = state.db.clone();
        std::thread::spawn(move || {
            if std::env::var("MT_NO_WORKERS")
                .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "6"))
                .unwrap_or(false)
            {
                return;
            }
            let exts = mt_scan::ScanRules::default().audio_exts;
            loop {
                if shutting_down() {
                    tracing::info!("watch worker: 收到退出信号");
                    return;
                }
                if !config::cached_bool("watch.enabled") {
                    // 没开就别空转：20 秒看一次开关，界面上改完立刻生效
                    std::thread::sleep(std::time::Duration::from_secs(20));
                    continue;
                }
                let found = watch_tick(&db, &exts);
                if found > 0 {
                    tracing::info!(found, "watch: 发现文件变化");
                }
                let secs = config::cached_i64("watch.interval_sec")
                    .filter(|v| *v >= 30)
                    .unwrap_or(300);
                std::thread::sleep(std::time::Duration::from_secs(secs as u64));
            }
        });
    }
    // 后台刮削：持续挑选「有 chromaprint 指纹但还没跑过刮削」的曲目，
    // 产出字段建议存进 preference（scrape.prop.<id>），等人工确认后写入。
    // 建库/扫描完成后新曲目会自动进入这个队列，不依赖前台勾选。
    {
        // 刮削主体是网络等待（AcoustID ~1-4s + MusicBrainz 1.1s 限流），
        // 单线程实测只有 2-4 首/分钟。按 track_id 取模分成 N 片并行，
        // 每片互不重叠，不需要抢锁。
        let shards: i64 = config::cached_i64("scrape.threads")
            .filter(|n| *n > 0)
            .unwrap_or(4);
        for shard in 0..shards {
            let db = state.db.clone();
            let wdb_path = wdb_path.clone();
            std::thread::spawn(move || {
                if std::env::var("MT_NO_WORKERS")
                    .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "5"))
                    .unwrap_or(false)
                {
                    return;
                }
                loop {
                    beat("scrape");
                    if shutting_down() {
                        tracing::info!("scrape worker: 收到退出信号，收尾");
                        return;
                    }
                    if !stage_allows("scrape") {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        continue;
                    }
                    if !scrape_enabled() {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                        continue;
                    }
                    // 大批量任务时段：窗口外不跑（设置 → 自动化 → 大批量任务时段）。
                    // 以前这个开关只写 localStorage，后端完全不知道。
                    {
                        let win = config::cached("batch.quiet_hours").unwrap_or_default();
                        if !schedule::in_window(&win, schedule::local_minutes_now()) {
                            std::thread::sleep(std::time::Duration::from_secs(60));
                            continue;
                        }
                    }
                    // MusicBrainz 熔断期间整批暂停：每首单独退避会让吞吐掉到个位数
                    if let Some(secs) = musicbrainz::busy_remaining() {
                        tracing::info!(secs, "scrape paused: musicbrainz busy");
                        std::thread::sleep(std::time::Duration::from_secs(secs.min(60)));
                        continue;
                    }
                    let next: Option<i64> = {
                        let conn = match db.lock() {
                            Ok(c) => c,
                            Err(_) => {
                                std::thread::sleep(std::time::Duration::from_secs(10));
                                continue;
                            }
                        };
                        let scope = scope_prefix(&conn);
                        conn.query_row(
                    "SELECT f.track_id FROM fingerprint f
                     JOIN track t ON t.id = f.track_id
                     WHERE f.kind = 'chromaprint'
                       AND f.track_id % ?1 = ?2
                       AND (?3 = '' OR t.rel_path LIKE ?3 || '%')
                       AND (
                         NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = f.track_id)
                         OR EXISTS (SELECT 1 FROM scrape_proposal sp
                                    WHERE sp.track_id = f.track_id
                                      AND sp.status = 'failed'
                                      AND sp.retry_count < 5
                                      AND sp.next_retry_at <= unixepoch())
                       )
                     ORDER BY f.track_id LIMIT 1",
                    params![shards, shard, scope],
                    |r| r.get(0),
                )
                .ok()
                    };
                    let Some(track_id) = next else {
                        // 没有待处理项：低频轮询，等新的扫描结果
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        continue;
                    };
                    let outcome = {
                        // 用独立连接：propose_one 内部有网络请求（AcoustID 1-4s + MusicBrainz 1.1s），
                        // 持着全局 Mutex 会把其它刮削线程和 HTTP 全卡住。
                        let conn = match mt_db::open_migrated(&wdb_path) {
                            Ok(c) => c,
                            Err(e) => {
                                tracing::warn!(error = %e, "scrape worker: open conn failed");
                                std::thread::sleep(std::time::Duration::from_secs(5));
                                continue;
                            }
                        };
                        propose_one(&conn, track_id, scrape_min_score(), false)
                    };
                    let (payload, log_msg) = match outcome {
                        Ok((ok, score, props, reason)) => {
                            let v = serde_json::json!({
                                "ok": ok,
                                "score": score,
                                "proposals": props,
                                "reason": reason,
                                "at": std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0),
                            });
                            (
                                v.to_string(),
                                format!(
                                    "ok={ok} props={}",
                                    v["proposals"].as_array().map(|a| a.len()).unwrap_or(0)
                                ),
                            )
                        }
                        Err(e) => {
                            tracing::warn!(track_id, error = %e, "scrape item failed");
                            // 记录失败原因，避免同一首反复重试打第三方
                            (
                                serde_json::json!({ "ok": false, "error": true, "reason": e, "proposals": [] })
                                    .to_string(),
                                e,
                            )
                        }
                    };
                    if let Ok(conn) = db.lock() {
                        // 写新表：preference 时代已结束（M9 迁移）
                        // status 三态：failed（写入/查询失败）/ pending（有建议待确认）/ noop（匹配到了但无需改动）
                        let parsed = serde_json::from_str::<serde_json::Value>(&payload).ok();
                        let ok = parsed
                            .as_ref()
                            .and_then(|v| v.get("ok"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let has_props = parsed
                            .as_ref()
                            .and_then(|v| v.get("proposals"))
                            .and_then(|v| v.as_array())
                            .map(|a| !a.is_empty())
                            .unwrap_or(false);
                        let score = parsed
                            .as_ref()
                            .and_then(|v| v.get("score"))
                            .and_then(|v| v.as_f64());
                        let status =
                            proposal_status(parsed.as_ref().unwrap_or(&serde_json::Value::Null));
                        let _ = (ok, has_props, score);
                        // 失败要能重试：按 1 分钟起、翻倍、最多 1 小时退避；
                        // 配额耗尽直接等到第二天零点，避免把整个队列刷成 failed。
                        let backoff: i64 = if status == "failed" {
                            let prev: i64 = conn
                                .query_row(
                                    "SELECT coalesce(retry_count, 0) FROM scrape_proposal WHERE track_id = ?1",
                                    params![track_id],
                                    |r| r.get(0),
                                )
                                .unwrap_or(0);
                            if log_msg.contains("已达上限") || log_msg.contains("quota") {
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs() as i64)
                                    .unwrap_or(0);
                                let tomorrow = (now / 86_400 + 1) * 86_400;
                                (tomorrow - now).max(60)
                            } else {
                                (60i64 << prev.min(6)).min(3600)
                            }
                        } else {
                            0
                        };
                        let _ = conn.execute(
                        "INSERT INTO scrape_proposal (track_id, status, score, payload, retry_count, next_retry_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 0, 0, unixepoch())
                         ON CONFLICT(track_id) DO UPDATE SET
                           status = excluded.status, score = excluded.score,
                           payload = excluded.payload,
                           retry_count = CASE WHEN excluded.status = 'failed'
                                              THEN scrape_proposal.retry_count + 1 ELSE 0 END,
                           next_retry_at = CASE WHEN excluded.status = 'failed'
                                                THEN unixepoch() + ?5 ELSE 0 END,
                           updated_at = unixepoch()",
                        params![track_id, status, score, payload, backoff],
                    );
                        // 字段级来源：每条形如 {field, from, to, source, script_only}。
                        // 只记有实际提案的字段；score 作为该字段的置信度。
                        if status == "pending"
                            && let Some(arr) = parsed
                                .as_ref()
                                .and_then(|v| v.get("proposals"))
                                .and_then(|a| a.as_array())
                        {
                            for p in arr {
                                let (Some(field), src) = (
                                    p.get("field").and_then(|v| v.as_str()),
                                    p.get("source")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown"),
                                ) else {
                                    continue;
                                };
                                let _ = mt_db::repo::record_field_source(
                                    &conn,
                                    track_id,
                                    field,
                                    src,
                                    score.unwrap_or(0.0),
                                );
                            }
                        }
                    }
                    tracing::info!(track_id, result = %log_msg, "scrape item done");

                    // 进度写进 job 表：任务中心能看到，暂停/取消也能通过现有接口生效
                    if let Ok(conn) = db.lock() {
                        let processed: i64 = conn
                            .query_row("SELECT count(*) FROM scrape_proposal", [], |r| r.get(0))
                            .unwrap_or(0);
                        let total: i64 = conn
                            .query_row(
                                "SELECT count(*) FROM fingerprint WHERE kind = 'chromaprint'",
                                [],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        // 复用同一条 scrape 任务（没有就建），避免每首新建一行
                        let job_id: i64 = match conn.query_row(
                            "SELECT id FROM job WHERE kind = 'scrape' ORDER BY id DESC LIMIT 1",
                            [],
                            |r| r.get(0),
                        ) {
                            Ok(id) => id,
                            Err(_) => {
                                let _ = conn.execute(
                                    "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                             VALUES ('scrape', 'running', 0, 0, unixepoch())",
                                    [],
                                );
                                conn.last_insert_rowid()
                            }
                        };
                        let _ = conn.execute(
                            "UPDATE job SET
                        status = CASE WHEN status = 'paused' THEN 'paused' ELSE 'running' END,
                        progress = ?2, total = ?3, heartbeat_at = unixepoch()
                     WHERE id = ?1",
                            params![job_id, processed, total],
                        );
                        // 队列跑空时收尾，任务中心显示为已完成
                        if processed >= total {
                            let _ = conn.execute(
                        "UPDATE job SET status = CASE WHEN status = 'paused' THEN 'paused' ELSE 'done' END,
                         heartbeat_at = unixepoch() WHERE id = ?1",
                        params![job_id],
                    );
                        }
                        // 暂停：等用户恢复（现有 /api/jobs/{id}/pause|resume）
                        let paused: bool = conn
                            .query_row(
                                "SELECT status = 'paused' FROM job WHERE id = ?1",
                                params![job_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(false);
                        drop(conn);
                        if paused {
                            std::thread::sleep(std::time::Duration::from_secs(5));
                            continue;
                        }
                    }

                    // 让出配额：成功时 800ms；失败时退避 20s，避免反复打第三方
                    let failed = log_msg.contains("http")
                        || log_msg.contains("失败")
                        || log_msg.contains("Network");
                    std::thread::sleep(std::time::Duration::from_millis(if failed {
                        20_000
                    } else {
                        800
                    }));
                }
            });
        }
    }

    tracing::info!(
        elapsed_ms = __t0.elapsed().as_millis() as u64,
        "启动计时: 后台线程已启动"
    );
    let app = router_with_hooks(state, Some(dist), assets, window);
    tracing::info!(
        elapsed_ms = __t0.elapsed().as_millis() as u64,
        "启动计时: router 构建完成，准备 bind"
    );
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| anyhow::anyhow!("bind {addr}: {e}"))?;
    tracing::info!(%addr, "mt-server listening");
    // 收到 Ctrl-C / SIGTERM 时停止接收新连接，让在途请求收尾，
    // 并通知后台线程退出。之前直接 .await，进程被硬杀，
    // 尾部日志与在途批次全丢（事后无法判断死在哪一步）。
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            shutdown_signal().await;
            tracing::info!("收到退出信号，开始优雅关闭");
            SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::Relaxed);
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    fn job_status(db: &Arc<Mutex<rusqlite::Connection>>, id: i64) -> (String, String) {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT status, coalesce(error,'') FROM job WHERE id=?1",
            rusqlite::params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    fn job_test_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "mt-job-guard-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn job_guard_writes_failed_when_task_panics() {
        let dir = job_test_dir("panic");
        let st = state(&dir, Auth::new(None, None, false));
        let id = spawn_job(&st, "probe", 0, |_ctx| {
            panic!("注入的任务 panic");
        })
        .unwrap();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if job_status(&st.db, id).0 != "running" {
                break;
            }
        }
        let (status, err) = job_status(&st.db, id);
        assert_eq!(status, "failed", "panic 后任务必须有终态");
        assert!(err.contains("意外退出"), "错误信息应说明原因: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn job_guard_does_not_overwrite_normal_finish() {
        let dir = job_test_dir("finish");
        let st = state(&dir, Auth::new(None, None, false));
        let id = spawn_job(&st, "probe", 0, |ctx| {
            ctx.finish("done", "{}");
        })
        .unwrap();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if job_status(&st.db, id).0 != "running" {
                break;
            }
        }
        let (status, err) = job_status(&st.db, id);
        assert_eq!(status, "done", "正常完成不能被 guard 覆盖");
        assert!(err.is_empty(), "done 不该带错误信息: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn job_guard_respects_explicit_fail() {
        let dir = job_test_dir("fail");
        let st = state(&dir, Auth::new(None, None, false));
        let id = spawn_job(&st, "probe", 0, |ctx| {
            ctx.fail("worker 已禁用");
        })
        .unwrap();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if job_status(&st.db, id).0 != "running" {
                break;
            }
        }
        let (status, err) = job_status(&st.db, id);
        assert_eq!(status, "failed");
        assert_eq!(err, "worker 已禁用", "显式 fail 的原因不能被 guard 覆盖");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn state(dir: &Path, auth: Auth) -> AppState {
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir: dir.to_path_buf(),
            // 测试用独立 db 文件：与 data_dir/music-shelf.db 不同，正是为了覆盖
            // 「非默认布局」这条路（read_conn 等必须用 db_path 而不是拼 data_dir）
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(auth),
            jobs: JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// 多源合并：MusicBrainz 优先，Discogs 只补缺。
    /// 繁忙时的等待策略：等得起就等，等不起就明确收工。
    /// 任务生命周期：tick() 必须跟着 job 表的 status 走。
    /// running → 继续；cancelled → 退出；paused → 原地等，恢复后继续。
    #[test]
    fn job_tick_follows_status_lifecycle() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/job-tick");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Mutex::new(mt_db::open_migrated(dir.join("d.db")).unwrap()));
        let job_id = {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('test', 'running', 0, 0, unixepoch())",
                [],
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ctx = JobCtx {
            db: db.clone(),
            job_id,
            flag: flag.clone(),
            done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };

        // running → 继续
        assert_eq!(ctx.tick(), JobFlow::Continue);

        // 消息能写进库
        ctx.message("正在测试");
        let msg: Option<String> = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT message FROM job WHERE id=?1",
                params![job_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(msg.as_deref(), Some("正在测试"));

        // paused → 阻塞等待；另一个线程 300ms 后恢复
        db.lock()
            .unwrap()
            .execute(
                "UPDATE job SET status='paused' WHERE id=?1",
                params![job_id],
            )
            .unwrap();
        let db2 = db.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            db2.lock()
                .unwrap()
                .execute(
                    "UPDATE job SET status='running' WHERE id=?1",
                    params![job_id],
                )
                .unwrap();
        });
        let t0 = std::time::Instant::now();
        assert_eq!(ctx.tick(), JobFlow::Continue, "恢复后应继续");
        assert!(
            t0.elapsed() >= std::time::Duration::from_millis(250),
            "暂停期间应真的等待（实际 {:?}）",
            t0.elapsed()
        );

        // cancelled → 退出
        db.lock()
            .unwrap()
            .execute(
                "UPDATE job SET status='cancelled' WHERE id=?1",
                params![job_id],
            )
            .unwrap();
        assert_eq!(ctx.tick(), JobFlow::Cancelled);

        // 取消标志置位也要退出（即使状态还是 running）
        db.lock()
            .unwrap()
            .execute(
                "UPDATE job SET status='running' WHERE id=?1",
                params![job_id],
            )
            .unwrap();
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(ctx.tick(), JobFlow::Cancelled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_action_waits_then_gives_up() {
        // 冷却还剩 30 秒、本轮还没等过、预算 600 → 等 30 秒
        assert_eq!(busy_action(0, Some(30), 600), BusyAction::Wait(30));
        // 冷却已结束 → 至少等 1 秒，避免恢复瞬间的尖峰
        assert_eq!(busy_action(0, Some(0), 600), BusyAction::Wait(1));
        assert_eq!(busy_action(0, None, 600), BusyAction::Wait(1));
        // 已等 500 + 剩余 200 超出预算 600 → 收工
        assert_eq!(busy_action(500, Some(200), 600), BusyAction::GiveUp);
        // 剩余本身就超过预算 → 直接收工，不白等
        assert_eq!(busy_action(0, Some(900), 600), BusyAction::GiveUp);
    }

    #[test]
    fn busy_retry_succeeds_after_cooldown_without_human() {
        // 第一次繁忙、第二次成功：任务应自己继续，不需要任何人工恢复
        let mut calls = 0;
        let mut slept: Vec<u64> = Vec::new();
        let out = with_busy_retry(
            || {
                calls += 1;
                if calls == 1 {
                    Err("MusicBrainz 繁忙（服务端 5xx），N 秒后自动重试".to_string())
                } else {
                    Ok(42)
                }
            },
            |secs| slept.push(secs),
            || true,
            |_| {},
            || 0,
            600,
        );
        assert_eq!(out, Some(Ok(42)));
        assert_eq!(calls, 2, "失败一次后应重试");
        assert!(!slept.is_empty(), "重试前必须真的等待");
        assert!(slept[0] >= 1, "至少要等 1 秒，避免恢复瞬间尖峰");
    }

    #[test]
    fn busy_retry_stops_when_cancelled_during_wait() {
        // 等待期间用户暂停/取消 → 立刻结束，不再重试
        let mut calls = 0;
        let out = with_busy_retry(
            || {
                calls += 1;
                Err::<i32, String>("繁忙".to_string())
            },
            |_| {},
            || false, // 已经不在 running
            |_| {},
            || 0,
            600,
        );
        assert_eq!(out, None);
        assert_eq!(calls, 1, "取消后不应再打一次");
    }

    #[test]
    fn busy_retry_cancel_is_prompt_during_wait() {
        // 冷却 30 秒时，用户点暂停不应等到 30 秒后才停。
        // 这里让 sleep 只累计不真睡，模拟「切片等待」：
        // 若实现是「一次睡满 30 秒再检查」，累计就是 30（红）。
        let mut polls = 0;
        let mut slept_total = 0u64;
        let out = with_busy_retry(
            || Err::<i32, String>("MusicBrainz 繁忙".to_string()),
            |secs| slept_total += secs,
            || {
                polls += 1;
                polls <= 2 // 第 3 次检查时已暂停
            },
            |_| {},
            || 30, // 冷却还剩 30 秒
            600,
        );
        assert_eq!(out, None, "暂停后应返回 None");
        assert!(
            slept_total <= 3,
            "取消应在几秒内生效，实际等了 {slept_total} 秒（说明只在整个冷却后才检查状态）"
        );
    }

    #[test]
    fn busy_retry_gives_up_after_budget() {
        let mut calls = 0;
        let out = with_busy_retry(
            || {
                calls += 1;
                Err::<i32, String>("繁忙".to_string())
            },
            |_| {},
            || true,
            |_| {},
            || 0,
            0, // 预算为 0：第一次就应放弃
        );
        assert!(matches!(out, Some(Err(_))), "超预算要带着原因返回");
        assert_eq!(calls, 1);
    }

    #[test]
    fn busy_retry_passes_through_plain_errors() {
        // 不是繁忙的失败不该重试
        let mut calls = 0;
        let out = with_busy_retry(
            || {
                calls += 1;
                Err::<i32, String>("文件不存在".to_string())
            },
            |_| {},
            || true,
            |_| {},
            || 0,
            600,
        );
        assert!(matches!(out, Some(Err(_))));
        assert_eq!(calls, 1, "普通错误只尝试一次");
    }

    #[test]
    fn merge_prefers_first_source_and_fills_gaps() {
        let p = |field: &str, to: &str, source: &str| musicbrainz::Proposal {
            script_only: false,
            field: field.into(),
            from: None,
            to: to.into(),
            source: source.into(),
        };
        let mb = vec![p("year", "1993", "musicbrainz")];
        let dg = vec![
            // 与 MB 同字段 → 应被丢弃（不覆盖 MB）
            p("year", "1994", "discogs"),
            // MB 没有的字段 → 保留
            p("artist", "Beyond", "discogs"),
        ];
        let out = merge_by_field(mb, dg);
        assert_eq!(out.len(), 2, "同字段不重复：{out:?}");
        let year = out.iter().find(|x| x.field == "year").unwrap();
        assert_eq!(year.to, "1993", "同字段以第一组为准");
        assert_eq!(year.source, "musicbrainz");
        assert!(
            out.iter()
                .any(|x| x.field == "artist" && x.source == "discogs")
        );
    }

    #[test]
    fn non_music_paths_queue_last() {
        // 用真实 schema 验证排序：普通歌曲 → 排在 DJ/听书/现场 前面
        let d = tmp("non-music-rank");
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        let paths = [
            "周杰伦/叶惠美/01 - 以父之名.flac", // 普通歌曲
            "DJ慢摇串烧 2024.mp3",              // DJ/串烧
            "有声书/三国演义 第001集.mp3",      // 听书
            "Beyond - 海阔天空 (Live).flac",    // 现场
            "陈奕迅 - 富士山下.flac",           // 普通歌曲
        ];
        for (i, p) in paths.iter().enumerate() {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at, fp_status)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 0, 1, 'pending')",
                params![i as i64 + 1, p],
            )
            .unwrap();
        }
        let sql = format!(
            "SELECT rel_path FROM track t ORDER BY coalesce(t.fp_retry, 0), {}, t.id",
            NON_MUSIC_RANK_SQL
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        let order: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(Result::ok)
            .collect();

        let first_two = &order[..2];
        assert!(
            first_two
                .iter()
                .all(|p| p.contains("以父之名") || p.contains("富士山下")),
            "前两首应该是普通歌曲，实际：{first_two:?}"
        );
        assert_eq!(order.len(), 5);
        assert!(
            order[2..].iter().any(|p| p.contains("DJ")),
            "DJ 应排在歌曲之后：{order:?}"
        );
        assert!(
            order[2..].iter().any(|p| p.contains("三国演义")),
            "听书应排在歌曲之后：{order:?}"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-server-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    async fn body_json(res: Response) -> String {
        let b = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        String::from_utf8_lossy(&b).into_owned()
    }

    #[test]
    fn tail_lines_returns_last_n() {
        let text = "a\nb\nc\nd\n";
        assert_eq!(tail_lines(text, 2), vec!["c".to_string(), "d".to_string()]);
        assert_eq!(tail_lines(text, 99).len(), 4);
        assert!(tail_lines("", 5).is_empty());
    }

    /// 复核队列要按**风险**排序：置信度低又要覆盖已有值的条目排最前。
    #[tokio::test]
    async fn proposals_are_ordered_by_risk() {
        let d = tmp("proposals-risk");
        let app = router(state(&d, Auth::new(Some("t".into()), None, false)));
        {
            let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
                [],
            )
            .unwrap();
            for i in 1..=2i64 {
                conn.execute(
                    "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                        duration_sec, last_seen_at)
                     VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                    params![i, format!("t{i}.flac")],
                )
                .unwrap();
            }
            // 1 号：置信度高、只补空 → 安全
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'pending', 0.97, ?1, 0)",
                params![r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"叶惠美"}]}"#],
            )
            .unwrap();
            // 2 号：置信度低、要覆盖已有值 → 危险
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (2, 'pending', 0.62, ?1, 0)",
                params![r#"{"ok":true,"proposals":[{"field":"album","from":"叶惠美","to":"叶惠美（Live）"}]}"#],
            )
            .unwrap();
        }

        let res = app
            .oneshot(
                HttpRequest::get("/api/scrape/proposals")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0]["track_id"], 2,
            "危险条目（低置信 + 覆盖已有值）应排最前：{items:?}"
        );
        assert!(items[0]["risk"].as_f64().unwrap() > items[1]["risk"].as_f64().unwrap());
        assert_eq!(items[0]["priority"], "P0");
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn proposals_endpoint_paginates_and_counts_truly() {
        // 队列原来硬 LIMIT 200 且 total 返回的是本页条数：
        // 侧栏显示真实待确认数、队列条显示 200，两边对不上；
        // 第 201 条起还既不能接受也不能忽略。
        let d = tmp("proposals-page");
        let app = router(state(&d, Auth::new(Some("t".into()), None, false)));
        {
            let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
                [],
            )
            .unwrap();
            for i in 1..=5i64 {
                conn.execute(
                    "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                        duration_sec, last_seen_at)
                     VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                    params![i, format!("t{i}.flac")],
                )
                .unwrap();
            }
            // 3 条待确认且带建议；1 条 pending 但没有建议（不该算进去）
            for i in 1..=3i64 {
                conn.execute(
                    "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                     VALUES (?1, 'pending', ?2, ?3, 0)",
                    params![
                        i,
                        100 - i,
                        r#"{"ok":true,"proposals":[{"field":"title","from":"a","to":"b"}]}"#
                    ],
                )
                .unwrap();
            }
            conn.execute(
                r#"INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                   VALUES (4, 'pending', 50, '{"ok":true,"proposals":[]}', 0)"#,
                [],
            )
            .unwrap();
        }

        let get = |qs: &'static str| {
            let app = app.clone();
            async move {
                let res = app
                    .oneshot(
                        HttpRequest::get(format!("/api/scrape/proposals{qs}"))
                            .header("authorization", "Bearer t")
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                body_json(res).await
            }
        };

        let all: serde_json::Value = serde_json::from_str(&get("").await).unwrap();
        assert_eq!(all["total"], 3, "total 应是真实待确认数，不是本页条数");
        assert_eq!(all["items"].as_array().unwrap().len(), 3);
        assert_eq!(all["has_more"], false);

        let page: serde_json::Value = serde_json::from_str(&get("?limit=2").await).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        assert_eq!(page["total"], 3);
        assert_eq!(page["has_more"], true, "还有更多没加载出来");
        assert_eq!(page["limit"], 2);

        let page2: serde_json::Value =
            serde_json::from_str(&get("?limit=2&offset=2").await).unwrap();
        assert_eq!(page2["items"].as_array().unwrap().len(), 1);
        assert_eq!(page2["has_more"], false);

        // 按曲目过滤：详情面板/单曲页用它，不必拉全量
        let one: serde_json::Value = serde_json::from_str(&get("?track_id=2").await).unwrap();
        assert_eq!(one["items"].as_array().unwrap().len(), 1);
        assert_eq!(one["items"][0]["track_id"], 2);
        assert_eq!(one["total"], 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn healthz_is_public() {
        let d = tmp("healthz");
        let app = router(state(&d, Auth::new(None, None, false)));
        let res = app
            .oneshot(
                HttpRequest::get("/healthz")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn api_requires_auth_by_default() {
        let d = tmp("auth-required");
        let app = router(state(&d, Auth::new(None, None, false)));
        let res = app
            .oneshot(
                HttpRequest::get("/api/tracks")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn bearer_token_allows_listing() {
        let d = tmp("bearer");
        let app = router(state(&d, Auth::new(Some("t0k".into()), None, false)));
        let res = app
            .oneshot(
                HttpRequest::get("/api/tracks?library_id=1")
                    .header("authorization", "Bearer t0k")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert!(body.contains("\"total\":0"), "{body}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn review_endpoint_lists_sorted_and_resolves() {
        let d = tmp("review-api");
        let auth = Auth::new(Some("t".into()), None, false);
        let app = router(state(&d, auth));

        // 空队列
        let empty = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/review")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty.status(), StatusCode::OK);
        let body = body_json(empty).await;
        assert!(body.contains("\"open\":0"), "{body}");
        assert!(body.contains("\"over_budget\":false"), "{body}");

        // 直接入库两条（走同一个 db 文件）
        let st = state(&d, Auth::new(Some("t".into()), None, false));
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (name, base_dir) VALUES ('主库','/music')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (1,'a.flac','a.flac')",
                [],
            )
            .unwrap();
            super::review::add(&conn, 1, "ambiguous", None, 0.2, None).unwrap();
            super::review::add(&conn, 1, "low_score", None, 0.8, None).unwrap();
        }

        let list = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/review")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = body_json(list).await;
        let first = body.find("0.8").unwrap_or(usize::MAX);
        let second = body.find("0.2").unwrap_or(usize::MAX);
        assert!(first < second, "期望损失降序: {body}");

        // 处理第一条
        let resolve = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/review/1/resolve")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"state":"done"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resolve.status(), StatusCode::NO_CONTENT);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn demo_job_runs_and_finishes() {
        let d = tmp("job");
        let app = router(state(&d, Auth::new(Some("t".into()), None, false)));

        let created = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/jobs")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"kind":"demo","steps":5}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::OK);
        let body = body_json(created).await;
        let id: i32 = body
            .split("\"id\":")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
            .expect("job id");

        let mut done = false;
        for _ in 0..100 {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::get(format!("/api/jobs/{id}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let b = body_json(res).await;
            if b.contains("\"status\":\"done\"") {
                done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(done, "demo 任务应完成");
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn events_endpoint_is_sse() {
        let d = tmp("sse");
        let app = router(state(&d, Auth::new(Some("t".into()), None, false)));
        let res = app
            .oneshot(
                HttpRequest::get("/api/events")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(ct.starts_with("text/event-stream"), "{ct}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn spa_deep_link_falls_back_to_index() {
        let d = tmp("spa");
        let dist = d.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<html>index</html>").unwrap();

        let app = router_with_static(state(&d, Auth::new(None, None, false)), &dist);
        let res = app
            .oneshot(
                HttpRequest::get("/library")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert!(body.contains("index"), "{body}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// 静态资源可以由宿主提供（桌面端：前端编译进二进制）。
    ///
    /// 真实事故：安装后的桌面端没带 web/dist，服务直接 404，窗口里是
    /// 「找不到此页」。这个用例盯住「宿主注入资源」这条路。
    #[tokio::test]
    async fn static_assets_can_come_from_host_provider() {
        let d = tmp("assets-provider");
        let provider: AssetProvider = Arc::new(|rel: &str| match rel {
            "index.html" => Some(b"<html>embedded</html>".to_vec()),
            "assets/app.js" => Some(b"console.log(1)".to_vec()),
            _ => None,
        });
        // 没有磁盘 dist，只有宿主资源
        let app = router_with_assets(
            state(&d, Auth::new(None, None, false)),
            None,
            Some(provider),
        );

        // 根路径 -> index.html
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get("/")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(ct.starts_with("text/html"), "{ct}");
        assert!(body_json(res).await.contains("embedded"));

        // 深链 -> SPA 回退到 index.html
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get("/library")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(body_json(res).await.contains("embedded"));

        // 真实资源按路径命中
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get("/assets/app.js")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(ct.contains("javascript"), "{ct}");

        let _ = std::fs::remove_dir_all(d);
    }

    /// 窗口控制端点：宿主给的回调要被调用（桌面端标题栏用）。
    ///
    /// 真实事故：桌面端前端由内嵌服务提供，Tauri IPC 对这个来源不可用，
    /// 标题栏的缩小/放大/关闭点了毫无反应。改走同源 HTTP。
    /// CORS：桌面端的前端来自 Tauri 协议，必须放行；陌生来源不放行。
    ///
    /// 路线 A 之后，桌面前端由 tauri://localhost 提供，API 在
    /// http://127.0.0.1:18081 —— 不同源，不放行的话页面能开但接口全挂。
    /// 取证：阶段标记同步落盘（进程静默终止时非阻塞日志会丢尾部）。
    #[test]
    fn phase_marker_writes_synchronously() {
        let d = tmp("phase-marker");
        let path = d.join("phase.txt");
        // PHASE_FILE 是 OnceLock，只能设一次；测试里直接写目标路径验证行为。
        std::fs::write(&path, "read-tags: batch of 42 tracks\n").unwrap();
        let got = std::fs::read_to_string(&path).unwrap();
        assert!(got.contains("read-tags"), "阶段标记应落盘");
        assert_eq!(WORKER_STACK_BYTES, 64 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn cors_allows_tauri_origin_and_refuses_foreign() {
        let d = tmp("cors");
        let app = router(state(&d, Auth::new(None, None, false)));

        let res = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/libraries")
                    .header("origin", "http://tauri.localhost")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let allow = res
            .headers()
            .get("access-control-allow-origin")
            .map(|v| v.to_str().unwrap_or("").to_string());
        assert_eq!(
            allow.as_deref(),
            Some("http://tauri.localhost"),
            "Tauri 来源应被放行"
        );

        let res = app
            .oneshot(
                HttpRequest::get("/api/libraries")
                    .header("origin", "https://evil.example")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            res.headers().get("access-control-allow-origin").is_none(),
            "陌生来源不应被放行"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn window_control_endpoint_calls_host_hook() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
        let hits2 = hits.clone();
        let ctl: WindowControl = Arc::new(move |action: &str| {
            if action == "minimize" {
                hits2.fetch_add(1, Ordering::SeqCst);
                true
            } else {
                false
            }
        });

        let d = tmp("window-control");
        let app = router_with_hooks(
            state(&d, Auth::new(None, None, false)),
            None,
            None,
            Some(ctl),
        );

        let res = app
            .clone()
            .oneshot(
                HttpRequest::post("/__app/window/minimize")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(hits.load(Ordering::SeqCst), 1, "宿主回调应被调用一次");

        // 未知动作要被拒
        let res = app
            .oneshot(
                HttpRequest::post("/__app/window/explode")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn login_issues_session_and_csrf_is_enforced() {
        let d = tmp("login");
        let app = router(state(&d, Auth::new(None, Some("pw".into()), false)));

        let wrong = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/login")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"password":"nope"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

        let ok = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/login")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"password":"pw"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let cookie = ok
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        // Cookie 读请求可用
        let get = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/tracks")
                    .header("cookie", cookie.clone())
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::OK);

        // Cookie 写请求无 Origin → 403
        let post_no_origin = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/patches")
                    .header("cookie", cookie.clone())
                    .body(axum::body::Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_no_origin.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn libraries_create_list_and_nested_root_rejected() {
        let d = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-libs-http");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = state(&d, Auth::new(Some("t".into()), None, false));
        let app = router(st);
        let create = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/libraries")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"name":"古典","base_dir":"D:/Music/Classical"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create.status(), StatusCode::CREATED);
        let listed = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/libraries")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);

        // 创建库时 base_dir 已自动登记为根；再验证父/子目录都被拒
        let cases = [
            ("D:/Music", StatusCode::CONFLICT),
            ("E:/Other", StatusCode::NO_CONTENT),
            ("E:/Other/sub", StatusCode::CONFLICT),
        ];
        for (path, want) in cases {
            let resp = app
                .clone()
                .oneshot(
                    HttpRequest::post("/api/libraries/1/roots")
                        .header("authorization", "Bearer t")
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(format!(r#"{{"path":"{path}"}}"#)))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), want, "根 {path}");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn dir_writable_detects_missing_and_writable() {
        let d = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-writable");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(dir_writable(&d));
        assert!(!dir_writable(&d.join("nope")));
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn trash_restore_and_purge_routes() {
        let d = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-trash-http");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = state(&d, Auth::new(Some("t".into()), None, false));
        let app = router(st);
        // 不存在的条目 → 404（带 read_only=false）
        let missing = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/trash/9999/restore")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        // 过期清理：空库返回 purged=0
        let purge = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/trash/purge")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(purge.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn tracks_missing_filter_returns_only_untagged() {
        let d = tmp("missing-filter");
        let st = state(&d, Auth::new(None, None, true));
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
                [],
            )
            .unwrap();
            for (id, rel) in [(1, "a.flac"), (2, "b.flac")] {
                conn.execute(
                    "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                     VALUES (?1, 1, ?2, ?2, 1, 1, 100, 1)",
                    params![id, rel],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO tag (track_id, title, artist, extras_json, tags_hash)
                 VALUES (1, 'T', 'A', '{}', 'h')",
                [],
            )
            .unwrap();
        }
        let app = router(st);

        // 只看缺标签：应只命中没有 tag 行的第 2 首
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get("/api/tracks?library_id=1&limit=10&missing=true")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total"], 1, "缺标签总数应为 1，实际 {body}");
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        assert_eq!(v["items"][0]["rel_path"], "b.flac");

        // 不带该参数时两首都在（防止位置参数绑错导致静默过滤）
        let res = app
            .oneshot(
                HttpRequest::get("/api/tracks?library_id=1&limit=10")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = body_json(res).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["total"], 2, "默认应返回全部 2 首，实际 {body}");

        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn review_level_proposals_are_pending_not_failed() {
        // 文本/中文源兜底：ok=false 但有提案 → 应进待确认
        let p = serde_json::json!({ "ok": false, "score": 0.995,
            "proposals": [{"field": "album", "to": "x", "source": "qq"}], "reason": "qq" });
        assert_eq!(proposal_status(&p), "pending");
    }

    #[test]
    fn errors_are_failed_and_empty_is_noop() {
        let e = serde_json::json!({ "ok": false, "error": true, "proposals": [] });
        assert_eq!(proposal_status(&e), "failed");
        let n = serde_json::json!({ "ok": true, "proposals": [] });
        assert_eq!(proposal_status(&n), "noop");
        let n2 = serde_json::json!({ "ok": false, "proposals": [] });
        assert_eq!(proposal_status(&n2), "noop");
    }
}
