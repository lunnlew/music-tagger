//! 扫描（scan）域：启动扫描任务、手动触发、阶段标记。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::notify;
use crate::scanim;
use crate::{JobFlow, spawn_job};

/// 库根可达性探测的超时。
///
/// 为什么要探测：库根在 `\\host\share` 上而主机不可达时，`walkdir` 的第一层
/// `read_dir` 会阻塞几十秒到几分钟，任务卡在 `running 0/0`，界面既没有失败
/// 也没有进度，用户只能等（#1006）。
const ROOT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// 带超时地判断库根是否可达。
///
/// 探测本身放在独立线程里等结果：`Path::metadata()` 对不可达的 UNC 路径是
/// **同步网络调用**，直接在主流程里调等于把超时又交回去了。超时后探测线程
/// 自然结束（不会 join），扫描任务先失败返回。
fn probe_root(root: &Path, timeout: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let p = root.to_path_buf();
    std::thread::Builder::new()
        .name("root-probe".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let _ = tx.send(std::fs::metadata(&p).is_ok());
        })
        .ok();
    rx.recv_timeout(timeout).unwrap_or(false)
}

/// 写/清库的离线标记（`library.offline_at`）。
///
/// 这个列一直只有读没有写，于是 `/api/libraries` 的 `offline` 恒为 false，
/// 设置页的「在线」徽标恒绿 —— 磁盘拔了、NAS 断了，界面还是绿的（#1006）。
fn mark_library_offline(conn: &rusqlite::Connection, library_id: Option<i64>, offline: bool) {
    let Some(lib) = library_id else { return };
    let sql = if offline {
        "UPDATE library SET offline_at = unixepoch() WHERE id = ?1"
    } else {
        "UPDATE library SET offline_at = NULL WHERE id = ?1"
    };
    let _ = conn.execute(sql, params![lib]);
}

#[derive(Debug, Deserialize)]
pub(crate) struct ScanReq {
    pub(crate) path: Option<String>,
    pub(crate) library_id: Option<i64>,
}

#[allow(clippy::result_large_err)]
pub(crate) fn start_scan_job(st: &AppState, req: &ScanReq) -> Result<i64, Response> {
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
            // 先探可达性：网络根不可达时文件枚举会长时间阻塞，任务停在
            // running 0/0，界面既没进度也没失败（#1006）。
            if !probe_root(r, ROOT_PROBE_TIMEOUT) {
                if let Ok(conn) = db.lock() {
                    mark_library_offline(&conn, lib, true);
                    let _ = notify::push(
                        &conn,
                        "error",
                        "库根不可达",
                        Some(&format!("{}（网络共享或磁盘离线）", r.display())),
                    );
                }
                let reason = format!(
                    "库根不可达：{}（网络共享或磁盘离线，已标记为离线）",
                    r.display()
                );
                ctx.fail(&reason);
                return;
            }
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
        // 扫描跑到底（未取消）说明根是可达的：清掉上一次失败留下的离线标记
        if !cancelled && let Ok(conn) = db.lock() {
            mark_library_offline(&conn, lib, false);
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

pub(crate) async fn api_scan(State(st): State<AppState>, Json(req): Json<ScanReq>) -> Response {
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

/// 后台 worker 专用的数据库连接。
///
/// 默认 busy_timeout 只有 5 秒；扫描入库的大写事务一超，指纹/补标签就会
/// `database is locked` 失败重试 —— 重试还要**重算指纹**（很贵）。
/// worker 的写操作都小，把等待上限放宽到 30 秒，让它们等而不是撞。
pub(crate) fn worker_conn(path: &Path) -> Option<rusqlite::Connection> {
    match mt_db::open_migrated(path) {
        Ok(c) => {
            let _ = c.busy_timeout(std::time::Duration::from_secs(30));
            // 关自动 checkpoint：WAL 大时 commit 尾部的 checkpoint 需要所有
            // 读者让位，被读连接一阻塞就报 BUSY（fp worker 因此整首重试、
            // 还要重算指纹）。checkpoint 责任交给主写连接的空闲间隙。
            let _ = c.execute_batch("PRAGMA wal_autocheckpoint = 0;");
            Some(c)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 可达 → true；不存在/不可达 → false（且不会拖过超时窗口）。
    #[test]
    fn probe_root_distinguishes_reachable_and_missing() {
        let dir = std::env::temp_dir().join(format!("mt-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(probe_root(&dir, Duration::from_secs(2)), "存在的目录应可达");
        let missing = dir.join("does-not-exist");
        let t0 = std::time::Instant::now();
        assert!(
            !probe_root(&missing, Duration::from_millis(800)),
            "不存在的根不可达"
        );
        assert!(t0.elapsed() < Duration::from_secs(2), "探测不能拖住调用方");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 离线标记必须真的写进 library.offline_at（此前只有读没有写，#1006）。
    #[test]
    fn mark_library_offline_roundtrips() {
        let dir = std::env::temp_dir().join(format!("mt-offline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library(name, base_dir) VALUES('t', '/tmp')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let read = |c: &rusqlite::Connection| -> Option<i64> {
            c.query_row(
                "SELECT offline_at FROM library WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(read(&conn), None, "新建库默认不是离线");
        mark_library_offline(&conn, Some(id), true);
        assert!(read(&conn).is_some(), "应写入离线标记");
        mark_library_offline(&conn, Some(id), false);
        assert_eq!(read(&conn), None, "扫描成功后应清掉离线标记");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
