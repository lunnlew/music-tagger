//! mt-server: axum 路由、鉴权、静态资源与容器形态。spec/SPEC-m-server.md / T27

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod acoustid;
mod album_shadow;
mod albumsource;
mod auth;
mod automation;
mod coversource;
mod discogssource;
mod duplicates;
mod encoding_scan;
mod fingerprint;
// 多源候选融合：纯函数实现在 mt-sources::fuse，这里只做 re-export
mod config;
#[allow(dead_code)]
mod fuse;
mod io;
mod iogov;
mod jobs;
mod libraries;
mod library_rules;
mod locks;
mod lyricsource;
mod matcher;
mod musicbrainz;
mod nfosource;
mod notify;
mod organize;
mod parallel;
mod patches;
mod policy;
mod process_util;
mod qqsource;
mod query_variants;
mod recognize_mode;
mod review;
mod routes;
mod scanim;
mod schedule;
mod shadow_report;
mod source_registry;
mod sources;
mod textsource;
mod trash;
mod watch;
mod watchdog;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::routes::scan::worker_conn;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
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
    api_discogs_config_put, api_discogs_test, api_fp_rescan, api_fp_state,
    api_scrape_mark_accepted, api_tag_backfill_state,
};
use crate::routes::gaps::{
    api_delete_library, api_delete_track, api_library_gap_items, api_library_gaps,
    api_track_mark_missing,
};
/// 静态资源来源：由宿主提供（桌面端用 Tauri 内嵌资源，Docker 用磁盘目录）。
///
/// 入参是相对 dist 根的路径（如 `index.html`、`assets/index-abc.js`）。
pub type AssetProvider = std::sync::Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

use crate::routes::infra::{
    JobFlow, NON_MUSIC_RANK_SQL, beat, beats_age, is_transient_io, shutdown_signal, shutting_down,
    spawn_job, startup_recovery,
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
    api_automation_cfg_get, api_automation_cfg_put, api_encoding_scan, api_export,
    api_list_notifications, api_match, api_me, api_metrics, api_pipeline_state,
    api_read_notification, api_scope_get, api_scope_set, api_scrape_retry_failed, healthz, login,
};
use crate::routes::nametag::{api_nametag_apply, api_nametag_preview};
use crate::routes::ops::{api_backup_cleanup, api_backup_create, api_backup_list, api_logs};
use crate::routes::organize::{
    api_list_trash, api_organize_apply, api_organize_plan, api_organize_reverse, api_purge_trash,
    api_restore_trash,
};
use crate::routes::review::{
    api_audit_pending, api_audit_verdict, api_automation_force_suspend,
    api_automation_manual_check, api_duplicates, api_duplicates_ignore, api_duplicates_restore,
    automation_state,
};
use crate::routes::scan::{
    ScanReq, WORKER_STACK_BYTES, api_scan, init_phase_marker, mark_phase, start_scan_job,
};
use crate::routes::static_assets::{
    api_window_control, dir_writable, mime_of, serve_bytes, serve_index,
};
// mt-app（桌面壳）通过 crate 根使用这个类型，必须 re-export
use crate::routes::tracks::{
    api_albums, api_artists, api_folders, api_get_track, api_revert_track, api_track_field_sources,
    api_track_ops, api_track_versions, list_tracks,
};
use crate::routes::watch::{
    api_watch_ack, api_watch_ack_all, api_watch_config, api_watch_events, api_watch_status,
    watch_tick,
};
use crate::routes::writefile::{api_write_file_apply, api_write_file_preview};
pub use process_util::hidden_command;
pub use routes::static_assets::WindowControl;
// scrape 域搬到 routes/scrape.rs：路由名不变；worker 与测试用到的
// helper（propose_one / busy 重试 / proposal_status）从这里 re-import。
#[allow(unused_imports)]
use crate::routes::scrape::{
    AutoApplyOutcome, BusyAction, api_acoustid_lookup, api_scrape_apply_all, api_scrape_batch,
    api_scrape_dismiss, api_scrape_enqueue, api_scrape_proposals, api_scrape_propose,
    api_scrape_recheck, api_scrape_resolved, api_scrape_restore, api_scrape_state,
    auto_apply_pending_proposal, busy_action, collect_multi_source_evidence, merge_by_field,
    proposal_status, propose_one, propose_one_typed, scrape_enabled, scrape_min_score,
    scrape_progress, with_busy_retry,
};

pub use auth::{Auth, AuthError};
pub use automation::{
    AutomationSnapshot, PrecisionBucket, auto_scan_due, breakdown, force_suspend,
    record_manual_check, record_sample, state_after,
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
pub use patches::{PatchError, accept_proposal, write_tags_to_file};
pub use policy::{Action, Level, PolicyInput, decide};
pub use review::budget_for;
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
pub fn spawn_worker<F>(name: &str, f: F) -> std::thread::JoinHandle<()>
where
    F: FnOnce() + Send + 'static,
{
    let mut b = std::thread::Builder::new().name(name.to_string());
    b = b.stack_size(WORKER_STACK_BYTES);
    b.spawn(f)
        .unwrap_or_else(|e| panic!("spawn worker {name} failed: {e}"))
}

async fn require_auth(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    // 客户端 IP 落到请求扩展：登录退避按来源分桶（#1004）。
    // 服务用 `into_make_service_with_connect_info` 起时才有值；没有就留空，
    // 由 `Auth` 退化成共享桶（仍限速，只是分不开来源）。
    if let Some(ci) = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    {
        let ip = ci.0.ip();
        req.extensions_mut().insert(ip);
    }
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

/// 带静态资源与 SPA 回退（/library 等深链统一回 index.html）。
pub fn router_with_static(state: AppState, dist: impl AsRef<Path>) -> Router {
    router_with_assets(state, Some(dist.as_ref().to_path_buf()), None)
}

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

/// 同 `router_with_assets`，但允许宿主接管窗口操作。
pub fn router_with_hooks(
    state: AppState,
    dist: Option<std::path::PathBuf>,
    assets: Option<AssetProvider>,
    window: Option<WindowControl>,
) -> Router {
    let dist = dist.map(|d| d.to_path_buf());
    // 兜底页要显示数据目录（排查「启动方式受限」时第一眼要看的东西），
    // state 随后整体移交给 routes::build，所以先取出来。
    let data_dir_for_err = state.data_dir.clone();
    // 静态资源的根必须是**规范化后**的绝对路径：下面每个请求都要拿它做
    // 「候选文件是否仍在 dist 之内」的判定（路径穿越，见 resolve_within）。
    // 只算一次：canonicalize 要走一次文件系统，不能每请求一次。
    let dist_root = dist.as_ref().and_then(|d| d.canonicalize().ok());
    let have_dir = dist
        .as_ref()
        .map(|d| d.join("index.html").exists())
        .unwrap_or(false);
    let app = crate::routes::build(state);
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
        let dist_root = dist_root.clone();
        let assets = assets.clone();
        let data_dir_for_err = data_dir_for_err.clone();
        async move {
            let rel = req.uri().path().trim_start_matches('/').to_string();
            // 未知的 /api/* 一律 404 JSON：绝不能落进 SPA 兜底回 index.html。
            // 否则前端写错一个接口名，拿到的是 200 + HTML，`res.json()` 抛错后
            // 界面表现成「数据为空」，排查成本极高。
            if rel.starts_with("api/") {
                return Ok::<_, std::convert::Infallible>(crate::api_err(
                    StatusCode::NOT_FOUND,
                    1,
                    format!("未知接口 /{rel}"),
                ));
            }
            // 1) 宿主注入的资源（桌面端）
            if let Some(assets) = assets.clone() {
                // provider 可能要等宿主就绪，放到阻塞线程里，别占着 runtime
                let rel2 = rel.clone();
                // 一起带回「这份字节是不是 index.html」：SPA 深链（/library、/settings）
                // 命中兜底时内容来自 index.html，MIME **必须**按 index.html 走
                // （text/html）。原来用请求路径推 MIME，`/library` 没有扩展名 →
                // application/octet-stream → 浏览器把页面当文件下载（刷新变下载）。
                //
                // 不能只靠「assets(rel) 返回 None」判断兜底：Tauri 的 AssetResolver
                // 自己就会对未知路径回 index.html 的字节（非 None）。实测 2.12.7：
                // `/library` 拿到的是 index.html 内容、`from_index=false` →
                // 又变回 octet-stream（刷新仍然下载）。所以按**字节是否等于
                // index.html** 来判定，不依赖解析器的缺失语义。
                let got = tokio::task::spawn_blocking(move || {
                    let index = assets("index.html");
                    match assets(&rel2) {
                        Some(direct) => {
                            let is_index = rel2.is_empty()
                                || rel2 == "index.html"
                                || index.as_ref().is_some_and(|idx| idx == &direct);
                            Some((direct, is_index))
                        }
                        None => index.map(|idx| (idx, true)),
                    }
                })
                .await
                .unwrap_or(None);
                return Ok::<_, std::convert::Infallible>(match got {
                    Some((bytes, from_index)) => {
                        serve_bytes(content_path_for(&rel, from_index), bytes)
                    }
                    // 宿主资源取不到不是「路径不存在」：整站都取不到，回一页
                    // 能照着做的说明，别给用户一张白纸（#1009）。
                    None => crate::routes::static_assets::assets_missing_page(&data_dir_for_err),
                });
            }
            // 2) 磁盘目录（Docker / 开发）
            let resp = if rel.is_empty() {
                serve_index(dist.as_deref().unwrap_or(std::path::Path::new("/"))).await
            } else {
                // 只有**规范化后仍在 dist 之内**的文件才读（路径穿越防护）。
                // 不在之内 / 不存在 → 一律走 index 兜底，与「未知路径」同一条路。
                let candidate = dist_root
                    .as_deref()
                    .and_then(|root| resolve_within(root, &rel));
                match candidate {
                    Some(path) => match tokio::fs::read(&path).await {
                        Ok(bytes) => ([(axum::http::header::CONTENT_TYPE, mime_of(&path))], bytes)
                            .into_response(),
                        Err(_) => {
                            serve_index(dist.as_deref().unwrap_or(std::path::Path::new("/"))).await
                        }
                    },
                    None => serve_index(dist.as_deref().unwrap_or(std::path::Path::new("/"))).await,
                }
            };
            Ok::<_, std::convert::Infallible>(resp)
        }
    }))
}

/// 把请求路径解析成 dist 内的真实文件；解析不到、或落在根之外 → `None`。
///
/// 为什么不能直接 `dist.join(rel)`：`Path::join` 不规范化，`..` 由操作系统在
/// `open` 时解析。实测（release 二进制）：`GET /../package.json` 能读走
/// `dist/` **同级**的文件，`GET /../../data/music-shelf.db` 能读走整个数据库；
/// 而 `/api` 之外的路径**不鉴权**（见 `require_auth`），容器形态
/// （`--bind 0.0.0.0`）下等于未鉴权任意文件读。
///
/// 判据用 canonicalize 之后的**前缀比较**，不用字符串过滤 `..`：符号链接、
/// Windows 的 `\`、`%2f` 解码差异都能被它一并覆盖。根自身必须是规范化的
/// 绝对路径（`router_with_hooks` 里算一次），否则 Windows 的 `\\?\` 前缀会让
/// 前缀比较失败。
fn resolve_within(root: &std::path::Path, rel: &str) -> Option<std::path::PathBuf> {
    // 先挡掉明显的绝对路径与 Windows 盘符/UNC：`join` 遇到它们会**丢弃** root。
    let p = std::path::Path::new(rel);
    if p.is_absolute() || rel.contains('\0') {
        return None;
    }
    if p.components().any(|c| {
        matches!(
            c,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        )
    }) {
        return None;
    }
    let real = root.join(p).canonicalize().ok()?;
    real.starts_with(root).then_some(real)
}

/// SPA 深链命中兜底时，MIME 必须按 **index.html** 推导，而不是按请求路径。
///
/// 实测事故：`GET /library` 回的是 index.html 的字节，但 MIME 按 `/library`
/// （无扩展名）推成 `application/octet-stream` → 浏览器把页面当文件下载，
/// 用户「刷新一下就变成下载」。`/settings` 同理。
fn content_path_for(rel: &str, from_index: bool) -> &str {
    if from_index || rel.is_empty() {
        "index.html"
    } else {
        rel
    }
}

/// 常驻刮削 worker 的下一项闸门：暂停/取消后不再领取新曲目。
///
/// 取消只写 job 表（`JobHub::cancel` 对未注册任务落库），所以 worker 每轮
/// 都要先看最新 scrape 任务的状态。以前完全没有这一步：cancel 后的下一次
/// 进度写又会把状态覆盖回 running，worker 继续处理下一首（#420）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrapeWorkerGate {
    Run,
    Wait,
}

fn scrape_worker_gate(conn: &Connection) -> ScrapeWorkerGate {
    match conn.query_row(
        "SELECT status FROM job WHERE kind = 'scrape' ORDER BY id DESC LIMIT 1",
        [],
        |r| r.get::<_, String>(0),
    ) {
        Ok(status) if status == "paused" || status == "cancelled" => ScrapeWorkerGate::Wait,
        _ => ScrapeWorkerGate::Run,
    }
}

/// 复用最近一条 scrape 任务；没有就新建。与原来的查询/插入语义一致。
fn ensure_scrape_job(conn: &Connection) -> rusqlite::Result<i64> {
    match conn.query_row(
        "SELECT id FROM job WHERE kind = 'scrape' ORDER BY id DESC LIMIT 1",
        [],
        |r| r.get(0),
    ) {
        Ok(id) => Ok(id),
        Err(_) => {
            conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('scrape', 'running', 0, 0, unixepoch())",
                [],
            )?;
            Ok(conn.last_insert_rowid())
        }
    }
}

/// 写常驻刮削进度；同时保住 paused/cancelled 终态。
///
/// 原 SQL 是 `CASE WHEN status='paused' THEN 'paused' ELSE 'running' END`，
/// 取消后下一首的进度写会把 cancelled 覆盖回 running（#420）。队列跑空时的
/// done 收尾也必须保留这两个用户显式状态。
fn scrape_job_write_progress(
    conn: &Connection,
    job_id: i64,
    processed: i64,
    total: i64,
) -> rusqlite::Result<()> {
    // 恢复运行时必须清掉上一轮的 error：启动清理会把僵尸 running 标成
    // failed +「进程中断（启动清理）」，worker 接着跑同一行 scrape 任务时如果
    // 只改 status，任务中心会同时看到「运行中」和旧错误，界面上同一任务既算
    // 运行中又算失败、还挂着过期错误文案。paused/cancelled 是用户显式终态，
    // 保留它们（连同 error）。
    conn.execute(
        "UPDATE job SET
           status = CASE WHEN status IN ('paused', 'cancelled') THEN status ELSE 'running' END,
           error = CASE WHEN status IN ('paused', 'cancelled') THEN error ELSE NULL END,
           progress = ?2, total = ?3, heartbeat_at = unixepoch()
         WHERE id = ?1",
        params![job_id, processed, total],
    )?;
    if processed >= total {
        conn.execute(
            "UPDATE job SET
               status = CASE WHEN status IN ('paused', 'cancelled') THEN status ELSE 'done' END,
               error = CASE WHEN status IN ('paused', 'cancelled') THEN error ELSE NULL END,
               heartbeat_at = unixepoch()
             WHERE id = ?1",
            params![job_id],
        )?;
    }
    Ok(())
}

/// worker 处理完一首后的进度落库路径：复用/创建 scrape 任务后写进度。
///
/// 把「ensure job + 写进度」收成一个可测 seam：用 cancelled 状态跑一遍，
/// 断言进度写不会把终态复活成 running（L2）。worker 不再直接拼 SQL。
fn scrape_worker_record_progress(conn: &Connection, processed: i64, total: i64) -> Option<i64> {
    let job_id = ensure_scrape_job(conn).ok()?;
    let _ = scrape_job_write_progress(conn, job_id, processed, total);
    Some(job_id)
}

/// 挑选下一首待刮削曲目；暂停/取消时返回 None（worker 低频轮询等待恢复）。
///
/// 选队 SQL 与拆分前逐字一致：有指纹的优先，无指纹的随后；failed 退避未到、
/// noop 已重排过的不再进队。
fn scrape_worker_next_track(
    conn: &Connection,
    shards: i64,
    shard: i64,
    scope: &str,
) -> Option<i64> {
    if scrape_worker_gate(conn) == ScrapeWorkerGate::Wait {
        return None;
    }
    conn.query_row(
        "SELECT t.id FROM track t
         LEFT JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
         WHERE t.id % ?1 = ?2
           AND (?3 = '' OR t.rel_path LIKE ?3 || '%')
           AND (
             NOT EXISTS (SELECT 1 FROM scrape_proposal sp WHERE sp.track_id = t.id)
             OR EXISTS (SELECT 1 FROM scrape_proposal sp
                        WHERE sp.track_id = t.id
                          AND (
                            (sp.status = 'failed'
                             AND sp.retry_count < 5
                             AND sp.next_retry_at <= unixepoch())
                            OR (sp.status = 'noop'
                                AND sp.fp_miss_retried = 0
                                AND json_extract(sp.payload, '$.fingerprint_miss') = 1)
                          ))
           )
         ORDER BY (f.track_id IS NULL), t.id LIMIT 1",
        params![shards, shard, scope],
        |r| r.get(0),
    )
    .ok()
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
    // 回收区对账放**后台**：它要遍历库根，`Path::exists()` 对不可达的网络盘会阻塞
    // 60~70 秒。同步做的话，NAS 一离线内嵌服务就走不到 bind，桌面窗口只剩
    // 「无法连接本地服务（Failed to fetch）」（实测：摘掉该库根行后 47ms 启动完成）。
    // 本地盘照常对账，只是晚几秒；网络盘等它可达再对账。
    {
        let wdb_path = wdb_path.clone();
        spawn_worker("trash-reconcile", move || {
            // 让接口先起来，别和启动路径抢 SQLite 写锁
            std::thread::sleep(std::time::Duration::from_secs(5));
            let Some(c) = worker_conn(&wdb_path) else {
                return;
            };
            let (roots, fixed) = crate::routes::infra::reconcile_trash_roots(&c);
            tracing::info!(roots, fixed, "trash reconcile 完成（后台）");
        });
    }
    // 历史行的 `root_id` 回填也放**后台**：`root_id` 为空时解析路径要探测库根，
    // 同样是网络盘会阻塞几十秒的活。回填完，请求路径上的 `resolve_path` 只查库不碰盘。
    {
        let wdb_path = wdb_path.clone();
        spawn_worker("root-id-backfill", move || {
            std::thread::sleep(std::time::Duration::from_secs(8));
            let Some(c) = worker_conn(&wdb_path) else {
                return;
            };
            let fixed = crate::routes::infra::backfill_track_roots(&c);
            if fixed > 0 {
                tracing::info!(fixed, "track.root_id 回填完成（后台）");
            }
        });
    }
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

    // 后台 worker 停滞告警（#1075）：每 60 秒用与 healthz deep 相同的口径检查；
    // 每个停滞 episode 只写一条 warn 通知，恢复后自动重置（不自动重启 worker）。
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            let mut tracker = notify::StallAlertTracker::default();
            loop {
                tick.tick().await;
                if shutting_down() {
                    break;
                }
                let stalled = crate::routes::misc::stalled_now();
                if let Some(names) = tracker.observe(&stalled) {
                    let body = notify::stall_body(&names);
                    let pushed = match st.db.lock() {
                        Ok(conn) => {
                            notify::push(&conn, "warn", "后台任务可能停滞", Some(&body)).is_ok()
                        }
                        Err(_) => false,
                    };
                    if pushed {
                        tracing::warn!(workers = %names.join(","), "worker stall alert notified");
                    } else {
                        // 落库失败不吞掉本 episode：回滚标记，下个 tick 重试（成功路径仍每 episode 1 条）
                        tracker.rearm();
                        tracing::warn!(
                            workers = %names.join(","),
                            "worker stall alert push failed; retry next tick"
                        );
                    }
                }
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
            // 每个 worker 一份 governor：各自只看自己的带宽，独立收敛。
            // 共用一个 limit 等于把总并发放大一倍（实测 NAS 上补标签从 5.3 掉到 2.1 首/秒）。
            let gov = std::sync::Arc::new(std::sync::Mutex::new(crate::iogov::IoGovernor::new(32)));
            tracing::info!(
                start_concurrency = 4,
                "fingerprint worker started（并发自适应：按实测带宽调）"
            );
            // 线程数不写死：配置给的是**上限**，实际每轮按实测带宽自适应
            // （iogov::limit）。NAS 上固定 16 线程反而比 8 慢（每首 calc_ms
            // 从 1.2s 涨到 14.6s，总吞吐不升反降），慢网上 16 线程更糟。
            let cap: usize = config::cached_i64("fp.threads")
                .filter(|n| *n > 0)
                .unwrap_or(8) as usize;
            // fp 是延迟受限的长尾任务：AIMD 收缩会把并发降到 4，实测吞吐从
            // ~0.7 掉到 ~0.2 首/秒。这里直接按配置并发跑，不让 governor 收缩
            // （配置上限仍由 fp.threads 控制）。
            let threads: usize = cap.clamp(1, 32);
            // claimed / 僵尸 job 的清理已收敛到 startup_recovery（启动时同步执行）
            // 复用一条连接：原来每轮都 open_migrated（含迁移检查），
            // 实测句柄数 121→172、吞吐随轮次衰减（104→36 首/分钟）。
            // 30 秒 busy_timeout：这个连接负责「抢占」（UPDATE ... RETURNING），
            // 是长事务 + 大量行锁；默认 5 秒会让它自己撞上扫描的写事务。
            let fp_conn = loop {
                if shutting_down() {
                    tracing::info!("fingerprint worker: 收到退出信号，收尾");
                    return;
                }
                match worker_conn(&wdb_path) {
                    Some(c) => break c,
                    None => {
                        tracing::warn!("fingerprint worker: 无法打开数据库，稍后重试");
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                }
            };
            // 目录可达性每轮重判：共享盘可能中途掉线，而掉线时每首都会"读不到"
            let music_root = music.clone();
            let mut job_id: Option<i64> = None;
            loop {
                beat("fp");
                // 音乐目录整体不可达（网络盘掉线）时，任何一首都会"读不到"，
                // 再跑下去就是把整库打成 missing 并永久排除。先停下等着。
                // 注意：exists 本身在 SMB/UNC 上也会挂，必须套看门狗。
                let root_gone = music_root.as_deref().is_some_and(|p| {
                    let p = p.to_path_buf();
                    // 超时按「仍在」处理：根目录 stat 慢不该把整个 fp worker 停掉；
                    // 单文件读有自己的看门狗。
                    match crate::watchdog::run_with_timeout(
                        crate::watchdog::WatchdogKind::Exists,
                        5,
                        move || p.exists(),
                    ) {
                        Ok(exists) => !exists,
                        Err(_) => false,
                    }
                });
                if root_gone {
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
                // 扫描（遍历）在跑时让路：两者都读同一块网络盘，并发会把
                // walk 拖到十几分钟（实测 74 秒 → 16 分钟只走了 11 万文件）。
                // 补标签 worker 一直有这道闸，指纹 worker 之前漏了。
                if let Some(c) = worker_conn(&wdb_path) {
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
                        match conn.prepare(&claim_sql) {
                            Ok(mut stmt) => match stmt
                                .query_map(params![threads as i64 * 8, scope], |r| {
                                    r.get::<_, i64>(0)
                                }) {
                                Ok(rows) => out = rows.filter_map(Result::ok).collect(),
                                Err(e) => tracing::warn!(error = %e, "fp claim query failed"),
                            },
                            Err(e) => {
                                tracing::warn!(error = %e, "fp claim prepare failed");
                            }
                        }
                        tracing::info!(claimed = out.len(), threads, "fp claim");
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
                        mark_phase(&format!("fingerprint: batch of {} tracks", claimed.len()));
                        // 「并行算 + 串行写」：worker 只读文件算指纹（结果走 channel），
                        // 写库由**唯一**的写线程串行做 —— fp 内部零写-写竞争。
                        // 之前 8 个 worker 各自连库逐首写，实测 1 次/分钟的
                        // `database is locked`（code=5），失败重试还要重算指纹。
                        let (tx, rx) = std::sync::mpsc::channel::<fingerprint::FpOutcome>();
                        for k in 0..threads {
                            let wdb = wdb_path.clone();
                            let music = music.clone();
                            let gov = gov.clone();
                            let chunk: Vec<i64> =
                                claimed.iter().skip(k).step_by(threads).copied().collect();
                            let tx = tx.clone();
                            if chunk.is_empty() {
                                continue;
                            }
                            // 不用 scope：fpcalc/metadata 任一挂住时 scope 退出要 join
                            // 泄漏线程，worker 会永久卡在批尾。detached 线程 + 按条数
                            // 收结果，坏文件最多拖 45s。
                            std::thread::Builder::new()
                                .stack_size(WORKER_STACK_BYTES)
                                .spawn(move || {
                                    let c = loop {
                                        if let Some(c) = worker_conn(&wdb) {
                                            break c;
                                        }
                                        if shutting_down() {
                                            return;
                                        }
                                        std::thread::sleep(std::time::Duration::from_secs(1));
                                    };
                                    for id in chunk {
                                        crate::beat("fp");
                                        let out = fingerprint::compute_one(
                                            &c,
                                            music.as_deref(),
                                            id,
                                            Some(&gov),
                                        );
                                        if tx.send(out).is_err() {
                                            break;
                                        }
                                    }
                                })
                                .expect("spawn fp compute failed");
                        }
                        drop(tx);
                        // 串行写：主线程收多少写多少；写失败重试 3 次回置 pending。
                        let results: std::sync::Mutex<Vec<(i64, fingerprint::FpBatch)>> =
                            std::sync::Mutex::new(Vec::new());
                        if let Some(c) = worker_conn(&wdb_path) {
                            for _ in 0..claimed.len() {
                                let Ok(out) = rx.recv_timeout(std::time::Duration::from_secs(45))
                                else {
                                    break;
                                };
                                let mut attempt = 0;
                                loop {
                                    match fingerprint::write_one(&c, &out) {
                                        Ok(rep) => {
                                            results
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .push((out.id, rep));
                                            break;
                                        }
                                        Err(e) => {
                                            attempt += 1;
                                            if attempt >= 3 {
                                                let code = match &e {
                                                    rusqlite::Error::SqliteFailure(f, _) => {
                                                        format!(" sqlite_code={}", f.extended_code)
                                                    }
                                                    _ => String::new(),
                                                };
                                                tracing::warn!(
                                                    track_id = out.id,
                                                    error = %e,
                                                    code = %code,
                                                    "fp write failed after retries -> pending"
                                                );
                                                let _ = c.execute(
                                                    "UPDATE track SET fp_status = 'pending' WHERE id = ?1",
                                                    params![out.id],
                                                );
                                                break;
                                            }
                                            std::thread::sleep(std::time::Duration::from_millis(
                                                500,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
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
            // 自动调度：fp / tags 轮换，scrape 始终放行。
            //
            // 之前为了吞吐改成两者同时跑；本地 50 首 WAV 复现了「tag 写库 +
            // fp 计算」同时进行时 worker 双双停住（DB/scope 交互），而分阶段
            // 单独跑都能完整结束。稳定优先，恢复 180s 轮换。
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
            // 线程数不写死：配置给的是**上限**，实际每轮按实测带宽自适应
            // （iogov::limit，与指纹 worker 共用一个账本——两者抢同一条出口带宽）。
            let cap: usize = config::cached_i64("tags.threads")
                .filter(|n| *n > 0)
                .unwrap_or(12) as usize;
            // 补标签每首的网络搬运量（读头 1MB + 尾 64KB），用于自适应并发的账本
            const HEAD_TAIL_BYTES: u64 = (1024 * 1024 + 64 * 1024) as u64;
            let gov = std::sync::Arc::new(std::sync::Mutex::new(crate::iogov::IoGovernor::new(12)));
            let threads: usize = gov
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .limit()
                .min(cap)
                .max(1);
            // 文件读不出（wma、伪装成 mp3 的残件等）会一直满足查询条件，
            // 进程内记住它们，避免每轮重读；同时写进 extras 持久化标记
            let mut skip: std::collections::HashSet<i64> = std::collections::HashSet::new();
            tracing::info!(
                threads,
                limit_cap = cap,
                "tag backfill worker started（并发自适应：按实测带宽调）"
            );
            // 上次进程被强杀时 job 会永远停在 running：这里按心跳清理一次，
            // 否则「扫描在跑」的判断永远为真，补标签会一直让路（实测卡死不动）
            if let Some(c) = worker_conn(&wdb) {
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
                if let Some(c) = worker_conn(&wdb) {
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
                    let Some(conn) = worker_conn(&wdb) else {
                        continue;
                    };
                    let Ok(mut stmt) = conn.prepare(
                        "SELECT t.id, r.path, t.rel_path FROM track t
                         JOIN library_root r ON r.library_id = t.library_id
                         LEFT JOIN tag g ON g.track_id = t.id
                         WHERE (g.track_id IS NULL
                                OR coalesce(g.extras_json,'') LIKE '%InferredFrom%'
                                -- 用户点过「复检不可读」：#1007 把历史误标的行重新入队
                                OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')
                           AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
                           -- 已经确认「文件没有内嵌标签」的不要再反复读：
                           -- 这类曲目保留文件名推断值，没有新东西可读，读过一次就够。
                           -- 例外：用户点了「复检」（RecheckRequested）——重读可能是为了
                           -- 纠正上次读出来的错值（例如历史版本写错的时长），必须放行。
                           AND (coalesce(g.extras_json,'') NOT LIKE '%NoEmbeddedTags%'
                                OR coalesce(g.extras_json,'') LIKE '%RecheckRequested%')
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
                // 原来这里有「指纹积压 >200 就把补标签降到 2 线程」的反直觉降级：
                // 积压越大越需要并发（网络盘延迟受限），越降越慢。
                // 现在两边各自按 fp.threads / tags.threads 走，调度层负责分配带宽。
                let _ = fp_backlog;

                let total = batch.len();
                let mut written = 0usize;
                let mut bad = 0usize;
                let (tx, rx) = std::sync::mpsc::channel::<(
                    i64,
                    String,
                    Result<mt_tagger::ReadResult, String>,
                )>();
                mark_phase(&format!("read-tags: batch of {} tracks", batch.len()));
                for k in 0..threads {
                    let tx = tx.clone();
                    let gov = gov.clone();
                    let chunk: Vec<(i64, String, String)> =
                        batch.iter().skip(k).step_by(threads).cloned().collect();
                    if chunk.is_empty() {
                        continue;
                    }
                    std::thread::Builder::new()
                        .stack_size(WORKER_STACK_BYTES)
                        .spawn(move || {
                            for (id, root, rel) in chunk {
                                let path = std::path::Path::new(&root).join(&rel);
                                // 网络盘：先整块顺序读（快），再从内存解析
                                // 只读头尾：WMA 走 ASF 解析、mp3 的 ID3v1 从尾部读；
                                // 比整块读省掉 O(文件大小) 的网络传输
                                //
                                // 例外：MP4 的 moov 在尾部且超出尾读窗口时，头尾读
                                // 拿不到标签。这里**不能**当成「不可读」打标记——
                                // 补标签是每首一次的动作，整读一次就好；打了
                                // UnreadableFormat 会永久放弃这些曲目（实测库里
                                // 1400 个 m4a 里就有一批 moov 在尾部的大文件）。
                                let read = crate::watchdog::run_with_timeout(
                                    crate::watchdog::WatchdogKind::TagRead,
                                    crate::watchdog::TAG_READ_TIMEOUT_SECS,
                                    move || {
                                        let mut full_read = 0u64;
                                        let parsed = match mt_tagger::read_head_tail(&path) {
                                            Ok(r) => Ok(r),
                                            Err(mt_tagger::ReadError::TagsMayBeAtEnd) => {
                                                full_read = std::fs::metadata(&path)
                                                    .map(|m| m.len())
                                                    .unwrap_or(0);
                                                mt_tagger::read_file(&path)
                                                    .map_err(|e| e.to_string())
                                            }
                                            Err(e) => Err(e.to_string()),
                                        };
                                        (parsed, full_read)
                                    },
                                );
                                let (parsed, full_read) = match read {
                                    Ok(v) => v,
                                    Err(e) => {
                                        tracing::warn!(
                                            track_id = id,
                                            rel = %rel,
                                            error = %e,
                                            "tag backfill: 读超时，标瞬态失败并继续下一首"
                                        );
                                        (Err(e.to_string()), 0)
                                    }
                                };
                                // 上报实际搬运量给自适应并发（头 1MB + 尾 64KB）
                                gov.lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .observe(HEAD_TAIL_BYTES + full_read);
                                if tx.send((id, rel, parsed)).is_err() {
                                    break;
                                }
                                crate::beat("tags");
                            }
                        })
                        .expect("spawn tag reader failed");
                }
                drop(tx);

                // 先把这一批的读结果**全部收完**，再开写事务。
                // 之前是先 BEGIN IMMEDIATE 再 `for ... in rx`：网络盘一次读
                // 几秒到几十秒，写锁就跟着被占住，指纹 writer 一直等锁；
                // 指纹 writer 不写，fp 队列又反过来拖住读，最后两个 worker
                // 都停在首批（NAS 实测：tag 50 / fp 128 后双双静默）。
                let mut incoming: Vec<(i64, String, Result<mt_tagger::ReadResult, String>)> =
                    Vec::new();
                // 不再用 scope join 读线程：读超时线程会泄漏，scope 退出时
                // 反而把 worker 卡在 join 上。按本批条数收结果，单条最多等 45s。
                for _ in 0..total {
                    match rx.recv_timeout(std::time::Duration::from_secs(45)) {
                        Ok(item) => {
                            incoming.push(item);
                            crate::beat("tags");
                        }
                        Err(_) => break,
                    }
                }
                let Ok(conn) = mt_db::open_migrated(&wdb) else {
                    tracing::warn!("tag backfill: 打开写连接失败，稍后重试");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                };
                // BEGIN IMMEDIATE：这是明确的写事务。用 deferred 的话，
                // 事务里"先读后写"升级写锁失败会立刻返回 SQLITE_BUSY，
                // 而且失败被吞掉时事务会一直挂着——写锁分钟级不释放。
                //
                // 拿不到写锁时**不能直接退出 worker**：并发提高后（自适应并发、
                // 指纹与补标签同时跑）写锁争用会变常见，一次 SQLITE_BUSY 就把
                // 后台补标签永久停掉（实测 NAS 上补标签只跑了 96 首就再无进展）。
                // 这里退避重试，让 worker 自己活下来。
                let mut began = false;
                'retry: {
                    for attempt in 0..6 {
                        match conn.execute_batch("BEGIN IMMEDIATE") {
                            Ok(()) => {
                                began = true;
                                break 'retry;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    error = %e,
                                    attempt,
                                    "tag backfill: BEGIN 失败，退避重试"
                                );
                                std::thread::sleep(std::time::Duration::from_millis(
                                    500 * (attempt as u64 + 1),
                                ));
                            }
                        }
                    }
                }
                if !began {
                    tracing::warn!("tag backfill: 连续拿不到写锁，本轮放弃（下一轮再来）");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                }
                let mut tx_broken = false;
                let mut transient = 0usize;
                // Q20：事务里同步 tag 行，事务提交后逐条补建标签级版本。
                // save_version_with_snapshot 内部会开事务，不能嵌在 BEGIN IMMEDIATE 里。
                let mut versioned: Vec<(i64, mt_core::TagSet)> = Vec::new();
                for (id, rel, parsed) in incoming {
                    crate::beat("tags");
                    match parsed {
                        Ok(r) => {
                            // 扫描入库时为了 SMB 性能不 stat（`fetch_metadata=false`），
                            // `track.file_size` 因此恒为 0。重复文件页按大小算
                            // 「建议保留 / 可回收」会给出相反结论，所以在这里补一次：
                            // 补标签本来就要打开这个文件读头尾，stat 几乎不增加成本，
                            // 也不会把「每文件一次往返」加回目录遍历。
                            crate::scanim::backfill_file_meta(&conn, &batch, id, &rel);
                            if r.duration_sec > 0 {
                                // 不用 `AND duration_sec = 0`：时长是**从文件量出来的**，
                                // 文件里的值永远比库里旧值可信。历史版本写错过一批
                                // （434 首里 175 首都是 157 秒），复检重读时必须能覆盖，
                                // 否则错误值永远修不掉。
                                let _ = conn.execute(
                                    "UPDATE track SET duration_sec = ?2 WHERE id = ?1",
                                    params![id, r.duration_sec],
                                );
                            }
                            // 文件读成功、但文件里**本来就没有内嵌标签**（网易云 wma 这类：
                            // ASF 的 Content Description 长度全为 0）。
                            // 处理方式：保留文件名推断出来的标题/专辑，另记一个**准确**的
                            // 标记 NoEmbeddedTags（不是「不可读」——文件是好的，只是没标签），
                            // 并清掉历史上误标的 UnreadableFormat。
                            // 必须落库：否则这些曲目永远满足批次条件，worker 会反复重读
                            // 同一批（实测卡在第 96 首不动）。
                            if r.tags == mt_core::TagSet::default() {
                                let mut t = crate::scanim::inferred_tags(&rel);
                                t.extras.remove("UnreadableFormat");
                                t.extras.insert(
                                    "NoEmbeddedTags".to_string(),
                                    "文件没有内嵌标签（标签来自文件名）".to_string(),
                                );
                                let _ = crate::scanim::upsert_tag(&conn, id, &t);
                                written += 1;
                                continue;
                            }
                            let needs_version =
                                crate::scanim::should_backfill_tag(&conn, id, &r.tags)
                                    .unwrap_or(false);
                            if crate::scanim::upsert_tag(&conn, id, &r.tags).is_ok() {
                                written += 1;
                                if needs_version {
                                    // 真实标签补进库 = 一次标签级变更，必须能回退（Q20）
                                    versioned.push((id, r.tags.clone()));
                                }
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
                            //
                            // 但「格式本身没有解析器」（`.tak` 这类只入库的格式）
                            // 不是文件损坏：按 NoEmbeddedTags 处理，让文件名推断的
                            // 结果正常参与后续匹配，而不是永久标记成不可读。
                            let ext = std::path::Path::new(&rel)
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("");
                            if !mt_tagger::formats::ext_is_readable(ext) {
                                let mut t = crate::scanim::inferred_tags(&rel);
                                t.extras.remove("UnreadableFormat");
                                t.extras.insert(
                                    "NoEmbeddedTags".to_string(),
                                    "格式没有标签解析器（标签来自文件名）".to_string(),
                                );
                                let _ = crate::scanim::upsert_tag(&conn, id, &t);
                                written += 1;
                                continue;
                            }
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
                    if written + bad > 0 && (written + bad).is_multiple_of(50) {
                        tracing::info!(
                            written,
                            bad,
                            transient,
                            "tag backfill: progress（逐批可见，避免整批静默）"
                        );
                        // COMMIT 失败必须 ROLLBACK：失败后事务仍处于活跃状态，
                        // 继续 BEGIN 会失败、事务无限膨胀、写锁永不释放。
                        if let Err(e) = conn.execute_batch("COMMIT") {
                            tracing::warn!(error = %e, "tag backfill: COMMIT 失败，回滚");
                            let _ = conn.execute_batch("ROLLBACK");
                            tx_broken = true;
                            break;
                        }
                        tracing::debug!(written, bad, "tag backfill: COMMIT 完成");
                        // 版本在事务外补建（Q20）：**一批一个 commit**，
                        // N 条标签级版本挂在同一个 commit 下（§21.1）。
                        let items: Vec<(i64, mt_core::TagSet)> = std::mem::take(&mut versioned);
                        tracing::debug!(count = items.len(), "tag backfill: 版本补建开始");
                        if let Err(e) = crate::scanim::record_backfill_versions(&conn, &items, None)
                        {
                            tracing::warn!(count = items.len(), error = %e, "tag backfill: 标签级版本补建失败");
                        }
                        tracing::debug!(count = items.len(), "tag backfill: 版本补建完成");
                        // 公平性：tag 每 50 条 COMMIT 后立刻 BEGIN，指纹 writer 会
                        // 一直抢不到写锁（NAS 实测 fp 从 256 后完全不动）。让出一个
                        // 短窗口，让排队的 fp writer 先写。
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        tracing::debug!("tag backfill: 重新 BEGIN");
                        if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
                            tracing::warn!(error = %e, "tag backfill: 重新 BEGIN 失败");
                            tx_broken = true;
                            break;
                        }
                        tracing::debug!("tag backfill: BEGIN 完成");
                    }
                }
                if !tx_broken && let Err(e) = conn.execute_batch("COMMIT") {
                    tracing::warn!(error = %e, "tag backfill: 收尾 COMMIT 失败，回滚");
                    let _ = conn.execute_batch("ROLLBACK");
                }
                if !tx_broken {
                    // 收尾批次同样**一个 commit**（§21.1）
                    let items: Vec<(i64, mt_core::TagSet)> = std::mem::take(&mut versioned);
                    if let Err(e) = crate::scanim::record_backfill_versions(&conn, &items, None) {
                        tracing::warn!(count = items.len(), error = %e, "tag backfill: 标签级版本补建失败");
                    }
                }
                // 注意：同一表达里两次 gov.lock() 会自锁死（guard 临时量活到语句结束）——
                // 曾让 tag worker 在首批完成后永久卡在这里（#1065）。
                let (concurrency, observed_bps) = {
                    let mut g = gov.lock().unwrap_or_else(|e| e.into_inner());
                    (g.limit(), g.observed_bps())
                };
                tracing::info!(
                    total,
                    written,
                    bad,
                    concurrency,
                    observed_bps,
                    "tag backfill batch（并发自适应）"
                );
                // 批间也让一次写锁，避免长期占着 BEGIN 把 fp writer 饿死。
                std::thread::sleep(std::time::Duration::from_millis(200));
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
        // 线程数统一由 config::scrape_threads() 给：带 1–16 的硬边界，
        // 库里留着上次版本写进去的 0/1000 也不会变成「不开线程」或线程风暴。
        let shards: i64 = config::scrape_threads();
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
                // 每个分片持一条长连接，线程内复用：原来每处理一首就
                // `open_migrated`（升级前备份探测 + 3 条 PRAGMA + 迁移检查），
                // 7 万首就是 7 万次连接 churn。rusqlite 连接不能跨线程共享，
                // 所以像指纹 worker 那样每路各开一条；`worker_conn` 自带 30 秒
                // busy_timeout 且关闭自动 checkpoint，避免和主写连接抢锁。
                let scrape_conn = loop {
                    if shutting_down() {
                        tracing::info!("scrape worker: 收到退出信号，收尾");
                        return;
                    }
                    match worker_conn(&wdb_path) {
                        Some(c) => break c,
                        None => {
                            tracing::warn!("scrape worker: 打开数据库失败，稍后重试");
                            std::thread::sleep(std::time::Duration::from_secs(2));
                        }
                    }
                };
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
                        scrape_worker_next_track(&conn, shards, shard, &scope)
                    };
                    let Some(track_id) = next else {
                        // 没有待处理项：低频轮询，等新的扫描结果
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        continue;
                    };
                    let outcome = {
                        // 用分片自己的长连接：propose_one 内部有网络请求
                        // （AcoustID 1-4s + MusicBrainz 1.1s），持着全局 Mutex 会把
                        // 其它刮削线程和 HTTP 全卡住；连接本身只在分片线程内用。
                        propose_one_typed(&scrape_conn, track_id, scrape_min_score(), false)
                    };
                    let (payload, log_msg, quota_exceeded) = match outcome {
                        Ok(out) => {
                            let mut v = out.to_payload();
                            v["at"] = serde_json::json!(
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0)
                            );
                            (v.to_string(), out.log_line(), false)
                        }
                        Err(e) => {
                            let quota_exceeded = e.is_quota_exceeded();
                            let log_msg = e.to_string();
                            tracing::warn!(track_id, error = %log_msg, "scrape item failed");
                            // 记录失败原因，避免同一首反复重试打第三方
                            (
                                serde_json::json!({ "ok": false, "error": true, "reason": log_msg.clone(), "proposals": [] })
                                    .to_string(),
                                log_msg,
                                quota_exceeded,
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
                        // noop + fingerprint_miss 另用 fp_miss_retried 只重排一次。
                        let prev: i64 = conn
                            .query_row(
                                "SELECT coalesce(retry_count, 0) FROM scrape_proposal WHERE track_id = ?1",
                                params![track_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        let backoff: i64 = if status == "failed" && prev < 5 {
                            if quota_exceeded {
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
                        "INSERT INTO scrape_proposal (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 0, 0, 0, unixepoch())
                         ON CONFLICT(track_id) DO UPDATE SET
                           status = excluded.status, score = excluded.score,
                           payload = excluded.payload,
                           retry_count = CASE WHEN excluded.status = 'failed'
                                              THEN scrape_proposal.retry_count + 1 ELSE 0 END,
                           next_retry_at = CASE WHEN excluded.status = 'failed'
                                                THEN unixepoch() + ?5 ELSE 0 END,
                           fp_miss_retried = CASE WHEN excluded.status = 'noop'
                                                  AND json_extract(excluded.payload, '$.fingerprint_miss') = 1
                                                  THEN 1 ELSE 0 END,
                           updated_at = unixepoch()",
                        params![track_id, status, score, payload, backoff],
                    );
                        // 字段级来源：只记有实际提案的字段；score 作为该字段的置信度。
                        // 独立成 seam，便于回归测试覆盖 payload → tag_field_source。
                        if status == "pending" {
                            record_scrape_field_sources(&conn, track_id, parsed.as_ref(), score);
                            // #1022：用户配置了 L1+ 时，产出建议后立即按同一套写入
                            // 门控尝试落库（只写库、不碰文件）；L0 仍只产建议。
                            match auto_apply_pending_proposal(&conn, track_id) {
                                AutoApplyOutcome::Applied => {
                                    tracing::info!(track_id, "scrape auto-apply: 已写库（待写盘）")
                                }
                                AutoApplyOutcome::Kept => {
                                    tracing::debug!(
                                        track_id,
                                        "scrape auto-apply: 被门控拦下，留待复核"
                                    )
                                }
                                AutoApplyOutcome::Noop => {
                                    tracing::debug!(track_id, "scrape auto-apply: 无需改动")
                                }
                                AutoApplyOutcome::LevelZero => {}
                                AutoApplyOutcome::NotPending => {}
                                AutoApplyOutcome::Error(e) => {
                                    tracing::warn!(track_id, error = %e, "scrape auto-apply 失败，保留提案")
                                }
                            }
                        }
                    }
                    tracing::info!(track_id, result = %log_msg, "scrape item done");

                    // 进度写进 job 表：任务中心能看到，暂停/取消也能通过现有接口生效。
                    // 分母/分子用与 `/api/scrape/state` 同一个 scrape_progress 口径
                    // （只数有 chromaprint 指纹的曲目），避免非指纹来源把进度顶过 100%。
                    if let Ok(conn) = db.lock() {
                        let (total, processed, _recent) = scrape_progress(&conn);
                        // 复用同一条 scrape 任务（没有就建），避免每首新建一行。
                        // 进度写保住 cancelled/paused：取消后不得把终态改回 running。
                        let job_id = scrape_worker_record_progress(&conn, processed, total);
                        // 暂停：等用户恢复（现有 /api/jobs/{id}/pause|resume）
                        let paused: bool = job_id.is_some_and(|id| {
                            conn.query_row(
                                "SELECT status = 'paused' FROM job WHERE id = ?1",
                                params![id],
                                |r| r.get(0),
                            )
                            .unwrap_or(false)
                        });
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
    // `into_make_service_with_connect_info`：登录退避要按客户端 IP 分桶（#1004）。
    // 不加这层时 `ConnectInfo` 取不到值，`Auth` 会退化成共享桶（仍限速，但会误伤）。
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        shutdown_signal().await;
        tracing::info!("收到退出信号，开始优雅关闭");
        SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    })
    .await?;
    Ok(())
}

/// 刮削提案的字段级来源写入：payload → tag_field_source。
/// 只有 `status == "pending"` 的提案会走到这里；调用方负责该判断。
fn record_scrape_field_sources(
    conn: &Connection,
    track_id: i64,
    parsed: Option<&serde_json::Value>,
    score: Option<f64>,
) {
    if let Some(arr) = parsed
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
            // `extra:` 是内部字段名（Discogs 等候选写成 `extra:label`），
            // 详情面板按裸 key 查字段来源；不归一化则来源徽标不可见（#254）。
            let field = field.strip_prefix("extra:").unwrap_or(field);
            let _ =
                mt_db::repo::record_field_source(conn, track_id, field, src, score.unwrap_or(0.0));
        }
    }
}

#[cfg(test)]
mod tests;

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

pub(crate) fn api_err(status: StatusCode, code: u32, msg: impl Into<String>) -> Response {
    (
        status,
        Json(ApiError {
            code,
            message: msg.into(),
        }),
    )
        .into_response()
}

#[cfg(test)]
mod scrape_lifecycle_tests {
    use super::*;

    fn job_status(conn: &Connection, job_id: i64) -> String {
        conn.query_row("SELECT status FROM job WHERE id=?1", params![job_id], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn insert_job(conn: &Connection, status: &str) -> i64 {
        conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES ('scrape', ?1, 0, 10, unixepoch())",
            params![status],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    /// #420：临时探针已实测旧 SQL 会把 cancelled 覆盖成 running；本用例锁死修复：
    /// 进度写与队列跑空收尾都不得把 cancelled/paused 复活成 running/done。
    #[test]
    fn scrape_progress_write_keeps_cancelled_and_paused_terminal() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");

        let cancelled = insert_job(&conn, "cancelled");
        scrape_job_write_progress(&conn, cancelled, 3, 10).unwrap();
        assert_eq!(
            job_status(&conn, cancelled),
            "cancelled",
            "取消后的进度写不得把终态改回 running"
        );
        // 队列跑空也一样：不能从 cancelled 改写成 done。
        scrape_job_write_progress(&conn, cancelled, 10, 10).unwrap();
        // 终态稳定由 SQL 的 CASE 直接保证（单连接同线程，无需观察窗重断言）。
        assert_eq!(job_status(&conn, cancelled), "cancelled");

        let paused = insert_job(&conn, "paused");
        scrape_job_write_progress(&conn, paused, 4, 10).unwrap();
        assert_eq!(job_status(&conn, paused), "paused");

        let running = insert_job(&conn, "running");
        scrape_job_write_progress(&conn, running, 4, 10).unwrap();
        assert_eq!(job_status(&conn, running), "running");
        scrape_job_write_progress(&conn, running, 10, 10).unwrap();
        assert_eq!(
            job_status(&conn, running),
            "done",
            "正常跑完仍应收尾为 done"
        );
    }

    /// L2：worker 的「处理完一首 → 写进度」路径必须也保住 cancelled。
    ///
    /// 变异自证：把进度写 CASE 里的 'cancelled' 去掉，本用例立刻红（终态被
    /// 改回 running）。
    #[test]
    fn scrape_worker_progress_path_preserves_cancelled_status() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        let job_id = insert_job(&conn, "cancelled");
        assert_eq!(
            scrape_worker_record_progress(&conn, 3, 10),
            Some(job_id),
            "应复用已有 scrape 任务"
        );
        assert_eq!(job_status(&conn, job_id), "cancelled");
        let progress: i64 = conn
            .query_row(
                "SELECT progress FROM job WHERE id=?1",
                params![job_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(progress, 3);
    }

    /// P2：启动清理把上次进程中断的 running scrape 任务标成 failed + 错误；
    /// 重启后 worker 复用同一行继续跑时，必须回到「running 且无错误」，
    /// 不能让任务中心同时看到「运行中」和过期错误（缺陷：同一任务既算运行中又算失败）。
    #[test]
    fn worker_progress_clears_error_left_by_startup_recovery() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        let job_id = insert_job(&conn, "running");
        let data_dir =
            std::env::temp_dir().join(format!("mt-scrape-revive-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        crate::routes::infra::startup_recovery(&conn, &data_dir);
        let error_of = |conn: &Connection, id: i64| -> Option<String> {
            conn.query_row("SELECT error FROM job WHERE id=?1", params![id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(job_status(&conn, job_id), "failed");
        assert_eq!(
            error_of(&conn, job_id).as_deref(),
            Some("进程中断（启动清理）")
        );

        // 重启后 worker 处理一首：同一行复跑 → running，旧错误必须清掉。
        assert_eq!(scrape_worker_record_progress(&conn, 3, 10), Some(job_id));
        assert_eq!(job_status(&conn, job_id), "running");
        assert_eq!(
            error_of(&conn, job_id),
            None,
            "恢复运行的任务不能还挂着上一轮的错误"
        );

        // 跑完 → done，同样不带旧错误。
        assert_eq!(scrape_worker_record_progress(&conn, 10, 10), Some(job_id));
        assert_eq!(job_status(&conn, job_id), "done");
        assert_eq!(error_of(&conn, job_id), None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// L2：worker 的进度落库必须经过可测 seam，不能把调用点悄悄删掉。
    ///
    /// 用 concat! 拆开字面量，避免守卫自身源码把完整调用串“造”出来。
    #[test]
    fn scrape_worker_calls_the_progress_seam() {
        let src = include_str!("lib.rs");
        let call = concat!(
            "let job_id = ",
            "scrape_worker_record_progress(&conn, processed, total);"
        );
        assert!(
            src.contains(call),
            "worker 处理完一首后必须调用 scrape_worker_record_progress，否则进度与终态保护不再生效"
        );
    }

    /// 迭代 10 / P2-9：刮削分片必须在线程启动时开**一条**长连接（worker_conn），
    /// 不得在每首循环里 `open_migrated`；进度必须走与 `/api/scrape/state`
    /// 同一个 scrape_progress 口径（P1-9）。
    #[test]
    fn scrape_worker_reuses_one_connection_per_shard_and_shares_progress_scope() {
        let src = include_str!("lib.rs");
        let start = src
            .find("// 后台刮削：")
            .expect("lib.rs 应有后台刮削 worker 段");
        let end = src[start..]
            .find("tracing::info!(\n        elapsed_ms")
            .map(|i| start + i)
            .expect("后台刮削段后面应接启动完成日志");
        let section = &src[start..end];

        let per_track = concat!("mt_db::", "open_migrated(&wdb_path)");
        assert!(
            !section.contains(per_track),
            "刮削分片不得每处理一首就重开数据库连接"
        );
        let once = concat!("worker_conn(", "&wdb_path)");
        assert_eq!(
            section.matches(once).count(),
            1,
            "每个刮削分片应只开一条 worker_conn 长连接（线程内复用）"
        );
        let progress_call = concat!(
            "let (total, processed, _recent) = ",
            "scrape_progress(&conn);"
        );
        assert!(
            section.contains(progress_call),
            "worker 写进 job 表的进度必须走 scrape_progress 的同一口径"
        );
    }

    /// #420：取消/暂停后常驻 worker 不得再领取新曲目；恢复 running 后才能继续。
    ///
    /// 变异自证：去掉 `scrape_worker_next_track` 里的闸门判断
    /// （`scrape_worker_gate(...) == Wait` 时 return None），本用例立刻红
    /// （取消后仍会领取新曲目）。
    #[test]
    fn scrape_worker_does_not_claim_new_track_after_cancel_or_pause() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key)
             VALUES (1, 1, 'a.mp3', 'a.mp3')",
            [],
        )
        .unwrap();

        let job = insert_job(&conn, "cancelled");
        assert_eq!(
            scrape_worker_next_track(&conn, 1, 0, ""),
            None,
            "取消后不得再领取新曲目"
        );
        assert_eq!(scrape_worker_gate(&conn), ScrapeWorkerGate::Wait);

        conn.execute("UPDATE job SET status='paused' WHERE id=?1", params![job])
            .unwrap();
        assert_eq!(
            scrape_worker_next_track(&conn, 1, 0, ""),
            None,
            "暂停后同样不得领取新曲目"
        );

        conn.execute("UPDATE job SET status='running' WHERE id=?1", params![job])
            .unwrap();
        assert_eq!(
            scrape_worker_next_track(&conn, 1, 0, ""),
            Some(1),
            "恢复 running 后应继续领取"
        );
    }
}

#[cfg(test)]
mod quota_classification_guard {
    #[test]
    fn worker_does_not_classify_quota_by_chinese_text() {
        let worker = include_str!("lib.rs");
        // concat! 拆开字面量，避免守卫自身的源码把它当成违规命中。
        let legacy = concat!("contains(\"", "已达上限", "\")");
        assert!(
            !worker.contains(legacy),
            "刮削 worker 必须按类型判别 AcoustID 配额耗尽，不得依赖人可读文案"
        );
    }
}
