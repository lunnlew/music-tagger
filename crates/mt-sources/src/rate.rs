//! 限流：令牌桶的简化实现（§22.8 宿主侧限流）。

use std::sync::Mutex;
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
}
