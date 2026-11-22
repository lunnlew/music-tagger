//! 扫描：并行遍历、音频过滤、增量与脏检查。
//!
//! 设计要点（§5.2 / §21.3）：
//! - 未变文件不读标签（`size + mtime` 判变，命中即跳过）。
//! - 扫描器不依赖 DB：传入「上次的哈希表」即可对比，由调用方决定持久化。
//! - 单个文件失败只记录原因，不中断整批。

use std::collections::HashMap;
use std::path::Path;

use mt_core::TagSet;

#[derive(Debug, Clone)]
pub struct ScanRules {
    /// 目录名命中即整棵跳过（任意层级）
    pub exclude_dirs: Vec<String>,
    /// 是否跟随符号链接（默认否）
    pub follow_symlinks: bool,
    /// 是否跳过云占位文件，默认是
    pub skip_cloud_placeholders: bool,
    /// 支持读标签的扩展名（全小写）
    pub audio_exts: Vec<String>,
}

impl Default for ScanRules {
    fn default() -> Self {
        Self {
            exclude_dirs: vec![
                ".mt-trash".into(),
                ".mt-backup".into(),
                "node_modules".into(),
            ],
            follow_symlinks: false,
            skip_cloud_placeholders: true,
            audio_exts: vec![
                "flac".into(),
                "mp3".into(),
                "m4a".into(),
                "aac".into(),
                "ogg".into(),
                "opus".into(),
                "wav".into(),
                "aiff".into(),
                "ape".into(),
                "wv".into(),
                "mpc".into(),
                // 真实库里有整批 wma：lofty 解不了标签，但仍要入库（时长/标签留空）
                "wma".into(),
                "dsf".into(),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanEntry {
    /// 相对根的路径（`/` 分隔）
    pub rel_path: String,
    /// 小写规范化路径键（卷内唯一标识）
    pub path_key: String,
    pub size: u64,
    pub mtime: i64,
    pub duration_sec: u32,
    pub tags: Option<TagSet>,
    pub read_error: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct ScanStats {
    pub files: u64,
    pub audio: u64,
    pub read_failed: u64,
    pub unchanged: u64,
    pub skipped: u64,
}

/// path_key：小写 + 反斜杠归一 + 压缩连续分隔符。
pub fn normalize_key(rel: &str) -> String {
    rel.replace('\\', "/")
        .to_lowercase()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn unchanged_meta(prev: Option<(u64, i64)>, size: u64, mtime: i64) -> bool {
    matches!(prev, Some((s, m)) if s == size && m == mtime)
}

pub fn is_cloud_placeholder(path: &Path) -> bool {
    path.to_string_lossy().to_lowercase().ends_with(".partial")
}

/// 执行扫描。`previous` 为 `path_key -> (size, mtime)` 的上一轮索引。
/// 返回（条目、被跳过清单、统计）。
/// 遍历阶段的可控扫描：每 2000 个文件回调一次已发现数；
/// 回调返回 false 表示取消，返回的 bool 即是否被取消。
pub fn scan_controlled(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    mut on_walk: impl FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    let (e, s, st, cancelled) = scan_inner(root, rules, previous, &mut on_walk);
    (e, s, st, cancelled)
}

pub fn scan(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats) {
    let (e, s, st, _) = scan_inner(root, rules, previous, &mut |_| true);
    (e, s, st)
}

/// 单文件在并行阶段的结果。
enum Outcome {
    /// 大小/mtime 与上轮一致：不读标签（省一次 SMB open）
    Unchanged {
        size: u64,
        mtime: i64,
    },
    Tags {
        size: u64,
        mtime: i64,
        duration_sec: u32,
        // Box 掉 TagSet：它比其它变体大一个数量级（clippy large_enum_variant）
        tags: Box<mt_core::TagSet>,
    },
    NoTag {
        size: u64,
        mtime: i64,
    },
    Failed {
        size: u64,
        mtime: i64,
        error: String,
    },
    /// stat 都失败了（元数据不可读）
    StatFailed {
        error: String,
    },
}

struct Pending {
    slot: usize,
    path: std::path::PathBuf,
    rel: String,
    key: String,
}

fn scan_inner(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    on_walk: &mut dyn FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    let mut stats = ScanStats::default();
    let mut skipped: Vec<(String, String)> = Vec::new();
    // 按遍历顺序占位：None = 待并行处理，Some = 已确定（未变/无需读）
    let mut slots: Vec<Option<ScanEntry>> = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();

    let mut tick = std::time::Instant::now();
    // 先报一次，避免"开始扫描后很久没有任何心跳"
    if !on_walk(0) {
        return (Vec::new(), skipped, stats, true);
    }

    // —— 阶段 1：纯遍历（jwalk 并行枚举），不做任何 per-file I/O ——
    // SMB 上 stat 一次 ~70ms、open+读标签 ~90ms；串行做这两步是主要瓶颈。
    // 所以遍历阶段只收集候选路径，stat / 判变 / 读标签全部放进阶段 2 并行 worker。
    for dir_entry in jwalk::WalkDir::new(root)
        .follow_links(rules.follow_symlinks)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !dir_entry.file_type().is_file() {
            continue;
        }
        stats.files += 1;
        // 遍历阶段也报进度，并允许取消。按时间而不是按文件数回调：
        // SMB 上目录列举很慢，按数量可能几十秒都到不了阈值，进度看起来是死的。
        if tick.elapsed() >= std::time::Duration::from_millis(900) {
            tick = std::time::Instant::now();
            if !on_walk(stats.files as usize) {
                let entries: Vec<ScanEntry> = slots.into_iter().flatten().collect();
                return (entries, skipped, stats, true);
            }
        }
        let path = dir_entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        // 排除目录：rel 的任意段命中即跳过整棵
        if rules
            .exclude_dirs
            .iter()
            .any(|d| rel.split('/').any(|seg| seg.eq_ignore_ascii_case(d)))
        {
            stats.skipped += 1;
            skipped.push((rel.clone(), "排除目录".into()));
            continue;
        }
        if !rules
            .audio_exts
            .iter()
            .any(|e| rel.to_lowercase().ends_with(e))
        {
            stats.skipped += 1;
            skipped.push((rel.clone(), "非音频格式".into()));
            continue;
        }
        if rules.skip_cloud_placeholders && is_cloud_placeholder(&path) {
            stats.skipped += 1;
            skipped.push((rel.clone(), "云占位文件".into()));
            continue;
        }

        stats.audio += 1;
        let slot = slots.len();
        slots.push(None);
        pending.push(Pending {
            slot,
            path: path.to_path_buf(),
            rel: rel.clone(),
            key: normalize_key(&rel),
        });
    }

    // —— 阶段 2：并行 stat + 判变 + 读标签 ——
    // 实测（SMB）：stat 串行 69ms/文件、4 并发 6ms/文件；open+读 86ms/文件、4 并发 24ms。
    // 并行后单文件 I/O 成本 ≈ (stat + read) / 并发度。
    if !pending.is_empty() {
        let threads = scan_read_threads();
        // MT_SCAN_NO_PROBE=1：只 stat 不读标签。SMB 上读标签是主要成本
        // （单文件 open+读 86ms），10 万首首扫要按小时算。快速模式先把文件
        // 入库，标签/时长交给后续后台任务补。
        let no_probe = std::env::var("MT_SCAN_NO_PROBE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut outcomes: Vec<Option<Outcome>> = (0..pending.len()).map(|_| None).collect();

        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..threads.min(pending.len()) {
                let pending = &pending;
                let next = &next;
                handles.push(scope.spawn(move || {
                    let mut local: Vec<(usize, Outcome)> =
                        Vec::with_capacity(pending.len() / threads + 1);
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= pending.len() {
                            break;
                        }
                        let item = &pending[i];
                        local.push((
                            i,
                            if no_probe {
                                read_meta_only(&item.path)
                            } else {
                                read_one(&item.path, &item.key, previous)
                            },
                        ));
                    }
                    local
                }));
            }
            for h in handles {
                for (i, out) in h.join().unwrap_or_default() {
                    outcomes[i] = Some(out);
                }
            }
        });

        for (i, p) in pending.iter().enumerate() {
            let Some(outcome) = outcomes[i].take() else {
                continue;
            };
            let entry = match outcome {
                Outcome::Unchanged { size, mtime } => {
                    stats.unchanged += 1;
                    ScanEntry {
                        rel_path: p.rel.clone(),
                        path_key: p.key.clone(),
                        size,
                        mtime,
                        duration_sec: 0,
                        tags: None,
                        read_error: None,
                    }
                }
                Outcome::Tags {
                    size,
                    mtime,
                    duration_sec,
                    tags,
                } => ScanEntry {
                    rel_path: p.rel.clone(),
                    path_key: p.key.clone(),
                    size,
                    mtime,
                    duration_sec,
                    tags: Some(*tags),
                    read_error: None,
                },
                Outcome::NoTag { size, mtime } => ScanEntry {
                    rel_path: p.rel.clone(),
                    path_key: p.key.clone(),
                    size,
                    mtime,
                    duration_sec: 0,
                    tags: None,
                    read_error: None,
                },
                Outcome::Failed { size, mtime, error } => {
                    stats.read_failed += 1;
                    ScanEntry {
                        rel_path: p.rel.clone(),
                        path_key: p.key.clone(),
                        size,
                        mtime,
                        duration_sec: 0,
                        tags: None,
                        read_error: Some(error),
                    }
                }
                Outcome::StatFailed { error } => {
                    stats.skipped += 1;
                    skipped.push((p.rel.clone(), format!("元数据不可读: {error}")));
                    continue;
                }
            };
            slots[p.slot] = Some(entry);
        }
    }

    let entries: Vec<ScanEntry> = slots.into_iter().flatten().collect();
    (entries, skipped, stats, false)
}

/// 并行 worker 的单文件处理：stat → 判变 → （必要时）读标签。
fn read_one(path: &Path, key: &str, previous: &HashMap<String, (u64, i64)>) -> Outcome {
    match path.symlink_metadata() {
        Err(e) => Outcome::StatFailed {
            error: e.to_string(),
        },
        Ok(meta) => {
            let size = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if unchanged_meta(previous.get(key).copied(), size, mtime) {
                return Outcome::Unchanged { size, mtime };
            }
            match mt_tagger::read_file(path) {
                Ok(r) => Outcome::Tags {
                    size,
                    mtime,
                    duration_sec: r.duration_sec,
                    tags: Box::new(r.tags),
                },
                // 没有标签不是错误（合法状态），只有真正读不了才记失败
                Err(mt_tagger::ReadError::NoTag) => Outcome::NoTag { size, mtime },
                Err(e) => Outcome::Failed {
                    size,
                    mtime,
                    error: e.to_string(),
                },
            }
        }
    }
}

/// 并行 stat/读标签的线程数：SMB 上 4-8 最佳（实测收益 3.6x~11x 后趋于平台）。
/// 快速模式：只取 size/mtime，不解析音频标签。
fn read_meta_only(path: &std::path::Path) -> Outcome {
    match std::fs::metadata(path) {
        Ok(m) => {
            let size = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Outcome::NoTag { size, mtime }
        }
        Err(_) => Outcome::NoTag { size: 0, mtime: 0 },
    }
}

fn scan_read_threads() -> usize {
    std::env::var("MT_SCAN_READ_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| {
            // 本地磁盘开 8 也安全；SMB 上同理（收益在 4-8 之间饱和）
            8.min(
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4),
            )
        })
        .clamp(1, 64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree(name: &str) -> (std::path::PathBuf, std::fs::File) {
        let dir = std::env::current_dir()
            .expect("cwd")
            .join("target")
            .join("tmp-test")
            .join(format!("mt-scan-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("album").join("sub")).unwrap();
        std::fs::create_dir_all(dir.join(".mt-trash")).unwrap();
        let f = std::fs::File::create(dir.join("album").join("01 - x.flac")).unwrap();
        std::fs::write(dir.join("album").join("cover.jpg"), b"jpg").unwrap();
        std::fs::write(dir.join(".mt-trash").join("junk.mp3"), b"x").unwrap();
        (dir, f)
    }

    #[test]
    fn walks_audio_only_and_applies_excludes() {
        let (dir, _f) = temp_tree("walk");
        let (entries, skipped, stats) = scan(&dir, &ScanRules::default(), &HashMap::new());
        assert_eq!(entries.len(), 1, "只应收音频文件");
        assert_eq!(entries[0].rel_path, "album/01 - x.flac");
        assert!(skipped.iter().any(|(p, _)| p.contains("cover.jpg")));
        assert!(
            !entries.iter().any(|e| e.rel_path.contains(".mt-trash")),
            "排除目录不应进入条目"
        );
        assert_eq!(stats.files, 2, "jwalk 默认跳过隐藏目录（.mt-trash）");
        drop(_f);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unchanged_files_skip_reading() {
        let (dir, f) = temp_tree("unchanged");
        let meta = f.metadata().unwrap();
        let key = normalize_key("album/01 - x.flac");
        let mtime = meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let prev = HashMap::from([(key.clone(), (meta.len(), mtime))]);
        let (entries, _, stats) = scan(&dir, &ScanRules::default(), &prev);
        assert_eq!(entries[0].tags, None, "判变命中应跳过读标签");
        assert_eq!(stats.unchanged, 1);
        drop(f);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn normalized_mtime_change_forces_reread() {
        let (dir, f) = temp_tree("mtime");
        let meta = f.metadata().unwrap();
        let key = normalize_key("album/01 - x.flac");
        let prev = HashMap::from([(
            key.clone(),
            (
                meta.len(),
                meta.modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64
                    + 1,
            ),
        )]);
        let (entries, _, stats) = scan(&dir, &ScanRules::default(), &prev);
        assert_eq!(stats.unchanged, 0);
        assert!(entries[0].read_error.is_some() || entries[0].tags.is_some());
        drop(f);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn path_key_normalization() {
        assert_eq!(normalize_key("A//B\\C/d"), "a/b/c/d");
    }
}
