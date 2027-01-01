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

// ============================================================================
// 落地到曲库：把「磁盘上有什么」和「库里记了什么」对上（T81）
// ============================================================================

use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::path::Path;

/// 应该忽略的条目名：下载中的半成品与系统垃圾。
///
/// 不忽略的话，正在复制的文件会在每一轮轮询里被报成「新增」，
/// 用户看到的就是一串自己刚拖进去还没拷完的文件名。
pub fn ignored_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    // 应用自己的目录（回收区/备份区），扫描器也不进去
    if n == ".mt-trash" || n == ".mt-backup" {
        return true;
    }
    n.ends_with(".tmp")
        || n.ends_with(".part")
        || n.ends_with(".crdownload")
        || n.ends_with(".download")
        || n.ends_with(".!qb")
        || n.ends_with(".partial")
        || n == ".ds_store"
        || n == "thumbs.db"
        || n == "desktop.ini"
        // Windows 临时文件 / Office 锁文件
        || n.starts_with("~$")
}

fn is_audio(name: &str, exts: &[String]) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let low = e.to_ascii_lowercase();
            exts.iter().any(|x| x.eq_ignore_ascii_case(&low))
        })
        .unwrap_or(false)
}

/// 只读目录项扫一遍根目录，拿到**相对路径**集合。不 stat 每个文件。
///
/// 为什么只 readdir：7 万首的库逐个 stat 在 NAS 上要一两分钟，
/// 每分钟跑一遍等于把网络盘打满。新增/丢失只看文件名集合就够了；
/// 「就地改内容」（大小/mtime 变但路径没变）需要 stat，V1 不做。
pub fn snapshot_root(root: &Path, exts: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if ignored_name(name) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && is_audio(name, exts)
                && let Ok(rel) = entry.path().strip_prefix(root)
            {
                // 统一用正斜杠，与数据库里的 rel_path 保持一致
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(rel);
            }
        }
    }
    out
}

/// 库里这个库当前记着的文件（相对路径）。
pub fn db_paths(conn: &Connection, library_id: i64) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(mut stmt) = conn.prepare("SELECT rel_path FROM track WHERE library_id=?1") else {
        return out;
    };
    if let Ok(rows) = stmt.query_map(params![library_id], |r| r.get::<_, String>(0)) {
        for r in rows.flatten() {
            out.insert(r);
        }
    }
    out
}

/// 一次对比的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DirDiff {
    /// 磁盘上有、库里没有
    pub added: Vec<String>,
    /// 库里有、磁盘上没了
    pub missing: Vec<String>,
}

/// 对比磁盘与库。disk 为空时**直接返回空**——根目录没挂上（NAS 掉线）
/// 不能当成「所有文件都没了」，否则一次掉线会刷出几万条误报。
pub fn diff(disk: &HashSet<String>, db: &HashSet<String>) -> DirDiff {
    if disk.is_empty() {
        return DirDiff::default();
    }
    let mut added: Vec<String> = disk.difference(db).cloned().collect();
    let mut missing: Vec<String> = db.difference(disk).cloned().collect();
    added.sort();
    missing.sort();
    DirDiff { added, missing }
}

/// 把一次对比结果写进 watch_event。返回新记录的条数。
///
/// UNIQUE(library_id, rel_path, kind) + INSERT OR IGNORE：
/// 同一变化重复轮询不会刷屏。
pub fn record(
    conn: &Connection,
    library_id: i64,
    root: &Path,
    d: &DirDiff,
) -> rusqlite::Result<usize> {
    let mut n = 0;
    for rel in &d.added {
        // 只 stat 新增的这几个（数量少），拿 size/mtime 方便界面展示
        let meta = std::fs::metadata(root.join(rel)).ok();
        n += conn.execute(
            "INSERT OR IGNORE INTO watch_event (library_id, rel_path, kind, size, mtime)
             VALUES (?1, ?2, 'new', ?3, ?4)",
            params![
                library_id,
                rel,
                meta.as_ref().map(|m| m.len() as i64),
                meta.as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64),
            ],
        )?;
    }
    for rel in &d.missing {
        n += conn.execute(
            "INSERT OR IGNORE INTO watch_event (library_id, rel_path, kind) VALUES (?1, ?2, 'missing')",
            params![library_id, rel],
        )?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests_landing {
    use super::*;

    fn names(v: &[&str]) -> HashSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ignores_temp_and_junk_names() {
        for n in [
            "a.tmp",
            "b.part",
            "c.crdownload",
            "d.!qb",
            ".DS_Store",
            "Thumbs.db",
            "desktop.ini",
            "~$doc.docx",
            ".mt-trash",
            ".mt-backup",
        ] {
            assert!(ignored_name(n), "{n} 应被忽略");
        }
        for n in ["a.flac", "Echowave - 划破长夜.mp3", "cover.jpg"] {
            assert!(!ignored_name(n), "{n} 不该被忽略");
        }
    }

    #[test]
    fn empty_disk_never_reports_everything_missing() {
        // 根目录没挂上（NAS 掉线）：不能当成全库文件都没了
        let d = diff(&HashSet::new(), &names(&["a.flac", "b.flac"]));
        assert_eq!(d, DirDiff::default());
    }

    #[test]
    fn finds_added_and_missing() {
        let d = diff(&names(&["a.flac", "c.flac"]), &names(&["a.flac", "b.flac"]));
        assert_eq!(d.added, vec!["c.flac".to_string()]);
        assert_eq!(d.missing, vec!["b.flac".to_string()]);
    }

    #[test]
    fn records_are_idempotent() {
        let dir = std::env::temp_dir().join(format!("mt-watch-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let conn = mt_db::open_migrated(dir.join("w.db")).unwrap();
        let d = DirDiff {
            added: vec!["x.flac".into()],
            missing: vec!["y.flac".into()],
        };
        assert_eq!(record(&conn, 1, &dir, &d).unwrap(), 2);
        // 再跑一遍：同一条变化不重复记
        assert_eq!(record(&conn, 1, &dir, &d).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
