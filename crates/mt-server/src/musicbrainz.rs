//! MusicBrainz 录音查询：AcoustID 给出 recording id 后，到这里取正式元数据。
//!
//! 约定（必须遵守，否则会被封）：
//! - User-Agent 必须带应用标识与联系方式
//! - 每秒最多 1 次请求（recording 与 release 查询共用 mt-sources 的进程级 1 req/s 预算）
//! - 结果缓存 30 天（录音元数据几乎不变）

use std::path::Path;

use rusqlite::{Connection, params};

/// User-Agent 使用 mt-sources 的统一标识（项目名 / 版本 / 可联系地址），
/// 与 release 搜索共用一个常量，避免两条查询链漂移（#36）。
const UA: &str = mt_sources::musicbrainz::MB_USER_AGENT;

/// recording 查询等待 MB 速率名额；与 release 搜索共用同一个进程级限流器。
/// 原来这里是独立的 LAST_CALL 门闩 + 1100ms，等于两套互不相识的锁，
/// 并发 worker 会绕过对方的预算（#36）。
fn mb_rate() -> std::sync::Arc<mt_sources::rate::RateLimiter> {
    mt_sources::musicbrainz::shared_rate()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MbRecording {
    pub recording_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// 录音所属的第一个发行（作为专辑建议）
    pub album: Option<String>,
    pub year: Option<i32>,
}

fn cache_key(recording_id: &str) -> String {
    format!("mb.recording.{recording_id}")
}

fn cached(conn: &Connection, recording_id: &str) -> Option<MbRecording> {
    let raw: String = conn
        .query_row(
            "SELECT value FROM preference WHERE key = ?1",
            params![cache_key(recording_id)],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&raw).ok()
}

fn store(conn: &Connection, rec: &MbRecording) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(rec).unwrap_or_default();
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![cache_key(&rec.recording_id), raw],
    )?;
    Ok(())
}

/// MusicBrainz 繁忙熔断：连续 503 时整批任务暂停，而不是每首各退避 30 秒。
/// 实测每首退避 3+10+20 秒，整批吞吐掉到 2 首/分钟。
static BUSY_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 还需要等待多少秒（None 表示服务正常）。
pub fn busy_remaining() -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let until = BUSY_UNTIL.load(std::sync::atomic::Ordering::Relaxed);
    if until > now { Some(until - now) } else { None }
}

/// 标记「MusicBrainz 暂时不可用」，一段时间内所有批次都跳过它。
///
/// 除了 HTTP 503，**连接失败/超时**也要标记：整站不可达时，不标记的话每个曲目
/// 都要白等一次超时（实测「匹配」按钮从 8 秒降到 0.3 秒就差这一下）。
pub(crate) fn mark_busy(secs: u64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    BUSY_UNTIL.store(now + secs, std::sync::atomic::Ordering::Relaxed);
    tracing::warn!(secs, "musicbrainz busy: pausing whole batch");
}

/// 测试隔离：进程级熔断状态 `BUSY_UNTIL` 会被 503 用例写上（熔断 60 秒），
/// 同进程里读 `busy_remaining()` 的路径（`api_match`、`api_metrics`、
/// `textsource`）随之看到「MB 繁忙」。
///
/// 守卫的**实际**保证只有两条（R382-02，不要把承诺说大）：
/// 1. 持锁期间不会有**另一个持锁的写方**（目前只有 503 用例）把状态改成未来时间点；
/// 2. 拿锁与释放时把状态复位成「不繁忙」。
///
/// 读点本身不拿这把锁，仍可能与 503 用例并发——它只够钉住「持锁的这条请求看到的是
/// 非繁忙」，不足以保证读点在整个进程里都看不到繁忙。
#[cfg(test)]
pub(crate) struct BusyStateGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for BusyStateGuard {
    fn drop(&mut self) {
        BUSY_UNTIL.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 取熔断状态的独占守卫：拿锁期间状态被复位，释放时同样复位。
///
/// R382-03：守卫持的是 `!Send` 的 `std::sync::MutexGuard`，只能跨 `.await` 用在
/// `#[tokio::test]` 的 current-thread 运行时里。若把持有它的用例改成
/// `#[tokio::test(flavor = "multi_thread")]`，需要改用 `tokio::sync::Mutex`
/// （`.lock().await`）或 `blocking_lock()`，否则编译不过/会阻塞运行时线程。
#[cfg(test)]
pub(crate) fn busy_state_guard() -> BusyStateGuard {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    BUSY_UNTIL.store(0, std::sync::atomic::Ordering::Relaxed);
    BusyStateGuard { _lock: lock }
}

/// recording 查询唯一的出网工厂：按 `musicbrainz` 源解析代理（界面 > 环境变量 > 直连）。
/// 回归测试直接断言它解析到该源代理，防止调用点接回 `UreqClient::default()`（直连）。
fn mb_http_client() -> mt_sources::UreqClient {
    mt_sources::UreqClient::for_source_with_timeout("musicbrainz", 20_000)
}

/// 查一个录音（带缓存与限流）。失败时给出可读原因。
pub fn recording(conn: &Connection, recording_id: &str) -> Result<MbRecording, String> {
    recording_with(conn, recording_id, &mb_http_client())
}

/// 可注入客户端的录音查询；状态码、退避与重试语义与直连实现保持一致。
fn recording_with<C: mt_sources::http::HttpGetWithStatus>(
    conn: &Connection,
    recording_id: &str,
    client: &C,
) -> Result<MbRecording, String> {
    recording_with_sleep(conn, recording_id, client, std::thread::sleep)
}

/// 与 `recording_with` 相同，但 sleep 可注入（测试用，不真的等待 60 秒）。
/// 与 AcoustID 的 `lookup_online_with_sleep` 采用同一个测试接缝。
fn recording_with_sleep<C: mt_sources::http::HttpGetWithStatus>(
    conn: &Connection,
    recording_id: &str,
    client: &C,
    mut sleep: impl FnMut(std::time::Duration),
) -> Result<MbRecording, String> {
    if let Some(hit) = cached(conn, recording_id) {
        return Ok(hit);
    }
    // #102 AC1：MB 整源被关掉时，录音补全（`/api/match` 的指纹路径就在这里补专辑/年份）
    // 不得出网。判定放在缓存命中之后、出网之前：与 `albumsource::lookup_with` 同一条
    // 「只挡出网、不改既有缓存语义」的口径，并复用既有的「源不可用」Err 降级路径
    // （调用方 `matcher::fingerprint_cand` 本来就把 Err 当成「MB 不可达，沿用 AcoustID 字段」）。
    if !crate::config::mb_source_enabled(conn) {
        tracing::debug!(recording_id, "MB 已关闭，跳过录音查询");
        return Err("MusicBrainz 源已关闭（跳过录音查询）".to_string());
    }
    let url = format!(
        "https://musicbrainz.org/ws/2/recording/{}?inc=artist-credits+releases&fmt=json",
        urlencode(recording_id)
    );
    let headers = [
        ("User-Agent", UA),
        ("Accept", "application/json"),
        ("Connection", "close"),
    ];
    // MusicBrainz 对高频调用会返回 503/429。真实库动辄几万首，
    // 不退避就会把整批标成 failed，看起来像"刮削坏了"。
    let mut attempt = 0u32;
    let body = loop {
        attempt += 1;
        mb_rate().wait();
        let resp = client.get_status(&url, &headers);
        match resp {
            Ok(mt_sources::http::HttpReply { status, body, .. })
                if (200..300).contains(&status) =>
            {
                BUSY_UNTIL.store(0, std::sync::atomic::Ordering::Relaxed);
                break body;
            }
            // #87：首请求带 Retry-After 时必须按服务端指示退避重试，不能被熔断分支短路。
            // 仅在服务端没有给 Retry-After 时保留既有的「首次繁忙即熔断 60s」语义（#81/#82）。
            Ok(mt_sources::http::HttpReply {
                status,
                retry_after_secs,
                ..
            }) if (status == 503 || status == 429)
                && attempt == 1
                && retry_after_secs.is_none() =>
            {
                mark_busy(60);
                return Err(format!("MusicBrainz 繁忙（HTTP {status}），已暂停 60 秒"));
            }
            Ok(mt_sources::http::HttpReply {
                status,
                body,
                retry_after_secs,
            }) if (status == 503 || status == 429) && attempt < 4 => {
                // 服务端给了 Retry-After 就按它等待（issue #32），否则退回既有阶梯。
                let wait = retry_after_secs
                    .unwrap_or(match attempt {
                        1 => 3,
                        2 => 10,
                        _ => 20,
                    })
                    // R16-F85-2：代理可能返回超大值（甚至 u64::MAX），封顶避免 worker 永久挂起。
                    .min(60);
                tracing::warn!(
                    status = status,
                    attempt,
                    wait_sec = wait,
                    body = %body.chars().take(160).collect::<String>(),
                    "musicbrainz busy, backing off"
                );
                sleep(std::time::Duration::from_secs(wait));
            }
            // #87：带 Retry-After 的 503/429 重试耗尽后也必须熔断，避免整批继续打 MB。
            Ok(mt_sources::http::HttpReply { status, .. }) if status == 503 || status == 429 => {
                mark_busy(60);
                return Err(format!(
                    "MusicBrainz 繁忙（HTTP {status}），重试后仍不可用，已暂停 60 秒"
                ));
            }
            Ok(mt_sources::http::HttpReply { status, .. }) => {
                tracing::warn!(status = status, attempt, "musicbrainz http error");
                return Err(format!("MusicBrainz 返回 HTTP {status}"));
            }
            Err(mt_sources::http::HttpError::Transport(e)) if attempt < 4 => {
                // TLS 握手被对端断开、连接重置都很常见，重试通常就好了
                tracing::warn!(error = %e, attempt, "musicbrainz transport error, retrying");
                sleep(std::time::Duration::from_secs(match attempt {
                    1 => 2,
                    2 => 5,
                    _ => 10,
                }));
            }
            Err(mt_sources::http::HttpError::Transport(e)) => {
                tracing::warn!(error = %e, attempt, "musicbrainz transport error");
                return Err(format!("请求 MusicBrainz 失败：{e}"));
            }
            Err(mt_sources::http::HttpError::Status(code)) => {
                return Err(format!("MusicBrainz 返回 HTTP {code}"));
            }
            Err(mt_sources::http::HttpError::NotFound) => {
                // get_status 正常把 404 放进 HttpReply；这里只兜住注入客户端直接报错的情形，
                // 语义与上面「HTTP 404」分支一致。
                return Err("MusicBrainz 返回 HTTP 404".to_string());
            }
        }
    };

    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("解析 MusicBrainz 响应失败：{e}"))?;
    let title = v
        .get("title")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let artist = v
        .get("artist-credit")
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|a| a.get("name"))
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let release = v
        .get("releases")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first());
    let album = release
        .and_then(|r| r.get("title"))
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    // 发行日期 "2005-03-15" → 年份
    let year = release
        .and_then(|r| r.get("date"))
        .and_then(|x| x.as_str())
        .and_then(|s| s.get(0..4))
        .and_then(|y| y.parse::<i32>().ok());

    let rec = MbRecording {
        recording_id: recording_id.to_string(),
        title,
        artist,
        album,
        year,
    };
    if rec.title.is_none() && rec.artist.is_none() {
        return Err("MusicBrainz 没有返回可用的标题/艺术家".into());
    }
    let _ = store(conn, &rec);
    Ok(rec)
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b',' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 一条字段建议：当前值 → 建议值（相同时不产生建议）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Proposal {
    /// 只是繁体/简体写法不同（归一化后完全一致），不是真正的信息修正
    #[serde(default)]
    pub script_only: bool,
    pub field: String,
    pub from: Option<String>,
    pub to: String,
    pub source: String,
    /// 同一字段的其它来源候选（#98）。顶层仍是首个候选，旧消费方不改也能读；
    /// 为空时序列化**省略**该键（`skip_serializing_if = "Vec::is_empty"`，保持单源提案旧 JSON 形状），
    /// 旧记录缺这个键时按空数组处理（`serde(default)`）。
    /// 注意：与 `mt_core::fusion::FieldCandidate::alternatives` 不同——那里是普通
    /// `#[serde(default)]`，空数组也始终写出；两处序列化契约刻意不同，别照抄注释。
    /// 另外，`FieldCandidate` 还有一路 payload-only 用途：`ProposeOutcome::evidence`
    /// 把它持久化/回传给客户端，消费方待 #99，当前不参与任何自动写入；
    /// 它和 mt-api 的 `FieldEvidenceDto` 也不是同一个模型。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<mt_core::FieldCandidate>,
}

/// 把 MB 元数据与本地标签比对，产出可确认的改动建议。
pub fn proposals(
    mb: &MbRecording,
    current_title: Option<&str>,
    current_artist: Option<&str>,
    current_album: Option<&str>,
    current_year: Option<i32>,
) -> Vec<Proposal> {
    let mut out = Vec::new();
    let same = |a: Option<&str>, b: &str| a.map(|x| x.trim()) == Some(b.trim());
    if let Some(t) = mb.title.as_deref().filter(|t| !t.trim().is_empty())
        && !same(current_title, t)
    {
        out.push(Proposal {
            field: "title".into(),
            from: current_title.map(|s| s.to_string()),
            to: t.to_string(),
            source: "musicbrainz".into(),
            script_only: false,
            alternatives: Vec::new(),
        });
    }
    if let Some(a) = mb.artist.as_deref().filter(|t| !t.trim().is_empty())
        && !same(current_artist, a)
        // 与**已知歌手**矛盾时不采用这条建议。
        // 实测：《屋檐-陆云舟_苏晚》是陆云舟/苏晚对唱，MB 返回的合作者「蘇晚」
        // 被当成新的艺术家写进建议——曲目本来就有歌手，这条会把人带偏。
        // 判定用同一套脚本归一（简繁/大小写/后缀），不做逐字比较。
        && match current_artist.map(str::trim).filter(|s| !s.is_empty()) {
            Some(known) => {
                // 还要排除「用主歌手覆盖合作歌手列表」：`陆云舟 许知夏` → `陸雲舟`
                // 归一后前者包含后者，same_artist 会放行，但这是**信息变少**，
                // 不该作为建议（反向的补全才值得建议）。
                crate::qqsource::same_artist(known, a)
                    && !crate::qqsource::loses_artist_info(known, a)
            }
            None => true,
        }
    {
        out.push(Proposal {
            field: "artist".into(),
            from: current_artist.map(|s| s.to_string()),
            to: a.to_string(),
            source: "musicbrainz".into(),
            script_only: false,
            alternatives: Vec::new(),
        });
    }
    if let Some(al) = mb.album.as_deref().filter(|t| !t.trim().is_empty())
        && !same(current_album, al)
        // 现有专辑名可用时以它为准：现场/合辑/自建整理目录的专辑名就是权威，
        // 源的录音室专辑盖上去会打乱分组（实测 18 条专辑建议全错）。
        && crate::qqsource::album_needs_source(current_album)
    {
        out.push(Proposal {
            field: "album".into(),
            from: current_album.map(|s| s.to_string()),
            to: al.to_string(),
            source: "musicbrainz".into(),
            script_only: false,
            alternatives: Vec::new(),
        });
    }
    if let Some(y) = mb.year
        && current_year != Some(y)
    {
        out.push(Proposal {
            field: "year".into(),
            from: current_year.map(|v| v.to_string()),
            to: y.to_string(),
            source: "musicbrainz".into(),
            script_only: false,
            alternatives: Vec::new(),
        });
    }
    // 源站（MusicBrainz）多为繁体，而本地标签常是简体：这种「差异」不是修正，
    // 只是用字不同。标出来让用户自己决定要不要改，避免整库被无意义地改成繁体。
    for p in out.iter_mut() {
        if let Some(from) = p.from.as_deref() {
            p.script_only = mt_core::search::normalized(from) == mt_core::search::normalized(&p.to);
        }
    }
    out
}

/// 供测试/诊断：缓存路径是否存在（避免误判"没缓存"）
#[allow(dead_code)]
pub fn cache_dir_hint(_data_dir: &Path) -> &'static str {
    "preference 表：mb.recording.<id>"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 评审回归：`alternatives` 用 `skip_serializing_if = "Vec::is_empty"`，
    /// 空数组在序列化时被省略；旧记录没有这个键时按空数组处理。
    /// 这里锁定真实 serde 行为，防止注释再次漂移（尤其是与 mt-core/fusion.rs
    /// 里「普通 `#[serde(default)]`、始终写出」的 FieldCandidate 做对比时）。
    #[test]
    fn proposal_alternatives_omitted_when_empty_and_defaulted_when_absent() {
        let proposal = Proposal {
            script_only: false,
            field: "year".into(),
            from: None,
            to: "1993".into(),
            source: "musicbrainz".into(),
            alternatives: Vec::new(),
        };

        // 空 alternatives：序列化时省略该键（不是写出 `[]`）。
        let json = serde_json::to_value(&proposal).expect("proposal serializes");
        assert!(
            json.get("alternatives").is_none(),
            "空的 alternatives 应被省略，实际 JSON: {json}"
        );

        // 非空时仍写出该键，旧消费方照读顶层候选。
        let with_alt = Proposal {
            alternatives: vec![mt_core::FieldCandidate {
                field: "year".into(),
                source: "discogs".into(),
                to: Some("1994".into()),
                score: None,
                alternatives: Vec::new(),
            }],
            ..proposal
        };
        let json = serde_json::to_value(&with_alt).expect("proposal serializes");
        assert!(
            json.get("alternatives").is_some(),
            "非空的 alternatives 应写出，实际 JSON: {json}"
        );

        // 旧记录没有 alternatives 键时按空数组处理。
        let decoded: Proposal = serde_json::from_str(
            r#"{"script_only":false,"field":"year","from":null,"to":"1993","source":"musicbrainz"}"#,
        )
        .expect("旧记录没有 alternatives 键也应能反序列化");
        assert!(
            decoded.alternatives.is_empty(),
            "缺失的 alternatives 应默认为空数组"
        );
    }

    #[test]
    fn proposals_only_include_real_changes() {
        let mb = MbRecording {
            recording_id: "r1".into(),
            title: Some("划破长夜".into()),
            artist: Some("Echowave".into()),
            album: Some("风暴夜".into()),
            year: Some(1993),
        };
        // 全都不同 → 4 条建议
        let p = proposals(&mb, Some("划破长夜 (Live)"), None, None, None);
        assert_eq!(p.len(), 4);
        assert_eq!(p[0].field, "title");
        // 完全一致 → 0 条
        let p = proposals(
            &mb,
            Some("划破长夜"),
            Some("Echowave"),
            Some("风暴夜"),
            Some(1993),
        );
        assert!(p.is_empty(), "一致时不应有建议，实际 {p:?}");
        // 只差年份
        let p = proposals(
            &mb,
            Some("划破长夜"),
            Some("Echowave"),
            Some("风暴夜"),
            Some(2005),
        );
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].field, "year");
        assert_eq!(p[0].to, "1993");
    }

    // ---- #61: recording 查询必须走 musicbrainz 代理（回归） ----
    struct FakeMbGet {
        status: u16,
        body: String,
        retry_after_secs: Option<u64>,
        calls: std::sync::atomic::AtomicUsize,
        seen_url: std::sync::Mutex<String>,
    }

    impl FakeMbGet {
        fn new(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.to_string(),
                retry_after_secs: None,
                calls: std::sync::atomic::AtomicUsize::new(0),
                seen_url: std::sync::Mutex::new(String::new()),
            }
        }
    }

    impl mt_sources::http::HttpGet for FakeMbGet {
        /// recording 路径只读状态码（`get_status`）；本方法不该被调用。
        fn get(
            &self,
            _url: &str,
            _headers: &[(&str, &str)],
        ) -> Result<String, mt_sources::http::HttpError> {
            Err(mt_sources::http::HttpError::Transport(
                "FakeMbGet 只实现 get_status".into(),
            ))
        }

        fn get_status(
            &self,
            url: &str,
            headers: &[(&str, &str)],
        ) -> Result<mt_sources::http::HttpReply, mt_sources::http::HttpError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.seen_url.lock().unwrap_or_else(|e| e.into_inner()) = url.to_string();
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| *k == "User-Agent" && v.contains("MusicShelf")),
                "User-Agent 必须保留"
            );
            Ok(mt_sources::http::HttpReply {
                status: self.status,
                body: self.body.clone(),
                retry_after_secs: self.retry_after_secs,
            })
        }
    }

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.execute_batch(
            "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);",
        )
        .expect("schema");
        conn
    }

    #[test]
    fn recording_uses_the_shared_mb_rate_budget_and_single_ua() {
        assert!(
            std::sync::Arc::ptr_eq(&mb_rate(), &mt_sources::musicbrainz::shared_rate()),
            "recording 查询必须复用 release 搜索的进程级 1 req/s 预算"
        );
        assert_eq!(
            UA,
            mt_sources::musicbrainz::MB_USER_AGENT,
            "两条查询链的 User-Agent 必须一致（项目名/版本/可联系地址）"
        );
    }

    #[test]
    fn recording_uses_injected_client_and_parses_body() {
        let conn = test_conn();
        let fake = FakeMbGet::new(
            200,
            r#"{"title":"晚风","artist-credit":[{"name":"陆云舟"}],"releases":[{"title":"晨雾岭","date":"2003-09-01"}]}"#,
        );
        let rec = recording_with(&conn, "r-61", &fake).expect("recording");
        assert_eq!(rec.title.as_deref(), Some("晚风"));
        assert_eq!(rec.artist.as_deref(), Some("陆云舟"));
        assert_eq!(rec.album.as_deref(), Some("晨雾岭"));
        assert_eq!(rec.year, Some(2003));
        assert_eq!(fake.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            fake.seen_url
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains("musicbrainz.org/ws/2/recording/r-61")
        );
    }

    #[test]
    fn recording_preserves_503_busy_semantics() {
        // 本用例会把进程级 `BUSY_UNTIL` 写上 60 秒；不独占并复位的话，同进程里
        // 读 `busy_remaining()` 的其它用例会串扰（issue #378 / M-372-2）。
        let _busy = busy_state_guard();
        let conn = test_conn();
        let fake = FakeMbGet::new(503, "busy");
        let err = recording_with(&conn, "r-busy", &fake).expect_err("must fail on 503");
        assert!(err.contains("503"), "err={err}");
        assert_eq!(fake.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// issue #102 AC1：MB 关闭后 `/api/match` 的**录音补全**（指纹路径的
    /// `matcher::fingerprint_cand` → 本函数）不得出网。
    ///
    /// 观测方式：注入客户端 `FakeMbGet` 的 calls 计数（本文件既有手法）；
    /// 对照组（MB 开启）必须是 1，证明这个 0 不是「替换客户端根本不会被调用」。
    #[test]
    fn mb_off_skips_recording_lookup_without_request() {
        let body = r#"{"title":"晚风","artist-credit":[{"name":"陆云舟"}],"releases":[{"title":"晨雾岭","date":"2003-09-01"}]}"#;

        let off = test_conn();
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = false;
        crate::sources::save(&off, &list).expect("保存源开关");
        assert_eq!(
            crate::config::source_enabled(&off, "musicbrainz"),
            Some(false)
        );
        let fake = FakeMbGet::new(200, body);
        let err = recording_with(&off, "r-off", &fake).expect_err("MB 关闭后不得返回录音");
        assert_eq!(
            fake.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "MB 关闭后不得发起录音查询"
        );
        assert!(err.contains("关闭"), "应走既有「源不可用」降级：{err}");

        // 对照组：MB 开启时同一 seam 必须真的请求一次
        let on = test_conn();
        assert_eq!(
            crate::config::source_enabled(&on, "musicbrainz"),
            Some(true)
        );
        let fake_on = FakeMbGet::new(200, body);
        let rec = recording_with(&on, "r-on", &fake_on).expect("MB 开启时必须查到录音");
        assert_eq!(
            fake_on.calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "对照组：MB 开启后必须出网一次，证明上面的 0 不是真空断言"
        );
        assert_eq!(rec.title.as_deref(), Some("晚风"));
    }

    /// 按序返回不同状态的状态注入客户端（#87：验证首次 503 也读取 Retry-After 重试）。
    struct SeqMbGet {
        replies: std::sync::Mutex<Vec<(u16, Option<u64>)>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl SeqMbGet {
        fn new(replies: Vec<(u16, Option<u64>)>) -> Self {
            Self {
                replies: std::sync::Mutex::new(replies),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl mt_sources::http::HttpGet for SeqMbGet {
        /// recording 路径只读状态码（`get_status`）；本方法不该被调用。
        fn get(
            &self,
            _url: &str,
            _headers: &[(&str, &str)],
        ) -> Result<String, mt_sources::http::HttpError> {
            Err(mt_sources::http::HttpError::Transport(
                "SeqMbGet 只实现 get_status".into(),
            ))
        }

        fn get_status(
            &self,
            _url: &str,
            headers: &[(&str, &str)],
        ) -> Result<mt_sources::http::HttpReply, mt_sources::http::HttpError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| *k == "User-Agent" && v.contains("MusicShelf")),
                "User-Agent 必须保留"
            );
            // #87：首次 503 带 Retry-After 时不得提前熔断——calls==2 已证明未被短路。
            let mut q = self.replies.lock().unwrap_or_else(|e| e.into_inner());
            let (status, ra) = if q.len() > 1 { q.remove(0) } else { q[0] };
            let body = if (200..300).contains(&status) {
                r#"{"title":"晚风"}"#
            } else {
                "busy"
            };
            Ok(mt_sources::http::HttpReply {
                status,
                body: body.to_string(),
                retry_after_secs: ra,
            })
        }
    }

    #[test]
    fn recording_honors_retry_after_on_first_503() {
        let conn = test_conn();
        // 首次即 503 + Retry-After:1，第二次 200 —— 必须重试成功，而不是被熔断分支短路。
        let fake = SeqMbGet::new(vec![(503, Some(1)), (200, None)]);
        let rec = recording_with(&conn, "r-ra-first", &fake).expect("must retry on first 503");
        assert_eq!(rec.title.as_deref(), Some("晚风"));
        assert_eq!(
            fake.calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "首次 503 必须按 Retry-After 退避重试一次"
        );
    }

    /// #246：真实响应头 `Retry-After: 120` 必须被解析成封顶的 60 秒并保留服务端提示。
    /// 若解析成 `None`，首请求 503 会走 `mark_busy(60)` 熔断分支（违反 #87），
    /// 客户端只被调用 1 次且直接返回 Err。
    #[test]
    fn recording_honors_capped_retry_after_header_on_first_503() {
        let conn = test_conn();
        let hint = mt_sources::http::parse_retry_after_seconds("120", std::time::SystemTime::now());
        assert_eq!(hint, Some(60), "响应头 120 秒必须封顶为 Some(60)");
        let fake = SeqMbGet::new(vec![(503, hint), (200, None)]);
        let sleeps: std::sync::Mutex<Vec<std::time::Duration>> = std::sync::Mutex::new(Vec::new());
        let rec = recording_with_sleep(&conn, "r-ra-cap", &fake, |d| {
            sleeps.lock().unwrap_or_else(|e| e.into_inner()).push(d);
        })
        .expect("首次 503 带 Retry-After: 120 必须退避重试，不能被熔断短路");
        assert_eq!(rec.title.as_deref(), Some("晚风"));
        assert_eq!(
            fake.calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "首请求不得因解析丢掉 Retry-After 而 mark_busy(60)"
        );
        assert_eq!(
            sleeps.into_inner().unwrap_or_else(|e| e.into_inner()),
            vec![std::time::Duration::from_secs(60)],
            "服务端提示必须被遵守，只是按 60 秒绝对上限封顶"
        );
    }

    #[test]
    fn recording_default_client_resolves_musicbrainz_proxy() {
        let _overrides_guard = crate::tests::ProxyOverridesGuard::acquire();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "musicbrainz".to_string(),
            "http://proxy.mb.test:2".to_string(),
        );
        mt_sources::proxy::set_overrides(map);
        assert_eq!(
            mb_http_client().proxy(),
            Some("http://proxy.mb.test:2"),
            "recording 的默认客户端必须解析 musicbrainz 代理"
        );
    }
}
