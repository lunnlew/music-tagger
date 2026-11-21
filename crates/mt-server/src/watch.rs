//! 目录监视（§19.8 / T31）：轮询实现，保证稳定文件才入队。
//!
//! 不用 notify 的原因：Windows 上事件重复/丢失都很常见，且容器里 inotify
//! 有配额；轮询更可预测。文件需连续两轮「大小+mtime 未变」才视为稳定。

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchCfg {
    /// 文件多久没变才算稳定（毫秒）
    pub settle_ms: i64,
}

impl Default for WatchCfg {
    fn default() -> Self {
        Self { settle_ms: 2000 }
    }
}

#[derive(Debug, Default)]
pub struct PollWatcher {
    /// path → (size, mtime_ms, first_seen_ms)
    seen: HashMap<PathBuf, (u64, i64, i64)>,
    /// 已入队过的 (size, mtime)，用于去重幂等
    dispatched: HashMap<PathBuf, (u64, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// 稳定新文件 → 应入队
    Stable(PathBuf),
    /// 文件消失
    Gone(PathBuf),
    /// 仍在变化，等待稳定
    Pending(PathBuf),
}

impl PollWatcher {
    /// 每轮传入当前目录快照：`(path, size, mtime_ms)`。
    pub fn poll(
        &mut self,
        now_ms: i64,
        snapshot: &[(PathBuf, u64, i64)],
        cfg: WatchCfg,
    ) -> Vec<WatchEvent> {
        let mut events = Vec::new();
        let mut current: HashMap<&PathBuf, (u64, i64)> = HashMap::new();
        for (p, size, mtime) in snapshot {
            current.insert(p, (*size, *mtime));
        }

        // 消失
        let gone: Vec<PathBuf> = self
            .seen
            .keys()
            .filter(|p| !current.contains_key(*p))
            .cloned()
            .collect();
        for p in gone {
            self.seen.remove(&p);
            self.dispatched.remove(&p);
            events.push(WatchEvent::Gone(p));
        }

        for (p, size, mtime) in snapshot {
            let entry = self.seen.get(p).copied();
            match entry {
                // 首次看到：记录，等待稳定
                None => {
                    self.seen.insert(p.clone(), (*size, *mtime, now_ms));
                    events.push(WatchEvent::Pending(p.clone()));
                }
                Some((s, m, first)) => {
                    let state_changed = s != *size || m != *mtime;
                    if state_changed {
                        // 还在变：刷新基准时间
                        self.seen.insert(p.clone(), (*size, *mtime, now_ms));
                        events.push(WatchEvent::Pending(p.clone()));
                        continue;
                    }
                    let stable_for = now_ms - first;
                    let already = self.dispatched.get(p).copied() == Some((*size, *mtime));
                    if stable_for >= cfg.settle_ms && !already {
                        self.dispatched.insert(p.clone(), (*size, *mtime));
                        events.push(WatchEvent::Stable(p.clone()));
                    }
                }
            }
        }
        events
    }

    pub fn pending_count(&self) -> usize {
        self.seen.len() - self.dispatched.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn p(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn dispatches_only_after_settle_and_once() {
        let mut w = PollWatcher::default();
        let cfg = WatchCfg { settle_ms: 2000 };
        let snap = vec![(p("a.flac"), 100, 1000)];

        // 第一轮：首次看到 → Pending
        assert_eq!(
            w.poll(0, &snap, cfg),
            vec![WatchEvent::Pending(p("a.flac"))]
        );
        // 未到稳定期 → 无事件
        assert!(w.poll(1000, &snap, cfg).is_empty());
        // 到稳定期 → Stable 一次
        assert_eq!(
            w.poll(2000, &snap, cfg),
            vec![WatchEvent::Stable(p("a.flac"))]
        );
        // 再来一轮 → 幂等，不再派发
        assert!(w.poll(3000, &snap, cfg).is_empty());
    }

    #[test]
    fn changes_reset_settle_clock() {
        let mut w = PollWatcher::default();
        let cfg = WatchCfg { settle_ms: 2000 };
        w.poll(0, &[(p("a.flac"), 100, 1000)], cfg);
        // mtime 变化：重新计时
        assert_eq!(
            w.poll(1500, &[(p("a.flac"), 100, 2000)], cfg),
            vec![WatchEvent::Pending(p("a.flac"))]
        );
        // 从变化时刻起算，未满 2s 不发
        assert!(w.poll(2500, &[(p("a.flac"), 100, 2000)], cfg).is_empty());
        // 满 2s 发
        assert_eq!(
            w.poll(3500, &[(p("a.flac"), 100, 2000)], cfg),
            vec![WatchEvent::Stable(p("a.flac"))]
        );
    }

    #[test]
    fn removed_file_reports_gone_and_can_return() {
        let mut w = PollWatcher::default();
        let cfg = WatchCfg { settle_ms: 1000 };
        w.poll(0, &[(p("a.flac"), 100, 1000)], cfg);
        w.poll(1000, &[(p("a.flac"), 100, 1000)], cfg);
        // 消失
        assert_eq!(w.poll(2000, &[], cfg), vec![WatchEvent::Gone(p("a.flac"))]);
        // 再出现 → 重新走稳定流程
        assert_eq!(
            w.poll(3000, &[(p("a.flac"), 100, 1000)], cfg),
            vec![WatchEvent::Pending(p("a.flac"))]
        );
    }
}
