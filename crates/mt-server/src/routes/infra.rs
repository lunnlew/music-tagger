//! 进程生命周期与 worker 基础设施：优雅关闭、心跳、启动恢复、任务 guard。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::Connection;
use rusqlite::params;
use std::sync::{Arc, Mutex};

use crate::AppState;
use crate::coversource;
use crate::trash;
use crate::{SHUTTING_DOWN, WORKER_STACK_BYTES, api_err, spawn_worker};

pub(crate) async fn shutdown_signal() {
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
pub(crate) fn is_transient_io(err: &str) -> bool {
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

pub(crate) fn shutting_down() -> bool {
    SHUTTING_DOWN.load(std::sync::atomic::Ordering::Relaxed)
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

/// 写盘 journal 的启动恢复结果（供 `/healthz?deep=1` 读取）。
///
/// 用静态量而不是 `AppState` 字段：启动恢复在 `AppState` 构造**之前**跑
/// （必须早于任何后台线程），而给 `AppState` 加字段会波及全部测试的构造点。
static JOURNAL_RECOVERED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static JOURNAL_SUSPICIOUS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// `(已收尾条数, 需人工关注条数)`。零表示本次启动没有 journal 残留。
pub(crate) fn journal_recovery_stats() -> (u32, u32) {
    (
        JOURNAL_RECOVERED.load(std::sync::atomic::Ordering::Relaxed),
        JOURNAL_SUSPICIOUS.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// 启动时的崩溃恢复。必须在任何后台线程启动之前同步执行：
/// 这些清理原来写在指纹 worker 里，`MT_NO_WORKERS` 一配就整段跳过，
/// `claimed` 与僵尸 job 会永久残留。
pub(crate) fn startup_recovery(conn: &rusqlite::Connection, data_dir: &std::path::Path) {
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
    // —— 写盘 journal 收尾（#1003）——
    // 上一次被硬杀时可能停在 prepared / swapped：音频旁留着 `<file>.mtpart`，
    // journal 永远不补记 done。`Journal::recover` 2026-11 就写好了，只是**没人调**
    // （docs/09-architecture-review.md §四）。它只碰 `data_dir/journal` 与 journal
    // 里记的 tmp 路径，不遍历库根，可以留在同步启动路径里。
    let jdir = data_dir.join("journal");
    let mut journal_recovered = 0u32;
    let mut journal_suspicious = 0u32;
    if jdir.is_dir() {
        match mt_tagger::journal::Journal::new(&jdir).and_then(|j| j.recover()) {
            Ok(rep) => {
                journal_recovered = (rep.removed_tmps.len() + rep.completed.len()) as u32;
                journal_suspicious = rep.suspicious.len() as u32;
                JOURNAL_RECOVERED.store(journal_recovered, std::sync::atomic::Ordering::Relaxed);
                JOURNAL_SUSPICIOUS.store(journal_suspicious, std::sync::atomic::Ordering::Relaxed);
                if journal_recovered > 0 || journal_suspicious > 0 {
                    tracing::info!(
                        removed_tmps = rep.removed_tmps.len(),
                        completed = rep.completed.len(),
                        suspicious = journal_suspicious,
                        "startup recovery: 写盘 journal"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "startup recovery: journal 恢复失败"),
        }
    }
    // 回收区对账搬到这里以外了：见下方 `trash_fixed = 0` 处的说明。
    // 封面索引对账：老库升级后目录里有封面但库里没记 → 补记；
    // 文件被手工删掉但库里还记着 → 清掉。「缺封面」筛选才可信。
    // （只碰 data_dir + 数据库，纯本地、毫秒级，留在同步路径没问题。）
    let (cover_added, cover_cleared) = coversource::reconcile_covers(conn, data_dir);
    // 回收区对账**不在这里做**：它要遍历库根，而 `Path::exists()` 对不可达的
    // `\\host\share\...` 会阻塞 60~70 秒。同步跑的话，NAS 一离线内嵌服务就永远
    // 走不到 bind，窗口只显示「无法连接本地服务」。
    // 它属于「崩溃残留清理」这类锦上添花的工作 —— 交给后台 worker
    // （`reconcile_trash_roots`，bind 之后异步跑），本地盘也照跑，只是晚几秒。
    let trash_fixed = 0usize;
    if claimed > 0
        || stale > 0
        || tmp_removed > 0
        || cover_added > 0
        || cover_cleared > 0
        || journal_recovered > 0
        || journal_suspicious > 0
    {
        tracing::info!(
            claimed_reset = claimed,
            stale_jobs = stale,
            temp_removed = tmp_removed,
            trash_fixed,
            applying,
            cover_added,
            cover_cleared,
            journal_recovered,
            journal_suspicious,
            "startup recovery"
        );
    }
}

impl AppState {
    /// 只读查询用独立连接：全局那把 `Mutex<Connection>` 一旦被慢查询或后台写入拖住，
    /// 会让所有 HTTP 接口排队（实测 20 个请求里 10 个超时）。
    pub(crate) fn read_conn(&self) -> Option<rusqlite::Connection> {
        let c = mt_db::open(&self.db_path).ok()?;
        // 只读连接不做 checkpoint、不开事务写：WAL 很大时首次读会尝试 checkpoint，
        // 那需要拿锁，能把一次只读请求拖到几十秒。
        let _ = c.execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA query_only = ON;");
        // 只读遇到写锁时**快失败**：干等 30 秒比立刻报错更糟（WAL 下读本不该被写阻塞，
        // 真被阻塞说明有长事务，快失败能立刻暴露问题）。
        let _ = c.busy_timeout(std::time::Duration::from_secs(2));
        Some(c)
    }
}

/// 回收区对账（**后台**跑）：修掉「文件已移动、库里没记账」的崩溃残留。
///
/// 为什么不在 `startup_recovery` 里同步做：它要遍历库根，而 `Path::exists()` 对
/// 不可达的 `\\host\share\...` 会阻塞 60~70 秒（实测）。同步做的话，一个离线 NAS
/// 就能让内嵌服务永远走不到 bind，桌面窗口只显示「无法连接本地服务（Failed to
/// fetch）」——用户完全无从下手（摘掉该库根行后同一库 47ms 启动完成，可作对照）。
///
/// 这里是后台 worker，阻塞是无害的：本地盘照常对账，网络盘在它可达之后再对账。
/// 返回（对账过的库根数, 修复条数）。
pub(crate) fn reconcile_trash_roots(conn: &rusqlite::Connection) -> (usize, usize) {
    let mut roots_done = 0usize;
    let mut fixed = 0usize;
    let Ok(mut stmt) = conn.prepare("SELECT library_id, path FROM library_root") else {
        return (0, 0);
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else {
        return (0, 0);
    };
    for (lib_id, root) in rows.flatten() {
        let p = std::path::Path::new(&root);
        if !p.exists() {
            // 不可达（离线网络盘 / 盘符没挂）→ 跳过。这里阻塞几十秒没关系，
            // 因为是后台线程，不挡任何 HTTP 请求。
            tracing::info!(root = %root, "trash reconcile: 库根不可达，跳过");
            continue;
        }
        roots_done += 1;
        fixed += trash::reconcile(conn, p, lib_id);
    }
    (roots_done, fixed)
}

/// 给 `root_id` 为空的历史行绑定根，让请求路径上的 `resolve_path` 不必探测文件系统。
///
/// 背景：`root_id` 为空时旧实现按根顺序 `Path::exists()` 探测，而调用方大多握着
/// 全局 `db` 锁；库根在网络盘上、盘离线时单首就阻塞 60~70 秒，那把锁是所有写接口
/// 共用的 → 整台服务失去响应（2026-12-11 实测：曲目页每次打开都会问「内嵌封面」，
/// 点两下「下一首」之后连 `/api/libraries` 都超时，界面「第 — / — 首」+ 按钮点不动）。
///
/// 这里在**后台线程**里做一次收敛：
/// - 单根库：直接按 SQL 绑那个根，一次探测都不做（绝大多数库是这种）；
/// - 多根库：根可达时逐首探测命中的根；根全不可达就整库跳过，下次启动再试。
///
/// 返回回填的行数。
pub(crate) fn backfill_track_roots(conn: &rusqlite::Connection) -> usize {
    let mut libs: Vec<i64> = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT library_id FROM track WHERE root_id IS NULL")
        && let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0))
    {
        libs.extend(rows.filter_map(Result::ok));
    }
    let mut fixed = 0usize;
    for lib in libs {
        let mut roots: Vec<(i64, String)> = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id",
        ) && let Ok(rows) = stmt.query_map(params![lib], |r| Ok((r.get(0)?, r.get(1)?)))
        {
            roots.extend(rows.filter_map(Result::ok));
        }
        if roots.is_empty() {
            continue;
        }
        // 单根库：不必探测，直接绑（盘离线也不影响「哪首属于哪个根」这个事实）
        if roots.len() == 1 {
            let rid = roots[0].0;
            fixed += conn
                .execute(
                    "UPDATE track SET root_id=?1 WHERE library_id=?2 AND root_id IS NULL",
                    params![rid, lib],
                )
                .unwrap_or(0);
            continue;
        }
        // 多根库：先看盘在不在，避免为几百首各等一次 60 秒超时
        if !roots.iter().any(|(_, p)| std::path::Path::new(p).exists()) {
            tracing::info!(library_id = lib, "track.root_id 回填跳过：库根都不可达");
            continue;
        }
        let mut rows: Vec<(i64, String)> = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT id, rel_path FROM track WHERE library_id=?1 AND root_id IS NULL")
            && let Ok(it) = stmt.query_map(params![lib], |r| Ok((r.get(0)?, r.get(1)?)))
        {
            rows.extend(it.filter_map(Result::ok));
        }
        for (id, rel) in rows {
            let hit = roots
                .iter()
                .find(|(_, base)| std::path::Path::new(base).join(&rel).exists());
            if let Some((rid, _)) = hit {
                fixed += conn
                    .execute(
                        "UPDATE track SET root_id=?1 WHERE id=?2 AND root_id IS NULL",
                        params![rid, id],
                    )
                    .unwrap_or(0);
            }
        }
    }
    fixed
}

/// 运维视图：配额、熔断、建议状态分布、指纹分布。
/// scoped 版本：和 `spawn_worker` 用同样的栈大小。
///
/// 真实事故：服务端补读标签 / 算指纹用的是 `sc.spawn(...)`（默认 2 MiB），
/// 而 CLI 的扫描线程是 64 MiB —— 这就是「CLI 不死、服务端在 NAS 扫描期间
/// 静默死亡」的差异。Windows 上栈溢出不产生 panic/stderr/事件日志，
/// 排查代价极高，所以把 scoped 路径也统一收口到这里。
#[allow(dead_code)]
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
    pub(crate) db: Arc<Mutex<Connection>>,
    pub(crate) job_id: i64,
    pub(crate) flag: Arc<std::sync::atomic::AtomicBool>,
    /// 任务是否已写过终态（done/failed）。`JobGuard` 用它决定要不要补写 failed。
    pub(crate) done: Arc<std::sync::atomic::AtomicBool>,
}

impl JobCtx {
    #[allow(dead_code)]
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
pub(crate) struct JobGuard(JobCtx);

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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(tag: &str) -> (rusqlite::Connection, std::path::PathBuf) {
        let base = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(tag);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let conn = mt_db::open_migrated(":memory:").unwrap();
        (conn, base)
    }

    /// 单根库：一条 SQL 绑完，**不探测**文件是否存在（库根离线也能收敛）。
    #[test]
    fn backfill_binds_single_root_without_probing() {
        let (conn, base) = tmp_db("root-backfill-single");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (id, library_id, path) VALUES (7, 1, ?1)",
            params![base.join("offline-root").to_string_lossy().to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
             VALUES (1, 1, NULL, 'k1', 'a/1.wma'), (2, 1, NULL, 'k2', 'a/2.wma')",
            [],
        )
        .unwrap();

        let fixed = backfill_track_roots(&conn);
        assert_eq!(fixed, 2, "两行都该绑定到唯一的活跃根");
        let roots: Vec<Option<i64>> = conn
            .prepare("SELECT root_id FROM track ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(roots, vec![Some(7), Some(7)]);

        let _ = std::fs::remove_dir_all(base);
    }

    /// 多根库：按「哪个根下真的有这个文件」绑定；已绑过的行不动。
    #[test]
    fn backfill_multi_root_binds_existing_and_keeps_bound() {
        let (conn, base) = tmp_db("root-backfill-multi");
        std::fs::create_dir_all(base.join("r1/a")).unwrap();
        std::fs::create_dir_all(base.join("r2/a")).unwrap();
        std::fs::write(base.join("r2/a/song.flac"), b"x").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (id, library_id, path) VALUES (1, 1, ?1), (2, 1, ?2)",
            params![
                base.join("r1").to_string_lossy().to_string(),
                base.join("r2").to_string_lossy().to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
             VALUES (1, 1, NULL, 'k1', 'a/song.flac'), (2, 1, 1, 'k2', 'a/song.flac')",
            [],
        )
        .unwrap();

        let fixed = backfill_track_roots(&conn);
        assert_eq!(fixed, 1, "只补 NULL 那行");
        let r1: Option<i64> = conn
            .query_row("SELECT root_id FROM track WHERE id=1", [], |r| r.get(0))
            .unwrap();
        let r2: Option<i64> = conn
            .query_row("SELECT root_id FROM track WHERE id=2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(r1, Some(2), "文件在 r2 下，应绑 r2");
        assert_eq!(r2, Some(1), "已有绑定不得改写");

        let _ = std::fs::remove_dir_all(base);
    }
}
