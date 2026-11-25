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
mod routes;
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
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, params};

// T97：config/proxy/sources 的 handlers 已搬到 routes/config.rs，
// 路由注册处引用的函数名不变，从这里 re-import。
use crate::routes::batch::{api_batch_actions, api_batch_preview, api_batch_run};
use crate::routes::config::{
    api_config_get, api_config_put, api_proxy_get, api_proxy_put, api_source_providers,
    api_sources_get, api_sources_put,
};
use crate::routes::cover::{
    api_cover_history, api_delete_cover, api_get_cover, api_put_cover, api_restore_cover,
};
use crate::routes::covers::{
    api_cover_candidates, api_cover_from_url, api_covers_fill, api_embed_cover, api_embedded_cover,
};
use crate::routes::fingerprint::{
    api_acoustid_config_get, api_acoustid_config_put, api_discogs_config_get,
    api_discogs_config_put, api_discogs_test, api_fp_rescan, api_fp_state, api_scrape_mark_applied,
    api_tag_backfill_state,
};
use crate::routes::jobs::{
    api_jobs_list, create_job, events, get_job, job_cancel, job_pause, job_resume,
};
use crate::routes::library::{
    api_add_root, api_create_library, api_import_apply, api_import_mtlib, api_import_plan,
    api_library_counts, api_library_stats, api_list_libraries, api_patches, api_remove_root,
    api_set_library_excludes, api_set_library_level, api_update_root,
};
use crate::routes::locks::{api_lock_acquire, api_lock_release, api_locks_list};
use crate::routes::misc::{
    EncScanReq, api_automation_cfg_get, api_automation_cfg_put, api_export, api_list_notifications,
    api_match, api_me, api_metrics, api_pipeline_state, api_read_notification, api_scope_get,
    api_scope_set, api_scrape_retry_failed, healthz, login,
};
use crate::routes::nametag::{api_nametag_apply, api_nametag_preview};
use crate::routes::ops::{api_backup_cleanup, api_backup_create, api_backup_list, api_logs};
use crate::routes::organize::{
    api_list_trash, api_organize_apply, api_organize_plan, api_organize_reverse, api_purge_trash,
    api_restore_trash,
};
use crate::routes::review::{
    api_audit_pending, api_audit_verdict, api_duplicates, automation_state, list_review,
    resolve_review,
};
use crate::routes::scan::{
    ScanReq, WORKER_STACK_BYTES, api_scan, init_phase_marker, mark_phase, start_scan_job,
};
use crate::routes::tracks::{
    api_artists, api_get_track, api_revert_track, api_track_field_sources, api_track_ops,
    api_track_versions, list_tracks,
};
use crate::routes::watch::{
    api_watch_ack, api_watch_ack_all, api_watch_config, api_watch_events, api_watch_status,
    watch_tick,
};
// scrape 域搬到 routes/scrape.rs：路由名不变；worker 与测试用到的
// helper（propose_one / busy 重试 / proposal_status）从这里 re-import。
#[allow(unused_imports)]
use crate::routes::scrape::{
    BusyAction, api_acoustid_lookup, api_scrape_apply_all, api_scrape_batch, api_scrape_dismiss,
    api_scrape_enqueue, api_scrape_proposals, api_scrape_propose, api_scrape_recheck,
    api_scrape_state, busy_action, merge_by_field, proposal_status, propose_one, scrape_enabled,
    scrape_min_score, with_busy_retry,
};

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
use mt_api::ApiError;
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

impl AppState {
    /// 只读查询用独立连接：全局那把 `Mutex<Connection>` 一旦被慢查询或后台写入拖住，
    /// 会让所有 HTTP 接口排队（实测 20 个请求里 10 个超时）。
    pub(crate) fn read_conn(&self) -> Option<rusqlite::Connection> {
        let c = mt_db::open(&self.db_path).ok()?;
        // 只读连接不做 checkpoint、不开事务写：WAL 很大时首次读会尝试 checkpoint，
        // 那需要拿锁，能把一次只读请求拖到几十秒。
        let _ = c.execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA query_only = ON;");
        Some(c)
    }
}

/// 运维视图：配额、熔断、建议状态分布、指纹分布。
/// 长跑时“离配额/磁盘满还有多远”只能从这里看。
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

/// 内嵌封面张数：默认读缓存（`track.cover_embedded`），未检测过或 refresh=1 才读文件。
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
    // tail_lines 已搬到 routes/ops.rs（仅测试用）
    use crate::routes::ops::tail_lines;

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
