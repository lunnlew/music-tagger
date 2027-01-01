//! 封面来源编排：iTunes（覆盖中文）+ Cover Art Archive（跟着 MB 发行走）。
//!
//! 流程：
//! 1. 用曲目的 album/artist 分别查 iTunes 与 CAA（CAA 需要 MB 发行 id，
//!    复用 `albumsource` 的缓存查询，查不到就只给 iTunes 结果）；
//! 2. 候选按「专辑名相似度」过滤（iTunes 检索很模糊，实测 `晨雾岭 陆云舟`
//!    会返回无关的古典专辑），阈值 0.6；
//! 3. 用户选中后下载到 `{data_dir}/covers/{track_id}.{ext}`，
//!    再走既有的 `POST /cover/embed` 或本接口的 `embed=true` 写入音频。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// 一个可选的封面。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CoverCandidate {
    /// `itunes` / `coverartarchive`
    pub source: String,
    /// 大图（用于下载）
    pub url: String,
    /// 缩略图（列表展示）
    pub thumb: Option<String>,
    pub album: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    /// 是否正面封面
    pub front: bool,
}

/// 专辑名相似度阈值：低于这个值的结果不展示（噪声太多）。
const MIN_ALBUM_SIM: f32 = 0.6;

/// CAA 候选实际发出的 source id。统一开关登记与覆盖断言都引用它，
/// 避免两处手写字符串漂移（issue #113 / R23-F112-2）。
pub const CAA_SOURCE_ID: &str = "coverartarchive";
/// 艺术家相似度阈值（艺术家未知时不做限制）。
const MIN_ARTIST_SIM: f32 = 0.5;

/// 仅测试用的同步钩子：让并发回归能确定「写方已落盘但尚未写元数据」
/// 与「DELETE 已到达锁点但尚未拿到锁」两个瞬间，不再靠 yield 次数猜测。
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::{Mutex, OnceLock, mpsc};

    struct StoreGate {
        track_id: i64,
        stored_tx: mpsc::Sender<()>,
        release_rx: mpsc::Receiver<()>,
    }

    struct DeleteSignal {
        track_id: i64,
        reached_tx: mpsc::Sender<()>,
    }

    static STORE_GATE: OnceLock<Mutex<Option<StoreGate>>> = OnceLock::new();
    static DELETE_SIGNAL: OnceLock<Mutex<Option<DeleteSignal>>> = OnceLock::new();

    pub(crate) fn install_store_gate(
        track_id: i64,
        stored_tx: mpsc::Sender<()>,
        release_rx: mpsc::Receiver<()>,
    ) {
        let cell = STORE_GATE.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(StoreGate {
            track_id,
            stored_tx,
            release_rx,
        });
    }

    /// 写方已把封面字节落盘、准备写 `cover_at(Some)` 前阻塞，父线程决定何时放行。
    /// 取出钩子后再等待，避免持着静态互斥锁阻塞其他测试的清理。
    pub(crate) fn stored_before_cover_at(track_id: i64) {
        let gate = {
            let Some(cell) = STORE_GATE.get() else {
                return;
            };
            let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
            guard.take()
        };
        let Some(gate) = gate else {
            return;
        };
        if gate.track_id != track_id {
            let cell = STORE_GATE.get_or_init(|| Mutex::new(None));
            let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
            *guard = Some(gate);
            return;
        }
        let _ = gate.stored_tx.send(());
        let _ = gate.release_rx.recv();
    }

    pub(crate) fn install_delete_signal(track_id: i64, reached_tx: mpsc::Sender<()>) {
        let cell = DELETE_SIGNAL.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(DeleteSignal {
            track_id,
            reached_tx,
        });
    }

    /// DELETE 已走到 per-track 锁入口，但还没有拿到锁。
    pub(crate) fn before_delete_lock(track_id: i64) {
        let Some(cell) = DELETE_SIGNAL.get() else {
            return;
        };
        let guard = cell.lock().unwrap_or_else(|p| p.into_inner());
        let Some(signal) = guard.as_ref() else {
            return;
        };
        if signal.track_id == track_id {
            let _ = signal.reached_tx.send(());
        }
    }

    pub(crate) fn clear() {
        if let Some(cell) = STORE_GATE.get() {
            let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
            *guard = None;
        }
        if let Some(cell) = DELETE_SIGNAL.get() {
            let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
            *guard = None;
        }
    }
}

/// 候选 source id → 已登记的代理源 id。
///
/// 候选里的 CAA id 是 `coverartarchive`（UI/开关沿用），代理登记的是 `coverart`
/// （见 `mt_sources::CoverArtArchive::default()`）。其余候选 id 与代理登记 id 同名。
/// 未知来源返回 ""：不套按源代理，交给 `proxy::for_source("")` 的全局 MT_PROXY/直连兜底。
pub fn proxy_source_for_candidate(source: &str) -> &'static str {
    match source {
        s if s == CAA_SOURCE_ID => "coverart",
        "itunes" => "itunes",
        "discogs" => "discogs",
        _ => "",
    }
}

/// 用户手贴 URL 没有候选来源上下文：按已知图片域名映射回已登记的代理源 id。
/// iTunes 封面的真实 host 是 `is*.mzstatic.com`，Discogs 是 `i.discogs.com`；
/// 同时兼容 `itunes.apple.com` / `api.discogs.com` 等旧 host。
/// 未识别域名返回 ""（同上，走全局兜底/直连），不臆造来源。
pub fn proxy_source_for_cover_url(url: &str) -> &'static str {
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match host.as_str() {
        h if h == "coverartarchive.org" || h.ends_with(".coverartarchive.org") => "coverart",
        h if h == "itunes.apple.com" || h.ends_with(".itunes.apple.com") => "itunes",
        h if h.ends_with(".mzstatic.com") => "itunes",
        h if h == "discogs.com" || h.ends_with(".discogs.com") => "discogs",
        _ => "",
    }
}

/// 把 iTunes 命中过滤成候选。`artist` 为 None 时只按专辑名判断。
pub fn candidates_from_itunes(
    album: &str,
    artist: Option<&str>,
    hits: &[mt_sources::AlbumHit],
) -> Vec<CoverCandidate> {
    let album = album.trim();
    if album.is_empty() {
        return Vec::new();
    }
    hits.iter()
        .filter(|h| {
            // 封面图与录音版本无关：Remaster/Live 封面仍是同一张图，比较前只取基准标题。
            let (want_base, _) = mt_core::version_markers(album);
            let (hit_base, _) = mt_core::version_markers(&h.album);
            if mt_core::score::text_similarity(&want_base, &hit_base) < MIN_ALBUM_SIM {
                return false;
            }
            match artist.map(str::trim).filter(|a| !a.is_empty()) {
                Some(want) if !h.artist.trim().is_empty() => {
                    mt_core::score::text_similarity(want, &h.artist) >= MIN_ARTIST_SIM
                }
                // 艺术家未知（任一侧）：不因为艺术家拒绝
                _ => true,
            }
        })
        .filter_map(|h| {
            let url = h.artwork_600.clone().or_else(|| h.artwork_100.clone())?;
            Some(CoverCandidate {
                source: "itunes".to_string(),
                url,
                thumb: h.artwork_100.clone(),
                album: Some(h.album.clone()),
                artist: Some(h.artist.clone()).filter(|a| !a.trim().is_empty()),
                year: h.year,
                front: true,
            })
        })
        .collect()
}

/// 把 CAA 图片转成候选（正面优先）。
pub fn candidates_from_caa(
    images: &[mt_sources::CoverImage],
    album: Option<&str>,
    artist: Option<&str>,
    year: Option<i32>,
) -> Vec<CoverCandidate> {
    let mut ranked: Vec<&mt_sources::CoverImage> = images.iter().collect();
    ranked.sort_by_key(|i| (!i.front, !i.approved));
    ranked
        .into_iter()
        .map(|img| CoverCandidate {
            source: CAA_SOURCE_ID.to_string(),
            // CAA 返回的 image 常是 http://（archive.org 同时支持 https），统一升级
            url: upgrade_https(&img.image),
            thumb: img.thumb.as_deref().map(upgrade_https),
            album: album.map(str::to_string),
            artist: artist.map(str::to_string),
            year,
            front: img.front,
        })
        .collect()
}

/// 把 MB 发行查询结果转成 CAA 候选。
///
/// `resolved` 来自 `albumsource`：近分/明显不匹配或查询失败时为 `None`/`Err`，
/// 此时不请求 CAA。`fetch` 只接收重排校验后选中的 MBID，便于 fake 断言 CAA
/// 拿到的正是该 release（#43），不在封面层重复实现 release 选择规则。
fn caa_candidates_for_lookup(
    resolved: Result<Option<crate::albumsource::ReleaseInfo>, String>,
    artist: Option<&str>,
    fetch: impl FnOnce(&str) -> Result<Vec<mt_sources::CoverImage>, String>,
) -> Vec<CoverCandidate> {
    let Some(info) = (match resolved {
        Ok(info) => info,
        Err(e) => {
            tracing::debug!(error = %e, "MB 发行查询失败，跳过 CAA");
            return Vec::new();
        }
    }) else {
        // 无结果/近分/不匹配：不发 CAA 请求，交给 Discogs/iTunes。
        return Vec::new();
    };
    match fetch(&info.release_id) {
        Ok(images) => candidates_from_caa(&images, Some(&info.album), artist, info.year),
        Err(e) => {
            tracing::debug!(error = %e, "CAA 取图失败（忽略）");
            Vec::new()
        }
    }
}

/// CAA 的统一判定（唯一真值入口）。
///
/// 单独抽出来是为了让「CAA 分支读的是 **CAA 自己的**判定」这件事可被钉住：
/// 读成别的注册源 id（Discogs / NFO 默认关）会让 CAA 封面候选整个消失，
/// 而现场没有任何报错——用户只看到「封面少了一个来源」（#579 残余 2）。
pub(crate) fn caa_judgment(conn: &rusqlite::Connection) -> Option<bool> {
    crate::config::source_enabled(conn, CAA_SOURCE_ID)
}

/// CAA 分支的纯决策：只看统一判定。
///
/// 取判定值而不是直接判定，是为了让「判定为关 ⇒ 一个请求都不发」这条语义
/// 可以被独立钉住：今天 CAA 没有用户开关（统一判定里登记为始终可用），
/// 但判定一旦为关，MB 发行查询与 CAA 取图都必须一次都不发生（#579 残余 2）。
fn caa_allowed(judgment: Option<bool>) -> bool {
    judgment.unwrap_or(false)
}

/// CAA 分支：判定为开才查 MB 发行、取 CAA 图。
///
/// MB 发行查询与 CAA 取图都由调用点注入 ⇒ 门闩语义可被独立钉住：
/// 判定为关时两个依赖一次都不调用；判定为开时结果里有 CAA 候选，
/// 且取图拿到的正是重排校验后选中的那个 release id。
fn caa_candidates(
    judgment: Option<bool>,
    resolved: impl FnOnce() -> Result<Option<crate::albumsource::ReleaseInfo>, String>,
    fetch: impl FnOnce(&str) -> Result<Vec<mt_sources::CoverImage>, String>,
    artist: Option<&str>,
) -> Vec<CoverCandidate> {
    if !caa_allowed(judgment) {
        return Vec::new();
    }
    caa_candidates_for_lookup(resolved(), artist, fetch)
}

/// 把 Discogs 图片转成候选。
///
/// Discogs 侧已经排好序（primary 优先、面积大的优先），这里只做映射：
/// `front` 一律视为正面——Discogs 的 primary 就是封面，secondary 多是内页/背面，
/// 但用户仍可手动挑，所以都保留。
pub fn candidates_from_discogs(
    images: &[mt_sources::DiscogsImage],
    album: Option<&str>,
    artist: Option<&str>,
    year: Option<i32>,
) -> Vec<CoverCandidate> {
    // 不依赖上游顺序：primary 在前，其次面积大的在前（内页/缩略图排后面）
    let mut sorted: Vec<&mt_sources::DiscogsImage> = images.iter().collect();
    sorted.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then((b.width as u64 * b.height as u64).cmp(&(a.width as u64 * a.height as u64)))
            .then(a.uri.cmp(&b.uri))
    });
    sorted
        .into_iter()
        .map(|img| CoverCandidate {
            source: "discogs".to_string(),
            url: img.uri.clone(),
            thumb: img.thumb.clone(),
            album: album.map(str::to_string),
            artist: artist.map(str::to_string),
            year,
            front: true,
        })
        .collect()
}

/// 合并两组候选：CAA 在前（跟着 MB 发行，最准），iTunes 补在后面；
/// 同一个 URL 只保留一次。
pub fn merge_candidates(
    mut primary: Vec<CoverCandidate>,
    secondary: Vec<CoverCandidate>,
) -> Vec<CoverCandidate> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    primary.retain(|c| seen.insert(c.url.clone()));
    let mut out = primary;
    for c in secondary {
        if seen.insert(c.url.clone()) {
            out.push(c);
        }
    }
    out
}

/// CAA / archive.org 会给出 http:// 链接；统一升级成 https，避免明文下载。
fn upgrade_https(url: &str) -> String {
    match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    }
}

/// 其它扩展名的旧封面 mtime 是否严格早于本次写入：只有严格更早才允许删除。
///
/// 相等与更新一律保留：粗粒度文件系统上两侧可能落到同一时刻，而 GET /cover 优先 jpg，
/// 相等时极端情况仍可能读到旧图——R55-5 已接受该残留边界。彻底修复需按 track 加锁，
/// 或把判定升级为 (mtime, len, content-hash) 三元组；此处刻意不改判定语义，避免并发删除风险。
fn stale_is_older(old: std::time::SystemTime, written: std::time::SystemTime) -> bool {
    old < written
}

/// 同一曲目（track_id）的所有封面扩展名共用一把进程内写锁。
///
/// 把 rename 与过期文件清理放进同一个临界区，使「检查旧扩展名 mtime」与
/// 「删除」之间不会被另一个 writer 的 rename 插入（TOCTOU，R55-4）。
/// key 取 `{data_dir}/covers/{track_id}`（不含扩展名），不同曲目互不阻塞。
static COVER_WRITE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

pub(crate) fn cover_write_lock(key: PathBuf) -> Arc<Mutex<()>> {
    let registry = COVER_WRITE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut registry = registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    registry
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// 把图片字节存成 `{data_dir}/covers/{track_id}.{ext}`（只写文件，不写索引）。
///
/// 需要同步 `cover_at` 的调用方必须用 [`store_bytes_with_cover_at`]：在
/// `store_bytes` 返回后自己写 `cover_at(Some)` 会落到 per-track 锁外，与 DELETE
/// 的 `cover_at(None)` 竞态（#249 / PR235-M01）。
///
/// 先写同目录临时文件，再原子 rename 到目标路径；替换成功后才删除同名但其它扩展名
/// 且 mtime 早于本次写入的旧文件，避免 `/cover` 读到过期图，也避免并发写入时把对方
/// 刚写好的封面删掉（F-69-2）。写盘或 rename 失败时旧封面与其它扩展名原样保留。
/// 同一曲目的写入（含 rename 与过期清理）串行，关闭 mtime 检查→删除的 TOCTOU 窗口。
/// 返回最终写入的路径。
pub fn store_bytes(
    data_dir: &Path,
    track_id: i64,
    bytes: &[u8],
    mime: &str,
) -> std::io::Result<PathBuf> {
    // key 不含扩展名：同一曲目的 jpg/png/webp/gif 写入共用一把锁，
    // 另一 writer 的 rename 无法插进本调用的 mtime 检查→删除窗口。
    let key = data_dir.join("covers").join(track_id.to_string());
    let lock = cover_write_lock(key);
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    store_bytes_locked(data_dir, track_id, bytes, mime)
}

/// 不含锁的写入实现；调用方需自行保证同一 track 的调用串行（并发测试据此编排）。
fn store_bytes_locked(
    data_dir: &Path,
    track_id: i64,
    bytes: &[u8],
    mime: &str,
) -> std::io::Result<PathBuf> {
    let ext = match mime {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "jpg",
    };
    let dir = data_dir.join("covers");
    std::fs::create_dir_all(&dir)?;
    let stem = track_id.to_string();
    let path = dir.join(&stem).with_extension(ext);
    // 先写同目录临时文件再原子替换：写失败时旧封面与其它扩展名必须原样保留。
    // 临时文件带 .tmp 后缀且 stem 不是纯数字，cover_index / cover_file 都不会认成正式封面。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!("{stem}.{ext}.tmp-{nonce}"));
    write_via_tmp(&tmp, &path, bytes)?;
    // 只清理 mtime 严格早于本次写入的其它扩展名文件：并发 writer 可能在我们 rename
    // 之后才写好另一种扩展名，无条件删除会把对方刚写入的封面一起删掉（F-69-2）。
    // 任一侧 mtime 取不到时保守不删：宁可多留一张过期图，也不能丢掉刚写好的封面。
    // mtime 相等（含粗粒度文件系统下的同一时刻）同样不删，判定语义见 stale_is_older。
    let written_mtime = std::fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok());
    for other in ["jpg", "png", "webp", "gif"] {
        if other != ext {
            let stale = dir.join(&stem).with_extension(other);
            let stale_mtime = std::fs::metadata(&stale)
                .ok()
                .and_then(|m| m.modified().ok());
            let safe_to_delete = match (&written_mtime, stale_mtime) {
                (Some(written), Some(old)) => stale_is_older(old, *written),
                _ => false,
            };
            if safe_to_delete {
                let _ = std::fs::remove_file(&stale);
            }
        }
    }
    Ok(path)
}

/// 先写同目录临时文件 `tmp`，再原子 rename 到 `path`。
///
/// 写 tmp 或 rename 任一步失败都清掉 tmp 并返回错误，`path`（旧封面）原样不动。
/// `tmp` 由调用方给出：测试据此注入「写 tmp 必然失败」的路径，而不必依赖
/// root / PATH_MAX / 文件名长度上限这些随平台变化的副作用。
fn write_via_tmp(tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Err(e) = std::fs::write(tmp, bytes) {
        let _ = std::fs::remove_file(tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(tmp, path) {
        let _ = std::fs::remove_file(tmp);
        return Err(e);
    }
    Ok(())
}

/// 封面文件 mtime 秒：既是索引版本号，也是列表缩略图的缓存版本号。
fn cover_version(stored: &Path) -> i64 {
    std::fs::metadata(stored)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 在同一把 per-track 写锁内完成「写封面文件 + 记 `cover_at(Some)`」。
///
/// DELETE 持同一把锁删文件并写 `cover_at(None)`；写方若先 `store_bytes` 解锁、
/// 再在外面写 `Some`，交错后会留下「文件已删但索引仍有封面」的假状态。
/// 这里把两步收进同一个 guard，确保 DELETE 只会看到完整的写前或写后状态。
/// 索引写入失败会返回 `Err`，绝不静默留下「文件已落盘但 cover_at 没记」的假一致。
pub(crate) fn store_bytes_with_cover_at(
    data_dir: &Path,
    conn: &rusqlite::Connection,
    track_id: i64,
    bytes: &[u8],
    mime: &str,
) -> std::io::Result<PathBuf> {
    let key = data_dir.join("covers").join(track_id.to_string());
    let lock = cover_write_lock(key);
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let stored = store_bytes_locked(data_dir, track_id, bytes, mime)?;
    // TDD seam: 此刻仍在锁内；DELETE 必须等这里写完 Some 才能拿锁写 None。
    #[cfg(test)]
    test_hooks::stored_before_cover_at(track_id);
    set_cover_at(conn, track_id, Some(cover_version(&stored)))
        .map_err(|e| std::io::Error::other(format!("封面索引写入失败: {e}")))?;
    Ok(stored)
}

/// 取曲目的 album / artist（任一可能为空）。
pub fn track_album_artist(
    conn: &rusqlite::Connection,
    track_id: i64,
) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT album, artist FROM tag WHERE track_id = ?1",
        rusqlite::params![track_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((None, None))
}

/// MB 发行查询结果（专辑 → 选中的 release id）。
type MbLookupResult = Result<Option<crate::albumsource::ReleaseInfo>, String>;
/// CAA 取图结果（MBID → 图片列表）。
type CaaImagesResult = Result<Vec<mt_sources::CoverImage>, String>;
/// Discogs 取图结果。
type DiscogsLookupResult = Result<Option<crate::discogssource::DiscogsInfo>, String>;
/// iTunes 搜专辑结果。
type ItunesAlbumsResult = Result<Vec<mt_sources::AlbumHit>, String>;

/// 封面候选的取数接缝。
///
/// 存在的唯一理由：让 **真实调用点**（`group_candidates`）的 CAA 门闩可被钉住——
/// 判定为开 ⇒ 输出里有 `coverartarchive` 候选；判定为关 ⇒ 没有（#579 残余 2）。
/// 生产实现走网络；测试注入假实现，于是门闩被绕开时测试会红。
pub(crate) struct CoverDeps<'a> {
    /// MB 发行查询（专辑 → 选中的 release id）
    pub mb_lookup: &'a dyn Fn(&str, Option<&str>) -> MbLookupResult,
    /// CAA 取图（MBID → 图片列表）
    pub caa_images: &'a dyn Fn(&str) -> CaaImagesResult,
    /// Discogs 取图
    pub discogs_lookup: &'a dyn Fn(&str, Option<&str>) -> DiscogsLookupResult,
    /// iTunes 搜专辑
    pub itunes_albums: &'a dyn Fn(&str, u32) -> ItunesAlbumsResult,
}

/// 按专辑拉候选：同一专辑只查一次网络，批量补封面时复用。
///
/// 顺序：CAA（跟着 MB 发行，最准）→ iTunes（覆盖中文）。
pub fn group_candidates(
    conn: &rusqlite::Connection,
    album: &str,
    artist: Option<&str>,
) -> Vec<CoverCandidate> {
    let caa = mt_sources::CoverArtArchive::default();
    let it = mt_sources::ITunes::default();
    let mb_lookup = |al: &str, ar: Option<&str>| crate::albumsource::lookup(conn, al, ar);
    let caa_images = |mbid: &str| caa.release_images(mbid).map_err(|e| e.to_string());
    let discogs_lookup = |al: &str, ar: Option<&str>| crate::discogssource::lookup(conn, al, ar);
    let itunes_albums =
        |term: &str, limit: u32| it.search_albums(term, limit).map_err(|e| e.to_string());
    let deps = CoverDeps {
        mb_lookup: &mb_lookup,
        caa_images: &caa_images,
        discogs_lookup: &discogs_lookup,
        itunes_albums: &itunes_albums,
    };
    group_candidates_with(conn, album, artist, &deps)
}

/// `group_candidates` 的可测形态：取数依赖由调用方注入。
///
/// **判定读取放在这一层**（不在 `group_candidates` 那一层）：于是「调用点读的判定」
/// 与「调用点产出的候选」在同一处被钉住——把判定换成别的注册源 id（默认关）时，
/// 真实调用点的输出就会少掉 CAA 候选，测试随即变红（#579 残余 2）。
fn group_candidates_with(
    conn: &rusqlite::Connection,
    album: &str,
    artist: Option<&str>,
    deps: &CoverDeps<'_>,
) -> Vec<CoverCandidate> {
    let album = album.trim();
    if album.is_empty() {
        return Vec::new();
    }
    // CAA：albumsource 先重排/校验（近分或不匹配时 lookup 返回 None → 不请求 CAA），
    // fetch 只拿到选中发行的 MBID；失败或空结果都交给后面的 Discogs/iTunes。
    //
    // #102：运行时判断统一走 `config::source_enabled`（Scope 点名的 7 个源
    // ——MB / AcoustID / Discogs / QQ / 网易云 / NFO / CAA——都要走同一个真值入口）。
    // CAA 目前没有用户开关（统一判定里登记为始终可用），所以这一层今天不改变行为；
    // 但调用点必须从这里过，将来给它加开关时才不会漏掉这条出网路径。
    let mut out: Vec<CoverCandidate> = caa_candidates(
        caa_judgment(conn),
        || (deps.mb_lookup)(album, artist),
        |mbid| (deps.caa_images)(mbid),
        artist,
    );

    // Discogs：需要 token，没配会返回 None（静默跳过）。
    // 放在 CAA 之后、iTunes 之前：同为「这张发行自己的图」，但 CAA 跟 MB 发行更准。
    match (deps.discogs_lookup)(album, artist) {
        Ok(Some(info)) => {
            let dg = candidates_from_discogs(&info.images, Some(&info.album), artist, info.year);
            if !dg.is_empty() {
                out = merge_candidates(out, dg);
            }
        }
        Ok(None) => {}
        Err(e) => tracing::debug!(error = %e, "Discogs 取图失败（忽略）"),
    }

    // iTunes：不依赖 MB，覆盖中文
    let term = match artist.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => format!("{album} {a}"),
        None => album.to_string(),
    };
    match (deps.itunes_albums)(&term, 10) {
        Ok(hits) => {
            let it_cands = candidates_from_itunes(album, artist, &hits);
            out = merge_candidates(out, it_cands);
        }
        Err(e) => tracing::debug!(error = %e, "iTunes 查询失败（忽略）"),
    }
    out
}

/// 单曲候选：取专辑/艺术家后走 group_candidates。
pub fn lookup(conn: &rusqlite::Connection, track_id: i64) -> Result<Vec<CoverCandidate>, String> {
    let (album, artist) = track_album_artist(conn, track_id);
    let Some(album) = album.filter(|a| !a.trim().is_empty()) else {
        return Err("曲目没有专辑名，无法找封面；先刮削或手动填写专辑".to_string());
    };
    Ok(group_candidates(conn, &album, artist.as_deref()))
}

/// 一次扫目录拿到 track_id → 封面 mtime（秒）。
///
/// 列表页最多 500 行，逐行 stat 太浪费；`read_dir` 一次即可。
/// mtime 同时用作浏览器缓存版本号：换封面后 URL 变了，列表缩略图才会更新。
pub fn cover_index(data_dir: &Path) -> std::collections::HashMap<i64, i64> {
    let mut out = std::collections::HashMap::new();
    let Ok(rd) = std::fs::read_dir(data_dir.join("covers")) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(id) = Path::new(&name)
            .file_stem()
            .and_then(|s| s.to_string_lossy().parse::<i64>().ok())
        else {
            continue;
        };
        let ver = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        out.insert(id, ver);
    }
    out
}

/// 记下/清掉「有封面」。`at` 是版本号（封面文件 mtime 秒），同时用来做 URL 缓存。
pub fn set_cover_at(
    conn: &rusqlite::Connection,
    track_id: i64,
    at: Option<i64>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE track SET cover_at = ?2 WHERE id = ?1",
        rusqlite::params![track_id, at],
    )?;
    Ok(())
}

/// 启动时对齐一次：目录里有封面但库里没记 → 补记（老库升级）；库里记了但文件没了 → 清掉。
///
/// 只扫一遍 covers/ 目录，代价与封面数成正比，不随曲库规模增长。
pub fn reconcile_covers(conn: &rusqlite::Connection, data_dir: &Path) -> (usize, usize) {
    let index = cover_index(data_dir);
    let mut added = 0usize;
    for (id, ver) in &index {
        added += conn
            .execute(
                "UPDATE track SET cover_at = ?2 WHERE id = ?1 AND cover_at IS NULL",
                rusqlite::params![id, ver],
            )
            .unwrap_or(0);
    }
    let mut cleared = 0usize;
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM track WHERE cover_at IS NOT NULL")
        .and_then(|mut st| {
            st.query_map([], |r| r.get(0))
                .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();
    for id in ids {
        if !index.contains_key(&id) {
            cleared += conn
                .execute(
                    "UPDATE track SET cover_at = NULL WHERE id = ?1",
                    rusqlite::params![id],
                )
                .unwrap_or(0);
        }
    }
    (added, cleared)
}

/// 读「内嵌封面张数」的缓存值；`None` 表示从未检测过（调用方才需要读文件）。
pub fn embedded_cached(conn: &rusqlite::Connection, track_id: i64) -> Option<i32> {
    conn.query_row(
        "SELECT cover_embedded FROM track WHERE id = ?1",
        rusqlite::params![track_id],
        |r| r.get::<_, Option<i32>>(0),
    )
    .ok()
    .flatten()
}

/// 记下内嵌封面张数（本应用写入/移除封面后调用，或读文件后的回填）。
pub fn set_embedded(
    conn: &rusqlite::Connection,
    track_id: i64,
    count: Option<i32>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE track SET cover_embedded = ?2 WHERE id = ?1",
        rusqlite::params![track_id, count],
    )?;
    Ok(())
}

/// 曲目是否已经有封面文件（本地数据目录里）。
pub fn has_cover(data_dir: &Path, track_id: i64) -> bool {
    ["jpg", "png", "webp", "gif"].iter().any(|ext| {
        data_dir
            .join("covers")
            .join(track_id.to_string())
            .with_extension(ext)
            .exists()
    })
}

/// 批量补封面的报告。
#[derive(Debug, Default, serde::Serialize)]
pub struct FillReport {
    /// 用户中途取消（剩余专辑未处理）
    #[serde(default)]
    pub cancelled: bool,
    /// 参与处理的曲目数
    pub considered: u32,
    /// 按专辑合并后的组数（每组一次网络查询）
    pub groups: u32,
    /// 实际写入封面文件的曲目数
    pub applied: u32,
    /// 本来就有封面而跳过
    pub skipped_existing: u32,
    /// 没有专辑名 / 源没结果
    pub no_source: u32,
    /// 下载或写盘失败
    pub failed: u32,
    /// 其中成功写进音频文件的曲目数（embed=true 时才有）
    pub embedded: u32,
    pub dry_run: bool,
    /// 失败明细（最多 20 条），便于定位
    pub errors: Vec<String>,
    /// 每个专辑组的处理结果（最多 50 条），界面用来显示「哪些专辑没找到封面」
    pub groups_detail: Vec<GroupDetail>,
}

/// 一个专辑组的处理结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct GroupDetail {
    pub album: String,
    pub artist: Option<String>,
    /// 组内曲目数
    pub tracks: u32,
    /// 需要补的曲目数（已有封面会被排除）
    pub need: u32,
    /// 用到哪个源的封面（itunes / coverartarchive），没找到为 None
    pub source: Option<String>,
    pub error: Option<String>,
}

/// 把曲目按 (专辑, 艺术家) 归组：同专辑只查一次、只下载一次。
///
/// 归一化用 mt_core::search::normalized（简繁 + 大小写 + 标点），
/// 这样「風暴夜」和「风暴夜」会落到同一组。
pub fn group_tracks(
    conn: &rusqlite::Connection,
    track_ids: &[i64],
) -> Vec<(String, Option<String>, Vec<i64>)> {
    let mut order: Vec<(String, Option<String>)> = Vec::new();
    let mut map: std::collections::HashMap<(String, String), Vec<i64>> =
        std::collections::HashMap::new();
    for id in track_ids {
        let (album, artist) = track_album_artist(conn, *id);
        let Some(album) = album.filter(|a| !a.trim().is_empty()) else {
            continue;
        };
        let key = (
            mt_core::search::normalized(&album),
            mt_core::search::normalized(artist.as_deref().unwrap_or("")),
        );
        if !map.contains_key(&key) {
            order.push((album.clone(), artist.clone()));
        }
        map.entry(key).or_default().push(*id);
    }
    order
        .into_iter()
        .map(|(album, artist)| {
            let key = (
                mt_core::search::normalized(&album),
                mt_core::search::normalized(artist.as_deref().unwrap_or("")),
            );
            let ids = map.remove(&key).unwrap_or_default();
            (album, artist, ids)
        })
        .collect()
}

/// 批量补封面：同专辑下载一次，然后分发给组内每首。
///
/// - `only_missing`：已有封面文件的曲目跳过（默认行为，重复点不会重下）
/// - `dry_run`：只统计能补多少、不下载不写盘
/// - `embed`：是否顺便写进音频（大库建议关闭，逐首确认后再写）
pub fn fill(
    data_dir: &Path,
    conn: &rusqlite::Connection,
    track_ids: &[i64],
    only_missing: bool,
    dry_run: bool,
    embed: bool,
) -> FillReport {
    fill_with(
        data_dir,
        conn,
        track_ids,
        only_missing,
        dry_run,
        embed,
        |_, _| true,
    )
}

/// 同 `fill`，但按专辑组回报进度；回调返回 false 表示取消。
///
/// 补封面要联网下载，大库上可能跑几分钟——接口层把它当后台任务跑，
/// 进度与取消都通过这个回调接出去。
pub fn fill_with(
    data_dir: &Path,
    conn: &rusqlite::Connection,
    track_ids: &[i64],
    only_missing: bool,
    dry_run: bool,
    embed: bool,
    mut on_group: impl FnMut(u32, u32) -> bool,
) -> FillReport {
    let mut rep = FillReport {
        considered: track_ids.len() as u32,
        dry_run,
        ..Default::default()
    };
    let groups = group_tracks(conn, track_ids);
    rep.groups = groups.len() as u32;

    // 没有专辑名的曲目计入 no_source
    let grouped: u32 = groups.iter().map(|(_, _, ids)| ids.len() as u32).sum();
    rep.no_source += rep.considered.saturating_sub(grouped);

    let total_groups = groups.len() as u32;
    let mut done_groups = 0u32;
    for (album, artist, ids) in groups {
        done_groups += 1;
        if !on_group(done_groups, total_groups) {
            rep.cancelled = true;
            break;
        }
        let need: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| !only_missing || !has_cover(data_dir, *id))
            .collect();
        rep.skipped_existing += (ids.len() as u32).saturating_sub(need.len() as u32);
        let mut detail = GroupDetail {
            album: album.clone(),
            artist: artist.clone(),
            tracks: ids.len() as u32,
            need: need.len() as u32,
            source: None,
            error: None,
        };
        if need.is_empty() {
            if rep.groups_detail.len() < 50 {
                rep.groups_detail.push(detail);
            }
            continue;
        }
        let cands = group_candidates(conn, &album, artist.as_deref());
        let Some(best) = cands.first() else {
            rep.no_source += need.len() as u32;
            detail.error = Some("没有找到封面".to_string());
            if rep.groups_detail.len() < 50 {
                rep.groups_detail.push(detail);
            }
            continue;
        };
        detail.source = Some(best.source.clone());
        if dry_run {
            // 预览：只确认「这个专辑能找到封面」，不下载
            rep.applied += need.len() as u32;
            if rep.groups_detail.len() < 50 {
                rep.groups_detail.push(detail);
            }
            continue;
        }
        // 下载一次（复用既有下载函数，会校验大小与图片类型）；source 跟随候选实际来源
        let (bytes, mime) = match mt_sources::http::fetch_bytes_for_source(
            proxy_source_for_candidate(&best.source),
            &best.url,
            mt_sources::ITUNES_USER_AGENT,
            8 << 20,
        ) {
            Ok(b) => b,
            Err(e) => {
                rep.failed += need.len() as u32;
                if rep.errors.len() < 20 {
                    rep.errors.push(format!("{album}: {e}"));
                }
                continue;
            }
        };
        if bytes.len() < 1024 {
            rep.failed += need.len() as u32;
            if rep.errors.len() < 20 {
                rep.errors
                    .push(format!("{album}: 图片太小（{} 字节）", bytes.len()));
            }
            continue;
        }
        let mut detail_pushed = false;
        for id in &need {
            if !detail_pushed && rep.groups_detail.len() < 50 {
                rep.groups_detail.push(detail.clone());
                detail_pushed = true;
            }
            match store_bytes_with_cover_at(data_dir, conn, *id, &bytes, &mime) {
                Ok(_stored) => {
                    rep.applied += 1;
                    // 文件与 cover_at 已在同一把 per-track 锁内写完，DELETE 不会插队。
                    if embed && let Some(track_path) = crate::patches::resolve_path(conn, *id, None)
                    {
                        match mt_tagger::write::set_cover(&track_path, bytes.clone(), &mime) {
                            Ok(()) => {
                                rep.embedded += 1;
                                let _ = set_embedded(conn, *id, Some(1));
                            }
                            Err(e) if rep.errors.len() < 20 => {
                                rep.errors.push(format!("曲目 {id} 写入音频失败：{e}"));
                            }
                            Err(_) => {}
                        }
                    }
                }
                Err(e) => {
                    rep.failed += 1;
                    if rep.errors.len() < 20 {
                        rep.errors.push(format!("曲目 {id} 存封面失败：{e}"));
                    }
                }
            }
        }
    }
    rep
}

/// 下载并保存封面，并在同一 per-track 锁内记下 `cover_at`；`mime` 由响应头或魔数决定。
pub fn download_to_covers(
    data_dir: &Path,
    conn: &rusqlite::Connection,
    track_id: i64,
    url: &str,
) -> Result<PathBuf, String> {
    // 手贴 URL 无候选上下文：按域名映射；未识别则 ""（全局兜底/直连）
    let (bytes, mime) = mt_sources::http::fetch_bytes_for_source(
        proxy_source_for_cover_url(url),
        url,
        mt_sources::ITUNES_USER_AGENT,
        8 << 20,
    )
    .map_err(|e| e.to_string())?;
    if bytes.len() < 1024 {
        return Err(format!("图片太小（{} 字节），可能不是封面", bytes.len()));
    }
    store_bytes_with_cover_at(data_dir, conn, track_id, &bytes, &mime).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_source_follows_candidate_not_hardcoded() {
        assert_eq!(proxy_source_for_candidate(CAA_SOURCE_ID), "coverart");
        assert_eq!(proxy_source_for_candidate("itunes"), "itunes");
        assert_eq!(proxy_source_for_candidate("discogs"), "discogs");
        assert_eq!(proxy_source_for_candidate("unknown"), "");
    }

    #[test]
    fn proxy_source_for_pasted_url_uses_known_hosts_only() {
        // 真实封面 host（仓库里实际发出的 URL）
        assert_eq!(
            proxy_source_for_cover_url("http://coverartarchive.org/release/x/1.jpg"),
            "coverart"
        );
        assert_eq!(
            proxy_source_for_cover_url("https://is1.mzstatic.com/image/thumb/x/600x600bb.jpg"),
            "itunes"
        );
        assert_eq!(
            proxy_source_for_cover_url("https://is2.mzstatic.com/image/thumb/y/100x100bb.jpg"),
            "itunes"
        );
        assert_eq!(
            proxy_source_for_cover_url("https://i.discogs.com/a.jpg"),
            "discogs"
        );
        // 旧 host 兼容
        assert_eq!(
            proxy_source_for_cover_url("https://itunes.apple.com/us/album/x?y=1"),
            "itunes"
        );
        assert_eq!(
            proxy_source_for_cover_url("https://api.discogs.com/images/x.jpg"),
            "discogs"
        );
        assert_eq!(proxy_source_for_cover_url("https://random.test/x.jpg"), "");
    }

    /// #102：CAA 的运行时判断必须走**统一判定**，且 CAA 在统一判定里**有登记**。
    ///
    /// 调用点用的是 `source_enabled(..).unwrap_or(false)`：一旦 CAA 从登记里漏掉，
    /// 判定会返回 `None` → 按「关」处理 → 封面候选静默少一条来源，
    /// 用户看不到任何报错（只是封面变少）。所以这条登记本身要有守护。
    #[test]
    fn caa_runtime_judgment_is_the_unified_one_and_caa_is_registered() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        assert_eq!(
            crate::config::source_enabled(&conn, CAA_SOURCE_ID),
            Some(true),
            "CAA 必须在统一判定里登记（当前无用户开关＝始终可用）"
        );
    }

    /// #579 残余 2：CAA 分支读的是不是 **CAA 自己的**统一判定。
    ///
    /// 读成别的注册源 id（Discogs / NFO 默认关）⇒ 判定变成 Some(false)
    /// ⇒ CAA 封面候选整个消失，而现场没有任何报错：用户只看到「封面少了一个来源」。
    #[test]
    fn caa_call_site_uses_caas_own_unified_judgment() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        // CAA 在统一判定里登记为始终可用（今天没有用户开关）。
        assert_eq!(
            caa_judgment(&conn),
            Some(true),
            "CAA 的统一判定必须可判定且为开"
        );
        // 别的注册源默认是关 ⇒ 读错 id 时判定会变成 Some(false)，CAA 候选整个消失。
        assert_eq!(
            crate::config::source_enabled(&conn, "discogs"),
            Some(false),
            "Discogs 默认关：读错 id 时判定会变成关，CAA 候选整个消失"
        );
        // （NFO / MB 默认是开：读错这两个 id 不会暴露缺陷，所以 Discogs 才是见证。）
        assert_eq!(
            crate::config::source_enabled(&conn, "nfo"),
            Some(true),
            "NFO 默认开：读错它不会暴露缺陷"
        );
    }

    /// #579 残余 2：**真实调用点**的 CAA 门闩必须钉住——
    /// 判定为开时 `group_candidates` 的输出里必须有 CAA 候选。
    ///
    /// 把调用点的判定换成别的注册源 id（默认关）时，CAA 候选整个消失，
    /// 而用户只会看到「封面少了一个来源」、现场没有任何报错。
    #[test]
    fn group_candidates_covers_caa_when_the_unified_judgment_is_on() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        let caa_calls = std::cell::RefCell::new(Vec::<String>::new());
        let mb_lookup = |_al: &str, _ar: Option<&str>| -> MbLookupResult {
            Ok(Some(crate::albumsource::ReleaseInfo {
                release_id: "rel-1".into(),
                album: "Album".into(),
                artist: None,
                year: None,
                track_count: None,
            }))
        };
        let caa_images = |mbid: &str| -> CaaImagesResult {
            caa_calls.borrow_mut().push(mbid.to_string());
            Ok(vec![mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://example.test/front.jpg".into(),
                thumb: None,
                approved: true,
            }])
        };
        let discogs_lookup = |_al: &str, _ar: Option<&str>| -> DiscogsLookupResult { Ok(None) };
        let itunes_albums = |_term: &str, _limit: u32| -> ItunesAlbumsResult { Ok(Vec::new()) };
        let deps = CoverDeps {
            mb_lookup: &mb_lookup,
            caa_images: &caa_images,
            discogs_lookup: &discogs_lookup,
            itunes_albums: &itunes_albums,
        };
        let out = group_candidates_with(&conn, "Album", Some("Artist"), &deps);
        assert_eq!(
            caa_calls.borrow().len(),
            1,
            "判定为开时 CAA 取图必须发生一次"
        );
        assert!(
            out.iter().any(|c| c.source == CAA_SOURCE_ID),
            "判定为开时真实调用点的输出里必须有 CAA 候选"
        );
    }

    /// #579 残余 2：CAA 分支的门闩语义——
    /// 判定为关时 MB 发行查询与 CAA 取图**一次都不发**；判定为开时结果里有 CAA 候选，
    /// 且取图拿到的正是重排校验后选中的那个 release id。
    #[test]
    fn caa_candidates_follow_the_unified_judgment() {
        // 判定为开 ⇒ 取图一次（用选中的 release），结果里有 CAA 候选。
        let fetched = std::cell::RefCell::new(Vec::<String>::new());
        let out = caa_candidates(
            Some(true),
            || {
                Ok(Some(crate::albumsource::ReleaseInfo {
                    release_id: "rel-1".into(),
                    album: "Album".into(),
                    artist: Some("Artist".into()),
                    year: Some(1993),
                    track_count: Some(13),
                }))
            },
            |mbid| {
                fetched.borrow_mut().push(mbid.to_string());
                Ok(vec![mt_sources::CoverImage {
                    front: true,
                    types: vec!["Front".into()],
                    image: "https://example.test/front.jpg".into(),
                    thumb: None,
                    approved: true,
                }])
            },
            Some("Artist"),
        );
        assert_eq!(fetched.borrow().len(), 1, "判定为开时取图只发生一次");
        assert_eq!(fetched.borrow()[0], "rel-1", "取图必须用选中的 release id");
        assert!(
            out.iter().any(|c| c.source == CAA_SOURCE_ID),
            "判定为开时必须有 CAA 候选"
        );

        // 判定为关（显式关 / 未知 id）⇒ MB 发行查询与取图一次都不调用。
        for judgment in [None, Some(false)] {
            let looked_up = std::cell::Cell::new(false);
            let fetched = std::cell::Cell::new(false);
            let out = caa_candidates(
                judgment,
                || {
                    looked_up.set(true);
                    Ok(None)
                },
                |_| {
                    fetched.set(true);
                    Ok(Vec::new())
                },
                Some("Artist"),
            );
            assert!(out.is_empty(), "判定为关时不得有候选");
            assert!(!looked_up.get(), "判定为关时不得查 MB 发行");
            assert!(!fetched.get(), "判定为关时不得请求 CAA");
        }
    }

    /// CAA 必须拿到「重排校验后选中」的 MB release id，而不是搜索首条。
    #[test]
    fn caa_is_queried_with_the_verified_release_id_not_the_first_hit() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        let mb_cand = |id: &str, title: &str| mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: id.into(),
            title: title.into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(13),
            extra: Default::default(),
        };
        let info = crate::albumsource::lookup_with(&conn, "风暴夜", Some("Echowave"), |_| {
            Ok(vec![
                mb_cand("rel-live", "风暴夜 (Live)"),
                mb_cand("rel-studio", "风暴夜"),
            ])
        })
        .unwrap()
        .unwrap();
        assert_eq!(info.release_id, "rel-studio");

        let seen = std::cell::RefCell::new(Vec::new());
        let cands = caa_candidates_for_lookup(Ok(Some(info)), Some("Echowave"), |mbid| {
            seen.borrow_mut().push(mbid.to_string());
            Ok(vec![mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://example.test/front.jpg".into(),
                thumb: None,
                approved: true,
            }])
        });
        assert_eq!(*seen.borrow(), vec!["rel-studio".to_string()]);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source, "coverartarchive");
    }

    /// MB 候选近分/不匹配（lookup 返回 None）时不请求 CAA，交回 Discogs/iTunes。
    #[test]
    fn ambiguous_mb_candidates_skip_caa_entirely() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        let mb_cand = |id: &str, title: &str| mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: id.into(),
            title: title.into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(13),
            extra: Default::default(),
        };
        let resolved =
            crate::albumsource::lookup_with(&conn, "风暴夜", Some("Echowave"), |_| {
                Ok(vec![mb_cand("rel-a", "风暴夜"), mb_cand("rel-b", "风暴夜")])
            })
            .unwrap();
        assert!(resolved.is_none(), "近分候选必须返回 None，不能静默选首条");

        let cands = caa_candidates_for_lookup(Ok(resolved), Some("Echowave"), |_| {
            panic!("不确定时不应请求 CAA")
        });
        assert!(cands.is_empty());
    }

    /// CAA 自身失败时返回空候选，不阻断后续 Discogs/iTunes 回退。
    #[test]
    fn caa_failure_returns_empty_without_blocking_fallback() {
        let info = crate::albumsource::ReleaseInfo {
            release_id: "rel-studio".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(13),
        };
        let cands =
            caa_candidates_for_lookup(Ok(Some(info)), Some("Echowave"), |_| Err("CAA 503".into()));
        assert!(cands.is_empty());
    }

    fn hit(album: &str, artist: &str, art: Option<&str>) -> mt_sources::AlbumHit {
        mt_sources::AlbumHit {
            collection_id: Some(1),
            album: album.into(),
            artist: artist.into(),
            artwork_600: art.map(|a| a.replace("100x100bb", "600x600bb")),
            artwork_100: art.map(str::to_string),
            track_count: Some(17),
            year: Some(1969),
        }
    }

    /// 把文件的 mtime 拨到过去。Windows 文件时间粒度粗（~15ms），连续两次写入
    /// 可能落在同一时刻，而 `stale_is_older` 要求严格更早才会删旧扩展名——
    /// 把旧图 mtime 直接拨到过去，让「旧图应被清掉」在三端都稳定。
    fn set_mtime_in_past(path: &std::path::Path) {
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }

    /// 建一个最小库：track + tag 两张表足够跑 group_tracks / has_cover。
    fn mem_with_tags(rows: &[(i64, Option<&str>, Option<&str>)]) -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER, status TEXT);
             CREATE TABLE tag(track_id INTEGER PRIMARY KEY, album TEXT, artist TEXT);",
        )
        .unwrap();
        for (id, album, artist) in rows {
            c.execute(
                "INSERT INTO track(id, library_id, status) VALUES (?1, 1, 'active')",
                [id],
            )
            .unwrap();
            c.execute(
                "INSERT INTO tag(track_id, album, artist) VALUES (?1, ?2, ?3)",
                rusqlite::params![id, album, artist],
            )
            .unwrap();
        }
        c
    }

    /// 只有 track.cover_at 的极简库，用来验证索引与目录对账。
    fn mem_with_cover_at(rows: &[(i64, Option<i64>)]) -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER, status TEXT, cover_at INTEGER, cover_embedded INTEGER);",
        )
        .unwrap();
        for (id, cover_at) in rows {
            c.execute(
                "INSERT INTO track(id, library_id, status, cover_at) VALUES (?1, 1, 'active', ?2)",
                rusqlite::params![id, cover_at],
            )
            .unwrap();
        }
        c
    }

    #[test]
    fn store_bytes_replaces_atomically_and_keeps_old_cover_on_failure() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-atomic-store");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();
        let old_png = dir.join("covers").join("42.png");
        std::fs::write(&old_png, b"old-cover").unwrap();
        set_mtime_in_past(&old_png);

        // 成功：png → jpg，返回真实路径、旧扩展名清掉、版本号取真实文件 mtime
        let path = store_bytes(&dir, 42, b"new-cover-bytes", "image/jpeg").unwrap();
        assert_eq!(path, dir.join("covers").join("42.jpg"));
        assert_eq!(std::fs::read(&path).unwrap(), b"new-cover-bytes");
        assert!(!old_png.exists(), "换扩展名后旧图应被清掉");
        let ver = std::fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(ver > 0, "真实封面文件 mtime 才应用作版本号");
        assert_eq!(cover_index(&dir).get(&42), Some(&ver));

        // 失败：目标路径被目录占住 → 原子替换失败，旧 jpg 必须原样保留
        std::fs::write(&path, b"kept-cover").unwrap();
        let blocker = dir.join("covers").join("42.webp");
        std::fs::create_dir(&blocker).unwrap();
        assert!(store_bytes(&dir, 42, b"bad-cover-bytes", "image/webp").is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"kept-cover",
            "写盘失败不能丢旧封面"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PR235-M01：locked helper 必须同时落文件与 `cover_at(Some)`，且版本号取真实文件 mtime。
    #[test]
    fn store_bytes_with_cover_at_updates_index_to_real_file_mtime() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store-with-index");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();
        let conn = mem_with_cover_at(&[(42, None)]);

        let stored = store_bytes_with_cover_at(&dir, &conn, 42, b"cover-bytes", "image/jpeg")
            .expect("写盘并记索引应成功");
        assert_eq!(stored, dir.join("covers").join("42.jpg"));
        assert_eq!(std::fs::read(&stored).unwrap(), b"cover-bytes");

        let at: Option<i64> = conn
            .query_row("SELECT cover_at FROM track WHERE id = ?1", [42], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(at, Some(cover_version(&stored)));
        assert!(at.is_some_and(|v| v > 0), "真实 mtime 才可作版本号");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 双评审 Standards：索引写入失败不能静默吞掉，否则文件落盘但 `cover_at` 未记，
    /// 又回到「封面状态假一致」。用缺表的连接强制 `set_cover_at` 失败。
    #[test]
    fn store_bytes_with_cover_at_propagates_index_error() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store-index-error");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();

        let res = store_bytes_with_cover_at(&dir, &conn, 43, b"cover-bytes", "image/jpeg");
        assert!(
            res.is_err(),
            "索引写入失败必须返回 Err，不能吞掉错误后报告成功：{res:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #44 / F-69-3：注入 `fs::write(&tmp, bytes)` 失败（而非 rename 失败），
    /// 断言旧封面字节与 cover_index 版本号原样保留。
    ///
    /// DB `cover_at` 由 [`store_bytes_with_cover_at`] 在文件写入成功**之后**才写；
    /// 这里让写入本身返回 `Err`，即钉住了「写失败 → 不会走到记 cover_at」的前置条件。
    ///
    /// 失败注入用「目录占住 tmp 路径」：对目录做 `fs::write` 在 Linux/macOS 是 EISDIR、
    /// 在 Windows 是拒绝访问，不依赖运行身份，也不依赖各平台不同的路径长度上限
    /// （旧做法把 tmp 路径撑过 PATH_MAX：macOS 的上限是 1024 而非 4096，
    /// `create_dir_all` 自己就先报「File name too long」）。
    #[test]
    fn write_via_tmp_write_failure_preserves_old_cover_and_index() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-tmp-write-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();

        let old = dir.join("covers").join("42.jpg");
        std::fs::write(&old, b"old-cover").unwrap();
        let ver_before = cover_index(&dir).get(&42).copied();

        let tmp = dir.join("covers").join("42.jpg.tmp-blocked");
        std::fs::create_dir(&tmp).unwrap();
        assert!(
            std::fs::write(&tmp, b"x").is_err(),
            "注入前置：被目录占住的 tmp 路径必须不可写"
        );

        let res = write_via_tmp(&tmp, &old, b"bad-cover-bytes");
        assert!(res.is_err(), "tmp 写盘失败必须返回 Err");
        assert_eq!(
            std::fs::read(&old).unwrap(),
            b"old-cover",
            "tmp 写失败不能丢旧封面字节"
        );
        assert_eq!(
            cover_index(&dir).get(&42),
            ver_before.as_ref(),
            "写失败不能改版本字符串"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cover_index_reconcile_syncs_db_with_disk() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-reconcile");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();
        // 磁盘上：1.jpg、2.png 有封面；3 没有
        std::fs::write(dir.join("covers").join("1.jpg"), b"a").unwrap();
        std::fs::write(dir.join("covers").join("2.png"), b"b").unwrap();

        // 库里：1 未记（应补记）、2 未记（应补记）、3 记了但没有文件（应清掉）
        let c = mem_with_cover_at(&[(1, None), (2, None), (3, Some(123))]);
        let (added, cleared) = reconcile_covers(&c, &dir);
        assert_eq!(added, 2, "目录里有、库里没记的应补记");
        assert_eq!(cleared, 1, "库里记了、文件没了的应清掉");

        let cover_at = |id: i64| -> Option<i64> {
            c.query_row("SELECT cover_at FROM track WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert!(cover_at(1).is_some());
        assert!(cover_at(2).is_some());
        assert_eq!(cover_at(3), None);

        // 再跑一次应当没有变化（幂等）
        let (added2, cleared2) = reconcile_covers(&c, &dir);
        assert_eq!((added2, cleared2), (0, 0), "对账必须幂等");

        // set_cover_at 双向
        set_cover_at(&c, 3, Some(999)).unwrap();
        assert_eq!(cover_at(3), Some(999));
        set_cover_at(&c, 3, None).unwrap();
        assert_eq!(cover_at(3), None);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn embedded_state_is_cached_in_db() {
        let c = mem_with_cover_at(&[(1, None)]);
        // 从未检测过 → None（调用方才知道该去读文件）
        assert_eq!(embedded_cached(&c, 1), None);
        set_embedded(&c, 1, Some(1)).unwrap();
        assert_eq!(embedded_cached(&c, 1), Some(1), "写过封面后应记住 1 张");
        set_embedded(&c, 1, Some(0)).unwrap();
        assert_eq!(embedded_cached(&c, 1), Some(0), "移除封面后应记住 0 张");
    }

    #[test]
    fn discogs_images_become_candidates_and_rank_after_caa() {
        // Discogs 已按 primary/面积排好序；这里只负责转候选
        let imgs = vec![
            mt_sources::DiscogsImage {
                uri: "https://i.discogs.com/b.jpg".into(),
                thumb: Some("https://i.discogs.com/b150.jpg".into()),
                width: 600,
                height: 600,
                primary: false,
            },
            mt_sources::DiscogsImage {
                uri: "https://i.discogs.com/a.jpg".into(),
                thumb: Some("https://i.discogs.com/a150.jpg".into()),
                width: 1200,
                height: 1200,
                primary: true,
            },
        ];
        let cands = candidates_from_discogs(&imgs, Some("Album"), Some("Artist"), Some(1993));
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].source, "discogs");
        assert_eq!(cands[0].url, "https://i.discogs.com/a.jpg");
        assert!(cands[0].front, "Discogs 图片都当正面候选");
        assert_eq!(
            cands[0].thumb.as_deref(),
            Some("https://i.discogs.com/a150.jpg")
        );
        assert_eq!(cands[0].year, Some(1993));

        // 合并顺序：CAA（跟着 MB 发行）> Discogs（发行级扫描）> iTunes（通用图）
        let caa = candidates_from_caa(
            &[mt_sources::CoverImage {
                image: "https://caa/1.jpg".into(),
                thumb: None,
                front: true,
                types: vec!["Front".to_string()],
                approved: true,
            }],
            Some("Album"),
            Some("Artist"),
            Some(1993),
        );
        let it = vec![CoverCandidate {
            source: "itunes".to_string(),
            url: "https://it/1.jpg".to_string(),
            thumb: None,
            album: None,
            artist: None,
            year: None,
            front: true,
        }];
        let merged = merge_candidates(merge_candidates(caa, cands), it);
        let order: Vec<&str> = merged.iter().map(|c| c.source.as_str()).collect();
        assert_eq!(
            order,
            vec!["coverartarchive", "discogs", "discogs", "itunes"],
            "CAA 最前，Discogs 居中，iTunes 最后"
        );
    }

    /// 后台任务需要两件事：按组回报进度、能中途取消。
    #[test]
    fn fill_with_reports_progress_and_can_cancel() {
        let c = mem_with_tags(&[
            (1, Some("专辑A"), Some("甲")),
            (2, Some("专辑B"), Some("乙")),
            (3, Some("专辑C"), Some("丙")),
        ]);
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-fill-progress");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();

        // dry_run=true：只判断"能不能找到封面"，不联网
        let mut seen: Vec<(u32, u32)> = Vec::new();
        let rep = fill_with(&dir, &c, &[1, 2, 3], false, true, false, |done, total| {
            seen.push((done, total));
            true
        });
        assert_eq!(seen.len(), 3, "三张专辑应回调三次：{seen:?}");
        assert_eq!(seen.first(), Some(&(1, 3)), "第一次回调应为 1/3");
        assert_eq!(seen.last(), Some(&(3, 3)), "最后一次回调应为 3/3");
        assert!(!rep.cancelled);

        // 第二次回调就返回 false → 标记取消，后面的组不再处理
        let rep2 = fill_with(&dir, &c, &[1, 2, 3], false, true, false, |done, _| done < 2);
        assert!(rep2.cancelled, "回调返回 false 后应标记为已取消");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_by_album_with_script_normalization() {
        let c = mem_with_tags(&[
            (1, Some("风暴夜"), Some("Echowave")),
            (2, Some("風暴夜"), Some("echowave")),
            (3, Some("风暴夜"), Some("Echowave")),
            (4, Some("另一个专辑"), Some("Echowave")),
            (5, None, Some("陆云舟")),
        ]);
        let groups = group_tracks(&c, &[1, 2, 3, 4, 5]);
        assert_eq!(groups.len(), 2, "简繁+大小写应归到同一组：{groups:?}");
        let sizes: Vec<usize> = groups.iter().map(|(_, _, ids)| ids.len()).collect();
        assert_eq!(sizes, vec![3, 1], "第一组 3 首（含简繁混合），第二组 1 首");
        // 没有专辑名的曲目不进任何组
        assert!(groups.iter().all(|(_, _, ids)| !ids.contains(&5)));
    }

    #[test]
    fn has_cover_detects_any_extension() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-has");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();
        assert!(!has_cover(&dir, 42));
        std::fs::write(dir.join("covers").join("42.webp"), b"x").unwrap();
        assert!(has_cover(&dir, 42), "webp 也要认");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn itunes_filters_unrelated_album() {
        let hits = vec![
            hit(
                "Peter Warlock: English Songs",
                "Jennifer Partridge",
                Some("https://i/a/100x100bb.jpg"),
            ),
            hit("晨雾岭", "陆云舟", Some("https://i/b/100x100bb.jpg")),
        ];
        let c = candidates_from_itunes("晨雾岭", Some("陆云舟"), &hits);
        assert_eq!(c.len(), 1, "无关的古典专辑应被过滤");
        assert_eq!(c[0].album.as_deref(), Some("晨雾岭"));
        assert!(c[0].url.contains("600x600bb"));
        assert_eq!(c[0].source, "itunes");
    }

    #[test]
    fn itunes_accepts_when_artist_unknown() {
        let hits = vec![hit(
            "Willow Lane (Remastered)",
            "The Lanterns",
            Some("https://i/c/100x100bb.jpg"),
        )];
        // 艺术家未知：不该因为「艺术家不像」被丢掉
        let c = candidates_from_itunes("Willow Lane", None, &hits);
        assert_eq!(c.len(), 1);
        // 专辑名差太多仍然拒绝
        assert!(candidates_from_itunes("完全不同", None, &hits).is_empty());
    }

    #[test]
    fn itunes_rejects_artist_mismatch() {
        let hits = vec![hit("风暴夜", "Sprites", Some("https://i/d/100x100bb.jpg"))];
        assert!(
            candidates_from_itunes("风暴夜", Some("Echowave"), &hits).is_empty(),
            "同名不同艺术家应被拒绝"
        );
    }

    #[test]
    fn caa_puts_front_first() {
        let images = vec![
            mt_sources::CoverImage {
                front: false,
                types: vec!["Back".into()],
                image: "https://img/back.jpg".into(),
                thumb: None,
                approved: true,
            },
            mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://img/front.jpg".into(),
                thumb: Some("https://img/front-250.jpg".into()),
                approved: true,
            },
        ];
        let c = candidates_from_caa(
            &images,
            Some("Willow Lane"),
            Some("The Lanterns"),
            Some(1969),
        );
        assert_eq!(c[0].url, "https://img/front.jpg");
        assert!(c[0].front);
        assert_eq!(c[1].url, "https://img/back.jpg");
    }

    /// CAA 真实返回 http:// 链接（archive.org 两种都支持），必须升级成 https。
    #[test]
    fn caa_upgrades_http_to_https() {
        let images = vec![mt_sources::CoverImage {
            front: true,
            types: vec!["Front".into()],
            image: "http://coverartarchive.org/release/x/1.jpg".into(),
            thumb: Some("http://coverartarchive.org/release/x/1-250.jpg".into()),
            approved: true,
        }];
        let c = candidates_from_caa(&images, None, None, None);
        assert_eq!(c[0].url, "https://coverartarchive.org/release/x/1.jpg");
        assert_eq!(
            c[0].thumb.as_deref(),
            Some("https://coverartarchive.org/release/x/1-250.jpg")
        );
    }

    #[test]
    fn merge_dedupes_by_url_and_keeps_primary_first() {
        let caa = candidates_from_caa(
            &[mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://img/same.jpg".into(),
                thumb: None,
                approved: true,
            }],
            None,
            None,
            None,
        );
        let it = vec![CoverCandidate {
            source: "itunes".into(),
            url: "https://img/same.jpg".into(),
            thumb: None,
            album: None,
            artist: None,
            year: None,
            front: true,
        }];
        let merged = merge_candidates(caa, it);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, "coverartarchive", "CAA 优先");
    }

    #[test]
    fn store_bytes_writes_and_clears_stale_extensions() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 先存一张 png
        let p1 = store_bytes(&dir, 7, b"\x89PNG\r\n\x1a\nxxxx", "image/png").unwrap();
        assert!(p1.ends_with("7.png"), "{p1:?}");
        set_mtime_in_past(&p1);
        // 再存 jpg：旧 png 应被清掉
        let p2 = store_bytes(&dir, 7, &[0xFF, 0xD8, 0xFF, 0xE0], "image/jpeg").unwrap();
        assert!(p2.ends_with("7.jpg"), "{p2:?}");
        assert!(!p1.exists(), "旧的 7.png 应被删除");
        assert_eq!(std::fs::read(&p2).unwrap().len(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 竞态回归（F-69-2）：清理其它扩展名时不能删掉比本次写入更新的文件。
    /// 交错场景中 writer B 刚 rename 好 `42.png`（mtime 更新），writer A 的清理
    /// 不能把它当成过期封面删掉，否则两边都返回 Ok 而磁盘上一张图都不剩。
    #[test]
    fn store_bytes_keeps_stale_extension_file_when_it_is_newer() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store-newer-race");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();

        // 旧的 42.jpg（mtime 很久以前），本次写入会替换其内容
        let old_jpg = dir.join("covers").join("42.jpg");
        std::fs::write(&old_jpg, b"old-jpg").unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&old_jpg)
            .unwrap()
            .set_modified(past)
            .unwrap();

        // 并发 writer 刚写好的 42.png：mtime 设到未来，确保比本次写入的 42.jpg 更新
        let newer_png = dir.join("covers").join("42.png");
        std::fs::write(&newer_png, b"newer-png").unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&newer_png)
            .unwrap()
            .set_modified(future)
            .unwrap();

        // 本次写入 42.jpg（mtime ≈ now）：旧 jpg 内容被替换，更新的 png 必须留下
        let path = store_bytes(&dir, 42, b"new-jpeg-bytes", "image/jpeg").unwrap();
        assert_eq!(path, old_jpg);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"new-jpeg-bytes",
            "旧 jpg 内容应被本次写入替换"
        );
        assert!(
            newer_png.exists(),
            "mtime 更新的 42.png 不能被当成过期文件删掉（并发竞态）"
        );
        assert_eq!(std::fs::read(&newer_png).unwrap(), b"newer-png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R55-5 / #211：相等 mtime 的分支由纯函数直接锁定——只有"严格更早"才允许删除。
    /// 若把判定改成 `<=`，下面的相等断言立刻失败。更新（并发 writer 刚写好）同样保留。
    #[test]
    fn stale_is_older_is_strict_at_equal_mtime() {
        let written = std::time::SystemTime::now();
        assert!(stale_is_older(
            written - std::time::Duration::from_secs(1),
            written
        ));
        assert!(
            !stale_is_older(written, written),
            "mtime 相等必须保留旧扩展名（R55-5 已接受边界）"
        );
        assert!(!stale_is_older(
            written + std::time::Duration::from_secs(1),
            written
        ));
    }

    /// R55-5 / #211 磁盘侧补充：用 set_modified 造出"过期 jpg 不比新封面早"的状态，
    /// 走真实 store_bytes 断言它未被清理、新封面仍按返回路径可读。
    /// store_bytes 的写入与清理在同一个调用内完成，测试无法在清理前插入 set_modified，
    /// 因此"相等"判定本身由上面的纯函数断言覆盖，这里只覆盖磁盘状态与读取路径。
    #[test]
    fn store_bytes_preserves_stale_extension_that_is_not_strictly_older() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store-equal-mtime");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();

        // 过期 jpg（GET /cover 优先的扩展名）先写好，用 set_modified 把 mtime 放到未来：
        // 清理阶段看到的不是"严格更早"，必须保留。
        let stale = dir.join("covers").join("42.jpg");
        std::fs::write(&stale, b"stale-jpeg").unwrap();
        let not_older_at = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(not_older_at)
            .unwrap();

        let path = store_bytes(&dir, 42, b"new-png-bytes", "image/png").unwrap();
        assert_eq!(path, dir.join("covers").join("42.png"));
        assert!(
            stale.exists(),
            "非严格更早的过期 jpg 必须保留（R55-5 已接受边界）"
        );

        // 随后把新封面也钉到同一时刻：磁盘上两侧 mtime 完全相同，即被接受的残留场景。
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(not_older_at)
            .unwrap();
        assert_eq!(
            std::fs::metadata(&stale).unwrap().modified().unwrap(),
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            "两侧 mtime 应完全相同"
        );

        // 新封面内容仍可从 store_bytes 选择的路径读到；过期 jpg 内容未被改写。
        assert_eq!(std::fs::read(&path).unwrap(), b"new-png-bytes");
        assert_eq!(std::fs::read(&stale).unwrap(), b"stale-jpeg");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_bytes_defaults_to_jpg_for_unknown_mime() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = store_bytes(&dir, 8, &[0xFF, 0xD8, 0xFF], "application/octet-stream").unwrap();
        assert!(p.ends_with("8.jpg"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// R55-4 / review:crates/mt-server/src/coversource.rs:other:toctou：
    /// `metadata(&stale)` → `remove_file(&stale)` 之间不能被另一个 writer 的 rename 插入。
    /// 用 per-track 锁 + channel 编排两个线程（不用 sleep）：A 持锁完成 rename+清理时
    /// B 必须被挡住；A 释放后 B 才写自己的扩展名。断言双方写好的封面都在、可读。
    #[test]
    fn concurrent_store_bytes_for_same_track_cannot_delete_each_others_cover() {
        use std::sync::mpsc;
        use std::thread;
        use std::time::{Duration, SystemTime};

        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store-toctou");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("covers")).unwrap();

        // A（写 jpg）眼里的过期 png：mtime 很久以前，清理时会被判定可删。
        let old_png = dir.join("covers").join("42.png");
        std::fs::write(&old_png, b"old-png").unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&old_png)
            .unwrap()
            .set_modified(past)
            .unwrap();

        let lock = cover_write_lock(dir.join("covers").join("42"));
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());

        let (done_tx, done_rx) = mpsc::channel();
        let dir_b = dir.clone();
        let writer_b = thread::spawn(move || {
            let res = store_bytes(&dir_b, 42, b"fresh-png-bytes", "image/png");
            let _ = done_tx.send(res);
        });

        // A 还持锁时 B 不允许完成——否则它的 rename 会插进 A 的检查→删除窗口。
        // yield 有限次即可：未加锁的实现几轮内就会完成，加锁的实现永不完成。
        let mut b_done_early = false;
        for _ in 0..100_000 {
            if done_rx.try_recv().is_ok() {
                b_done_early = true;
                break;
            }
            thread::yield_now();
        }
        assert!(
            !b_done_early,
            "同曲目并发写入必须串行：A 持锁期间 B 不应完成 rename"
        );

        // A 在锁内完成 rename + 清理：旧 png 被清掉；把写好的 jpg mtime 钉到未来，
        // 使随后 B 的清理不会把 A 的封面当成过期文件删掉。
        let a_path = store_bytes_locked(&dir, 42, b"fresh-jpg-bytes", "image/jpeg").unwrap();
        assert!(!old_png.exists(), "A 应清掉过期的 42.png");
        let future = SystemTime::now() + Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&a_path)
            .unwrap()
            .set_modified(future)
            .unwrap();

        drop(guard); // A 离开临界区，B 现在才能写自己的 png
        let b_res = done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("B 应在锁释放后完成");
        assert!(b_res.is_ok(), "B 写入失败：{:?}", b_res.err());
        writer_b.join().expect("B 线程 panic");

        let png = dir.join("covers").join("42.png");
        let jpg = dir.join("covers").join("42.jpg");
        assert_eq!(
            std::fs::read(&png).unwrap(),
            b"fresh-png-bytes",
            "B 刚写好的封面不能被 A 的过期清理删掉"
        );
        assert_eq!(
            std::fs::read(&jpg).unwrap(),
            b"fresh-jpg-bytes",
            "A 写好的封面也不能丢"
        );
        assert!(has_cover(&dir, 42));
        assert!(
            cover_index(&dir).contains_key(&42),
            "最终读回必须是有效封面"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
