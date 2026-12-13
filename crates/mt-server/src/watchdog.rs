//! 阻塞读的看门狗（#1024）。
//!
//! SMB 挂住时 `read` 不返回；这里把一次读放到独立线程，主线程只等到超时。
//! **超时不会杀掉那个线程**（Rust 不能安全取消阻塞 IO）——它会继续挂在系统调用里，
//! 直到内核返回。调用方据此把这一首标成瞬态失败并继续下一首，避免整批 worker 停摆。

use std::fmt;
use std::sync::mpsc;
use std::time::Duration;

/// 单文件标签读取的超时（秒）。NAS 正常单文件读远低于这个值。
pub const TAG_READ_TIMEOUT_SECS: u64 = 30;
/// 指纹计算（fpcalc）的超时（秒）。
pub const FP_TIMEOUT_SECS: u64 = 120;
/// 指纹头尾采样读的超时（秒）。
pub const CONTENT_FP_TIMEOUT_SECS: u64 = 30;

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

/// 在独立线程里跑 `work`，最多等 `secs` 秒。
///
/// 超时返回 [`TimeoutError::TimedOut`]；后台线程继续跑完（结果丢弃）。
pub fn run_with_timeout<T, F>(secs: u64, work: F) -> Result<T, TimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("mt-read-watchdog".to_string())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .map_err(|_| TimeoutError::Panicked)?;
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(v) => Ok(v),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(TimeoutError::TimedOut(secs)),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(TimeoutError::Panicked),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_fast_result() {
        assert_eq!(run_with_timeout(2, || 7).unwrap(), 7);
    }

    #[test]
    fn times_out_without_blocking_caller() {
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
        let s = TimeoutError::TimedOut(30).to_string();
        assert!(s.contains("timeout"), "瞬态判定靠这个标记：{s}");
    }
}
