//! 自适应 IO 并发（NAS / 网络盘场景）。
//!
//! 目标：后台刮削在**任意网速**下尽量占满带宽。拍死线程数必然错：
//! - 慢网：线程多 → 每首更慢、内存与 CPU 空转、请求容易超时堆积；
//! - 快网：线程少 → 带宽闲置，7 万首要跑一整天。
//!
//! 做法（AIMD：加性增 / 乘性减），**每个 worker 一份**：
//! - worker 每完成一次读就上报**字节数**（不是次数——指纹每首拷 ~16MB、
//!   补标签每首读 1MB，按次数比会得出相反结论）；
//! - 按窗口算自己的实测带宽：还在涨（>1.15×）就 +2 并发；
//!   涨不动（<0.85×）就 ×0.7 —— 此时瓶颈已不在并发，再加只会互相踩。
//!
//! 为什么每个 worker 一份而不是全局共享：
//! 全局共享一个 limit 再分给两个 worker，等于把总并发放大了一倍
//! （实测 NAS 上 16 线程各自跑 → 每首 calc_ms 从 1.2s 涨到 14.6s，
//! 补标签从 5.3 首/秒掉到 2.1）。各管各的反而能收敛：每个 worker
//! 独立判断「我加线程还有没有用」，到各自的拐点就停，总量自然接近链路容量。
//!
//! 实测依据（NAS，2026-11-26）：
//! - 读头 1MB+尾 64KB（补标签）：1 线程 6.95 首/秒 → 32 线程 42.3（延迟受限）
//! - 读 16MB 大文件（指纹）：1→19.3MB/s，4→44.0，8→49.3（饱和），16→45.5（不升反降）

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 结算窗口：至少这么久、至少这么多样本才做一次判断。
const WINDOW: Duration = Duration::from_secs(8);
const MIN_OPS: u64 = 4;
/// 判定所需的最小字节数：窗口里搬的字节太少说明「这轮基本没活」，
/// 不是「带宽饱和」，不能据此收缩。
const MIN_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
/// 每隔多少个「持平」窗口主动上探一次并发。
const PROBE_EVERY: u32 = 4;

/// 一个采样窗口：这段时间里读了多少字节、做了多少次操作。
#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    bytes: u64,
    ops: u64,
}

/// 一个 worker 的并发调节器。
pub struct IoGovernor {
    samples: VecDeque<Sample>,
    /// 上一次结算时的带宽（字节/秒），用于比较涨没涨。
    last_bps: Option<f64>,
    limit: usize,
    /// 结算窗口（测试可注入）。
    window: Duration,
    /// 距离上次「并发上调」过了多少个窗口（用于周期性上探）。
    since_growth: u32,
}

impl IoGovernor {
    /// `start` 是初始并发（起步值，之后由实测带宽决定）。
    pub fn new(start: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            last_bps: None,
            limit: start.clamp(MIN_LIMIT, MAX_LIMIT),
            window: WINDOW,
            since_growth: 0,
        }
    }

    /// 上报一次读操作（真实搬运的字节数）。
    pub fn observe(&mut self, bytes: u64) {
        let now = Instant::now();
        match self.samples.back().copied() {
            Some(l) if now.duration_since(l.at) < self.window => {
                if let Some(s) = self.samples.back_mut() {
                    s.bytes += bytes;
                    s.ops += 1;
                }
            }
            _ => {
                self.samples.push_back(Sample {
                    at: now,
                    bytes,
                    ops: 1,
                });
                while self.samples.len() > 8 {
                    self.samples.pop_front();
                }
            }
        }
    }

    /// 当前建议的并发数（调用方再与自己的上限取 min）。
    pub fn limit(&mut self) -> usize {
        self.settle();
        self.limit
    }

    /// 当前实测带宽（字节/秒），只用于展示与日志。
    pub fn observed_bps(&self) -> Option<f64> {
        let first = *self.samples.front()?;
        let last = *self.samples.back()?;
        let dt = last.at.duration_since(first.at).as_secs_f64();
        if dt <= 0.0 {
            return None;
        }
        let bytes: u64 = self.samples.iter().map(|s| s.bytes).sum();
        Some(bytes as f64 / dt)
    }

    /// 结算一次：把窗口内的样本合成一段，算实测带宽并按 AIMD 调并发。
    fn settle(&mut self) {
        if self.samples.len() < 2 {
            return;
        }
        let first = self.samples[0];
        let last = self.samples[self.samples.len() - 1];
        let dt = last.at.duration_since(first.at).as_secs_f64();
        let bytes: u64 = self.samples.iter().map(|s| s.bytes).sum();
        let ops: u64 = self.samples.iter().map(|s| s.ops).sum();
        // 样本太少**不判定**：窗口里没活干时带宽是 0，会被误判成「涨不动」
        // → 降到最低并发 → 更慢 → 更没活干（实测 NAS 上指纹从 0.7 掉到 0.2 首/秒）。
        if dt <= 0.0 || ops < MIN_OPS || bytes < MIN_WINDOW_BYTES {
            return;
        }
        let bps = bytes as f64 / dt;
        match self.last_bps {
            None => self.last_bps = Some(bps),
            Some(prev) if bps > prev * 1.15 => {
                // 还在涨 → 加并发（加性增）
                self.limit = (self.limit + 2).min(MAX_LIMIT);
                self.last_bps = Some(bps);
                self.since_growth = 0;
            }
            Some(_) if self.since_growth >= PROBE_EVERY => {
                // 长期不涨：主动上探一次（+2），看看更高并发有没有用。
                // AIMD 只在「变差」时收缩，没有上探就可能永远卡在低位。
                self.limit = (self.limit + 2).min(MAX_LIMIT);
                self.last_bps = Some(bps);
                self.since_growth = 0;
            }
            Some(prev) if bps < prev * 0.85 => {
                // 涨不动了 → 减并发（乘性减），此时瓶颈不在并发
                self.limit =
                    ((self.limit as f64 * 0.7).round() as usize).clamp(MIN_LIMIT, MAX_LIMIT);
                self.last_bps = Some(bps);
                self.since_growth = 0;
            }
            Some(_) => {
                // 基本持平：不动，但更新基线（防止长期缓慢下滑看不出来）
                self.last_bps = Some(bps);
                self.since_growth += 1;
            }
        }
    }

    /// 测试用：调小结算窗口，好让 AIMD 在秒级内可测。
    #[cfg(test)]
    fn set_window(&mut self, d: Duration) {
        self.window = d;
    }
}

// NAS 是**延迟受限**：实测 1 线程 6.95 首/秒、32 线程 42.3 首/秒；
// 下限压到 2 会让单文件 2.5s 的延迟把吞吐锁死在 0.8 首/秒。
// 4 是拐点以下的保守下限；快网也不会因此变慢。
const MIN_LIMIT: usize = 4;
const MAX_LIMIT: usize = 32;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_stays_in_range() {
        let mut g = IoGovernor::new(8);
        for _ in 0..1000 {
            let l = g.limit();
            assert!((MIN_LIMIT..=MAX_LIMIT).contains(&l), "越界: {l}");
        }
    }

    #[test]
    fn grows_when_bandwidth_still_rising() {
        let mut g = IoGovernor::new(MIN_LIMIT);
        g.set_window(Duration::from_millis(30));
        let mut last = MIN_LIMIT;
        for round in 0..12 {
            for _ in 0..8 {
                g.observe(1_000_000 * (round + 1));
            }
            std::thread::sleep(Duration::from_millis(40));
            last = g.limit();
        }
        assert!(last > MIN_LIMIT, "带宽持续上涨时并发应上调，实得 {last}");
    }

    #[test]
    fn shrinks_when_bandwidth_saturated() {
        let mut g = IoGovernor::new(MIN_LIMIT);
        g.set_window(Duration::from_millis(30));
        for round in 0..12 {
            for _ in 0..8 {
                g.observe(1_000_000 * (round + 1));
            }
            std::thread::sleep(Duration::from_millis(40));
            g.limit();
        }
        let high = g.limit();
        for _ in 0..20 {
            for _ in 0..8 {
                g.observe(1_000_000);
            }
            std::thread::sleep(Duration::from_millis(40));
            g.limit();
        }
        assert!(
            g.limit() < high,
            "带宽饱和后并发应下调：{high} → {}",
            g.limit()
        );
    }

    /// 两个 worker 各管各的：不会因为共用一个 limit 而把总并发翻倍。
    #[test]
    fn two_governors_are_independent() {
        let mut a = IoGovernor::new(4);
        let mut b = IoGovernor::new(8);
        for _ in 0..100 {
            a.observe(1_000_000);
            b.observe(1_000_000);
        }
        assert_eq!(a.limit(), 4, "起点应各自保持");
        assert_eq!(b.limit(), 8, "起点应各自保持");
    }

    /// 空窗口不能被当成「带宽饱和」：否则会一路降到最低并发、越慢越降。
    #[test]
    fn idle_windows_do_not_shrink_limit() {
        let mut g = IoGovernor::new(8);
        g.set_window(Duration::from_millis(30));
        // 每轮只有一点点字节（远小于判定门槛）→ 不该判定为饱和
        for _ in 0..20 {
            for _ in 0..2 {
                g.observe(1024);
            }
            std::thread::sleep(Duration::from_millis(40));
            g.limit();
        }
        assert_eq!(g.limit(), 8, "样本不足时不应收缩并发");
    }
}
