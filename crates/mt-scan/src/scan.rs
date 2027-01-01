//! 扫描：并行遍历、音频过滤、增量与脏检查。
//!
//! 设计要点（§5.2 / §21.3）：
//! - 未变文件不读标签（`size + mtime` 判变，命中即跳过）。
//! - 扫描器不依赖 DB：传入「上次的哈希表」即可对比，由调用方决定持久化。
//! - 单个文件失败只记录原因，不中断整批。

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// 「按文件名推断」的采纳下限。
///
/// 低于这个值宁可不填：`1754827482118493005_video.mp3` 这种推出来是垃圾，
/// 写进库比空着更糟。阈值来自 `mt-core::infer` 的字段置信度平均。
const INFER_MIN_CONFIDENCE: f32 = 0.6;

use mt_core::TagSet;

/// 读不到标签时按相对路径推断；置信度不足或推不出可用字段则不采纳。
///
/// `read_head_tail_open` 现在为了保住时长，会把「解析成功但没有标签」也返回
/// `Ok(空 TagSet)`。空标签与 `NoTag` 对用户是同一件事，必须走同一条推断逻辑，
/// 否则无标签 WAV/MP3 会被当成「已读标签」，文件名里的信息白白丢掉。
fn inferred_fallback(rel: &str) -> Option<TagSet> {
    let inf = mt_core::infer::from_rel_path(rel);
    let usable = inf.confidence >= INFER_MIN_CONFIDENCE
        && (inf.tags.title.is_some() || inf.tags.artist.is_some() || inf.tags.album.is_some());
    usable.then_some(inf.tags)
}

/// 推断成功时写进 `read_error` 的来源说明：界面上一眼能看出这是「猜的」。
const INFERRED_NOTE: &str = "无标签：按文件名推断";

#[derive(Debug, Clone)]
pub struct ScanRules {
    /// 目录名命中即整棵跳过（任意层级）
    pub exclude_dirs: Vec<String>,
    /// 按**相对路径**排除（相对扫描根，`/` 分隔）。
    ///
    /// 与 `exclude_dirs` 的区别：那个比的是目录名（任意层级同名都排除），
    /// 这个比的是完整相对路径——「专辑合集/2020」只排除那一条路径。
    /// 每库的排除目录就是走这条（设置 → 库 → 排除目录）。
    pub exclude_paths: Vec<String>,
    /// 是否跟随符号链接（默认否）
    pub follow_symlinks: bool,
    /// 是否跳过云占位文件，默认是
    pub skip_cloud_placeholders: bool,
    /// 支持读标签的扩展名（全小写）
    pub audio_exts: Vec<String>,
    /// 遍历时是否取每个文件的大小/修改时间。
    ///
    /// 默认**否**：Windows 上 `DirEntry::metadata()` 会调 `GetFileAttributesEx`
    /// SMB 上这是一次网络往返（实测约 255ms/文件），9.5 万文件就是 6.7 小时。
    /// 需要判变（有上一轮索引）时才打开它。
    pub fetch_metadata: bool,
    /// 是否在扫描里直接读标签。
    ///
    /// 默认**是**（CLI、测试、导出这类一次性动作要完整结果）。
    /// 服务端的曲库扫描改成否：索引阶段只把文件写进库，用户立刻能看到曲目；
    /// 标签由后台 backfill worker 用 8 线程慢慢补——否则一次 7 万首的库
    /// 要串在扫描里等两小时，期间界面上一片「待补」却谁也动不了。
    pub read_tags: bool,
}

impl Default for ScanRules {
    fn default() -> Self {
        Self {
            exclude_dirs: vec![
                ".mt-trash".into(),
                ".mt-backup".into(),
                "node_modules".into(),
            ],
            exclude_paths: Vec::new(),
            follow_symlinks: false,
            skip_cloud_placeholders: true,
            fetch_metadata: false,
            read_tags: true,
            audio_exts: mt_tagger::formats::AUDIO_EXTS
                .iter()
                .map(|e| (*e).to_string())
                .collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanEntry {
    /// 相对根的路径（`/` 分隔）
    pub rel_path: String,
    /// 规范化路径键（卷内唯一标识）。默认 = `normalize_key` 的小写键；同一目录下
    /// 同时存在仅大小写不同、确实是两份文件时，字典序最大的一份保留小写键，其余用
    /// 保留大小写的键（见 `resolve_case_sibling_files`）。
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
    /// 走过的目录数（SMB 上主要成本是「每个目录一次往返」）
    pub dirs_processed: u64,
    /// 推迟到后台补全的标签数（read_tags=false 时 = 待读文件数）
    pub tags_deferred: u64,
    /// 累计花在 read_dir 上的时间（毫秒）
    pub read_dir_ms: u64,
    pub audio: u64,
    pub read_failed: u64,
    pub unchanged: u64,
    pub skipped: u64,
    /// 同一目录下「名字只差大小写、实际是同一个目录」的条目数。
    /// 典型场景：库里同时有 `ECHOWAVE` 和 `Echowave`，Windows 端解析到同一处。
    pub case_aliases: u64,
    /// 收尾串行补扫补回来的文件数
    pub retried_files: u64,
    /// 串行补扫仍然失败的目录数
    pub retried_failed: u64,
}

/// 同一目录下「名字只差大小写」的子目录去重。
///
/// 真实案例：库里同时有 `ECHOWAVE` 和 `Echowave`，Windows 端两个名字解析到同一处——
/// 走两遍会重复计数（实测多算 108 个文件），第二个名字下的子路径还会解析失败、
/// 整目录被当成「不可读」。判据必须用 `canon` 证明指向同一处：有些 NAS 是
/// 大小写敏感的，那种情况下它们是真的两个目录，都得走。
///
struct DedupedDirs {
    kept: Vec<(std::path::PathBuf, String)>,
    skipped: Vec<(String, String)>,
    aliases: u64,
}

/// 返回：(保留的目录, 跳过的记录, 去重个数)
fn dedupe_case_aliases(
    dir_names: Vec<(String, std::path::PathBuf, String)>,
    same_dir: impl Fn(&Path, &Path) -> bool,
) -> DedupedDirs {
    let mut first_by_lower: std::collections::HashMap<String, (std::path::PathBuf, String)> =
        std::collections::HashMap::new();
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    let mut aliases = 0u64;

    for (lower, path, rel) in dir_names {
        match first_by_lower.get(&lower) {
            None => {
                first_by_lower.insert(lower, (path.clone(), rel.clone()));
                kept.push((path, rel));
            }
            Some((first_path, first_rel)) => {
                let same = same_dir(&path, first_path);
                if same {
                    aliases += 1;
                    skipped.push((
                        rel,
                        format!("大小写重复目录（与 {first_rel} 是同一个，已跳过）"),
                    ));
                } else {
                    kept.push((path, rel));
                }
            }
        }
    }
    DedupedDirs {
        kept,
        skipped,
        aliases,
    }
}

/// path_key：小写 + 反斜杠归一 + 压缩连续分隔符。
///
/// 例外：同一目录下确有多个仅大小写不同的真文件时，除字典序最大的一份外，
/// 其余条目用保留大小写的键（见 `resolve_case_sibling_files`）。
pub fn normalize_key(rel: &str) -> String {
    rel.replace('\\', "/")
        .to_lowercase()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// 保留大小写的路径键：反斜杠归一 + 压缩空段，**不转小写**。
///
/// 只给「同一目录下名字只差大小写、但实测是两个不同文件」的条目用：默认的
/// `normalize_key` 把大小写抹平，靠 `track` 的 `UNIQUE(library_id, path_key)`
/// 判重；可大小写敏感的 NAS（Linux 服务端经 SMB 导出）上 `Song.flac` 与
/// `song.flac` 真的是两份不同的文件（大小/内容都不同），归一成同一个键会
/// 让其中一份在 `ON CONFLICT DO NOTHING/UPDATE rel_path` 里被静默顶掉
/// （2027-01-02 真实 NAS 核对：索引缺口里的同目录同名文件即此成因）。
fn normalize_key_case_preserving(rel: &str) -> String {
    rel.replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// 同一目录下「名字只差大小写」的一组音频文件（≥2 个，按小写 path_key 撞在一起）：
/// 判定它们是同一物理文件的别名，还是大小写敏感卷上真实并存的多份文件。
///
/// - **同一个物理文件**：只留一份，其余进 `skipped`；
/// - **不同文件**：全部保留，且必须给不同的 `path_key`，否则会被库里的唯一约束吞掉。
///   字典序最大的那个保留原小写键（与修复前重扫后库里留下的那一行一致，老行不用
///   重新建、版本链/刮削历史不丢），其它成员改用保留大小写的键。
///
/// 判「是不是同一份」必须用**读权限句柄**的文件标识（`Handle::from_file`）：
/// `same_file::is_same_file` 在 Windows 上开的是 `FILE_READ_ATTRIBUTES`/无访问权限
/// 句柄，实测在 SMB 上大小写不敏感地解析到同一份，会把真文件全都误判成同一份。
/// 打不开（无权限/瞬时错误）的条目无法证明同源，各自独立保留——宁可多一条也不丢文件。
fn resolve_case_sibling_files(
    files: &mut [Found],
    idxs: &[usize],
    drop_idx: &mut std::collections::HashSet<usize>,
    skipped: &mut Vec<(String, String)>,
) {
    // 每个候选打开一次拿文件标识（同一目录撞键的条目是少数，才走到这里）
    let handles: Vec<Option<same_file::Handle>> = idxs
        .iter()
        .map(|&i| {
            std::fs::File::open(&files[i].path)
                .ok()
                .and_then(|f| same_file::Handle::from_file(f).ok())
        })
        .collect();

    // 按文件标识聚类：标识相同 = 同一物理文件；None 各自独立成簇（无法证明同源）
    let mut clusters: Vec<(Option<same_file::Handle>, Vec<usize>)> = Vec::new();
    for (&i, handle) in idxs.iter().zip(handles) {
        let pos = match &handle {
            Some(h) => clusters.iter().position(|(ch, _)| ch.as_ref() == Some(h)),
            None => None,
        };
        match pos {
            Some(p) => clusters[p].1.push(i),
            None => clusters.push((handle, vec![i])),
        }
    }

    let mut reps: Vec<usize> = Vec::new();
    for (_, mut members) in clusters {
        members.sort_by(|&a, &b| files[a].rel.cmp(&files[b].rel));
        let first = members[0];
        reps.push(first);
        let first_rel = files[first].rel.clone();
        for &i in &members[1..] {
            drop_idx.insert(i);
            skipped.push((
                files[i].rel.clone(),
                format!("大小写重复文件（与 {first_rel} 是同一个，已跳过）"),
            ));
        }
    }
    if reps.len() < 2 {
        return;
    }

    reps.sort_by(|&a, &b| files[a].rel.cmp(&files[b].rel));
    let last = reps[reps.len() - 1];
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for &i in &reps {
        let mut key = if i == last {
            normalize_key(&files[i].rel)
        } else {
            normalize_key_case_preserving(&files[i].rel)
        };
        // 极端情况（大小写折叠后保留大小写的键恰好等于另一个键）追加区分后缀，
        // 保证组内键互不相同；'\\u{1}' 不会出现在正常文件路径里。
        while !used.insert(key.clone()) {
            key.push('\u{1}');
        }
        files[i].key = key;
    }
}

fn unchanged_meta(prev: Option<(u64, i64)>, size: u64, mtime: i64) -> bool {
    matches!(prev, Some((s, m)) if s == size && m == mtime)
}

pub fn is_cloud_placeholder(path: &Path) -> bool {
    path.to_string_lossy().to_lowercase().ends_with(".partial")
}

/// 相对路径是否命中排除规则。
///
/// 规则可以是目录（「合集/2020」→ 整棵跳过）或具体文件（「合集/2020/x.flac」）。
/// 比较时忽略大小写（Windows 路径不区分大小写），并且要求按**路径段**对齐：
/// 「合集/20」不能命中「合集/2020」。
pub fn path_excluded(rel: &str, rule: &str) -> bool {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_matches('/');
    let rule = rule.trim().replace('\\', "/");
    let rule = rule.trim_start_matches("./").trim_matches('/');
    if rule.is_empty() {
        return false;
    }
    if rel.eq_ignore_ascii_case(rule) {
        return true;
    }
    // 目录前缀：rel 以 "rule/" 开头。
    // 注意**不能**按字节切片比较——中文路径是 UTF-8 多字节，
    // 在字符中间切会 panic（曾经的 bug：扫描 worker 挂死）。
    rel.len() > rule.len()
        && rel.as_bytes()[rule.len()] == b'/'
        && rel
            .get(..rule.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(rule))
}

/// 执行扫描。`previous` 为 `path_key -> (size, mtime)` 的上一轮索引。
/// 返回（条目、被跳过清单、统计）。
/// 遍历阶段的可控扫描：每 2000 个文件回调一次已发现数；
/// 回调返回 false 表示取消，返回的 bool 即是否被取消。
pub fn scan_controlled(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    on_walk: impl FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    scan_controlled_with(root, rules, previous, None, on_walk)
}

/// 同上，但线程数可由调用方指定（界面配置的 `scan.read_threads`）。
pub fn scan_controlled_with(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    threads: Option<usize>,
    mut on_walk: impl FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    let (e, s, st, cancelled) = scan_inner(
        root,
        rules,
        previous,
        threads,
        &mut on_walk,
        &mut |_: &[ScanEntry]| true,
    );
    (e, s, st, cancelled)
}

/// 只走索引：遍历目录并成批交付元数据，**完全不读标签**。
///
/// 这是「大库首屏」的第一段：SMB 上不逐文件 stat、不开文件，
/// 耗时基本只剩「每个目录一次 read_dir」。
pub fn walk_index(
    root: &Path,
    rules: &ScanRules,
    on_batch: impl FnMut(&[ScanEntry]) -> bool,
) -> (ScanStats, bool) {
    walk_index_with(root, rules, None, on_batch)
}

/// 同上，但线程数可由调用方指定（界面配置的 `scan.read_threads`）。
pub fn walk_index_with(
    root: &Path,
    rules: &ScanRules,
    threads: Option<usize>,
    on_batch: impl FnMut(&[ScanEntry]) -> bool,
) -> (ScanStats, bool) {
    let (stats, cancelled, _skipped) = walk_index_detailed(root, rules, threads, on_batch);
    (stats, cancelled)
}

/// 同 `walk_index_with`，但把「跳过了什么、为什么」也带回来。
///
/// 以前跳过项只在内部计数里，命令行看不到；排查「每次遍历文件数都不一样」时
/// 完全无从下手——实际上就是网络盘上 `read_dir` 偶发失败导致整目录被跳过。
pub fn walk_index_detailed(
    root: &Path,
    rules: &ScanRules,
    threads: Option<usize>,
    mut on_batch: impl FnMut(&[ScanEntry]) -> bool,
) -> (ScanStats, bool, Vec<(String, String)>) {
    let w = walk_parallel(
        root,
        rules,
        threads,
        &mut |_| true,
        &mut |batch: &[Found]| {
            let metas: Vec<ScanEntry> = batch
                .iter()
                .map(|f| ScanEntry {
                    rel_path: f.rel.clone(),
                    path_key: f.key.clone(),
                    size: f.size,
                    mtime: f.mtime,
                    duration_sec: 0,
                    tags: None,
                    read_error: None,
                })
                .collect();
            on_batch(&metas)
        },
    );
    let stats = ScanStats {
        files: w.seen_files,
        dirs_processed: w.dirs_done,
        read_dir_ms: w.read_dir_ms,
        skipped: w.skipped.len() as u64,
        case_aliases: w.case_aliases,
        retried_files: w.retried_files,
        retried_failed: w.retried_failed,
        ..Default::default()
    };
    (stats, w.cancelled, w.skipped)
}

/// 流式扫描：遍历时每发现一批就把元数据交出去（不含标签），
/// 让调用方立刻入库、用户尽早看到曲目；标签仍在后面的阶段并行读取。
///
/// `on_meta` 返回 false 表示取消。
pub fn scan_streaming(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    on_meta: impl FnMut(&[ScanEntry]) -> bool,
    on_walk: impl FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    scan_streaming_with(root, rules, previous, None, on_meta, on_walk)
}

/// 同上，但线程数可由调用方指定（界面配置的 `scan.read_threads`）。
pub fn scan_streaming_with(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    threads: Option<usize>,
    mut on_meta: impl FnMut(&[ScanEntry]) -> bool,
    mut on_walk: impl FnMut(usize) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    scan_inner(root, rules, previous, threads, &mut on_walk, &mut on_meta)
}

pub fn scan(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats) {
    scan_with(root, rules, previous, None)
}

/// 同上，但线程数可由调用方指定（界面配置的 `scan.read_threads`）。
pub fn scan_with(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    threads: Option<usize>,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats) {
    let (e, s, st, _) = scan_inner(
        root,
        rules,
        previous,
        threads,
        &mut |_| true,
        &mut |_: &[ScanEntry]| true,
    );
    (e, s, st)
}

/// 单文件在并行阶段的结果。
enum Outcome {
    Tags {
        duration_sec: u32,
        // Box 掉 TagSet：它比其它变体大一个数量级（clippy large_enum_variant）
        tags: Box<mt_core::TagSet>,
        size: u64,
        mtime: i64,
    },
    NoTag {
        size: u64,
        mtime: i64,
    },
    Failed {
        error: String,
    },
}

/// 遍历阶段发现的音频文件（已带 size/mtime，无需再 stat）。
#[derive(Debug, Clone)]
struct Found {
    path: std::path::PathBuf,
    rel: String,
    key: String,
    size: u64,
    mtime: i64,
}

/// 遍历结果（字段多，用结构体而不是元组：可读性 + 过 clippy type_complexity）。
struct WalkResult {
    files: Vec<Found>,
    skipped: Vec<(String, String)>,
    seen_files: u64,
    case_aliases: u64,
    retried_files: u64,
    retried_failed: u64,
    stubborn: Vec<(std::path::PathBuf, String)>,
    cancelled: bool,
    dirs_done: u64,
    read_dir_ms: u64,
}

/// 并行遍历的共享状态。
struct WalkShared {
    /// 待访问目录：(绝对路径, 相对路径, 已重排次数)
    ///
    /// 网络盘上 `read_dir` 会因会话/句柄压力瞬时失败。失败就整目录跳过的话，
    /// 文件会凭空消失（实测同一个库每次少 19~200 个）。改成排回队尾重试：
    /// 错峰之后基本都能读成功。
    dirs: Vec<(std::path::PathBuf, String, u32)>,
    /// 正在处理目录的 worker 数
    active: usize,
    /// 大小写重复目录计数（供界面提示「这个库里有重复目录」）
    case_aliases: u64,
    /// 重排多次仍读不到的目录：收尾时串行补扫（此时没有并发压力）
    stubborn: Vec<(std::path::PathBuf, String)>,
    /// 串行补扫补回来的文件数
    retried_files: u64,
    /// 串行补扫仍然失败的目录数
    retried_failed: u64,
    /// 已经彻底收尾（含交出尾批）的 worker 数。
    ///
    /// 主循环不能只看 `active == 0` 就退出：worker 是「先减 active、再交尾批」，
    /// 中间那段空窗里主循环一旦醒来就会走人，尾批（每线程最多 63 个文件）再没人收。
    /// 真实 NAS 上表现为同一个库连跑三次文件数都不同（114756 / 114848 / 114956）。
    workers_done: usize,
    /// 已见文件数（进度用）
    seen: usize,
    cancelled: bool,
    /// 收集结果
    files: Vec<Found>,
    /// 已处理目录数
    dirs_done: u64,
    /// read_dir 累计耗时（毫秒）
    read_dir_ms: u64,
    skipped: Vec<(String, String)>,
}

/// 并行遍历目录树。
///
/// 关键优化：用 `read_dir` + `DirEntry::metadata()` 取 size/mtime。
/// Windows 上该 metadata 复用目录枚举结果，**不会额外发 stat**；而 SMB 上单独
/// stat 一次约 70 ms/文件（串行），9.5 万文件就是 1.8 小时的纯等待。
fn walk_parallel(
    root: &Path,
    rules: &ScanRules,
    threads_override: Option<usize>,
    on_walk: &mut dyn FnMut(usize) -> bool,
    on_batch: &mut dyn FnMut(&[Found]) -> bool,
) -> WalkResult {
    walk_parallel_inner(root, rules, threads_override, on_walk, on_batch, true)
}

/// 同上；`retry_pass` 为 true 时，收尾会对着「并发期间读不到的目录」串行补扫一轮。
///
/// 补扫必须串行：这些目录正是在并发压力下读失败的，再用多线程重试通常还是失败。
fn walk_parallel_inner(
    root: &Path,
    rules: &ScanRules,
    threads_override: Option<usize>,
    on_walk: &mut dyn FnMut(usize) -> bool,
    on_batch: &mut dyn FnMut(&[Found]) -> bool,
    retry_pass: bool,
) -> WalkResult {
    use std::sync::{Condvar, Mutex};

    let threads = scan_read_threads(threads_override);
    let shared = Mutex::new(WalkShared {
        dirs: vec![(root.to_path_buf(), String::new(), 0)],
        active: 0,
        workers_done: 0,
        case_aliases: 0,
        stubborn: Vec::new(),
        retried_files: 0,
        retried_failed: 0,
        seen: 0,
        cancelled: false,
        files: Vec::new(),
        skipped: Vec::new(),
        dirs_done: 0,
        read_dir_ms: 0,
    });
    let cv = Condvar::new();

    // 「正在处理中的目录数」的 RAII 守卫。
    //
    // worker 领到目录时 active += 1，处理完才 -= 1。中途 panic（比如某个
    // 路径处理里切错了 UTF-8 边界）会让 active 永远大于 0，其它 worker
    // 在条件变量上死等 → **整个扫描永久挂死**，界面上只剩「扫描中」。
    // 用守卫保证无论正常结束还是 panic，计数都还回去。
    struct ActiveGuard<'a> {
        shared: &'a Mutex<WalkShared>,
        cv: &'a Condvar,
    }
    impl Drop for ActiveGuard<'_> {
        fn drop(&mut self) {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.active = guard.active.saturating_sub(1);
            self.cv.notify_all();
        }
    }

    // 已被流式回调交出去的文件（scope 结束后要合并回最终结果）
    let mut all: Vec<Found> = Vec::new();
    // 诊断开关：设了就把「目录读不到 / 尾批交接 / 主线程退出」打出来。
    // 2026-11-27 与 2026-12-01 两次「尾批丢失」都靠它定位（#352）。
    let trace_dirs = std::env::var("MT_SCAN_TRACE_DIRS").is_ok();
    std::thread::scope(|scope| {
        for wid in 0..threads.max(1) {
            let shared = &shared;
            let cv = &cv;
            std::thread::Builder::new()
                .stack_size(64 * 1024 * 1024)
                .spawn_scoped(scope, move || {
                    let mut local_files: Vec<Found> = Vec::new();
                    let mut local_skipped: Vec<(String, String)> = Vec::new();
                    let mut local_stubborn: Vec<(std::path::PathBuf, String)> = Vec::new();
                    let mut local_seen = 0usize;
                    let trace = trace_dirs;

                    'work: loop {
                        // —— 领一个目录；没有就退出 ——
                        let job = {
                            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if guard.cancelled {
                                    break 'work;
                                }
                                if let Some(d) = guard.dirs.pop() {
                                    guard.active += 1;
                                    break Some(d);
                                }
                                if guard.active == 0 {
                                    break 'work;
                                }
                                guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        let Some((dir, rel_base, attempts)) = job else {
                            break 'work;
                        };
                        // 处理期间（含 panic）都要把 active 还回去
                        let _active_guard = ActiveGuard { shared, cv };

                        // 本目录追加进 local_files 的起点：读完目录后只在这个区间里
                        // 找「小写 path_key 撞键」的大小写同名文件，不碰别的目录的结果
                        let files_start = local_files.len();
                        // —— 读目录 ——
                        let t_dir = std::time::Instant::now();
                        let mut children: Vec<(std::path::PathBuf, String, u32)> = Vec::new();
                        // 本目录下的子目录名（小写归一），用于识别「大小写不同但其实同一个目录」
                        let mut dir_names: Vec<(String, std::path::PathBuf, String)> = Vec::new();
                        let mut n_entries = 0usize;
                        // SMB 上并发读目录会因会话/句柄压力瞬时失败。先就地重试一次，
                        // 再失败就把目录排回队尾（错峰，等别的目录跑完资源就松了）；
                        // 连续 4 轮都读不到才算真失败，记进 skipped 让人看得见。
                        // 以前一次失败就静默整目录跳过：文件凭空消失，还查不出原因。
                        let opened = {
                            let mut result = std::fs::read_dir(&dir);
                            if result.is_err() {
                                std::thread::sleep(Duration::from_millis(50));
                                result = std::fs::read_dir(&dir);
                            }
                            result
                        };
                        match opened {
                            Err(err) => {
                                if trace {
                                    eprintln!(
                                        "[trace] read_dir FAILED wid={wid} attempt={attempts} dir={} err={err}",
                                        dir.to_string_lossy()
                                    );
                                }
                                if attempts < 4 {
                                    // 排回队尾，等下一轮（顺带错峰）
                                    std::thread::sleep(Duration::from_millis(
                                        50 * u64::from(attempts + 1),
                                    ));
                                    children.push((dir.clone(), rel_base.clone(), attempts + 1));
                                } else {
                                    let rel = if rel_base.is_empty() {
                                        dir.to_string_lossy()
                                            .replace(std::path::MAIN_SEPARATOR, "/")
                                    } else {
                                        rel_base.clone()
                                    };
                                    // 先记下来：收尾时串行补扫一遍，还读不到才算真失败
                                    local_stubborn.push((dir.clone(), rel));
                                }
                            }
                            Ok(entries) => {
                                for entry in entries {
                                    // 网络盘上单条目录项也可能读失败（SMB 瞬时错误）。
                                    // 以前用 .flatten() 直接吞掉：文件既不计数也不进 skipped，
                                    // 表现就是「每次遍历的文件数都少几个，且查不出原因」。
                                    let entry = match entry {
                                        Ok(e) => e,
                                        Err(err) => {
                                            if trace {
                                                eprintln!(
                                                    "[trace] dir-entry UNREADABLE wid={wid} parent={rel_base} err={err}"
                                                );
                                            }
                                            local_skipped.push((
                                                rel_base.clone(),
                                                format!("目录项不可读: {err}"),
                                            ));
                                            continue;
                                        }
                                    };
                                    n_entries += 1;
                                    let name = entry.file_name();
                                    let child_rel = if rel_base.is_empty() {
                                        name.to_string_lossy().to_string()
                                    } else {
                                        format!("{rel_base}/{}", name.to_string_lossy())
                                    };
                                    let ft = match entry.file_type() {
                                        Ok(t) => t,
                                        Err(e) => {
                                            if trace {
                                                eprintln!(
                                                    "[trace] file_type UNREADABLE wid={wid} path={child_rel} err={e}"
                                                );
                                            }
                                            local_skipped
                                                .push((child_rel, format!("类型不可读: {e}")));
                                            continue;
                                        }
                                    };
                                    if ft.is_dir() {
                                        // 隐藏目录（.git / .mt-trash / .stfolder …）一律不进入：
                                        // 与旧 jwalk 默认一致，也避免把回收站/版本控制当音乐库
                                        if name.to_string_lossy().starts_with('.') {
                                            local_skipped.push((child_rel, "隐藏目录".into()));
                                            continue;
                                        }
                                        if rules.exclude_dirs.iter().any(|d| {
                                            child_rel
                                                .split('/')
                                                .any(|seg| seg.eq_ignore_ascii_case(d))
                                        }) {
                                            local_skipped.push((child_rel, "排除目录".into()));
                                            continue;
                                        }
                                        // 按相对路径排除：命中就整棵跳过
                                        if rules
                                            .exclude_paths
                                            .iter()
                                            .any(|p| path_excluded(&child_rel, p))
                                        {
                                            local_skipped.push((child_rel, "排除路径".into()));
                                            continue;
                                        }
                                        // 同一目录下「大小写不同」的名字要当心：Windows 端
                                        // 会把它们解析到同一个目录，走两遍就重复计数，第二个
                                        // 名字下的子路径还可能解析失败（报「目录不可读」）。
                                        // 先记下来，读完这个目录再统一去重。
                                        dir_names.push((
                                            name.to_string_lossy().to_lowercase(),
                                            entry.path(),
                                            child_rel,
                                        ));
                                        continue;
                                    }
                                    if !ft.is_file() {
                                        continue;
                                    }
                                    // 排除路径也能指到具体文件
                                    if rules
                                        .exclude_paths
                                        .iter()
                                        .any(|p| path_excluded(&child_rel, p))
                                    {
                                        local_skipped.push((child_rel, "排除路径".into()));
                                        continue;
                                    }
                                    local_seen += 1;
                                    if !rules
                                        .audio_exts
                                        .iter()
                                        .any(|e| child_rel.to_lowercase().ends_with(e))
                                    {
                                        local_skipped.push((child_rel, "非音频格式".into()));
                                        continue;
                                    }
                                    if rules.skip_cloud_placeholders
                                        && is_cloud_placeholder(&entry.path())
                                    {
                                        local_skipped.push((child_rel, "云占位文件".into()));
                                        continue;
                                    }
                                    // 大小/时间：默认**不取**（SMB 上每个文件一次网络往返）。
                                    // 需要判变时才取——由 rules.fetch_metadata 控制。
                                    let (size, mtime) = if rules.fetch_metadata {
                                        match entry.metadata() {
                                            Ok(meta) => {
                                                let mtime = meta
                                                    .modified()
                                                    .ok()
                                                    .and_then(|m| {
                                                        m.duration_since(std::time::UNIX_EPOCH).ok()
                                                    })
                                                    .map(|d| d.as_secs() as i64)
                                                    .unwrap_or(0);
                                                (meta.len(), mtime)
                                            }
                                            Err(e) => {
                                                local_skipped.push((
                                                    child_rel,
                                                    format!("元数据不可读: {e}"),
                                                ));
                                                continue;
                                            }
                                        }
                                    } else {
                                        (0, 0)
                                    };
                                    let key = normalize_key(&child_rel);
                                    local_files.push(Found {
                                        path: entry.path(),
                                        rel: child_rel,
                                        key,
                                        size,
                                        mtime,
                                    });
                                }
                            }
                        }

                        // 同一目录下名字只差大小写的**文件**：按小写 path_key 排序，
                        // 只有真的撞键（同一组 ≥2 个）才逐个打开文件句柄甄别——
                        // 绝大多数目录没有撞键，只多一次对 usize 的排序。
                        let mut order: Vec<usize> =
                            (files_start..local_files.len()).collect();
                        order.sort_by(|&a, &b| local_files[a].key.cmp(&local_files[b].key));
                        let mut drop_idx: std::collections::HashSet<usize> =
                            std::collections::HashSet::new();
                        let mut run_start = 0usize;
                        while run_start < order.len() {
                            let mut run_end = run_start + 1;
                            while run_end < order.len()
                                && local_files[order[run_end]].key
                                    == local_files[order[run_start]].key
                            {
                                run_end += 1;
                            }
                            if run_end - run_start >= 2 {
                                let idxs: Vec<usize> = order[run_start..run_end].to_vec();
                                resolve_case_sibling_files(
                                    &mut local_files,
                                    &idxs,
                                    &mut drop_idx,
                                    &mut local_skipped,
                                );
                            }
                            run_start = run_end;
                        }
                        if !drop_idx.is_empty() {
                            // 同一物理文件的别名：从本目录的候选里剔除（只按老索引删，
                            // 不影响其它目录已在 local_files 里的条目）
                            let mut i = 0usize;
                            local_files.retain(|_| {
                                let keep = !drop_idx.contains(&i);
                                i += 1;
                                keep
                            });
                        }

                        // 大小写去重：同一目录下名字仅大小写不同的，先按小写归组。
                        let deduped = dedupe_case_aliases(dir_names, |a, b| {
                            // same-file 走文件句柄（Windows: 卷序列号 + 文件索引），
                            // 名字只差大小写时也能认出「其实是同一个目录」。
                            same_file::is_same_file(a, b).unwrap_or(false)
                        });
                        let (kept, alias_skipped, aliases) =
                            (deduped.kept, deduped.skipped, deduped.aliases);
                        if trace && aliases > 0 {
                            eprintln!(
                                "[trace] dedup wid={wid} aliases={aliases} skipped={alias_skipped:?}"
                            );
                        }
                        children.extend(kept.into_iter().map(|(p, r)| (p, r, 0)));
                        local_skipped.extend(alias_skipped);

                        // 慢目录 / 超大目录告警：SMB 上这是吞吐塌陷的主因
                        if trace {
                            let ms = t_dir.elapsed().as_millis();
                            if ms > 300 || n_entries > 1000 {
                                eprintln!(
                                    "[dir] {ms:>6}ms {n_entries:>6}项 {}",
                                    dir.to_string_lossy()
                                );
                            }
                        }
                        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                        guard.case_aliases += aliases;
                        guard.stubborn.append(&mut local_stubborn);
                        guard.dirs.extend(children);
                        guard.dirs_done += 1;
                        guard.read_dir_ms += t_dir.elapsed().as_millis() as u64;
                        // 流式：攒够一批就先交出去，主线程立刻入库（用户能尽早看见数据）
                        if local_files.len() >= 64 {
                            guard.files.append(&mut local_files);
                            // 计数也要跟着交出去。否则整段遍历期间 guard.seen 恒为 0
                            // （只有线程退出时才 += local_seen），表现为
                            // 「已入库 6 万首，任务还停在 0/0」。
                            guard.seen += local_seen;
                            local_seen = 0;
                        }
                        cv.notify_all();
                    }

                    // 线程收尾：把局部结果并入共享
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if trace {
                        eprintln!(
                            "[trace] worker tail wid={wid} local_files={} local_seen={} local_skipped={}",
                            local_files.len(),
                            local_seen,
                            local_skipped.len()
                        );
                    }
                    guard.files.append(&mut local_files);
                    guard.skipped.append(&mut local_skipped);
                    guard.seen += local_seen;
                    // 尾批已经交出去了，这时才算「这个 worker 真的收尾」
                    guard.workers_done += 1;
                    cv.notify_all();
                })
                .expect("spawn scan worker");
        }

        // 主线程：定时回报进度，可取消
        let mut last_report = std::time::Instant::now();
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            // 把已发现但还没回调的文件交出去（每轮回调一次，最多 500 条）
            if !guard.files.is_empty() {
                let take = guard.files.len().min(500);
                let batch: Vec<Found> = guard.files.drain(..take).collect();
                drop(guard);
                let keep = on_batch(&batch);
                all.extend(batch);
                guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                if !keep {
                    guard.cancelled = true;
                    cv.notify_all();
                }
                continue;
            }
            // 退出必须等「所有 worker 都交完尾批」：
            // 只看 active==0 会在 worker 减完计数、还没 append 尾批的空窗里误判走人。
            if !guard.cancelled
                && guard.active == 0
                && guard.dirs.is_empty()
                && guard.workers_done >= threads
            {
                if trace_dirs {
                    eprintln!(
                        "[trace] main break workers_done={} threads={} seen={} pending_files={}",
                        guard.workers_done,
                        threads,
                        guard.seen,
                        guard.files.len()
                    );
                }
                break;
            }
            let (g, _timeout) = cv
                .wait_timeout(guard, std::time::Duration::from_millis(250))
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
            // 注意：不能只在"等待超时"时回报进度。遍历活跃时 worker 会不停
            // notify_all，主循环几乎永远不会超时 → 进度几乎从不回报
            // （真实 NAS 上表现为：已入库 6 万首，任务还停在 0/0）。
            // 这里改成每次循环都检查时间，最多 900ms 回报一次。
            if last_report.elapsed() >= std::time::Duration::from_millis(900) {
                last_report = std::time::Instant::now();
                let seen = guard.seen;
                drop(guard);
                let keep = on_walk(seen);
                guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                if !keep {
                    guard.cancelled = true;
                    cv.notify_all();
                }
            }
        }
        drop(guard);
    });

    // —— 收尾补扫 ——
    // 并发期间始终读不到的目录（SMB 会话/句柄压力），等所有 worker 停了再串行试一遍。
    // 此时没有并发压力，基本都能读到；补回来的文件和正常遍历一样走 on_batch。
    if retry_pass
        && !{
            let g = shared.lock().unwrap_or_else(|e| e.into_inner());
            g.stubborn.is_empty()
        }
    {
        let pending: Vec<(std::path::PathBuf, String)> = {
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut g.stubborn)
        };
        // 剪枝：如果某个待补扫目录的祖先也在名单里，它会被祖先那一次补扫覆盖，
        // 不必再单独走一遍（否则同一棵子树被反复遍历，实测把总耗时从 60s 拖到 145s）。
        let mut pending: Vec<(std::path::PathBuf, String)> = pending;
        pending.sort_by_key(|(p, _)| p.as_os_str().len());
        let mut pruned: Vec<(std::path::PathBuf, String)> = Vec::new();
        for (dir, rel) in pending {
            if pruned.iter().any(|(root, _)| dir.starts_with(root)) {
                continue;
            }
            pruned.push((dir, rel));
        }

        for (dir, _rel) in pruned {
            let mut sink = |batch: &[Found]| {
                all.extend_from_slice(batch);
                on_batch(batch)
            };
            let sub = walk_parallel_inner(&dir, rules, Some(1), &mut |_| true, &mut sink, false);
            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
            g.seen += sub.seen_files as usize;
            g.dirs_done += sub.dirs_done;
            g.read_dir_ms += sub.read_dir_ms;
            g.case_aliases += sub.case_aliases;
            g.skipped.extend(sub.skipped);
            g.retried_files += sub.seen_files;
            // 补扫后仍未收尾的（理论上只有自身读失败）记成真失败
            for (_, r) in &sub.stubborn {
                g.retried_failed += 1;
                g.skipped
                    .push((r.clone(), "目录不可读（收尾串行补扫仍失败）".into()));
            }
        }
    }

    let mut guard = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut files = all;
    // 主循环 break 与 worker 把本地结果并回共享之间有窗口：落在窗口里的文件没走过
    // on_batch，只会在最后的 files 里出现。这批要补交，否则它们在遍历阶段不入库，
    // 要等标签阶段逐条 INSERT——用户得等标签读完才看见首批曲目，进度回调也会看到 n-1 行。
    if !guard.files.is_empty() {
        let batch: Vec<Found> = std::mem::take(&mut guard.files);
        let keep = on_batch(batch.as_slice());
        files.extend(batch);
        if !keep {
            guard.cancelled = true;
        }
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    guard.skipped.sort_by(|a, b| a.0.cmp(&b.0));
    WalkResult {
        files,
        skipped: guard.skipped,
        seen_files: guard.seen as u64,
        case_aliases: guard.case_aliases,
        retried_files: guard.retried_files,
        retried_failed: guard.retried_failed,
        stubborn: guard.stubborn,
        cancelled: guard.cancelled,
        dirs_done: guard.dirs_done,
        read_dir_ms: guard.read_dir_ms,
    }
}

fn scan_inner(
    root: &Path,
    rules: &ScanRules,
    previous: &HashMap<String, (u64, i64)>,
    threads_override: Option<usize>,
    on_walk: &mut dyn FnMut(usize) -> bool,
    on_meta: &mut dyn FnMut(&[ScanEntry]) -> bool,
) -> (Vec<ScanEntry>, Vec<(String, String)>, ScanStats, bool) {
    // 先报一次，避免"开始扫描后很久没有任何心跳"
    if !on_walk(0) {
        return (Vec::new(), Vec::new(), ScanStats::default(), true);
    }

    // 有上一轮索引 = 需要判变 = 必须拿到 size/mtime（否则会误判成全变）
    let mut walk_rules = rules.clone();
    if !previous.is_empty() {
        walk_rules.fetch_metadata = true;
    }
    let rules = &walk_rules;

    // —— 阶段 1：并行遍历 ——
    let walk = walk_parallel(
        root,
        rules,
        threads_override,
        on_walk,
        &mut |batch: &[Found]| {
            // 元数据先交出去：调用方立刻入库，标签稍后补
            let metas: Vec<ScanEntry> = batch
                .iter()
                .map(|f| ScanEntry {
                    rel_path: f.rel.clone(),
                    path_key: f.key.clone(),
                    size: f.size,
                    mtime: f.mtime,
                    duration_sec: 0,
                    tags: None,
                    read_error: None,
                })
                .collect();
            on_meta(&metas)
        },
    );
    let (found, skipped, files_seen, cancelled) =
        (walk.files, walk.skipped, walk.seen_files, walk.cancelled);
    let (dirs_done, read_dir_ms) = (walk.dirs_done, walk.read_dir_ms);
    let case_aliases = walk.case_aliases;
    let mut stats = ScanStats {
        files: files_seen,
        skipped: skipped.len() as u64,
        dirs_processed: dirs_done,
        read_dir_ms,
        case_aliases,
        ..Default::default()
    };
    if cancelled {
        return (Vec::new(), skipped, stats, true);
    }

    // —— 阶段 2：判变（未变跳过读标签）——
    let mut slots: Vec<Option<ScanEntry>> = (0..found.len()).map(|_| None).collect();
    let mut todo: Vec<usize> = Vec::new();
    for (i, f) in found.iter().enumerate() {
        if unchanged_meta(previous.get(&f.key).copied(), f.size, f.mtime) {
            stats.unchanged += 1;
            slots[i] = Some(ScanEntry {
                rel_path: f.rel.clone(),
                path_key: f.key.clone(),
                size: f.size,
                mtime: f.mtime,
                duration_sec: 0,
                tags: None,
                read_error: None,
            });
        } else {
            stats.audio += 1;
            todo.push(i);
        }
    }

    // —— 阶段 3：并行读标签（可按规则跳过，交给后台补全）——
    if !rules.read_tags {
        for (k, i) in todo.iter().enumerate() {
            let f = &found[*i];
            slots[*i] = Some(ScanEntry {
                rel_path: f.rel.clone(),
                path_key: f.key.clone(),
                size: f.size,
                mtime: f.mtime,
                duration_sec: 0,
                tags: None,
                read_error: None,
            });
            let _ = k;
        }
        stats.tags_deferred = todo.len() as u64;
        todo.clear();
    }
    if !todo.is_empty() {
        let threads = scan_read_threads(threads_override);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut outcomes: Vec<Option<Outcome>> = (0..todo.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..threads.min(todo.len()) {
                let found = &found;
                let todo = &todo;
                let next = &next;
                let chunk = threads.max(1);
                handles.push(
                    std::thread::Builder::new()
                        .stack_size(64 * 1024 * 1024)
                        .spawn_scoped(scope, move || {
                            let mut local: Vec<(usize, Outcome)> =
                                Vec::with_capacity(todo.len() / chunk + 1);
                            loop {
                                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if k >= todo.len() {
                                    break;
                                }
                                local.push((k, read_one(&found[todo[k]].path)));
                            }
                            local
                        })
                        .expect("spawn scan worker"),
                );
            }
            for h in handles {
                for (k, out) in h.join().unwrap_or_default() {
                    outcomes[k] = Some(out);
                }
            }
        });

        for (k, i) in todo.iter().enumerate() {
            let f = &found[*i];
            let Some(outcome) = outcomes[k].take() else {
                continue;
            };
            let entry = match outcome {
                Outcome::Tags {
                    duration_sec,
                    tags,
                    size,
                    mtime,
                } => {
                    // 解析成功但标签全空（无 INFO 的 WAV、无 ID3 的 MP3 很常见）：
                    // 与 NoTag 同义，按文件名推断，同时保留读出来的时长。
                    // 推不出可用值时保持原来的「解析成功、无标签」，不改变下游 tag 行语义。
                    let (tags, read_error) = if *tags == TagSet::default() {
                        match inferred_fallback(&f.rel) {
                            Some(inf) => (Some(inf), Some(INFERRED_NOTE.to_string())),
                            None => (Some(*tags), None),
                        }
                    } else {
                        (Some(*tags), None)
                    };
                    ScanEntry {
                        rel_path: f.rel.clone(),
                        path_key: f.key.clone(),
                        size: if size > 0 { size } else { f.size },
                        mtime: if mtime > 0 { mtime } else { f.mtime },
                        duration_sec,
                        tags,
                        read_error,
                    }
                }
                Outcome::NoTag { size, mtime } => {
                    // 没有标签，但文件名/目录名里可能有信息（转存时标签被剥掉很常见）。
                    // 按路径推断填上，并把来源写进 read_error——界面上一眼能看出
                    // 这是「猜的」，刮削成功后会被真实值覆盖。
                    let (tags, read_error) = match inferred_fallback(&f.rel) {
                        Some(inf) => (Some(inf), Some(INFERRED_NOTE.to_string())),
                        None => (None, None),
                    };
                    ScanEntry {
                        rel_path: f.rel.clone(),
                        path_key: f.key.clone(),
                        size: if size > 0 { size } else { f.size },
                        mtime: if mtime > 0 { mtime } else { f.mtime },
                        duration_sec: 0,
                        tags,
                        read_error,
                    }
                }
                Outcome::Failed { error } => {
                    stats.read_failed += 1;
                    // 读失败也照样按路径推断：WMA 这类「lofty 不认识的格式」会走到
                    // 这里（报 No format could be determined），但文件名里有信息。
                    // 保留原始错误，并注明已推断，界面上两者都能看到。
                    let (tags, read_error) = match inferred_fallback(&f.rel) {
                        Some(inf) => (Some(inf), Some(format!("{error}（已按文件名推断）"))),
                        None => (None, Some(error)),
                    };
                    ScanEntry {
                        rel_path: f.rel.clone(),
                        path_key: f.key.clone(),
                        size: f.size,
                        mtime: f.mtime,
                        duration_sec: 0,
                        tags,
                        read_error,
                    }
                }
            };
            slots[*i] = Some(entry);
        }
    }

    let entries: Vec<ScanEntry> = slots.into_iter().flatten().collect();
    (entries, skipped, stats, false)
}

/// 并行 worker 的单文件处理：只读标签（size/mtime 已在遍历阶段拿到）。
/// 一次性读入整个文件（SMB 上顺序传输远快于多次小随机读）。
fn read_all(file: &mut std::fs::File, size: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::with_capacity(size as usize);
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_one(path: &Path) -> Outcome {
    // 自己打开：大小/修改时间从**同一个句柄**取，不用再 stat（SMB 上 stat 是网络往返）
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return Outcome::Failed {
                error: e.to_string(),
            };
        }
    };
    let (size, mtime) = match file.metadata() {
        Ok(meta) => (
            meta.len(),
            meta.modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        ),
        Err(_) => (0, 0),
    };
    // 一律先只读头尾（1 MB 头 + 256 KB 尾）：标签只在文件头或文件尾，
    // 成本是常数，跟文件多大无关。
    //
    // 以前的策略是「≤64 MB 就整读进内存」——对 10~40 MB 的 flac 来说，
    // 每首都要传几十 MB，网络盘上这是标签阶段的主要成本（实测 200 ms/首）。
    const MAX_INMEM: u64 = 64 * 1024 * 1024;
    let mut parsed: Result<(mt_tagger::ReadResult, u64, i64), mt_tagger::ReadError> =
        mt_tagger::read_head_tail_open(file).map(|r| (r, size, mtime));

    // 兜底：头尾没解析出来（极少见：标签存在文件中间），且文件不算太大时，
    // 退回整读——保证「以前能读出来的现在还能读出来」，只是慢一点。
    //
    // 两个必须有前提，否则整读就是纯浪费（网络盘上一次几十 MB）：
    // - 格式本身得**有解析器**（`.dsf`/`.tak` 以前也会走到这里，整读一遍还是读不出）；
    // - 失败类型得**可能靠整读解决**（`NoTag` 是「解析成功、确实没标签」，
    //   ASF/DSD/TTA 读的是定长头，整读同样变不出信息）。
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let worth_retry = matches!(
        &parsed,
        Err(e) if mt_tagger::should_retry_full_read(&ext, e)
    );
    if worth_retry && size <= MAX_INMEM {
        let retry = std::fs::File::open(path)
            .map_err(mt_tagger::ReadError::Io)
            .and_then(|mut f| read_all(&mut f, size).map_err(mt_tagger::ReadError::Io))
            .and_then(mt_tagger::read_bytes);
        if let Ok(r) = retry {
            parsed = Ok((r, size, mtime));
        }
    }
    match parsed {
        Ok((r, _, _)) => Outcome::Tags {
            duration_sec: r.duration_sec,
            tags: Box::new(r.tags),
            size,
            mtime,
        },
        // 没有标签不是错误（合法状态），只有真正读不了才记失败
        Err(mt_tagger::ReadError::NoTag) => Outcome::NoTag { size, mtime },
        Err(e) => Outcome::Failed {
            error: e.to_string(),
        },
    }
}

/// 并行遍历/读标签的线程数：SMB 上 4-8 最佳（实测收益 3.6x~11x 后趋于平台）。
///
/// 优先级：**调用方传入的覆盖值 > `MT_SCAN_READ_THREADS` > 按 CPU 数自动**。
/// 服务端从设置界面读到的值就是那个覆盖值（界面 > 环境变量 > 默认）。
fn scan_read_threads(override_threads: Option<usize>) -> usize {
    override_threads
        .filter(|n| *n > 0)
        .or_else(|| {
            std::env::var("MT_SCAN_READ_THREADS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n > 0)
        })
        .unwrap_or_else(|| {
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

    /// 测试夹具根目录：本 crate 的 `target/mt-scan-fixture`（测试进程 cwd 是 crate 根）。
    ///
    /// **#356 订正过这里的因果**：早期注释说「`scripts/ctest.ps1` 启动容器前会在
    /// 宿主侧整棵删掉 `target/tmp-test`，夹具住在那里就会被换掉」——这条链路不成立。
    /// 两层原因（#373 补上限定，别再把「脚本删过」当既成事实）：
    /// - 旧脚本那一行 `Remove-Item` 删的是**仓库根**的 `target/tmp-test`，而 cargo
    ///   把测试二进制的 cwd 设成**crate 根**，夹具落在 `crates/mt-scan/target/...`，
    ///   旧删除路径**够不到**；
    /// - 而且在仓内文档的入口 `powershell -File`（本机 Windows PowerShell 5.1）下，
    ///   旧 blob **无 BOM**，那行 UTF-8 中文注释被按宿主 ANSI 代码页（本机 936/GBK）
    ///   解码后把**下一行吞进注释**——实测 `Parser::ParseFile` 得 **0 个**
    ///   `Remove-Item` CommandAst（同一份字节加 BOM 才得 1 个）⇒ 那次删除**从未
    ///   执行**；即便按 UTF-8 解释（pwsh / 带 BOM）执行了，它也发生在 `docker run`
    ///   **之前**，不可能作用在「容器里正在遍历的那棵树」上。
    ///
    /// 现在的 `ctest.ps1`（#353 / PR #359）更是每次运行独占一个夹具根、结束时只删
    /// 掉自己那棵（`target/ctest-tmp/<pid>-<guid>`），从不删任何共享路径；该脚本
    /// 正文全是 ASCII，也没有上面那种「编码吞行」的问题。
    ///
    /// #352 的真实风险**不是**脚本删目录，而是：同一个 checkout 上**并发跑的两个
    /// 测试进程共用同一棵固定夹具树**——第二个进程开头的 `remove_dir_all` 会把第一个
    /// 正在遍历的树换掉。唯一性由 `fixture_dir` 里的进程标签提供，依赖事实见下。
    ///
    /// 顺带一提（维护偏好，**不是** #352 的成因）：夹具不放进任何脚本会整棵清理的
    /// 公共路径（如 `target/tmp-test`），免得将来清理脚本与夹具互相踩。
    fn fixture_root() -> std::path::PathBuf {
        std::env::current_dir()
            .expect("cwd")
            .join("target")
            .join("mt-scan-fixture")
    }

    /// 测试夹具目录：根目录 + 名字 + 进程标签。
    ///
    /// 以前所有夹具都用固定路径（`target/tmp-test/<name>`）。同一个仓库上并发跑
    /// 两个 `cargo test -p mt-scan` 进程时，第二个进程开头的 `remove_dir_all` +
    /// 重建会把第一个进程正在遍历的树整棵换掉：文件在遍历途中凭空消失，
    /// `parallel_walk_never_loses_the_tail_batch` 于是报「丢了尾批」（少 45 个 =
    /// 3 个目录 × 15 个），看着像并行遍历丢批，其实是夹具被换掉了（#352）。
    ///
    /// 带进程标签后两个进程各用各的树，断言仍然是「每轮必须 600 个文件」。
    ///
    /// 注意撞车的根因是**固定路径**，与它落在 `target/tmp-test` 还是
    /// `target/mt-scan-fixture` 无关（#356 订正过旧注释的错误因果）；所以每个用到
    /// 夹具的用例都必须经这里拿目录，别自己拼 `fixture_root().join(name)`。
    /// 跨进程唯一性由 `fixture_paths_are_unique_across_processes` 自动守着；
    /// 「纳秒段不是常量、逐进程变化、且不与 pid 段重合」由
    /// `fixture_tag_nanos_part_varies_per_process` 守着（#381 R381-03 口径：
    /// 这只是很窄的一条，**不等于**「纳秒段参与唯一性」的全部含义）。
    fn fixture_dir(name: &str) -> std::path::PathBuf {
        fixture_root().join(format!("{name}-{}", process_tag()))
    }

    /// 每进程一份的稳定标签：**pid + 进程内首次取用时的秒内纳秒相位**
    /// （`Duration::subsec_nanos()`——它是**秒内相位**、周期 1 秒，不是纳秒级
    /// 时间戳；见 #381 R381-02）。
    ///
    /// 只用 pid 不够：不同容器各有自己的 PID 命名空间，在同一个 checkout 上跑
    /// `cargo test -p mt-scan` 时两边都可能拿到同一个小 pid（实测同仓库上同时
    /// 出现过 `exclude-paths-16` 与 `walk-tail-16` 这类撞车）。叠加秒内纳秒相位后，
    /// 两个进程的标签在实践中不会相同；同一进程内多次取用恒定（`OnceLock`）。
    ///
    /// `process_tag()` 与 `raw_nanos()` 都从 `process_instant()` 的**同一份取值**派生
    /// （标签段由 `tag_from` 拼、对照值由 `nanos_of` 取）。守护断言必须拿它做对照：
    /// 否则「第二段到底是什么」只有标签自己说了算，把它换成 pid 副本
    /// `format!("{}-{}", pid, pid)` 时两个进程的标签仍然互异、断言照样全绿
    /// （#381 R381-01 的决定性变异）。
    ///
    /// 标签正文由纯函数 `tag_from(pid, instant)` 拼出（#392 R398-L1），`instant` 来自
    /// `process_instant()`——**每个进程只读一次时钟**，`raw_nanos()` 也从同一个
    /// 时刻取值，所以「第二段 == `raw_nanos()`」不再是两次读数的巧合，而是同一次取
    /// 样的必然结果。
    ///
    /// 形状由 `fixture_tag_is_pid_plus_nanos` 守（挡住「改回 pid-only」），
    /// 跨进程不同由 `fixture_paths_are_unique_across_processes` 守（真起子进程比对）；
    /// 「纳秒段不是常量、逐进程变化、且不与 pid 段重合」由
    /// `fixture_tag_nanos_part_varies_per_process` 守（#373 / #381：这是很窄的一条，
    /// **不等于**「纳秒段参与唯一性」的全部含义）；「pid + 时刻 ⇒ 标签」这张映射表
    /// 本身由 `tag_from_formats_pid_and_nanos_deterministically` 等三条用例确定性钉住。
    fn process_tag() -> &'static str {
        static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        TAG.get_or_init(|| tag_from(std::process::id(), process_instant()))
    }

    /// 纯映射：时刻 ⇒ 标签第二段的纳秒值（`Duration::subsec_nanos()`，秒内相位）。
    ///
    /// 这是标签格式里**唯一**的取值来源：`raw_nanos()` 缓存它、`tag_from()` 用它拼
    /// 标签，所以「缓存值」与「标签第二段」永远同源（#392 R398-L1，单一事实来源）。
    /// 纯函数、不看 `pid`、不读时钟：给定时刻的输出可以离线钉死（见
    /// `tag_from_formats_pid_and_nanos_deterministically`）。
    fn nanos_of(t: std::time::SystemTime) -> u32 {
        t.duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    }

    /// 纯格式化：`<pid>-<纳秒>`。
    ///
    /// 与重构前的 `format!("{}-{}", std::process::id(), raw_nanos())` 逐字节等价：
    /// `u32` 的 `Display` 不含前导零、不含 `-`，两段之间就是一个 `-`（#392 R398-L1
    /// 要求输出不变，因此这里不加填充、不加分隔符）。
    fn tag_from(pid: u32, t: std::time::SystemTime) -> String {
        format!("{pid}-{}", nanos_of(t))
    }

    /// 每进程只读一次的时钟快照（`OnceLock`，零额外系统调用）。
    ///
    /// 抽出来是为了让标签与 `raw_nanos()` 共用**同一次**读数：以前 `process_tag()` 与
    /// `raw_nanos()` 各自读一次时钟，两者相等只是「两次读数落在同一个纳秒相位」的
    /// 巧合（跨秒时会假红）；现在共用快照，相等是结构性的（#392 R398-L1）。
    fn process_instant() -> std::time::SystemTime {
        static AT: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();
        *AT.get_or_init(std::time::SystemTime::now)
    }

    /// 进程标签第二段那个纳秒值的**独立出口**：`nanos_of(process_instant())`
    /// （`Duration::subsec_nanos()`，秒内相位）。
    ///
    /// `process_tag()` 的第二段就是这个值；单独暴露出来，守护断言才有「原始值」可
    /// 对照（#381 R381-01：只比较两个进程的标签不同，被 pid 副本变异骗过）。
    /// 同一进程内恒定（`OnceLock`），所以标签与对照值永远是同一次取值。
    ///
    /// 口径（#392 R398-L1 订正，别再写「自指极限」那种过头的说法）：
    /// - **能**确定性钉住的：`nanos_of` 这张「时刻 ⇒ 纳秒段」的映射与 `tag_from` 的
    ///   拼接格式。三条用例拿 `UNIX_EPOCH + 固定偏移` 当输入，不碰时钟；把纳秒段换成
    ///   pid 派生值或常量、把映射换成毫秒分辨率、把输出补零（`{:06}`~`{:09}`），
    ///   这些变异本轮都实测报红（`tag_from_formats_pid_and_nanos_deterministically` /
    ///   `tag_from_second_instant_and_second_pid_are_data_points` /
    ///   `tag_from_does_not_zero_pad_the_nanos_segment`）。
    /// - **钉不住、也不该硬钉的**：本进程**缓存**的这个值是否等于「此刻再读一次时钟」
    ///   的结果——两者本来就该不同（缓存是首次取用时的读数），写断言只会得到一条
    ///   不确定的用例。所以跨进程用例仍只钉「标签第二段 == 各自缓存值 / 逐进程互异」。
    ///   当时整套用例全绿（此处不写死通过数，免得加一条用例就过时）；把映射换成
    ///   毫秒分辨率后它们仍全绿（实测），这正是上面三条确定性用例要补上的盲点。
    fn raw_nanos() -> u32 {
        static RAW: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *RAW.get_or_init(|| nanos_of(process_instant()))
    }

    fn temp_tree(name: &str) -> (std::path::PathBuf, std::fs::File) {
        let dir = fixture_dir(&format!("mt-scan-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("album").join("sub")).unwrap();
        std::fs::create_dir_all(dir.join(".mt-trash")).unwrap();
        let f = std::fs::File::create(dir.join("album").join("01 - x.flac")).unwrap();
        std::fs::write(dir.join("album").join("cover.jpg"), b"jpg").unwrap();
        std::fs::write(dir.join(".mt-trash").join("junk.mp3"), b"x").unwrap();
        (dir, f)
    }

    /// 每库排除目录以前只存不读：设置里排除了某个目录，扫描照扫不误。
    #[test]
    fn exclude_paths_skips_matching_subtree() {
        let dir = fixture_dir("exclude-paths");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("keep")).unwrap();
        std::fs::create_dir_all(dir.join("skip").join("deep")).unwrap();
        std::fs::write(dir.join("keep").join("a.flac"), b"x").unwrap();
        std::fs::write(dir.join("skip").join("b.flac"), b"x").unwrap();
        std::fs::write(dir.join("skip").join("deep").join("c.flac"), b"x").unwrap();

        let rules = ScanRules {
            exclude_paths: vec!["skip".into()],
            ..Default::default()
        };
        let (entries, _skipped, _stats) = scan(&dir, &rules, &HashMap::new());
        let rels: Vec<String> = entries.iter().map(|e| e.rel_path.clone()).collect();
        assert!(
            rels.iter().any(|r| r.contains("keep")),
            "未排除的目录应在结果里: {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.contains("skip")),
            "被排除的目录不该出现: {rels:?}"
        );

        // 规则也可以指向具体文件
        let rules2 = ScanRules {
            exclude_paths: vec!["keep/a.flac".into()],
            ..Default::default()
        };
        let (entries2, _s2, _st2) = scan(&dir, &rules2, &HashMap::new());
        let rels2: Vec<String> = entries2.iter().map(|e| e.rel_path.clone()).collect();
        assert!(
            !rels2.iter().any(|r| r.ends_with("a.flac")),
            "被排除的文件不该出现: {rels2:?}"
        );
        assert!(
            rels2.iter().any(|r| r.contains("skip")),
            "其它文件应在结果里: {rels2:?}"
        );
        // 夹具目录已按进程唯一（#352）：用完要自己清，否则每个进程都会漏一个
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_excluded_matches_on_segment_boundary() {
        assert!(path_excluded("合集/2020/x.flac", "合集/2020"));
        assert!(path_excluded("合集/2020", "合集/2020"));
        assert!(path_excluded("合集/2020/x.flac", "合集/2020/x.flac"));
        assert!(path_excluded("合集/2020/x.flac", "/合集/2020/"));
        assert!(path_excluded("合集/2020/x.flac", "合集\\2020"));
        // 段边界：不能把「合集/20」当成「合集/2020」
        assert!(!path_excluded("合集/2020/x.flac", "合集/20"));
        // 别的目录不受影响
        assert!(!path_excluded("其它/x.flac", "合集/2020"));
        // 空规则不排除任何东西
        assert!(!path_excluded("任意/x.flac", ""));
    }

    /// 遍历进度必须**如实计数**：交接给主线程的文件也要计入 seen。
    ///
    /// 曾经的 bug：worker 攒够 64 个就 append 到共享队列，但计数只在
    /// **线程退出时**才 `guard.seen += local_seen`，于是整段遍历期间
    /// seen 恒为 0（真实 NAS 上：已入库 6 万首，任务还停在 0/0）。
    ///
    /// 这里只断言**确定性**的不变量（「遍历中途就能看到非零进度」依赖时间，
    /// 由真实 NAS 的端到端测试覆盖，不放进单测以免偶发失败）：
    /// - 回调值单调不减；
    /// - 回调最大值不超过最终文件数（否则是重复计数）；
    /// - 最终统计等于实际文件数。
    #[test]
    fn walk_progress_counts_files_handed_over_midway() {
        let dir = fixture_dir("walk-progress");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 200 个文件，跨过 64 的流式阈值（会走 append 分支）
        for i in 0..200 {
            let sub = dir.join(format!("a{}", i % 8));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join(format!("f{i}.flac")), b"x").unwrap();
        }

        let prev = HashMap::new();
        let mut reports: Vec<usize> = Vec::new();
        let (_entries, _skipped, stats, cancelled) = scan_streaming(
            &dir,
            &ScanRules::default(),
            &prev,
            |_batch: &[ScanEntry]| true,
            |seen| {
                reports.push(seen);
                true
            },
        );

        assert!(!cancelled);
        assert_eq!(stats.files, 200, "统计应等于实际文件数");
        assert!(!reports.is_empty(), "至少要回报一次进度");
        for w in reports.windows(2) {
            assert!(w[0] <= w[1], "进度不应回退: {:?}", reports);
        }
        let max = *reports.iter().max().unwrap();
        assert!(max <= 200, "计数超过文件总数（重复计数）: {max} > 200");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn case_only_sibling_dirs_that_are_the_same_are_deduped() {
        // 真实案例：ECHOWAVE / Echowave 指向同一个目录
        let names = vec![
            (
                "echowave".to_string(),
                std::path::PathBuf::from("/music/ECHOWAVE"),
                "ECHOWAVE".to_string(),
            ),
            (
                "echowave".to_string(),
                std::path::PathBuf::from("/music/Echowave"),
                "Echowave".to_string(),
            ),
            (
                "kite9".to_string(),
                std::path::PathBuf::from("/music/KITE9"),
                "KITE9".to_string(),
            ),
        ];
        // 两个 Echowave 变体是同一个目录
        let same = |a: &Path, b: &Path| {
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        };
        let r = dedupe_case_aliases(names, same);
        let (kept, skipped, aliases) = (r.kept, r.skipped, r.aliases);
        assert_eq!(kept.len(), 2, "只应保留 ECHOWAVE 和 KITE9: {kept:?}");
        assert_eq!(aliases, 1);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].1.contains("大小写重复目录"), "{:?}", skipped[0]);
    }

    #[test]
    fn case_only_sibling_dirs_that_are_distinct_are_both_kept() {
        // 大小写敏感的服务端：真的是两个目录，都得走
        let names = vec![
            (
                "echowave".to_string(),
                std::path::PathBuf::from("/music/ECHOWAVE"),
                "ECHOWAVE".to_string(),
            ),
            (
                "echowave".to_string(),
                std::path::PathBuf::from("/music/Echowave"),
                "Echowave".to_string(),
            ),
        ];
        let same = |a: &Path, b: &Path| a == b;
        let r = dedupe_case_aliases(names, same);
        let (kept, skipped, aliases) = (r.kept, r.skipped, r.aliases);
        assert_eq!(kept.len(), 2, "不同目录都要保留");
        assert_eq!(aliases, 0);
        assert!(skipped.is_empty());
    }

    /// 大小写敏感文件系统上的夹具根（只在 Linux 可用）：用系统临时目录，
    /// 不用仓库内 `target/tmp-test`——WSL 下仓库挂在 drvfs（Windows 盘）上，
    /// 仍是大小写不敏感的，造不出同名仅大小写不同的两个文件；而容器与 WSL 的
    /// `/tmp` 都是大小写敏感的本机 fs。
    #[cfg(target_os = "linux")]
    fn case_sensitive_fixture_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mt-scan-{name}-{}", process_tag()))
    }

    /// 同一目录下名字只差大小写、但确是两份不同文件（大小写敏感的 NAS）：
    /// 两首都必须入库、`path_key` 必须互不相同。
    ///
    /// 真实案例（2027-01-02 真实 NAS 只读核对）：同一目录下只差大小写的
    /// `Song.flac` 与 `song.flac` 大小/内容都不同；修复前两者的小写 path_key
    /// 相同，被 `UNIQUE(library_id, path_key)` 顶掉一份，索引缺口里同目录的
    /// 同名文件对就是这样没入库的。
    ///
    /// 只在大小写敏感文件系统上能造出这种夹具（容器测试环境是 Linux）。
    #[cfg(target_os = "linux")]
    #[test]
    fn case_only_sibling_files_that_are_distinct_are_both_kept_with_distinct_keys() {
        let dir = case_sensitive_fixture_dir("case-file-distinct");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("Song.flac"), b"A").unwrap();
        std::fs::write(dir.join("song.flac"), b"B").unwrap();
        std::fs::write(dir.join("sub").join("Track.flac"), b"C").unwrap();
        std::fs::write(dir.join("sub").join("track.flac"), b"D").unwrap();

        let rules = ScanRules {
            read_tags: false,
            ..Default::default()
        };
        let (entries, skipped, stats) = scan(&dir, &rules, &HashMap::new());

        let mut rels: Vec<String> = entries.iter().map(|e| e.rel_path.clone()).collect();
        rels.sort();
        assert_eq!(
            rels,
            vec!["Song.flac", "song.flac", "sub/Track.flac", "sub/track.flac"],
            "两份不同文件都要在结果里: {rels:?}"
        );
        assert!(skipped.is_empty(), "不同文件不该进 skipped: {skipped:?}");
        assert_eq!(stats.case_aliases, 0);

        // 小写键相同的一组里：字典序最大的保留原小写键（与历史已入库行一致），
        // 其余换用保留大小写的键——否则 path_key 撞键会丢一份
        let key_of = |rel: &str| -> String {
            entries
                .iter()
                .find(|e| e.rel_path == rel)
                .unwrap_or_else(|| panic!("缺条目 {rel}"))
                .path_key
                .clone()
        };
        assert_eq!(key_of("song.flac"), "song.flac");
        assert_eq!(key_of("Song.flac"), "Song.flac");
        assert_eq!(key_of("sub/track.flac"), "sub/track.flac");
        assert_eq!(key_of("sub/Track.flac"), "sub/Track.flac");
        let mut keys: Vec<String> = entries.iter().map(|e| e.path_key.clone()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 4, "path_key 必须互不相同: {keys:?}");

        // 重扫幂等：键由名字确定，不依赖目录枚举顺序
        let (entries2, _, _) = scan(&dir, &rules, &HashMap::new());
        let mut pairs: Vec<(String, String)> = entries
            .iter()
            .map(|e| (e.rel_path.clone(), e.path_key.clone()))
            .collect();
        let mut pairs2: Vec<(String, String)> = entries2
            .iter()
            .map(|e| (e.rel_path.clone(), e.path_key.clone()))
            .collect();
        pairs.sort();
        pairs2.sort();
        assert_eq!(pairs, pairs2, "重扫时 path_key 必须稳定");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同一目录下名字只差大小写、实际是同一物理文件（硬链接/别名）：
    /// 只留一份，另一份进 skipped，`case_aliases`（目录计数）不受影响。
    ///
    /// 同文件判定必须用读权限句柄的文件标识——`same_file::is_same_file` 在
    /// SMB 上会被大小写不敏感地解析到同一份，区分不了真文件。
    #[cfg(target_os = "linux")]
    #[test]
    fn case_only_sibling_files_that_are_the_same_are_deduped() {
        let dir = case_sensitive_fixture_dir("case-file-alias");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Song.flac"), b"A").unwrap();
        std::fs::hard_link(dir.join("Song.flac"), dir.join("song.flac")).unwrap();

        let rules = ScanRules {
            read_tags: false,
            ..Default::default()
        };
        let (entries, skipped, stats) = scan(&dir, &rules, &HashMap::new());
        assert_eq!(entries.len(), 1, "同一物理文件只留一份: {entries:?}");
        assert_eq!(entries[0].rel_path, "Song.flac", "保留字典序最小的一份");
        assert_eq!(skipped.len(), 1, "被跳过的别名要能被看见: {skipped:?}");
        assert_eq!(skipped[0].0, "song.flac");
        assert!(
            skipped[0].1.contains("大小写重复文件"),
            "跳过原因应说明是同一份文件: {:?}",
            skipped[0]
        );
        assert_eq!(stats.case_aliases, 0, "目录别名计数不应被文件别名污染");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #352 守护（一）：进程标签必须是 `<pid>-<纳秒>` 两段，不能退回 pid-only。
    ///
    /// 只用 pid 不够：容器各有自己的 PID 命名空间，同一个 checkout 上并发跑的两个
    /// 容器都可能拿到同一个小 pid（实测见过 `exclude-paths-16` 与 `walk-tail-16`），
    /// 于是两个进程共用一棵夹具树、互相 `remove_dir_all`（#352）。
    ///
    /// 断言解析标签结构，而不是 `tag.contains(&pid.to_string())`——后者由
    /// `format!("{}-{nanos}", std::process::id())` 直接保证、永远为真。#356 之前
    /// 「`tag.matches('-').count() == 1`」也是同类的结构恒真式（`u32` 的 `Display`
    /// 不含 `-`）；这里换成「切出两段并各自解析」，pid-only 变异会让 `rsplit_once`
    /// 返回 `None` 而真红。
    #[test]
    fn fixture_tag_is_pid_plus_nanos() {
        let tag = process_tag();
        let (pid_part, nanos_part) = split_process_tag(tag);
        assert_eq!(
            pid_part.parse::<u32>().ok(),
            Some(std::process::id()),
            "标签首段必须是本进程的 pid: {tag}"
        );
        // 纳秒段只要求是「一个合法的非负整数」：现在写的是 `subsec_nanos()`（u32，
        // < 1e9），但 #352 的 Low 指出把来源换成更宽的 u64/u128 全时间戳也是合理修法，
        // 那时 `parse::<u32>()` 会把合法标签判成非法（假红）。放宽到 u128 后 u32/u64/
        // u128 的取值都合法，而「形状不对」（空串、非数字、带负号）照样真红。
        assert!(
            nanos_part.parse::<u128>().is_ok(),
            "标签次段必须是纳秒数（u32/u64/u128 都接受），否则独立 PID 命名空间里的小 pid 会撞车: {tag}"
        );
        // 第二段必须**就是** `raw_nanos()` 那个值（#381 R381-01）：只断言「两个进程的
        // 标签不同」时，把第二段换成 pid 副本 `format!("{}-{}", pid, pid)` 仍全绿
        // （两个进程的 pid 必不同）。
        // #392 R398-L1 边界：本行钉住的是「第二段 == `raw_nanos()`」，**不是**「这个
        // 值来自时钟」——两者同源，改 `nanos_of` 的映射时本行仍绿。映射与格式已由
        // `tag_from_formats_pid_and_nanos_deterministically` 等确定性用例单独钉住，
        // 不必再让这条跨进程用例兼任（详见 `raw_nanos()` 注释）。
        assert_nanos_segment_is_raw(tag, &raw_nanos().to_string(), "本进程");
        // 同一进程内必须恒定（`OnceLock`）：否则同一个用例里两次取 `fixture_dir`
        // 会落到两棵不同的树，用例自己把自己拆掉。去掉 `OnceLock` 时这条会红。
        assert_eq!(process_tag(), tag, "同一进程内进程标签必须稳定: {tag}");
    }

    /// #392 R398-L1：标签格式的**确定性**守护——固定 pid + 固定时刻，不碰时钟。
    ///
    /// 为什么需要它：其余守护都在「本进程缓存值 / 子进程自报值」之间比对，而两边同出
    /// `raw_nanos()`；把映射换成毫秒分辨率（或任何仍逐进程变化的换算法）时两边一起
    /// 变，整套用例仍全绿。`tag_from` 是纯函数，可以直接钉死输出。
    ///
    /// 时刻取 `UNIX_EPOCH + 987_654_300ns`：Windows 的 `SystemTime` 是 100ns 粒度，
    /// 这个值正好是 `9_876_543 × 100ns`（对齐），`duration_since` 读回来逐位相等；
    /// 不对齐的话 Windows 会截断到 100ns，断言就成了平台相关的假红。
    ///
    /// 边界（评审 F1）：这里的期望值恰好 9 位数，`{:09}` 补零也无从分辨，所以「无填充」
    /// 这句话由 `tag_from_does_not_zero_pad_the_nanos_segment` 用 5/6 位数单独钉住。
    #[test]
    fn tag_from_formats_pid_and_nanos_deterministically() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(987_654_300);
        assert_eq!(
            tag_from(7, t),
            "7-987654300",
            "标签格式必须是 `<pid>-<纳秒>`（无填充、无多余分隔符），且纳秒段就是时刻的秒内相位"
        );
        // 同一条映射的直接出口：两段必须分别来自入参，不能互换 / 不能整段用 pid。
        assert_eq!(
            nanos_of(t),
            987_654_300,
            "nanos_of 必须是时刻的秒内纳秒相位"
        );
        assert_eq!(tag_from(0, t), "0-987654300", "pid 段直接取入参，不做偏移");
    }

    /// #392 R398-L1 / 评审 F2：给映射补第二个**时刻**与第二个 **pid** 数据点。
    ///
    /// 这里只放测试 1 没有的两个字面量：同一 pid 的第二个时刻（`t1`）与同一时刻的
    /// 另一个 pid（`8`）。不再写 `assert_ne!`——三条性质由**两个用例的精确字面量合起来**
    /// 直接蕴含：「纳秒段不等于 pid」「换 pid 标签会变」由测试 1 的 `7-987654300` /
    /// `0-987654300` 蕴含；「不同时刻标签不同」由本用例的 `7-987654400` 与测试 1 的
    /// `7-987654300` 两个字面量蕴含（单看测试 1 只有一个时刻，蕴含不了）。再断一次
    /// 只是看起来在独立承重。数据点本身是确定性事实，不碰时钟。
    #[test]
    fn tag_from_second_instant_and_second_pid_are_data_points() {
        // 同样是 100ns 对齐：9_876_544 × 100ns。
        let t1 = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(987_654_400);
        assert_eq!(
            tag_from(7, t1),
            "7-987654400",
            "同一 pid 的第二个时刻：第二段随时刻变（纳秒段与 pid 无关）"
        );
        let t0 = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(987_654_300);
        assert_eq!(
            tag_from(8, t0),
            "8-987654300",
            "同一时刻的第二个 pid：首段随 pid 变（pid 段参与拼接）"
        );
    }

    /// #392 R398-L1 / 评审 F1：短纳秒段**不得补零**（`{:09}` / `{:07}` / `{:06}` 变异必红）。
    ///
    /// 上面两条用例的期望值都恰好 9 位数，`format!("{pid}-{:09}", nanos_of(t))` 那种
    /// 补零实现在那里全绿，所以「无填充」这句话必须由位数不足的输入来背书：
    /// `123_400ns`（= 1_234 × 100ns，100ns 对齐，6 位）与 `12_300ns`（= 123 × 100ns，
    /// 5 位）分别把宽度 7/9 与宽度 6 的补零打死。
    #[test]
    fn tag_from_does_not_zero_pad_the_nanos_segment() {
        let six = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(123_400);
        assert_eq!(
            tag_from(7, six),
            "7-123400",
            "6 位纳秒段按 u32 的 Display 原样输出：{{:07}}/{{:09}} 补零会得到 0123400 / 000123400"
        );
        let five = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(12_300);
        assert_eq!(
            tag_from(7, five),
            "7-12300",
            "5 位纳秒段同样不补零：{{:06}} 会得到 012300"
        );
    }

    /// 把进程标签按**最后一个** `-` 切成 `<pid>-<纳秒>` 两段。
    ///
    /// 标签不是两段时直接 panic：形状不对本来就该当场红（`fixture_tag_is_pid_plus_nanos`
    /// 用同一条规则挡「退回 pid-only」）。
    fn split_process_tag(tag: &str) -> (&str, &str) {
        tag.rsplit_once('-')
            .unwrap_or_else(|| panic!("进程标签必须是 `<pid>-<纳秒>` 两段: {tag}"))
    }

    /// 进程标签的**纳秒段**（第二段）。
    ///
    /// 写成独立函数而不是闭包：闭包没法表达「返回值借自入参」这个生命周期
    /// （`let f = |t: &str| -> &str { ... }` 编译不过）。
    fn nanos_part_of(tag: &str) -> &str {
        split_process_tag(tag).1
    }

    /// 断言标签的第二段**就是**那个原始纳秒值，且不与 pid 段重合（#381 R381-01）。
    ///
    /// 为什么需要「独立对照」：只比较两个进程的标签不同是**空洞**的——把第二段换成
    /// pid 副本（`format!("{}-{}", pid, pid)`）后两个进程的标签仍然不同（pid 必不同），
    /// 整套用例照样全绿，而跨 PID 命名空间同 pid 的两个容器会拿到逐字相同的标签与
    /// 夹具目录（#352 原样复发）。所以这里拿 `raw_nanos()` / 子进程自报的原始值当对照。
    ///
    /// 两条断言分别堵：
    /// - `assert_eq!`：pid 副本（第二段 = pid）、取错段（`nanos_part_of` 返回 `.0`）、
    ///   返回整个标签（解析失败 ⇒ `None`）；
    /// - `assert_ne!`：第二段与 pid 段重合（形状退化）。极端情况下原始纳秒值恰好等于
    ///   pid 值也会命中这条（容器内 pid 很小，概率 ≈ pid/1e9，属已知残余）。
    ///
    /// 能力边界（#392 R398-L1）：`raw` 与标签第二段同出 `raw_nanos()`，所以本函数
    /// **只**证明「第二段就是拼接时用的那个值」，**不**证明取值映射本身正确——把
    /// `nanos_of` 换成与时刻无关的值时两边一起变，这里照样绿。别把它当「映射正确」
    /// 的证据：映射由不碰时钟的 `tag_from(...)` 用例确定性钉住；本函数负责的是
    /// 「标签确实用了映射的输出」这半边。
    fn assert_nanos_segment_is_raw(tag: &str, raw: &str, what: &str) {
        let (pid_part, _) = split_process_tag(tag);
        let nanos_part = nanos_part_of(tag);
        let raw_value = raw
            .parse::<u128>()
            .unwrap_or_else(|e| panic!("{what}: 原始纳秒值不是整数: raw={raw} ({e})"));
        assert_eq!(
            nanos_part.parse::<u128>().ok(),
            Some(raw_value),
            "{what}: 标签第二段必须就是那个纳秒值（不是 pid 副本 / 不是取错段 / 不是整个标签）: tag={tag} raw={raw}"
        );
        assert_ne!(
            nanos_part, pid_part,
            "{what}: 标签第二段不得与 pid 段相同（否则纳秒段形同虚设）: tag={tag}"
        );
    }

    /// 两次时钟读数之间至少隔开这么久（毫秒）。
    ///
    /// 这里等的是**粗粒度时钟**：纳秒段取自 `Duration::subsec_nanos()`，它是**秒内
    /// 相位**（周期 1 秒），不是纳秒时间戳。20ms 大于常见粒度（Windows 旧式定时器
    /// 15.6ms），两次读数就不容易落在同一格里。
    ///
    /// **这段等待不保证「读数必不相等」**（#381 R381-02 的订正）：相位相同不只发生在
    /// 「同一格」——两次读数相差**整数秒**时相位也相同（`subsec(t0+1s) == subsec(t0)`），
    /// 那时跨进程的 `assert_ne!(纳秒段)` 会假红。要撞上得让两次读数的亚秒部分完全一致，
    /// 概率是「时钟分辨率 / 1 秒」（1e-9~1e-6 量级/次），属已知残余、不阻断；真要根治
    /// 得把第二段换成全时间戳（`as_nanos()`），那会改标签格式，另行决策。
    const CLOCK_GRAIN_MS: u64 = 20;

    /// 等时钟跨过至少一个粒度（见 `CLOCK_GRAIN_MS`）。
    fn wait_one_clock_grain() {
        std::thread::sleep(std::time::Duration::from_millis(CLOCK_GRAIN_MS));
    }

    /// 子进程探针回传的三样：标签、标签里纳秒段的**原始值**、夹具目录。
    ///
    /// 原始值由子进程自己打印（不是父进程猜），这样「第二段 == 原始值」的断言在
    /// 另一个进程里也成立（#381 R381-01）。
    #[derive(Debug)]
    struct Probe {
        tag: String,
        raw_nanos: String,
        dir: String,
    }

    /// 起一个子进程跑探针用例，取回它打印的 `Probe`。
    ///
    /// 探针用例 `fixture_probe_reports_own_fixture_path` 自身**没有断言**（正常跑整套
    /// 测试时它立即返回），它存在的意义就是被这里以子进程身份拉起来，观察「另一个
    /// 进程」看到的标签、原始纳秒值与夹具路径。
    fn probe_in_child_process() -> Probe {
        let exe = std::env::current_exe().expect("current_exe");
        let out = std::process::Command::new(&exe)
            .args([
                "--test-threads=1",
                "--nocapture",
                "fixture_probe_reports_own_fixture_path",
            ])
            .env("MT_FIXTURE_PROBE", "1")
            .output()
            .expect("起子进程跑探针");
        assert!(
            out.status.success(),
            "子进程探针失败: {}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        // libtest 的 `--nocapture` 会把第一行输出拼在 `test <name> ... ` 后面，
        // 所以按键名 `find` 而不是只从行首 `strip_prefix`。
        let field = |key: &str| -> String {
            stdout
                .lines()
                .find_map(|l| l.find(key).map(|i| l[i + key.len()..].trim()))
                .unwrap_or_else(|| panic!("子进程没打印 {key}:\n{stdout}"))
                .to_string()
        };
        Probe {
            tag: field("MT_FIXTURE_PROBE_TAG="),
            raw_nanos: field("MT_FIXTURE_PROBE_RAW_NANOS="),
            dir: field("MT_FIXTURE_PROBE_DIR="),
        }
    }

    /// 探针用例：**只**被 `fixture_paths_are_unique_across_processes` 与
    /// `fixture_tag_nanos_part_varies_per_process` 以子进程身份重新拉起，用来观察
    /// 「另一个进程」看到的标签、原始纳秒值与夹具路径。
    ///
    /// 正常跑整套测试时没有 `MT_FIXTURE_PROBE`，立即返回、不做任何断言——它不是
    /// 独立的行为断言，跨进程唯一性由下面那两条用例负责。
    ///
    /// 口径提醒（#373 Low）：它会被 libtest 计入「`N passed`」的**用例数**，但
    /// **一条断言都没有**，写 PR body / 报告时不能把它算成「守护断言」。
    #[test]
    fn fixture_probe_reports_own_fixture_path() {
        if std::env::var("MT_FIXTURE_PROBE").is_err() {
            return;
        }
        let dir = fixture_dir("walk-tail");
        println!("MT_FIXTURE_PROBE_TAG={}", process_tag());
        // 原始纳秒值（标签第二段就是它）：父进程拿它做对照（#381 R381-01）。
        println!("MT_FIXTURE_PROBE_RAW_NANOS={}", raw_nanos());
        println!("MT_FIXTURE_PROBE_DIR={}", dir.display());
    }

    /// #352 守护（二）：两个**独立进程**拿到的夹具目录必须不同（跨进程唯一性）。
    ///
    /// 这是「跨进程唯一性还在」主要的自动化证据：`process_tag()` 变成常量、或
    /// `fixture_dir` 不再拼标签（退回固定目录），子进程打印的路径就会与本进程相同，
    /// 立刻红。标签自身的形状由 `fixture_tag_is_pid_plus_nanos` 守。
    ///
    /// **#373 补强（原来这条只证明了一半）**：光断言「两个标签互异」是不够的——
    /// 两个子进程共享**同一个 PID 命名空间**，OS 分配的 pid 就足以让它们互异，所以
    /// 「标签互异」实际只证明了「路径里含某个逐进程变化的量」，**没有**证明纳秒段
    /// 参与唯一性。把 `process_tag()` 的纳秒段改成常量 `0`（= 重建 #352「不同容器
    /// 拿到同一个小 pid」）时，原来的断言照样成立，整套用例照样全绿。因此这里把
    /// 两个标签按 `-` 切成两段，**第二段（纳秒）也必须互异**。
    ///
    /// **#381 补强（#373 的断言仍可被「pid 副本」骗过）**：第二段的**值**必须由独立
    /// 对照（子进程自报的 `raw_nanos()`）钉住、且不得与 pid 段重合，否则
    /// `format!("{}-{}", pid, pid)` 这种变异仍全绿（两个进程 pid 必不同）。
    ///
    /// 限制（必须写清楚，别过度表述）：子进程同 PID 命名空间 ⇒ 本用例**不能**直接
    /// 模拟「跨容器同 pid」。它锁的是「标签/路径逐进程变化」，外加「纳秒段不是常量、
    /// 逐进程变化、且不与 pid 段重合」（#381 R381-03 订正口径）；**不等于**锁住了
    /// 「纳秒段参与唯一性」的全部含义。
    ///
    /// 代价：每条用例多起两次测试二进制（`--nocapture` 让探针的 `println!` 出到
    /// stdout）。
    #[test]
    fn fixture_paths_are_unique_across_processes() {
        let mine_tag = process_tag().to_string();
        let mine_dir = fixture_dir("walk-tail").display().to_string();

        let first = probe_in_child_process();
        // 两个子进程的纳秒段要可比，先让时钟跨过一个粒度（`CLOCK_GRAIN_MS`）。
        wait_one_clock_grain();
        let probes = [first, probe_in_child_process()];

        assert_ne!(
            probes[0].tag, probes[1].tag,
            "两个进程拿到了同一个标签，会共用夹具树互相删: {probes:?}"
        );
        assert_ne!(
            probes[0].dir, probes[1].dir,
            "两个进程拿到了同一个夹具目录（没按进程唯一化）: {probes:?}"
        );
        for p in &probes {
            assert_ne!(p.tag, mine_tag, "子进程标签与本进程相同: {}", p.tag);
            assert_ne!(
                p.dir, mine_dir,
                "子进程夹具目录与本进程相同（夹具没按进程唯一化）: {}",
                p.dir
            );
            // 目录名必须带**整个**标签（末段就是纳秒）：否则 `fixture_dir` 退化成只用
            // pid 拼路径时，路径里根本没有纳秒，下面的「纳秒段互异」也就无从谈起
            // （pid 在同一 PID 命名空间里本来就不同，那种退化不会被上面几条抓到）。
            assert!(
                p.dir.ends_with(p.tag.as_str()),
                "夹具目录名必须以完整标签结尾（末段就是纳秒）: dir={} tag={}",
                p.dir,
                p.tag
            );
            // 子进程自报的原始纳秒值必须就是它标签的第二段（#381 R381-01）。
            assert_nanos_segment_is_raw(&p.tag, &p.raw_nanos, "子进程");
        }

        // #373：纳秒段必须**逐进程不同**。恒为常量（0）⇒ 两个子进程的纳秒段相同
        // ⇒ 这里真红（这正是「跨 PID 命名空间同 pid」时唯一能区分两个进程的东西）。
        assert_ne!(
            nanos_part_of(&probes[0].tag),
            nanos_part_of(&probes[1].tag),
            "两个子进程的纳秒段相同：纳秒段没有逐进程变化（跨 PID 命名空间同 pid 时会撞车）: {probes:?}"
        );
    }

    /// #373 / #381 守护（三）：纳秒段**不是常量、逐进程变化、且不与 pid 段重合**。
    ///
    /// 视角选择（#381 R381-03 订正）：用「父进程 vs 拉起的子进程」只是因为它是
    /// **最容易起的两进程形态**（一次 `Command::new`），**不是** #352 的真实场景——
    /// 父子同 PID 命名空间，pid 必不同；#352 的真实场景（独立 PID 命名空间里两个
    /// 容器拿到同一个小 pid）无法在本测试内模拟，本用例不宣称覆盖它。
    ///
    /// 断言三件事：
    /// 1. 本进程标签的第二段就是 `raw_nanos()`（独立对照，不靠标签自己）；
    /// 2. 子进程标签的第二段就是子进程自报的原始纳秒值；
    /// 3. 父子两边的纳秒段互异（逐进程变化）。
    ///
    /// 变异对应：#381 R381-01 的「第二段=pid 副本」/「`nanos_part_of` 取 `.0`」/
    /// 「返回整个标签」⇒ 第 1、2 条红；#373 的「纳秒段恒 0」⇒ 第 3 条红。
    ///
    /// 代价：多起一次测试二进制（`--nocapture` 让探针的 `println!` 出到 stdout）。
    #[test]
    fn fixture_tag_nanos_part_varies_per_process() {
        let mine_tag = process_tag().to_string();
        // 本进程自己的标签：第二段必须就是原始纳秒值、且不与 pid 段重合。
        // 这条不依赖子进程，pid 副本 / 取错段 / 整个标签三种变异在这里就红。
        assert_nanos_segment_is_raw(&mine_tag, &raw_nanos().to_string(), "本进程");

        // 父子两次读数之间先让时钟跨过一个粒度（`CLOCK_GRAIN_MS`），粗粒度时钟下
        // 才不会读到同一个相位。
        wait_one_clock_grain();
        let child = probe_in_child_process();
        assert_nanos_segment_is_raw(&child.tag, &child.raw_nanos, "子进程");

        assert_ne!(
            nanos_part_of(&mine_tag),
            nanos_part_of(&child.tag),
            "本进程与子进程的纳秒段相同：纳秒段没有逐进程变化（跨 PID 命名空间同 pid 时会撞车）: mine={} child={}",
            mine_tag,
            child.tag
        );
    }

    /// 回归：并行遍历曾在 worker 交出尾批之前就退出，导致每线程最多 63 个文件丢失。
    ///
    /// 真实 NAS 上表现得很隐蔽——同一个库连续跑三次，文件数是
    /// 114756 / 114848 / 114956（独立枚举恒为 114956）。丢的是「不到 64 个、
    /// 还没触发流式 flush」的那一小撮，播放器里就是几个专辑永远扫不到。
    ///
    /// 断言不放宽：**每一轮都必须是 600 个文件**。
    /// 2026-12-01 的间歇失败（少 45 = 3 目录 × 15）不是并行遍历丢批，而是
    /// 同一个仓库上并发跑的另一个 `cargo test` 进程把本用例的夹具树换掉了
    /// （夹具路径固定 → 两个进程互相 `remove_dir_all`）。夹具路径改为按进程
    /// 唯一后该失败消失，断言本身一个字没改。详见 #352。
    #[test]
    fn parallel_walk_never_loses_the_tail_batch() {
        let dir = fixture_dir("walk-tail");
        let _ = std::fs::remove_dir_all(&dir);
        // 40 个目录 × 15 个文件 = 600：每个目录的产出都凑不满 64，尾批只能等线程收尾时交
        for d in 0..40 {
            let sub = dir.join(format!("d{d:02}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..15 {
                std::fs::write(sub.join(format!("{f:02}.flac")), b"x").unwrap();
            }
        }

        let mut counts: Vec<(u64, usize)> = Vec::new();
        for _ in 0..25 {
            let prev = HashMap::new();
            let (entries, _skipped, stats, cancelled) = scan_streaming(
                &dir,
                &ScanRules::default(),
                &prev,
                |_b: &[ScanEntry]| true,
                |_s| true,
            );
            assert!(!cancelled);
            counts.push((stats.files, entries.len()));
        }

        let bad: Vec<_> = counts
            .iter()
            .filter(|(stat, got)| *stat != 600 || *got != 600)
            .collect();
        assert!(
            bad.is_empty(),
            "每次遍历都必须是 600 个文件（丢了尾批）：{counts:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn untagged_files_get_inferred_tags_with_provenance() {
        // 没有标签的文件，按文件名/目录推断，并把来源写进 read_error
        let dir = fixture_dir("scan-infer");
        let _ = std::fs::remove_dir_all(&dir);
        let album = dir.join("Albums");
        std::fs::create_dir_all(&album).unwrap();

        // 造一个合法但无标签的 WAV（静音）
        let mut wav = Vec::new();
        let samples: u32 = 800;
        let data_len = samples * 2;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
        wav.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend(std::iter::repeat_n(0u8, data_len as usize));
        std::fs::write(album.join("Harlow - Drifting in the Blue.wav"), &wav).unwrap();

        let (entries, _skipped, _stats) = scan(&dir, &ScanRules::default(), &HashMap::new());
        let e = entries
            .iter()
            .find(|e| e.rel_path.ends_with("Drifting in the Blue.wav"))
            .expect("应扫到该文件");
        let tags = e.tags.as_ref().expect("无标签时应填推断值");
        assert_eq!(tags.title.as_deref(), Some("Drifting in the Blue"));
        assert_eq!(tags.artist.as_deref(), Some("Harlow"));
        assert!(
            e.read_error.as_deref().unwrap_or("").contains("推断"),
            "来源要说清楚，不能冒充真标签: {:?}",
            e.read_error
        );

        let _ = std::fs::remove_dir_all(&dir);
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

    /// 并行遍历在「多目录 + 多文件 + 排除目录 + 非音频」下计数正确，
    /// 且第二轮全部判为 unchanged（size+mtime 来自目录枚举，与 stat 结果一致）。
    #[test]
    fn parallel_walk_counts_and_unchanged_are_stable() {
        let dir = fixture_dir("mt-scan-parallel");
        let _ = std::fs::remove_dir_all(&dir);
        // 10 个专辑目录 × 20 首 + 每目录 2 个非音频 + 1 个排除目录
        for a in 0..10 {
            let album = dir.join(format!("album{a}"));
            std::fs::create_dir_all(&album).unwrap();
            for t in 0..20 {
                std::fs::write(album.join(format!("{t:02} - x.mp3")), b"x").unwrap();
            }
            std::fs::write(album.join("cover.jpg"), b"jpg").unwrap();
            std::fs::write(album.join("notes.txt"), b"txt").unwrap();
        }
        let trash = dir.join(".mt-trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("junk.mp3"), b"x").unwrap();

        let (entries, skipped, stats) = scan(&dir, &ScanRules::default(), &HashMap::new());
        assert_eq!(
            stats.files, 220,
            "200 音频 + 20 非音频；隐藏目录内文件不计入"
        );
        assert_eq!(entries.len(), 200, "每个专辑 20 首");
        assert_eq!(stats.audio, 200);
        // 内容是 1 字节占位，读标签必然失败 —— 这里只验证计数分类，不假定解析成功
        assert!(
            stats.read_failed <= 200,
            "失败数不应超过音频数：{}",
            stats.read_failed
        );
        assert!(
            skipped
                .iter()
                .any(|(p, r)| p.ends_with("cover.jpg") && r.contains("非音频")),
            "非音频应进 skipped"
        );
        assert!(
            !entries.iter().any(|e| e.rel_path.contains(".mt-trash")),
            "排除目录不应进入条目"
        );

        // 默认**不取**每个文件的大小/时间：
        // Windows 上 DirEntry::metadata() 会调 GetFileAttributesEx，
        // SMB 上那是每个文件一次网络往返（实测约 255ms/文件）。
        assert!(
            entries.iter().all(|e| e.size == 0 && e.mtime == 0),
            "默认索引模式不应逐文件取元数据"
        );

        // 显式打开开关（需要判变时）才取，得到真实大小/时间
        let rules = ScanRules {
            fetch_metadata: true,
            ..ScanRules::default()
        };
        let (entries_meta, _, _) = scan(&dir, &rules, &HashMap::new());
        assert!(
            entries_meta.iter().any(|e| e.size > 0),
            "打开 fetch_metadata 后应拿到真实文件大小"
        );

        // 第二轮：全部 unchanged，不再读标签
        let prev: HashMap<String, (u64, i64)> = entries_meta
            .iter()
            .map(|e| (e.path_key.clone(), (e.size, e.mtime)))
            .collect();
        let (entries2, _, stats2) = scan(&dir, &rules, &prev);
        assert_eq!(entries2.len(), 200);
        assert_eq!(stats2.unchanged, 200, "size+mtime 未变应跳过读标签");
        assert_eq!(stats2.audio, 0, "未变化不应再读标签");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_thread_count_overrides_env() {
        // 界面配置传进来的值必须压过环境变量
        assert_eq!(scan_read_threads(Some(3)), 3);
        // 没有覆盖值时按环境变量/自动来
        let auto = scan_read_threads(None);
        assert!(auto > 0);
    }
}
