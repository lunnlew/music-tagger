//! 任务系统（§3.3 / T28）：队列、SSE 进度、暂停/取消、心跳。
//!
//! 关键约束：
//! - 进度事件 ≤10 次/秒（100ms 节流），前端不卡；
//! - 暂停是「协作式」的：工作函数主动 `checkpoint()`；
//! - 取消立即生效并通过 `JobCancelled` 结束任务，状态落 cancelled；
//! - 心跳 10s 一次，超过 30s 无心跳可被判定假死（由调用方 watchdog 用）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;

use mt_api::SseEvent;

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("任务已取消")]
    Cancelled,
    #[error("数据库错误: {0}")]
    Db(String),
}

/// 单个任务的控制块（共享给工作函数）。
#[derive(Debug)]
pub struct JobCtl {
    pub id: i32,
    pause: AtomicBool,
    cancel: AtomicBool,
    progress: AtomicI64,
    total: AtomicI64,
    last_emit_ms: AtomicI64,
    tx: broadcast::Sender<SseEvent>,
    db: Arc<Mutex<rusqlite::Connection>>,
}

impl JobCtl {
    pub fn progress(&self) -> i64 {
        self.progress.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> i64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 供阻塞型 worker 轮询暂停状态（异步 worker 用 [`Self::checkpoint`]）。
    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    /// 写入任务 payload（完成时结果；由 worker 自己落库）。
    pub fn set_payload(&self, payload: &str) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "UPDATE job SET payload_json=?2, updated_at=unixepoch() WHERE id=?1",
                rusqlite::params![self.id, payload],
            );
        }
    }

    /// 推进进度；100ms 内的更新合并为一次事件，避免淹没前端。
    pub fn advance(&self, done: i64) {
        let p = self.progress.fetch_add(done, Ordering::Relaxed) + done;
        self.emit_progress(p, false);
    }

    pub fn set_total(&self, total: i64) {
        self.total.store(total, Ordering::Relaxed);
    }

    fn emit_progress(&self, done: i64, force: bool) {
        let now = now_ms();
        let last = self.last_emit_ms.load(Ordering::Relaxed);
        if !force && now - last < 100 {
            return;
        }
        self.last_emit_ms.store(now, Ordering::Relaxed);
        let _ = self.tx.send(SseEvent::JobProgress {
            job_id: self.id,
            progress: done as i32,
            total: self.total() as i32,
            message: None,
        });
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "UPDATE job SET progress=?2, total=?3, heartbeat_at=unixepoch() WHERE id=?1",
                rusqlite::params![self.id, done, self.total()],
            );
        }
    }

    /// 协作式检查：暂停时在此等待；取消时立即返回 Err。
    pub async fn checkpoint(&self) -> Result<(), JobError> {
        while self.pause.load(Ordering::Relaxed) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(JobError::Cancelled);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(JobError::Cancelled);
        }
        Ok(())
    }

    pub fn heartbeat(&self) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "UPDATE job SET heartbeat_at=unixepoch() WHERE id=?1",
                rusqlite::params![self.id],
            );
        }
    }
}

/// 任务中心：id → 控制块 + 事件广播。
#[derive(Clone)]
/// 心跳单位约定：**秒**（unixepoch()）。
/// 曾经这里是毫秒，而 lib.rs 的清理判据按秒比较，
/// 结果 JobHub 建的任务心跳永远新鲜，僵尸任务一条也清不掉。
pub struct JobHub {
    ctls: Arc<Mutex<HashMap<i32, Arc<JobCtl>>>>,
    tx: broadcast::Sender<SseEvent>,
    db: Arc<Mutex<rusqlite::Connection>>,
}

impl JobHub {
    pub fn new(db: Arc<Mutex<rusqlite::Connection>>) -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            ctls: Arc::new(Mutex::new(HashMap::new())),
            tx,
            db,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SseEvent> {
        self.tx.subscribe()
    }

    pub fn get(&self, id: i32) -> Option<Arc<JobCtl>> {
        self.ctls.lock().ok()?.get(&id).cloned()
    }

    pub fn pause(&self, id: i32) {
        if let Some(c) = self.get(id) {
            c.pause.store(true, Ordering::Relaxed);
        }
        // 没注册进 hub 的任务（直接 SQL 建行的，如 scrape-recheck）没有控制块，
        // 但用户点了暂停就必须生效 —— 状态落库，循环读库即可看到。
        let _ = self.set_status(id, "paused");
    }

    pub fn resume(&self, id: i32) {
        if let Some(c) = self.get(id) {
            c.pause.store(false, Ordering::Relaxed);
        }
        let _ = self.set_status(id, "running");
    }

    pub fn cancel(&self, id: i32) {
        if let Some(c) = self.get(id) {
            c.cancel.store(true, Ordering::Relaxed);
            c.pause.store(false, Ordering::Relaxed);
            // 注册任务由 worker 自己收尾时写 cancelled，这里不抢先落库
            return;
        }
        let _ = self.set_status(id, "cancelled");
    }

    fn set_status(&self, id: i32, status: &str) -> rusqlite::Result<()> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        // 回到 running / done 时清掉旧错误：任务恢复后不能还挂着上一轮失败的错误，
        // 否则任务中心会把同一任务同时算成运行中和失败。
        conn.execute(
            "UPDATE job SET status=?2, updated_at=unixepoch(),
                    error = CASE WHEN ?2 IN ('running', 'done') THEN NULL ELSE error END
             WHERE id=?1",
            rusqlite::params![id, status],
        )?;
        Ok(())
    }

    /// 创建任务并异步执行 `work`。
    pub fn spawn<F, Fut>(&self, kind: &str, total: i64, work: F) -> Result<i32, JobError>
    where
        F: FnOnce(Arc<JobCtl>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), JobError>> + Send + 'static,
    {
        let id = {
            let conn = self.db.lock().map_err(|e| JobError::Db(e.to_string()))?;
            conn.execute(
                "INSERT INTO job (kind, status, total, heartbeat_at, updated_at)
                 VALUES (?1, 'running', ?2, unixepoch(), unixepoch())",
                rusqlite::params![kind, total],
            )
            .map_err(|e| JobError::Db(e.to_string()))?;
            conn.last_insert_rowid() as i32
        };

        let ctl = Arc::new(JobCtl {
            id,
            pause: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            progress: AtomicI64::new(0),
            total: AtomicI64::new(total),
            last_emit_ms: AtomicI64::new(0),
            tx: self.tx.clone(),
            db: self.db.clone(),
        });
        self.ctls
            .lock()
            .map_err(|e| JobError::Db(e.to_string()))?
            .insert(id, ctl.clone());

        let hub = self.clone();
        tokio::spawn(async move {
            let result = work(ctl.clone()).await;
            let (status, ok, err) = match &result {
                Ok(()) => ("done", true, None),
                Err(JobError::Cancelled) => ("cancelled", false, Some("cancelled".to_string())),
                Err(e) => ("failed", false, Some(e.to_string())),
            };
            let _ = hub.set_status(id, status);
            {
                let conn = hub.db.lock().unwrap_or_else(|e| e.into_inner());
                let _ = conn.execute(
                    "UPDATE job SET error=?2, updated_at=unixepoch(), heartbeat_at=unixepoch() WHERE id=?1",
                    rusqlite::params![id, err],
                );
            }
            let _ = hub.tx.send(SseEvent::JobDone {
                job_id: id,
                ok,
                error: err,
            });
            hub.ctls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        });

        Ok(id)
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn hub(name: &str) -> (JobHub, std::path::PathBuf) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-jobs-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (JobHub::new(Arc::new(Mutex::new(conn))), dir)
    }

    fn status(hub: &JobHub, id: i32) -> String {
        let conn = hub.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT status FROM job WHERE id=?1", [id], |r| r.get(0))
            .unwrap()
    }

    /// 用裸 SQL 建的任务（没注册进 hub）也必须能被暂停/取消。
    ///
    /// 真实事故：scrape-recheck 就是这么建的行，pause() 里
    /// `if let Some(ctl)` 落空后什么都不做 —— 点了暂停毫无反应。
    #[test]
    fn pause_and_cancel_work_for_unregistered_jobs() {
        let (hub, dir) = hub("unregistered");
        let id = {
            let conn = hub.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO job (kind, status, total, heartbeat_at) VALUES ('scrape-recheck', 'running', 13, unixepoch())",
                [],
            )
            .unwrap();
            conn.last_insert_rowid() as i32
        };
        assert_eq!(status(&hub, id), "running");

        hub.pause(id);
        assert_eq!(status(&hub, id), "paused", "未注册的任务暂停也要落库");

        hub.resume(id);
        assert_eq!(status(&hub, id), "running");

        hub.cancel(id);
        assert_eq!(status(&hub, id), "cancelled", "未注册的任务取消也要落库");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// P2：恢复运行必须清掉上一轮的错误，不能「running + 旧 error」同时存在。
    #[test]
    fn resume_clears_stale_error() {
        let (hub, dir) = hub("resume-clears-error");
        let id = {
            let conn = hub.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO job (kind, status, total, heartbeat_at, error)
                 VALUES ('scrape', 'failed', 10, unixepoch(), '进程中断（启动清理）')",
                [],
            )
            .unwrap();
            conn.last_insert_rowid() as i32
        };
        hub.resume(id);
        assert_eq!(status(&hub, id), "running");
        let err: Option<String> = {
            let conn = hub.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row("SELECT error FROM job WHERE id=?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(err, None, "恢复后的任务不应再带旧错误");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn job_runs_to_completion_and_emits_events() {
        let (h, dir) = hub("done");
        let mut rx = h.subscribe();
        let id = h
            .spawn("test", 3, |ctl| async move {
                for _ in 0..3 {
                    ctl.checkpoint().await?;
                    ctl.advance(1);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok(())
            })
            .unwrap();

        let mut done = false;
        let mut seen = 0;
        for _ in 0..50 {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    SseEvent::JobDone { ok, .. } => {
                        assert!(ok);
                        done = true;
                    }
                    SseEvent::JobProgress { .. } => seen += 1,
                    _ => {}
                }
            }
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(done, "应收到 JobDone");
        assert!(seen >= 1, "应收到进度事件");
        assert_eq!(status(&h, id), "done");
        assert!(h.get(id).is_none(), "完成后控制块应释放");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn pause_stops_progress_and_resume_continues() {
        let (h, dir) = hub("pause");
        let id = h
            .spawn("test", 20, |ctl| async move {
                for _ in 0..20 {
                    ctl.checkpoint().await?;
                    ctl.advance(1);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Ok(())
            })
            .unwrap();

        tokio::time::sleep(Duration::from_millis(80)).await;
        let before = h.get(id).unwrap().progress();

        h.pause(id);
        tokio::time::sleep(Duration::from_millis(120)).await;
        let paused_at = h.get(id).unwrap().progress();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let still = h.get(id).unwrap().progress();
        assert_eq!(
            paused_at, still,
            "暂停期间进度不得前进（{paused_at} → {still}）"
        );
        assert_eq!(status(&h, id), "paused");
        assert!(still >= before);

        h.resume(id);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(h.get(id).unwrap().progress() > still, "恢复后应继续");
        h.cancel(id);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cancel_marks_job_cancelled() {
        let (h, dir) = hub("cancel");
        let id = h
            .spawn("test", 100, |ctl| async move {
                loop {
                    ctl.checkpoint().await?;
                    ctl.advance(1);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        h.cancel(id);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(status(&h, id), "cancelled");
        let _ = std::fs::remove_dir_all(dir);
    }
}
