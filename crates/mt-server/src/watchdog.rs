//! 阻塞读的看门狗（#1024）。
//!
//! SMB 挂住时 `read` 不返回；这里把一次读放到独立线程，主线程只等到超时。
//! **超时不会杀掉那个线程**（Rust 不能安全取消阻塞 IO）——它会继续挂在系统调用里，
//! 直到内核返回。调用方据此把这一首标成瞬态失败并继续下一首，避免整批 worker 停摆。

use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// 单文件标签读取的超时（秒）。NAS 正常单文件读远低于这个值。
pub const TAG_READ_TIMEOUT_SECS: u64 = 30;
/// 指纹计算（fpcalc）的超时（秒）。
pub const FP_TIMEOUT_SECS: u64 = 120;
/// 指纹头尾采样读的超时（秒）。
pub const CONTENT_FP_TIMEOUT_SECS: u64 = 30;
/// 同时存活的看门狗线程上限（含已超时、但还没从系统调用返回的）。
///
/// 与 `/healthz?deep=1` 的 `watchdog.active >= 64` 异常阈值对齐（#1071）：
/// 达到上限后新调用排队等空槽，避免 SMB 挂起风暴无限开线程。
pub const MAX_ACTIVE: usize = 64;

/// 仍在运行的看门狗线程数（含已超时、但还没从系统调用返回的）。
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// 累计超时次数。
static TIMED_OUT: AtomicU64 = AtomicU64::new(0);
/// 最近一次超时的 unix 秒（0 = 从未）。
static LAST_TIMEOUT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogStats {
    pub active: usize,
    pub timed_out: u64,
    /// 最近一次超时距今多少秒；从未超时为 None。
    pub last_timeout_age_secs: Option<u64>,
}

/// 进程级看门狗统计（`/healthz?deep=1` 用）。
pub fn stats() -> WatchdogStats {
    let last = LAST_TIMEOUT.load(Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    WatchdogStats {
        active: ACTIVE.load(Ordering::Relaxed),
        timed_out: TIMED_OUT.load(Ordering::Relaxed),
        last_timeout_age_secs: (last > 0).then(|| now.saturating_sub(last)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeoutError {
    /// 等待超过 `secs` 秒。
    TimedOut(u64),
    /// 工作线程 panic（channel 断开）。
    Panicked,
}

impl fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut(secs) => write!(f, "read timeout after {secs}s"),
            Self::Panicked => f.write_str("read worker panicked"),
        }
    }
}

impl std::error::Error for TimeoutError {}

fn record_timeout(secs: u64) -> TimeoutError {
    TIMED_OUT.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    LAST_TIMEOUT.store(now, Ordering::Relaxed);
    TimeoutError::TimedOut(secs)
}

/// 槽位守卫：工作线程结束或 panic 展开时都归还 ACTIVE（不能只在成功路径 fetch_sub，
/// 否则 panic 会永久泄漏槽位，达到上限后看门狗全部阻塞）。
struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 在独立线程里跑 `work`，最多等 `secs` 秒（含排队等槽位的时间）。
///
/// 超时返回 [`TimeoutError::TimedOut`]；后台线程继续跑完（结果丢弃）。
/// 同时存活线程数不超过 [`MAX_ACTIVE`]；达到上限时排队等空槽。
pub fn run_with_timeout<T, F>(secs: u64, work: F) -> Result<T, TimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_with_timeout_cap(secs, MAX_ACTIVE, work)
}

fn run_with_timeout_cap<T, F>(secs: u64, cap: usize, work: F) -> Result<T, TimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    // 用 CAS 预留槽位：达到上限时等待，最长等到自己的 timeout。
    loop {
        let cur = ACTIVE.load(Ordering::SeqCst);
        if cur < cap {
            if ACTIVE
                .compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                break;
            }
            continue;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(record_timeout(secs));
        }
        let wait = (deadline - now).min(Duration::from_millis(50));
        std::thread::sleep(wait);
    }

    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
        return Err(record_timeout(secs));
    }
    let (tx, rx) = mpsc::channel();
    let guard = ActiveGuard;
    let spawned = std::thread::Builder::new()
        .name("mt-read-watchdog".to_string())
        .spawn(move || {
            let _guard = guard;
            let _ = tx.send(work());
        });
    if spawned.is_err() {
        return Err(TimeoutError::Panicked);
    }
    match rx.recv_timeout(remaining) {
        Ok(v) => Ok(v),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(record_timeout(secs)),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(TimeoutError::Panicked),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 看门狗测试共享进程级 ACTIVE/TIMED_OUT/LAST_TIMEOUT（#1071 起 cap 测试依赖 ACTIVE），
    /// 串行执行避免并行用例互相干扰。
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 槽位由工作线程在 `tx.send(work())` 之后 drop guard 才归还，
    /// 调用方拿到返回值时可能还没归还，需轮询等待。
    fn wait_active_zero() {
        let t0 = std::time::Instant::now();
        while stats().active != 0 && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn returns_fast_result() {
        let _g = lock_tests();
        assert_eq!(run_with_timeout(2, || 7).unwrap(), 7);
    }

    #[test]
    fn times_out_without_blocking_caller() {
        let _g = lock_tests();
        let t0 = std::time::Instant::now();
        let r = run_with_timeout(1, || {
            std::thread::sleep(Duration::from_millis(1500));
            1
        });
        assert_eq!(r, Err(TimeoutError::TimedOut(1)));
        assert!(
            t0.elapsed() < Duration::from_millis(1400),
            "调用方必须按时返回"
        );
    }

    #[test]
    fn timeout_error_mentions_timeout_for_transient_detection() {
        let _g = lock_tests();
        let s = TimeoutError::TimedOut(30).to_string();
        assert!(s.contains("timeout"), "瞬态判定靠这个标记：{s}");
    }

    #[test]
    fn timeout_increments_process_counter() {
        let _g = lock_tests();
        let before = stats().timed_out;
        let _ = run_with_timeout(1, || {
            std::thread::sleep(Duration::from_millis(1200));
        });
        let after = stats();
        assert!(after.timed_out > before, "超时计数应增长：{after:?}");
        assert!(
            after.last_timeout_age_secs.is_some(),
            "最近超时时间应可读：{after:?}"
        );
    }

    #[test]
    fn waits_for_slot_when_active_at_cap() {
        use std::sync::{Arc, Condvar, Mutex};
        let _g = lock_tests();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate1 = gate.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            run_with_timeout_cap(5, 1, move || {
                let _ = started_tx.send(());
                let (m, c) = &*gate1;
                let mut g = m.lock().unwrap();
                while !*g {
                    g = c.wait(g).unwrap();
                }
                7
            })
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("占槽位的工作应启动");
        let gate2 = gate.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let (m, c) = &*gate2;
            *m.lock().unwrap() = true;
            c.notify_all();
        });
        let t0 = std::time::Instant::now();
        let r = run_with_timeout_cap(2, 1, || 9);
        assert_eq!(r, Ok(9), "槽位释放后应成功执行");
        assert!(
            t0.elapsed() >= Duration::from_millis(150),
            "达到上限时必须排队等槽位，而不是立即成功：{:?}",
            t0.elapsed()
        );
        assert_eq!(holder.join().unwrap(), Ok(7));
        releaser.join().unwrap();
        wait_active_zero();
        assert_eq!(stats().active, 0, "结束时应归还槽位");
    }

    #[test]
    fn queue_timeout_counts_within_callers_timeout() {
        use std::sync::{Arc, Condvar, Mutex};
        let _g = lock_tests();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate1 = gate.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            run_with_timeout_cap(5, 1, move || {
                let _ = started_tx.send(());
                let (m, c) = &*gate1;
                let mut g = m.lock().unwrap();
                while !*g {
                    g = c.wait(g).unwrap();
                }
                1
            })
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("占槽位的工作应启动");
        let before = stats().timed_out;
        let t0 = std::time::Instant::now();
        let r = run_with_timeout_cap(0, 1, || 9);
        assert_eq!(r, Err(TimeoutError::TimedOut(0)));
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "timeout=0 时排队应立即超时"
        );
        assert!(
            stats().timed_out > before,
            "排队超时也要计入 timed_out 统计"
        );
        let (m, c) = &*gate;
        *m.lock().unwrap() = true;
        c.notify_all();
        assert_eq!(holder.join().unwrap(), Ok(1));
        wait_active_zero();
        assert_eq!(stats().active, 0, "结束时应归还槽位");
    }

    #[test]
    fn panic_in_work_releases_slot() {
        let _g = lock_tests();
        let r = run_with_timeout_cap(2, 1, || -> i32 { panic!("boom") });
        assert_eq!(r, Err(TimeoutError::Panicked));
        wait_active_zero();
        assert_eq!(stats().active, 0, "panic 后槽位必须归还");
        assert_eq!(run_with_timeout_cap(1, 1, || 5).unwrap(), 5);
    }
}
