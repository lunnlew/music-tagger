//! 阻塞读的看门狗（#1024）。
//!
//! SMB 挂住时 `read` 不返回；这里把一次读放到独立线程，主线程只等到超时。
//! **超时不会杀掉那个线程**（Rust 不能安全取消阻塞 IO）——它会继续挂在系统调用里，
//! 直到内核返回。调用方据此把这一首标成瞬态失败并继续下一首，避免整批 worker 停摆。
//!
//! 每次受保护调用都带 [`WatchdogKind`]（#1024 残留）：`/healthz?deep=1` 暴露
//! 按调用点分类的尝试数/超时数/占用线程数，用来回答「超时到底来自哪类操作」。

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

/// 看门狗保护的调用点分类（#1024 残留）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogKind {
    /// 补标签 worker 的头尾读（`TAG_READ_TIMEOUT_SECS`）。
    TagRead,
    /// 指纹前把文件拷贝到本地临时盘（`CONTENT_FP_TIMEOUT_SECS`）。
    FpCopy,
    /// fpcalc 子进程等待（`FP_TIMEOUT_SECS`，超时 kill 子进程）。
    FpCalc,
    /// 内容指纹头尾采样读（`CONTENT_FP_TIMEOUT_SECS`）。
    ContentFp,
    /// `exists` / 目录可达性探测。
    Exists,
    /// `metadata` 取文件大小。
    Metadata,
    /// MP4 系容器 moov 探测读。
    ContainerProbe,
}

impl WatchdogKind {
    pub const ALL: [WatchdogKind; 7] = [
        Self::TagRead,
        Self::FpCopy,
        Self::FpCalc,
        Self::ContentFp,
        Self::Exists,
        Self::Metadata,
        Self::ContainerProbe,
    ];
    pub const COUNT: usize = Self::ALL.len();

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TagRead => "tag_read",
            Self::FpCopy => "fp_copy",
            Self::FpCalc => "fpcalc",
            Self::ContentFp => "content_fp",
            Self::Exists => "exists",
            Self::Metadata => "metadata",
            Self::ContainerProbe => "container_probe",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::TagRead => 0,
            Self::FpCopy => 1,
            Self::FpCalc => 2,
            Self::ContentFp => 3,
            Self::Exists => 4,
            Self::Metadata => 5,
            Self::ContainerProbe => 6,
        }
    }
}

/// 仍在运行的看门狗线程数（含已超时、但还没从系统调用返回的）。
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// 累计超时次数（含排队等槽位超时）。
static TIMED_OUT: AtomicU64 = AtomicU64::new(0);
/// 最近一次超时的 unix 秒（0 = 从未）。
static LAST_TIMEOUT: AtomicU64 = AtomicU64::new(0);
/// 最近一次有受保护调用正常返回的 unix 秒（0 = 尚未成功过）。
static LAST_SUCCESS: AtomicU64 = AtomicU64::new(0);

static KIND_ACTIVE: [AtomicU64; WatchdogKind::COUNT] =
    [const { AtomicU64::new(0) }; WatchdogKind::COUNT];
static KIND_ATTEMPTS: [AtomicU64; WatchdogKind::COUNT] =
    [const { AtomicU64::new(0) }; WatchdogKind::COUNT];
static KIND_TIMEOUTS: [AtomicU64; WatchdogKind::COUNT] =
    [const { AtomicU64::new(0) }; WatchdogKind::COUNT];
static KIND_SLOT_TIMEOUTS: [AtomicU64; WatchdogKind::COUNT] =
    [const { AtomicU64::new(0) }; WatchdogKind::COUNT];

/// 单个调用点的看门狗统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindStats {
    pub kind: &'static str,
    /// 当前仍存活（含已超时未返回）的看门狗线程数。
    pub active: u64,
    /// 累计调用次数。
    pub attempts: u64,
    /// 累计超时次数（执行超时 + 等槽位超时）。
    pub timeouts: u64,
    /// 其中因等槽位超时（active 达到上限、排队超过自身超时）的次数。
    pub slot_timeouts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogStats {
    pub active: usize,
    pub timed_out: u64,
    /// 最近一次超时距今多少秒；从未超时为 None。
    pub last_timeout_age_secs: Option<u64>,
    /// 最近一次有受保护调用正常返回距今多少秒；从未成功时为进程启动至今。
    pub last_success_age_secs: Option<u64>,
    /// 按调用点分类（固定按 [`WatchdogKind::ALL`] 顺序）。
    pub by_kind: Vec<KindStats>,
}

impl Default for WatchdogStats {
    fn default() -> Self {
        Self {
            active: 0,
            timed_out: 0,
            last_timeout_age_secs: None,
            last_success_age_secs: None,
            by_kind: WatchdogKind::ALL
                .iter()
                .map(|k| KindStats {
                    kind: k.as_str(),
                    active: 0,
                    attempts: 0,
                    timeouts: 0,
                    slot_timeouts: 0,
                })
                .collect(),
        }
    }
}

impl WatchdogStats {
    /// 槽位是否已到上限（饱和）。
    pub fn saturated(&self) -> bool {
        self.active >= MAX_ACTIVE
    }

    /// 看门狗本身是否应判为「停滞」（#1024 残留）。
    ///
    /// 区分两种状态：
    /// - **饱和但仍在推进**：`active >= MAX_ACTIVE`，但最近 `stale_secs` 内还有受保护调用
    ///   正常返回（worker 还在推进）→ 只是 degraded，不算 stalled，deep health 不报 503、
    ///   也不写「可能停滞」告警；
    /// - **真挂住**：超过 `stale_secs` 没有任何成功返回，且（a）槽位仍饱和，或（b）最近一次
    ///   超时发生在最近一次成功之后（持续超时、零成功——即使槽位没满，例如拷贝名额被
    ///   没返回的读占满）→ 判 stalled。
    ///
    /// 空闲进程（最近一次超时比最近一次成功更早，或从未超时）不算停滞。
    pub fn stalled(&self, stale_secs: u64) -> bool {
        let no_recent_success = self
            .last_success_age_secs
            .is_none_or(|age| age > stale_secs);
        if !no_recent_success {
            return false;
        }
        if self.saturated() {
            return true;
        }
        match (self.last_timeout_age_secs, self.last_success_age_secs) {
            // 最近一次超时比最近一次成功更晚 = 成功之后还在持续超时、零成功 → 挂住。
            (Some(since_timeout), Some(since_success)) => since_timeout < since_success,
            // 没有成功基准时不判停滞：`stats()` 永远给「进程启动至今」兜底，
            // None 只可能出现在手工构造的统计里；只凭「超时过」就报停滞，
            // 会把刚起步就遇到几次 NAS 抖动的新进程误报成挂死。槽位持续
            // 饱和的情况在上面已经拦下了。
            _ => false,
        }
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 进程启动基准（从未成功过时，`last_success_age_secs` 用启动至今兜底，
/// 避免新进程刚超时一次就被判成停滞）。
fn baseline_unix() -> u64 {
    static START: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *START.get_or_init(now_unix)
}

/// 进程级看门狗统计（`/healthz?deep=1` 用）。
pub fn stats() -> WatchdogStats {
    let last = LAST_TIMEOUT.load(Ordering::Relaxed);
    let now = now_unix();
    let success = LAST_SUCCESS.load(Ordering::Relaxed);
    let success_base = if success > 0 {
        success
    } else {
        baseline_unix()
    };
    WatchdogStats {
        active: ACTIVE.load(Ordering::Relaxed),
        timed_out: TIMED_OUT.load(Ordering::Relaxed),
        last_timeout_age_secs: (last > 0).then(|| now.saturating_sub(last)),
        last_success_age_secs: Some(now.saturating_sub(success_base)),
        by_kind: WatchdogKind::ALL
            .iter()
            .map(|k| {
                let i = k.index();
                KindStats {
                    kind: k.as_str(),
                    active: KIND_ACTIVE[i].load(Ordering::Relaxed),
                    attempts: KIND_ATTEMPTS[i].load(Ordering::Relaxed),
                    timeouts: KIND_TIMEOUTS[i].load(Ordering::Relaxed),
                    slot_timeouts: KIND_SLOT_TIMEOUTS[i].load(Ordering::Relaxed),
                }
            })
            .collect(),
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

/// 记录一次超时（执行超时或等槽位超时），同时更新分类计数。
fn record_timeout(kind: WatchdogKind, secs: u64, slot: bool) -> TimeoutError {
    let i = kind.index();
    TIMED_OUT.fetch_add(1, Ordering::Relaxed);
    KIND_TIMEOUTS[i].fetch_add(1, Ordering::Relaxed);
    if slot {
        KIND_SLOT_TIMEOUTS[i].fetch_add(1, Ordering::Relaxed);
    }
    LAST_TIMEOUT.store(now_unix(), Ordering::Relaxed);
    TimeoutError::TimedOut(secs)
}

/// 记录一次非线程型受保护调用（如 fpcalc 子进程）的尝试。
pub fn note_attempt(kind: WatchdogKind) {
    KIND_ATTEMPTS[kind.index()].fetch_add(1, Ordering::Relaxed);
}

/// 记录一次非线程型受保护调用的超时（如 fpcalc 子进程超时被 kill）。
pub fn note_timeout(kind: WatchdogKind, secs: u64) -> TimeoutError {
    record_timeout(kind, secs, false)
}

/// 记录一次受保护调用正常返回（用于区分「饱和但仍在推进」与「真挂住」）。
pub fn note_success() {
    LAST_SUCCESS.store(now_unix(), Ordering::Relaxed);
}

/// 槽位守卫：工作线程结束或 panic 展开时都归还 ACTIVE（不能只在成功路径 fetch_sub，
/// 否则 panic 会永久泄漏槽位，达到上限后看门狗全部阻塞）。
struct ActiveGuard {
    kind: WatchdogKind,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
        KIND_ACTIVE[self.kind.index()].fetch_sub(1, Ordering::Relaxed);
    }
}

/// 在独立线程里跑 `work`，最多等 `secs` 秒（含排队等槽位的时间）。
///
/// 超时返回 [`TimeoutError::TimedOut`]；后台线程继续跑完（结果丢弃）。
/// 同时存活线程数不超过 [`MAX_ACTIVE`]；达到上限时排队等空槽。
pub fn run_with_timeout<T, F>(kind: WatchdogKind, secs: u64, work: F) -> Result<T, TimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_with_timeout_cap(kind, secs, MAX_ACTIVE, work)
}

fn run_with_timeout_cap<T, F>(
    kind: WatchdogKind,
    secs: u64,
    cap: usize,
    work: F,
) -> Result<T, TimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let idx = kind.index();
    KIND_ATTEMPTS[idx].fetch_add(1, Ordering::Relaxed);
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    // 用 CAS 预留槽位：达到上限时等待，最长等到自己的 timeout。
    loop {
        let cur = ACTIVE.load(Ordering::SeqCst);
        if cur < cap {
            if ACTIVE
                .compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                KIND_ACTIVE[idx].fetch_add(1, Ordering::Relaxed);
                break;
            }
            continue;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(record_timeout(kind, secs, true));
        }
        let wait = (deadline - now).min(Duration::from_millis(50));
        std::thread::sleep(wait);
    }

    let guard = ActiveGuard { kind };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        drop(guard);
        return Err(record_timeout(kind, secs, true));
    }
    let (tx, rx) = mpsc::channel();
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
        Ok(v) => {
            note_success();
            Ok(v)
        }
        Err(mpsc::RecvTimeoutError::Timeout) => Err(record_timeout(kind, secs, false)),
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

    fn kind_stats(kind: WatchdogKind) -> KindStats {
        stats()
            .by_kind
            .into_iter()
            .find(|k| k.kind == kind.as_str())
            .expect("by_kind 应包含所有 WatchdogKind")
    }

    #[test]
    fn returns_fast_result() {
        let _g = lock_tests();
        assert_eq!(run_with_timeout(WatchdogKind::Exists, 2, || 7).unwrap(), 7);
    }

    #[test]
    fn times_out_without_blocking_caller() {
        let _g = lock_tests();
        let t0 = std::time::Instant::now();
        let r = run_with_timeout(WatchdogKind::TagRead, 1, || {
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
        let _ = run_with_timeout(WatchdogKind::ContentFp, 1, || {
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
    fn per_kind_attempts_and_timeouts_are_counted() {
        let _g = lock_tests();
        let before_copy = kind_stats(WatchdogKind::FpCopy);
        assert_eq!(run_with_timeout(WatchdogKind::FpCopy, 2, || 1).unwrap(), 1);
        let after_copy = kind_stats(WatchdogKind::FpCopy);
        assert_eq!(
            after_copy.attempts,
            before_copy.attempts + 1,
            "成功调用也要计 attempts"
        );
        assert_eq!(
            after_copy.timeouts, before_copy.timeouts,
            "成功调用不计超时"
        );

        let before = kind_stats(WatchdogKind::ContainerProbe);
        let _ = run_with_timeout(WatchdogKind::ContainerProbe, 1, || {
            std::thread::sleep(Duration::from_millis(1200));
        });
        let after = kind_stats(WatchdogKind::ContainerProbe);
        assert_eq!(after.attempts, before.attempts + 1);
        assert_eq!(
            after.timeouts,
            before.timeouts + 1,
            "超时必须记到对应调用点，而不是只加总数"
        );
        assert!(
            kind_stats(WatchdogKind::Exists).timeouts <= stats().timed_out,
            "分类超时之和不应超过总超时"
        );
        wait_active_zero();
        assert_eq!(kind_stats(WatchdogKind::ContainerProbe).active, 0);
    }

    #[test]
    fn slot_timeout_is_classified_separately() {
        use std::sync::{Arc, Condvar, Mutex};
        let _g = lock_tests();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate1 = gate.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            run_with_timeout_cap(WatchdogKind::FpCopy, 5, 1, move || {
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
        let before = kind_stats(WatchdogKind::TagRead);
        let r = run_with_timeout_cap(WatchdogKind::TagRead, 0, 1, || 9);
        assert_eq!(r, Err(TimeoutError::TimedOut(0)));
        let after = kind_stats(WatchdogKind::TagRead);
        assert_eq!(after.timeouts, before.timeouts + 1);
        assert_eq!(
            after.slot_timeouts,
            before.slot_timeouts + 1,
            "等槽位超时要单独计数（饱和级联的信号）"
        );
        let (m, c) = &*gate;
        *m.lock().unwrap() = true;
        c.notify_all();
        assert_eq!(holder.join().unwrap(), Ok(7));
        wait_active_zero();
        assert_eq!(stats().active, 0, "结束时应归还槽位");
    }

    /// fpcalc 这类「子进程等待」不走线程槽位：note_attempt / note_timeout 单独记账，
    /// 分类统计要能回答「超时到底是不是 fpcalc 拖的」（#1024 残留）。
    #[test]
    fn subprocess_notes_count_into_kind_stats_without_slots() {
        let _g = lock_tests();
        let before = kind_stats(WatchdogKind::FpCalc);
        let before_total = stats().timed_out;

        note_attempt(WatchdogKind::FpCalc);
        note_attempt(WatchdogKind::FpCalc);
        let after_attempts = kind_stats(WatchdogKind::FpCalc);
        assert_eq!(after_attempts.attempts, before.attempts + 2);
        assert_eq!(
            after_attempts.active, before.active,
            "子进程等待不占看门狗线程槽位"
        );

        assert_eq!(
            note_timeout(WatchdogKind::FpCalc, FP_TIMEOUT_SECS),
            TimeoutError::TimedOut(FP_TIMEOUT_SECS),
            "note_timeout 要把同一个超时值带回给调用方打日志"
        );
        let after = kind_stats(WatchdogKind::FpCalc);
        assert_eq!(after.timeouts, before.timeouts + 1);
        assert_eq!(
            stats().timed_out,
            before_total + 1,
            "分类超时也要进进程级总数"
        );
        assert!(
            stats().last_timeout_age_secs.is_some_and(|age| age <= 1),
            "note_timeout 要刷新 last_timeout：{:?}",
            stats().last_timeout_age_secs
        );
    }

    #[test]
    fn note_success_refreshes_last_success_age() {
        let _g = lock_tests();
        note_success();
        assert!(
            stats().last_success_age_secs.is_some_and(|age| age <= 1),
            "note_success 后最近成功应就是刚刚：{:?}",
            stats().last_success_age_secs
        );
    }

    #[test]
    fn stats_by_kind_covers_all_kinds_in_canonical_order() {
        let _g = lock_tests();
        let by_kind = stats().by_kind;
        assert_eq!(by_kind.len(), WatchdogKind::COUNT);
        for (k, kind) in by_kind.iter().zip(WatchdogKind::ALL.iter()) {
            assert_eq!(
                k.kind,
                kind.as_str(),
                "by_kind 顺序要与 ALL 一致（暴露给 /healthz）"
            );
        }
    }

    #[test]
    fn waits_for_slot_when_active_at_cap() {
        use std::sync::{Arc, Condvar, Mutex};
        let _g = lock_tests();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate1 = gate.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            run_with_timeout_cap(WatchdogKind::FpCopy, 5, 1, move || {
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
        let r = run_with_timeout_cap(WatchdogKind::FpCopy, 2, 1, || 9);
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
            run_with_timeout_cap(WatchdogKind::FpCopy, 5, 1, move || {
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
        let r = run_with_timeout_cap(WatchdogKind::Exists, 0, 1, || 9);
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
        let r = run_with_timeout_cap(WatchdogKind::FpCopy, 2, 1, || -> i32 { panic!("boom") });
        assert_eq!(r, Err(TimeoutError::Panicked));
        wait_active_zero();
        assert_eq!(stats().active, 0, "panic 后槽位必须归还");
        assert_eq!(
            kind_stats(WatchdogKind::FpCopy).active,
            0,
            "分类占用数也要一起归还"
        );
        assert_eq!(
            run_with_timeout_cap(WatchdogKind::FpCopy, 1, 1, || 5).unwrap(),
            5
        );
    }

    #[test]
    fn stalled_distinguishes_saturated_progress_from_real_hang() {
        let base = WatchdogStats {
            active: MAX_ACTIVE,
            timed_out: 10,
            last_timeout_age_secs: Some(1),
            last_success_age_secs: Some(1),
            ..Default::default()
        };
        assert!(base.saturated());
        assert!(
            !base.stalled(300),
            "槽位饱和但刚刚还有调用成功返回 = 仍在推进，不是停滞"
        );

        let saturated_hang = WatchdogStats {
            last_success_age_secs: Some(400),
            ..base.clone()
        };
        assert!(
            saturated_hang.stalled(300),
            "槽位持续饱和且 300s 内没有任何成功返回 = 真挂住"
        );

        let failing_no_saturation = WatchdogStats {
            active: 8,
            last_timeout_age_secs: Some(10),
            last_success_age_secs: Some(400),
            ..Default::default()
        };
        assert!(
            failing_no_saturation.stalled(300),
            "持续超时、零成功（即使槽位没满，例如拷贝名额被未返回的读占满）也必须报停滞"
        );

        let idle_after_success = WatchdogStats {
            active: 0,
            timed_out: 1,
            last_timeout_age_secs: Some(5000),
            last_success_age_secs: Some(4000),
            ..Default::default()
        };
        assert!(
            !idle_after_success.stalled(300),
            "最近一次超时比最近一次成功更早 = 空闲，不报停滞"
        );

        let fresh = WatchdogStats {
            active: 8,
            last_timeout_age_secs: Some(1),
            last_success_age_secs: None,
            ..Default::default()
        };
        assert!(
            !fresh.stalled(300),
            "从未成功的判定要靠 last_success_age（进程启动至今），不能只因从未成功就报"
        );
        let never_success_hang = WatchdogStats {
            active: MAX_ACTIVE,
            last_timeout_age_secs: Some(1),
            last_success_age_secs: None,
            ..Default::default()
        };
        assert!(
            never_success_hang.stalled(300),
            "从未成功且槽位饱和也应报停滞"
        );
    }
}
