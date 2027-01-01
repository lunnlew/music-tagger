//! 音频指纹：后台持续性任务。
//!
//! 两种指纹来源：
//! - `acoustid`：文件里本来就带着 AcoustID / Chromaprint 指纹（真实库里不少 flac 有），
//!   直接取用，不再重算；
//! - `content`：本机算的内容指纹（文件头 256KB + 尾 256KB + 文件大小 的 FNV-1a 64）。
//!   它不是声学指纹（没做解码/重采样），但足以判定「字节级同一录音」，用于精确去重。
//!
//! 明确的能力边界：没有实现 Chromaprint 声学指纹，因此「同一录音的不同编码」
//! （如 flac 与 320k mp3）不会被 content 指纹判为同一首。

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

/// 内容指纹取样大小（头尾各取这么多字节）
const SAMPLE: u64 = 256 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct FpState {
    pub done: i64,
    pub pending: i64,
    pub missing: i64,
    pub chromaprint: i64,
    pub acoustid: i64,
    pub content: i64,
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct FpBatch {
    pub computed: i64,
    pub acoustid: i64,
    pub content: i64,
    pub chromaprint: i64,
    pub missing: i64,
}

/// 当前指纹进度。
pub fn state(conn: &Connection) -> Result<FpState, rusqlite::Error> {
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    Ok(FpState {
        done: count("SELECT count(*) FROM fingerprint"),
        pending: count(
            "SELECT count(*) FROM track
             WHERE fp_status IS NULL OR fp_status = 'pending' OR fp_status = 'none'",
        ),
        missing: count("SELECT count(*) FROM fingerprint WHERE kind = 'missing'"),
        acoustid: count("SELECT count(*) FROM fingerprint WHERE kind = 'acoustid'"),
        content: count("SELECT count(*) FROM fingerprint WHERE kind = 'content'"),
        chromaprint: count("SELECT count(*) FROM fingerprint WHERE kind = 'chromaprint'"),
    })
}

/// 把所有曲目重新标记为待算（用于「重新计算指纹」）。
pub fn enqueue_all(conn: &Connection) -> Result<usize, rusqlite::Error> {
    conn.execute("DELETE FROM fingerprint", [])?;
    let n = conn.execute("UPDATE track SET fp_status = 'pending'", [])?;
    Ok(n)
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 文件内容指纹：头尾取样 + 文件大小，避免整文件读取。
fn content_fp(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let mut buf = Vec::with_capacity((SAMPLE * 2) as usize);
    let head = size.min(SAMPLE);
    let mut head_buf = vec![0u8; head as usize];
    f.read_exact(&mut head_buf)?;
    buf.extend_from_slice(&head_buf);
    if size > SAMPLE * 2 {
        f.seek(SeekFrom::Start(size - SAMPLE))?;
        let mut tail = vec![0u8; SAMPLE as usize];
        f.read_exact(&mut tail)?;
        buf.extend_from_slice(&tail);
    }
    buf.extend_from_slice(&size.to_le_bytes());
    Ok((format!("c:{:016x}", fnv1a64(&buf)), size))
}

/// SMB 上 `exists`/`metadata` 本身就可能挂住；统一套看门狗。
fn exists_with_timeout(path: &Path) -> bool {
    let p = path.to_path_buf();
    crate::watchdog::run_with_timeout(crate::watchdog::WatchdogKind::Exists, 5, move || p.exists())
        .unwrap_or(false)
}

fn metadata_len_with_timeout(path: &Path) -> u64 {
    let p = path.to_path_buf();
    crate::watchdog::run_with_timeout(crate::watchdog::WatchdogKind::Metadata, 10, move || {
        std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0)
    })
    .unwrap_or(0)
}

/// 拷贝前 `size` 字节到临时文件（可被看门狗包住，超时则放弃）。
fn copy_prefix(src: &Path, dst: &Path, size: u64) -> bool {
    use std::io::{Read, Write};
    let Ok(mut src) = std::fs::File::open(src) else {
        return false;
    };
    let Ok(mut out) = std::fs::File::create(dst) else {
        return false;
    };
    let mut buf = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        let want = (buf.len() as u64).min(left) as usize;
        match src.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                left -= n as u64;
                if out.write_all(&buf[..n]).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

/// 等子进程结束，超时则 kill（#1024：fpcalc 卡住时不能拖死整个 worker）。
///
/// 子进程等待不占看门狗线程槽位，但同样进分类统计（`WatchdogKind::FpCalc`）：
/// `/healthz?deep=1` 的 by_kind 要能回答「超时到底是不是 fpcalc 拖的」。
fn output_with_timeout(cmd: &mut std::process::Command, secs: u64) -> Option<std::process::Output> {
    crate::watchdog::note_attempt(crate::watchdog::WatchdogKind::FpCalc);
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                // 在预算内回来（无论退出码）就是「受保护调用正常返回」：
                // healthz 用它区分「fpcalc 慢但在推进」与「真挂住」。
                crate::watchdog::note_success();
                return child.wait_with_output().ok();
            }
            Ok(None) => {}
            Err(_) => return None,
        }
        if start.elapsed() > std::time::Duration::from_secs(secs) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = crate::watchdog::note_timeout(crate::watchdog::WatchdogKind::FpCalc, secs);
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 从已入库的标签里取 AcoustID / Chromaprint 指纹。
fn tag_fingerprint(conn: &Connection, track_id: i64) -> Option<String> {
    let extras: String = conn
        .query_row(
            "SELECT extras_json FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&extras).ok()?;
    let obj = v.as_object()?;
    for (k, val) in obj {
        let key = k.to_ascii_uppercase();
        if (key.contains("ACOUSTID") || key.contains("CHROMAPRINT") || key.contains("FINGERPRINT"))
            && let Some(s) = val.as_str()
        {
            let s = s.trim();
            // 忽略占位值
            if s.len() >= 16 {
                return Some(format!("a:{:016x}", fnv1a64(s.as_bytes())));
            }
        }
    }
    None
}

fn track_path(
    conn: &Connection,
    track_id: i64,
    music_dir: Option<&Path>,
) -> Option<(String, PathBuf)> {
    let rel: String = conn
        .query_row(
            "SELECT rel_path FROM track WHERE id = ?1",
            params![track_id],
            |r| r.get(0),
        )
        .ok()?;
    // 必须与标签/写盘用同一套路径解析：library_root 优先，其次 --music。
    // 以前这里读 library.base_dir，多根库/盘符重映射时 fp 会去读旧 UNC 路径。
    // 根路径可能已失效（盘符断开/UNC 不可达）：再退到 --music，避免整库 missing。
    let resolved = crate::patches::resolve_path(conn, track_id, music_dir)
        .unwrap_or_else(|| PathBuf::from(&rel));
    let path = if exists_with_timeout(&resolved) {
        resolved
    } else {
        music_dir
            .map(|base| base.join(&rel))
            .filter(|p| exists_with_timeout(p))
            .unwrap_or(resolved)
    };
    Some((rel, path))
}

/// 调标准实现 `fpcalc`（Chromaprint）算声学指纹。
/// 输出是官方 raw 指纹（u32 序列），可与 AcoustID 生态、以及文件里自带的
/// ACOUSTID_FINGERPRINT 互通，汉明距离比对即「同一录音」。
/// 压缩格式指纹（AcoustID 查询用）；与 raw 一起在后台算好，避免查询时读文件
/// fpcalc 可执行文件：优先 MT_FPCALC，其次 PATH 上的 fpcalc。
/// Windows 上 System32 里的那份就是官方 1.6.0，一般无需配置。
pub fn fpcalc_bin() -> String {
    std::env::var("MT_FPCALC")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "fpcalc".to_string())
}

/// 一次 fpcalc 同时拿到压缩指纹与时长。
///
/// 原来要想两样东西：`-raw -json` 取整数指纹和时长、再来一次 `-json` 取压缩指纹——
/// 两次都会把整个文件读一遍。SMB 上这就是双倍 I/O，7 万首要跑几十小时。
fn chromaprint_once(
    path: &Path,
    duration_sec: Option<u32>,
    gov: Option<&std::sync::Mutex<crate::iogov::IoGovernor>>,
) -> Option<(String, u32)> {
    // SMB 上直接让 fpcalc 读原文件要 2.5 秒（它按自己的方式随机读）；
    // 先顺序拷到本地临时盘（1.3 秒）再算（0.14 秒）反而快一倍。
    //
    // 而且**不必拷整份**：fpcalc 只用开头 120 秒的音频。实测 25.7 MB 的 flac，
    // 拷 100% / 78% / 62% 算出来的指纹完全一致（长度、时长、AcoustID 命中都相同）。
    // 截断点太高会切坏容器（47% 时 fpcalc 报 invalid data），所以这里按
    // 「120 秒占全曲的比例 + 余量」估算，失败再整份重试。
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let full = metadata_len_with_timeout(path);

    // 先试截断版，失败再整份
    let mut sizes: Vec<u64> = Vec::new();
    // 容器允许从头顺序解码时才截断。MP4/M4A 的索引（moov）可能在文件**尾部**
    // ——实测 88.9MB 的 `泼天富贵 - 郭德纲.m4a`，moov 在偏移 92,119,738，
    // 截断后 fpcalc 直接「Invalid data found」。这类文件必须先看 moov 在哪。
    if full > 0
        && {
            let p = path.to_path_buf();
            crate::watchdog::run_with_timeout(
                crate::watchdog::WatchdogKind::ContainerProbe,
                10,
                move || container_streams_from_head(&p, full),
            )
            .unwrap_or(false)
        }
        && let Some(n) = head_bytes_for_fpclac(path, full, duration_sec)
        && n < full
    {
        sizes.push(n);
    }
    sizes.push(full);

    for size in sizes {
        if let Some(r) = run_fpcalc(path, ext, size, gov) {
            return Some(r);
        }
    }
    None
}

/// 这个容器能不能「只给前半段就解码」。
///
/// 大多数格式可以：mp3/flac/wav/ogg/ape/asf 都是从头往后顺序解码的流。
/// MP4 系（m4a/mp4/m4b/mov）例外——它的索引 `moov` 可能被放在**文件尾部**
/// （ffmpeg 的默认写出顺序就是 mdat 在前、moov 在后；只有 faststart 过才会前移）。
/// 索引在尾部的文件被截断后连打开都失败，所以这里先看一眼前 1 MB 里有没有 `moov`：
/// 有就认为可以截断，没有就老老实实拷整份。
fn container_streams_from_head(path: &Path, size: u64) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "m4a" | "mp4" | "m4b" | "mov") {
        return true;
    }
    const PROBE: u64 = 1024 * 1024;
    let n = size.min(PROBE);
    if size <= PROBE {
        return true; // 整个文件还不到 1 MB，截不截断都无所谓
    }
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = vec![0u8; n as usize];
    if f.read_exact(&mut buf).is_err() {
        return false;
    }
    moov_in_head(&buf)
}

/// 前若干字节里找 `moov` 盒子。
fn moov_in_head(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|w| w == b"moov")
}

/// 估算「前 120 秒音频」大约占多少字节（含余量），并夹到安全区间。
///
/// 返回 `None` 表示**不要截断**——按格式区分，这是实测出来的：
///
/// | 格式 | 截断后 fpcalc 失败率 | 期望传输 |
/// |---|---|---|
/// | mp3 | **0%**（9 个样本） | 0.65×（省 35%） |
/// | wav | 13%（15 个样本） | 0.78×（仍值得截） |
/// | **flac** | **50%**（14 个样本） | **1.15×（反而更差）** |
///
/// flac/ape/wv/tta 是带帧校验的格式，砍在帧中间会被解码器判为损坏；而每次失败都要
/// 整份重拷一次（1.65×），所以对它们截断是负收益。mp3 逐帧流式解码，砍哪都不报错。
fn head_bytes_for_fpclac(path: &Path, size: u64, duration_sec: Option<u32>) -> Option<u64> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "flac" | "ape" | "wv" | "tta" | "dff" | "dsf") {
        return None;
    }

    const FPCALC_SECONDS: u64 = 120;
    // 有总时长就按比例算（最准）：120 秒 + 15 秒余量，再留 15% 波动。
    // 实测 251 秒 / 25.7 MB 的 flac 估出 15.9 MB，正好是「指纹与整份一致」的最小安全点
    // （12 MB 时 fpcalc 报 invalid data，16 MB 时正常）。
    if let Some(d) = duration_sec
        .map(u64::from)
        .filter(|d| *d > FPCALC_SECONDS + 15)
    {
        let ratio = (FPCALC_SECONDS + 15) as f64 / d as f64;
        let need = (size as f64 * ratio * 1.15) as u64;
        let need = need.max(6 * 1024 * 1024);
        return Some(need.min(size));
    }

    // 没有时长信息：按扩展名的典型码率兜底
    // 典型码率（kbps）：flac 实测约 1000（25.7MB/251s），mp3 按 320 封顶
    let kbps: u64 = match ext.as_str() {
        "flac" => 1100,
        "wav" => 1411,
        "ape" => 1100,
        "wv" => 1100,
        "mp3" => 320,
        "m4a" | "aac" => 320,
        "wma" => 320,
        "ogg" | "opus" => 160,
        _ => 320,
    };
    // 120 秒的字节数 + 30% 余量（容器头、可变码率波动）
    let need = kbps * 1000 / 8 * FPCALC_SECONDS * 130 / 100;
    let need = need.max(6 * 1024 * 1024);
    Some(need.min(size))
}

/// 把前 `size` 字节拷到临时盘再跑 fpcalc；返回 (指纹, 时长秒)。
fn run_fpcalc(
    path: &Path,
    ext: &str,
    size: u64,
    gov: Option<&std::sync::Mutex<crate::iogov::IoGovernor>>,
) -> Option<(String, u32)> {
    let tmp = {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "mt-fp-{}-{}-{}.{}",
            std::process::id(),
            n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            ext
        ))
    };

    // 只拷贝前 size 字节（size 可能等于整份）。SMB 读挂住时不能拖死 worker。
    let src_owned = path.to_path_buf();
    let tmp_owned = tmp.clone();
    let copied = match crate::watchdog::run_with_timeout(
        crate::watchdog::WatchdogKind::FpCopy,
        crate::watchdog::CONTENT_FP_TIMEOUT_SECS,
        move || copy_prefix(&src_owned, &tmp_owned, size),
    ) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "fp cp: copy timeout");
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
    };
    // 自适应并发的账本：上报这次真正搬了多少字节（拷贝失败时按 0 记，
    // 因为没占带宽）。指纹每首要搬 ~16MB，按次数计会低估带宽压力。
    if let Some(gov) = gov {
        gov.lock()
            .unwrap_or_else(|e| e.into_inner())
            .observe(if copied { size } else { 0 });
    }
    let source: &Path = if copied { &tmp } else { path };

    let mut cmd = crate::hidden_command(fpcalc_bin());
    cmd.arg("-json").arg(source);
    let Some(out) = output_with_timeout(&mut cmd, crate::watchdog::FP_TIMEOUT_SECS) else {
        tracing::warn!("fp cp: fpcalc timeout");
        let _ = std::fs::remove_file(&tmp);
        return None;
    };
    if !out.status.success() {
        tracing::warn!(
            path = %path.display(),
            code = ?out.status.code(),
            stderr = %String::from_utf8_lossy(&out.stderr).chars().take(200).collect::<String>(),
            "fpcalc 返回非零"
        );
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let fp = v.get("fingerprint")?.as_str()?.trim().to_string();
    let dur = v.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0) as u32;
    if source != path {
        let _ = std::fs::remove_file(&tmp);
    }
    Some((fp, dur))
}

#[allow(dead_code)]
fn chromaprint_compressed(path: &Path) -> Option<String> {
    let out = crate::hidden_command("fpcalc")
        .arg("-json")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("fingerprint")?.as_str().map(|s| s.trim().to_string())
}

#[allow(dead_code)]
fn chromaprint_fp(path: &Path) -> Option<(String, i64, i64)> {
    let out = crate::hidden_command(fpcalc_bin())
        .args(["-raw", "-json"])
        .arg(path)
        .output()
        .map_err(|e| tracing::warn!(path = %path.display(), error = %e, "fpcalc 启动失败"))
        .ok()?;
    if !out.status.success() {
        tracing::warn!(
            path = %path.display(),
            code = ?out.status.code(),
            stderr = %String::from_utf8_lossy(&out.stderr).chars().take(200).collect::<String>(),
            "fpcalc 返回非零（-raw）"
        );
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let fp = v.get("fingerprint")?.as_array()?;
    let words: Vec<String> = fp
        .iter()
        .filter_map(|x| x.as_u64())
        .map(|n| n.to_string())
        .collect();
    if words.len() < 20 {
        return None;
    }
    let duration = v.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0) as i64;
    Some((words.join(","), words.len() as i64, duration))
}

/// 两个 Chromaprint 指纹的汉明距离比例（0..1）。AcoustID 判定同一录音一般 < 0.35。
#[allow(dead_code)]
fn cp_distance(a: &str, b: &str) -> Option<f32> {
    let av: Vec<u32> = a.split(',').filter_map(|x| x.parse().ok()).collect();
    let bv: Vec<u32> = b.split(',').filter_map(|x| x.parse().ok()).collect();
    let n = av.len().min(bv.len());
    if n < 20 {
        return None;
    }
    let bits: u32 = av
        .iter()
        .zip(bv.iter())
        .map(|(x, y)| (x ^ y).count_ones())
        .sum();
    Some(bits as f32 / (n as f32 * 32.0))
}

/// 曲目已入库的时长（秒）。用来估算「前 120 秒」占多少字节，
/// 从而少拷一截文件——fpcalc 只用得到开头那段。
fn track_duration(conn: &Connection, id: i64) -> Option<u32> {
    conn.query_row(
        "SELECT duration_sec FROM track WHERE id = ?1",
        rusqlite::params![id],
        |r| r.get::<_, i64>(0),
    )
    .ok()
    .filter(|d| *d > 0)
    .map(|d| d as u32)
}

/// 并行阶段的产出：算好的指纹（**还未写库**）。
///
/// 拆分动机：8 个 fp worker 各自连库逐首写，写-写竞争出
/// `database is locked`（code=5，实测 1 次/分钟），失败重试还要重算指纹。
/// 改为「并行算 + 串行写」：计算阶段只读，写统一交给一条线程。
#[derive(Debug, Clone)]
pub struct FpOutcome {
    pub id: i64,
    pub kind: &'static str,
    pub fp: String,
    pub compressed: Option<String>,
    pub size: u64,
    /// chromaprint 顺带算出的时长（>0 时写线程补写 duration_sec）
    pub new_duration: Option<i64>,
    pub file_gone: bool,
    pub prev_retry: i64,
}

/// 并行阶段：只读库 + 读文件 + 算指纹，**不写库**。
pub fn compute_one(
    conn: &Connection,
    music_dir: Option<&Path>,
    id: i64,
    gov: Option<&std::sync::Mutex<crate::iogov::IoGovernor>>,
) -> FpOutcome {
    let t_start = std::time::Instant::now();
    let path = track_path(conn, id, music_dir).map(|(_, p)| p);
    let t_resolved = std::time::Instant::now();
    let mut compressed: Option<String> = None;
    let mut new_duration: Option<i64> = None;
    let (kind, fp, size) = match path.as_deref().filter(|p| exists_with_timeout(p)) {
        Some(p) => match chromaprint_once(p, track_duration(conn, id), gov) {
            Some((fp, dur)) => {
                if dur > 0 {
                    new_duration = Some(dur as i64);
                }
                compressed = Some(fp.clone());
                ("chromaprint", fp, 0u64)
            }
            None => match tag_fingerprint(conn, id) {
                Some(fp) => ("acoustid", fp, 0u64),
                None => {
                    let p = p.to_path_buf();
                    match crate::watchdog::run_with_timeout(
                        crate::watchdog::WatchdogKind::ContentFp,
                        crate::watchdog::CONTENT_FP_TIMEOUT_SECS,
                        move || content_fp(&p),
                    ) {
                        Ok(Ok((fp, size))) => ("content", fp, size),
                        _ => ("missing", String::new(), 0),
                    }
                }
            },
        },
        None => match tag_fingerprint(conn, id) {
            Some(fp) => ("acoustid", fp, 0u64),
            None => ("missing", String::new(), 0),
        },
    };
    let t_calc = std::time::Instant::now();
    let file_gone = path
        .as_deref()
        .map(|p| !exists_with_timeout(p))
        .unwrap_or(true);
    let prev_retry: i64 = conn
        .query_row(
            "SELECT coalesce(fp_retry, 0) FROM track WHERE id = ?1",
            rusqlite::params![id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 采样打点：搞清时间花在读文件还是算指纹
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        if SEQ.fetch_add(1, Ordering::Relaxed).is_multiple_of(5) {
            tracing::info!(
                track_id = id,
                resolve_ms = (t_resolved - t_start).as_millis() as u64,
                calc_ms = (t_calc - t_resolved).as_millis() as u64,
                kind,
                "fp timing"
            );
        }
    }
    FpOutcome {
        id,
        kind,
        fp,
        compressed,
        size,
        new_duration,
        file_gone,
        prev_retry,
    }
}

/// 串行阶段：把算好的指纹写库（由**唯一**的写线程调用，写-写零竞争）。
pub fn write_one(conn: &Connection, o: &FpOutcome) -> Result<FpBatch, rusqlite::Error> {
    let mut rep = FpBatch::default();
    let failed = o.kind == "missing";
    let max_retry = 5i64;
    let status = match o.kind {
        "chromaprint" => "chromaprint",
        "acoustid" => "acoustid",
        "content" => "content",
        _ => {
            if !o.file_gone && o.prev_retry + 1 < max_retry {
                "pending" // 瞬时失败：留待重试
            } else {
                "missing"
            }
        }
    };
    let retry_after = if failed && status == "pending" {
        o.prev_retry + 1
    } else if failed {
        o.prev_retry
    } else {
        0
    };
    if let Some(dur) = o.new_duration {
        let _ = conn.execute(
            "UPDATE track SET duration_sec = ?2 WHERE id = ?1 AND COALESCE(duration_sec,0) = 0",
            rusqlite::params![o.id, dur],
        );
    }
    conn.execute(
        "INSERT INTO fingerprint (track_id, kind, fp, fp_compressed, source_bytes, computed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, unixepoch())
         ON CONFLICT(track_id) DO UPDATE SET
           kind = excluded.kind, fp = excluded.fp,
           fp_compressed = COALESCE(excluded.fp_compressed, fingerprint.fp_compressed),
           source_bytes = excluded.source_bytes, computed_at = excluded.computed_at",
        rusqlite::params![o.id, o.kind, o.fp, o.compressed, o.size as i64],
    )?;
    conn.execute(
        "UPDATE track SET fp_status = ?2, fp_retry = ?3 WHERE id = ?1",
        rusqlite::params![o.id, status, retry_after],
    )?;
    rep.computed = 1;
    match o.kind {
        "chromaprint" => rep.chromaprint = 1,
        "acoustid" => rep.acoustid = 1,
        "content" => rep.content = 1,
        _ => rep.missing = 1,
    }
    Ok(rep)
}

/// 处理一批待算指纹的曲目；返回本批统计。
#[allow(dead_code)]
pub fn run_batch(
    conn: &Connection,
    music_dir: Option<&Path>,
    limit: i64,
) -> Result<FpBatch, rusqlite::Error> {
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare(
            // 优先给「已有真实标签」的曲目算指纹：这些曲目能立刻进入刮削，
            // 用户几小时内就能看到成果；只剩推断标签的先排后面。
            // MT_SCOPE_PREFIX 可把处理范围限定到某个目录（例如某个歌手的文件夹），
            // 让用户先跑一部分验证效果，而不是等全库跑完。
            "SELECT t.id FROM track t
             LEFT JOIN tag g ON g.track_id = t.id
             WHERE (t.fp_status IS NULL OR t.fp_status = 'pending' OR t.fp_status = 'none')
               AND (?2 = '' OR t.rel_path LIKE ?2 || '%')
             ORDER BY
               CASE WHEN g.track_id IS NOT NULL
                     AND coalesce(g.extras_json,'') NOT LIKE '%InferredFrom%'
                     AND coalesce(g.extras_json,'') NOT LIKE '%UnreadableFormat%'
                    THEN 0 ELSE 1 END,
               t.id
             LIMIT ?1",
        )?;
        let scope = std::env::var("MT_SCOPE_PREFIX").unwrap_or_default();
        let it = stmt.query_map(params![limit, scope], |r| r.get(0))?;
        it.filter_map(Result::ok).collect()
    };
    let mut rep = FpBatch::default();
    if ids.is_empty() {
        return Ok(rep);
    }

    let tx = conn.unchecked_transaction()?;
    for id in ids {
        // 1) 标准 Chromaprint（fpcalc）→ 2) 内嵌 AcoustID → 3) 内容指纹兜底
        let path = track_path(&tx, id, music_dir).map(|(_, p)| p);
        let mut compressed: Option<String> = None;
        let (kind, fp, size) = match path.as_deref().filter(|p| exists_with_timeout(p)) {
            Some(p) => match chromaprint_once(p, track_duration(&tx, id), None) {
                Some((fp, dur)) => {
                    // AcoustID 需要时长参与匹配；duration=0 会导致一直"没有匹配结果"
                    if dur > 0 {
                        let _ = conn.execute(
                            "UPDATE track SET duration_sec = ?2 WHERE id = ?1 AND COALESCE(duration_sec,0) = 0",
                            rusqlite::params![id, dur],
                        );
                    }
                    compressed = Some(fp.clone());
                    ("chromaprint", fp, 0u64)
                }
                None => match tag_fingerprint(&tx, id) {
                    Some(fp) => ("acoustid", fp, 0u64),
                    None => match content_fp(p) {
                        Ok((fp, size)) => ("content", fp, size),
                        Err(_) => ("missing", String::new(), 0),
                    },
                },
            },
            // 文件不在了，但标签里带 AcoustID/Chromaprint 时仍然保留指纹
            None => match tag_fingerprint(&tx, id) {
                Some(fp) => ("acoustid", fp, 0u64),
                None => ("missing", String::new(), 0),
            },
        };
        let status = match kind {
            "chromaprint" => "chromaprint",
            "acoustid" => "acoustid",
            "content" => "content",
            _ => "missing",
        };
        tx.execute(
            "INSERT INTO fingerprint (track_id, kind, fp, fp_compressed, source_bytes, computed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, unixepoch())
             ON CONFLICT(track_id) DO UPDATE SET
               kind = excluded.kind, fp = excluded.fp,
               fp_compressed = COALESCE(excluded.fp_compressed, fingerprint.fp_compressed),
               source_bytes = excluded.source_bytes, computed_at = excluded.computed_at",
            params![id, kind, fp, compressed, size as i64],
        )?;
        tx.execute(
            "UPDATE track SET fp_status = ?2 WHERE id = ?1",
            params![id, status],
        )?;
        rep.computed += 1;
        match kind {
            "chromaprint" => rep.chromaprint += 1,
            "acoustid" => rep.acoustid += 1,
            "content" => rep.content += 1,
            _ => rep.missing += 1,
        }
    }
    tx.commit()?;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("fp-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn setup(dir: &Path) -> Connection {
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', ?1)",
            params![dir.to_string_lossy()],
        )
        .unwrap();
        conn
    }

    #[test]
    fn content_fingerprint_is_stable_and_distinct() {
        let d = tmp("content");
        let conn = setup(&d);
        for (id, name, body) in [
            (1, "a.flac", b"A".repeat(1000)),
            (2, "b.flac", b"B".repeat(1000)),
        ] {
            let p = d.join(name);
            let mut f = std::fs::File::create(&p).unwrap();
            f.write_all(&body).unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, ?3, 1, 0, 1)",
                params![id, name, body.len() as i64],
            )
            .unwrap();
        }
        let rep = run_batch(&conn, Some(&d), 10).unwrap();
        assert_eq!(rep.content, 2);
        let fp = |id: i64| -> String {
            conn.query_row(
                "SELECT fp FROM fingerprint WHERE track_id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_ne!(fp(1), fp(2), "不同内容应得到不同指纹");
        // 再算一次结果一致（幂等）
        let before = fp(1);
        enqueue_all(&conn).unwrap();
        run_batch(&conn, Some(&d), 10).unwrap();
        assert_eq!(before, fp(1));

        let st = state(&conn).unwrap();
        assert_eq!(st.done, 2);
        assert_eq!(st.pending, 0);
        drop(conn);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn truncation_only_for_formats_that_tolerate_it() {
        // mp3 逐帧解码，砍哪都不报错 → 可以截断
        let mp3 = Path::new("a.mp3");
        let n = head_bytes_for_fpclac(mp3, 10 * 1024 * 1024, Some(240)).expect("mp3 应可截断");
        assert!(n < 10 * 1024 * 1024, "mp3 应少于整份: {n}");

        // flac 带帧校验，实测一半概率报错，失败还要整份重拷 → 不如不截
        for ext in ["flac", "ape", "wv"] {
            let p = Path::new("a.flac");
            let with_ext = p.with_extension(ext);
            assert!(
                head_bytes_for_fpclac(&with_ext, 30 * 1024 * 1024, Some(240)).is_none(),
                "{ext} 不应截断"
            );
        }

        // 无时长也要能给出保守估计（mp3 走码率兜底）
        assert!(head_bytes_for_fpclac(mp3, 10 * 1024 * 1024, None).is_some());
    }

    #[test]
    fn moov_detection() {
        // iTunes 写出的 m4a：ftyp + moov 在头部
        let mut head = Vec::new();
        head.extend_from_slice(&32u32.to_be_bytes());
        head.extend_from_slice(b"ftypM4A ");
        head.extend_from_slice(&[0u8; 24]);
        head.extend_from_slice(&8u32.to_be_bytes());
        head.extend_from_slice(b"moov");
        assert!(moov_in_head(&head), "头部有 moov 应判定为可截断");

        // ffmpeg 默认写出顺序：mdat 先，moov 在尾部
        let mut tail_moov = Vec::new();
        tail_moov.extend_from_slice(&32u32.to_be_bytes());
        tail_moov.extend_from_slice(b"ftypisom");
        tail_moov.extend_from_slice(&[0u8; 24]);
        tail_moov.extend_from_slice(&8u32.to_be_bytes());
        tail_moov.extend_from_slice(b"mdat");
        assert!(!moov_in_head(&tail_moov), "moov 不在头部时应判定为不可截断");
    }

    #[test]
    fn embedded_acoustid_is_preferred() {
        let d = tmp("acoustid");
        let conn = setup(&d);
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
             VALUES (1, 1, 'a.flac', 'a.flac', 10, 1, 0, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json, tags_hash)
             VALUES (1, 'T', '{\"ACOUSTID_FINGERPRINT\":\"AQADtEmiSJKSKUlJSUlJSUlJSUlJ\"}', 'h')",
            [],
        )
        .unwrap();
        let rep = run_batch(&conn, Some(&d), 10).unwrap();
        assert_eq!(rep.acoustid, 1);
        let (kind, fp): (String, String) = conn
            .query_row(
                "SELECT kind, fp FROM fingerprint WHERE track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "acoustid");
        assert!(fp.starts_with("a:"));

        // 文件不存在且没有内嵌指纹 → missing
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
             VALUES (2, 1, 'gone.flac', 'gone.flac', 10, 1, 0, 1)",
            [],
        )
        .unwrap();
        let rep2 = run_batch(&conn, Some(&d), 10).unwrap();
        assert_eq!(rep2.missing, 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(d);
    }
}
