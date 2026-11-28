//! 限流：令牌桶的简化实现（§22.8 宿主侧限流）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct RateLimiter {
    interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl RateLimiter {
    /// `per_sec`：每秒最多请求数（MB 强制 1）。
    pub fn new(per_sec: f64) -> Self {
        Self {
            interval: Duration::from_secs_f64(1.0 / per_sec),
            last: Mutex::new(None),
        }
    }

    /// 测试可读：确认工厂把 `per_sec` 换算成了预期间隔。
    #[cfg(test)]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// 阻塞直到允许下一个请求。
    pub fn wait(&self) {
        loop {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            match *last {
                None => {
                    *last = Some(Instant::now());
                    return;
                }
                Some(t) => {
                    let elapsed = t.elapsed();
                    if elapsed >= self.interval {
                        *last = Some(Instant::now());
                        return;
                    }
                    let need = self.interval - elapsed;
                    drop(last);
                    std::thread::sleep(need);
                }
            }
        }
    }
}

/// 进程级共享的限流器（按源名）。
///
/// 限流必须是**进程级**的才有意义：MusicBrainz 的 1 req/s 是按 IP 算的，
/// 而客户端实例是每次调用都新建的（限流器放在实例里 → 每个新实例的第一个
/// 请求立即放行 → 限流形同虚设）。实测 4 个刮削分片把 MB 打到 503，
/// 触发全局熔断后 300 首抽样只产出 5 条建议。
pub fn shared(name: &'static str, per_sec: f64) -> std::sync::Arc<RateLimiter> {
    static REG: OnceLock<Mutex<HashMap<&'static str, std::sync::Arc<RateLimiter>>>> =
        OnceLock::new();
    let reg = REG.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = reg.lock().unwrap_or_else(|e| e.into_inner());
    m.entry(name)
        .or_insert_with(|| std::sync::Arc::new(RateLimiter::new(per_sec)))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_interval_between_two_calls() {
        let rl = RateLimiter::new(10.0); // 100ms
        let t0 = Instant::now();
        rl.wait();
        rl.wait();
        assert!(t0.elapsed() >= Duration::from_millis(90), "第二次应被限流");
    }

    #[test]
    fn first_call_is_immediate() {
        let rl = RateLimiter::new(0.1); // 10s interval
        let t0 = Instant::now();
        rl.wait();
        assert!(t0.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn shared_limiter_serialize_concurrent_callers() {
        // 独立命名空间，避免与生产源或其它测试互相干扰。
        let rl = shared("test-shared-concurrency", 10.0); // 100ms 间隔
        let t0 = Instant::now();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let rl = std::sync::Arc::clone(&rl);
                std::thread::spawn(move || rl.wait())
            })
            .collect();
        for h in handles {
            h.join().expect("限流线程不应 panic");
        }
        // 4 个并发调用共享一个 100ms 间隔：首次立即，其余 3 次串行等待。
        assert!(
            t0.elapsed() >= Duration::from_millis(250),
            "并发调用必须共享同一速率预算，实际 {:?}",
            t0.elapsed()
        );
    }
}
