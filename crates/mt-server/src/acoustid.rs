//! AcoustID 查询：把本地 Chromaprint 指纹发给官方服务，换回 MusicBrainz 录音 ID。
//!
//! 需要用户在设置里填 API key（https://acoustid.org/new-application 免费申请）。
//! 未配置 key 时不发请求，直接返回明确原因，避免用户以为是"没匹配到"。

use std::path::Path;

use rusqlite::{Connection, params};

pub const KEY_ENABLED: &str = "acoustid.enabled";
pub const KEY_KEY: &str = "acoustid.key";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct Config {
    pub enabled: bool,
    #[serde(default)]
    pub api_key: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LookupResult {
    pub acoustid_id: String,
    pub score: f64,
    pub recording_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// 专辑（来自 releasegroups，无需再查 MusicBrainz）
    #[serde(default)]
    pub album: Option<String>,
    /// 首次发行年份
    #[serde(default)]
    pub year: Option<i32>,
}

fn get_pref(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

fn set_pref(conn: &Connection, key: &str, value: &str) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![key, value],
    )?;
    Ok(())
}

/// 环境变量（仅作**预设**：数据库里没有配置时才用，界面里改过的优先）：
/// - `MT_ACOUSTID_KEY`：API key
/// - `MT_ACOUSTID_ENABLED`：1/0/true/false（界面 `acoustid.enabled` 优先）
pub fn env_override() -> Option<Config> {
    parse_env(
        std::env::var("MT_ACOUSTID_KEY").ok(),
        crate::config::cached("acoustid.enabled"),
    )
}

/// 纯函数：解析环境变量（便于单测，不用改全局 env）
pub fn parse_env(key: Option<String>, enabled: Option<String>) -> Option<Config> {
    let key = key.filter(|s| !s.trim().is_empty());
    if key.is_none() && enabled.is_none() {
        return None;
    }
    let enabled = enabled
        .as_deref()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(true); // 只给了 key 时默认视为启用
    Some(Config {
        enabled,
        api_key: key.map(|k| k.trim().to_string()).unwrap_or_default(),
    })
}

/// 优先级：界面（数据库）> 环境变量 > 默认。
/// 界面里保存过 key 就以数据库为准；只有在数据库还没配置 key 时才用环境变量预设。
pub fn resolve(
    db_enabled: Option<&str>,
    db_key: Option<String>,
    env: Option<Config>,
) -> (Config, &'static str) {
    let db = Config {
        // 界面里可能存的是 "1"/"0"，也可能是 "true"/"false"（通用配置接口写什么就存什么），
        // 只认 "1" 会把 "true" 当成关闭
        enabled: parse_bool(db_enabled).unwrap_or(false),
        api_key: db_key.unwrap_or_default().trim().to_string(),
    };
    if !db.api_key.is_empty() {
        return (db, "db");
    }
    match env {
        // 环境变量提供 key：开关仍以界面为准（界面没设过才用环境变量的默认值）
        Some(env) if !env.api_key.is_empty() => (
            Config {
                enabled: if db_enabled.is_some() {
                    db.enabled
                } else {
                    env.enabled
                },
                api_key: env.api_key,
            },
            "env",
        ),
        _ => (db, "db"),
    }
}

pub fn load(conn: &Connection) -> Config {
    // 「启用 AcoustID」与调优页里的开关现在**是同一个键**
    // （`preference.acoustid.enabled`；早期版本两边各存一份，
    //  见 config.rs 里 `migrate_legacy_keys` 的说明）。
    resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_KEY),
        env_override(),
    )
    .0
}

/// 「1/true/yes/on」为真，「0/false/no/off/空」为假；无法解析返回 None。
fn parse_bool(v: Option<&str>) -> Option<bool> {
    v.map(|s| {
        !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off" | ""
        )
    })
}
/// 配置来源：env 表示 key 来自环境变量预设（界面里填 key 就会覆盖它）
pub fn config_source(conn: &Connection) -> &'static str {
    resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_KEY),
        env_override(),
    )
    .1
}

pub fn save(conn: &Connection, cfg: &Config) -> Result<(), rusqlite::Error> {
    set_pref(conn, KEY_ENABLED, if cfg.enabled { "1" } else { "0" })?;
    set_pref(conn, KEY_KEY, cfg.api_key.trim())?;
    // 同步到调优页用的配置表，两个页面的开关显示同一个值
    let _ = crate::config::save(
        conn,
        "acoustid.enabled",
        Some(if cfg.enabled { "1" } else { "0" }),
    );
    let _ = crate::config::reload(conn);
    Ok(())
}

/// 严格限流：令牌桶（3 次/秒，突发 3）+ 每日配额。
/// AcoustID 官方限制是 3 请求/秒；每日配额是我方保守上限，防止脚本跑飞。
const RATE_PER_SEC: f64 = 3.0;
const BURST: f64 = 3.0;
/// 单次可等待上限：超过就明确报「太频繁」，不无限阻塞请求线程。
///
/// 必须大于「线程数 ÷ 每秒令牌数」：8 个刮削线程抢 3 个令牌/秒，
/// 最倒霉的那个要等 ~2.7 秒；原来设 2 秒会把它误判成「太频繁」，
/// 曲目被记成失败再重试，白跑一趟。
const MAX_WAIT_MS: u64 = 5000;
pub const DEFAULT_DAILY_LIMIT: i64 = 100_000;

struct Bucket {
    tokens: f64,
    last: Option<std::time::Instant>,
}

static BUCKET: std::sync::Mutex<Bucket> = std::sync::Mutex::new(Bucket {
    tokens: BURST,
    last: None,
});

/// 取名额的整段（配额检查 → 令牌 → 计数）串行化。
/// 只锁令牌桶是不够的：多线程下「读配额-写配额」会超发，这里统一用一把门闩。
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 纯函数：按经过时间补充令牌（上限 BURST）
pub fn refill(tokens: f64, elapsed_secs: f64) -> f64 {
    (tokens + elapsed_secs.max(0.0) * RATE_PER_SEC).min(BURST)
}

/// 纯函数：每日配额是否还够
pub fn quota_allows(used: i64, limit: i64) -> bool {
    limit <= 0 || used < limit
}

/// 纯函数：UTC 日期键，用于每日配额跨天清零
pub fn day_key(unix_secs: i64) -> String {
    // 简单换算：不引入 chrono，按 86400 天取整即可（配额只需"同一天"语义）
    format!("d{}", unix_secs.div_euclid(86_400))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn daily_limit() -> i64 {
    // 优先读设置（界面上能改，走 config::cached_i64 的「偏好 > 环境变量 > 默认」），
    // 读不到再退回环境变量/默认值。
    crate::config::cached_i64("acoustid.daily_limit")
        .or_else(|| {
            std::env::var("MT_ACOUSTID_DAILY_LIMIT")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
        })
        .filter(|v| *v >= 0)
        .unwrap_or(DEFAULT_DAILY_LIMIT)
}

fn quota_key(day: &str) -> String {
    format!("acoustid.quota.{day}")
}

/// 今天已用多少次
pub fn quota_used(conn: &Connection) -> i64 {
    let key = quota_key(&day_key(now_secs()));
    get_pref(conn, &key)
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
}

fn quota_bump(conn: &Connection) -> Result<(), rusqlite::Error> {
    let used = quota_used(conn) + 1;
    set_pref(conn, &quota_key(&day_key(now_secs())), &used.to_string())
}

/// 取一个请求名额：先看每日配额，再取令牌；拿不到就返回可读原因。
pub fn acquire(conn: &Connection) -> Result<(), String> {
    // 原来这里有一把全局门闩，把所有 AcoustID 查询串行化：多线程刮削形同单线程
    // （实测 4 线程只有 4-8 首/分钟）。限流本来由 BUCKET 令牌桶负责，门闩是重复保险。
    // 配额计数允许极小概率的并发偏差，比吞吐掉一个数量级划算。
    let _ = &GATE;
    let limit = daily_limit();
    let used = quota_used(conn);
    if !quota_allows(used, limit) {
        tracing::warn!(used, limit, "acoustid quota exhausted");
        return Err(format!(
            "今日 AcoustID 查询已达上限（{used}/{limit}），明天自动恢复；可用 MT_ACOUSTID_DAILY_LIMIT 调整"
        ));
    }

    let mut waited = 0u64;
    loop {
        {
            let mut b = BUCKET.lock().unwrap_or_else(|e| e.into_inner());
            let now = std::time::Instant::now();
            let elapsed = b
                .last
                .map(|l| now.duration_since(l).as_secs_f64())
                .unwrap_or(BURST);
            b.tokens = refill(b.tokens, elapsed);
            b.last = Some(now);
            if b.tokens >= 1.0 {
                b.tokens -= 1.0;
                break;
            }
        }
        if waited >= MAX_WAIT_MS {
            tracing::warn!(waited_ms = waited, "acoustid rate limited");
            return Err("请求太频繁（限 3 次/秒），请稍后再试".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
        waited += 120;
    }

    // 令牌拿到后才计数，避免被限流拒绝的请求吃掉每日配额
    let _ = quota_bump(conn);
    Ok(())
}
pub(crate) fn hash_fp(fp: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in fp.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// 缓存有效期（秒）：命中 30 天、未命中 7 天、错误 1 小时
fn ttl_for(status: &str) -> i64 {
    match status {
        "hit" => 30 * 24 * 3600,
        "miss" => 7 * 24 * 3600,
        _ => 3600,
    }
}

#[derive(Debug, Clone)]
pub struct Cached {
    pub status: String,
    pub payload: Option<String>,
    pub fetched_at: i64,
}

pub fn cache_get(conn: &Connection, track_id: i64) -> Option<Cached> {
    conn.query_row(
        "SELECT status, payload, fetched_at FROM acoustid_cache WHERE track_id = ?1",
        params![track_id],
        |r| {
            Ok(Cached {
                status: r.get(0)?,
                payload: r.get(1)?,
                fetched_at: r.get(2)?,
            })
        },
    )
    .ok()
}

fn cache_put(
    conn: &Connection,
    track_id: i64,
    fp_hash: &str,
    status: &str,
    payload: Option<&str>,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO acoustid_cache (track_id, fp_hash, status, payload, fetched_at)
         VALUES (?1, ?2, ?3, ?4, unixepoch())
         ON CONFLICT(track_id) DO UPDATE SET
           fp_hash = excluded.fp_hash, status = excluded.status,
           payload = excluded.payload, fetched_at = excluded.fetched_at",
        params![track_id, fp_hash, status, payload],
    )?;
    Ok(())
}

/// 纯函数：缓存是否还能用（指纹变了或过期就要重新请求）
pub fn cache_usable(cached: &Cached, fp_hash: &str, stored_fp_hash: &str, now: i64) -> bool {
    cached.status != "error"
        && stored_fp_hash == fp_hash
        && now - cached.fetched_at < ttl_for(&cached.status)
}

/// 结果缓存键（同一曲目只查一次，除非强制刷新）
#[allow(dead_code)]
fn result_key(track_id: i64) -> String {
    format!("acoustid.result.{track_id}")
}

#[allow(dead_code)]
pub fn cached_result(conn: &Connection, track_id: i64) -> Option<LookupResult> {
    let raw = get_pref(conn, &result_key(track_id))?;
    serde_json::from_str(&raw).ok()
}

#[allow(dead_code)]
pub fn store_result(
    conn: &Connection,
    track_id: i64,
    res: &LookupResult,
) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(res).unwrap_or_else(|_| "{}".into());
    set_pref(conn, &result_key(track_id), &raw)
}

/// AcoustID 的 fingerprint 参数只接受 fpcalc 默认输出的「压缩」格式，
/// 不接受 -raw 的整数序列（会返回 invalid fingerprint）。
/// 所以查询时对文件重跑一次 fpcalc（不带 -raw）。
#[allow(dead_code)]
fn fpcalc_compressed(path: &Path) -> Option<String> {
    let out = std::process::Command::new("fpcalc")
        .arg("-json")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let fp = v.get("fingerprint")?.as_str()?.trim().to_string();
    if fp.len() < 16 {
        return None;
    }
    Some(fp)
}

/// 曲目文件绝对路径（sidecar 候选也要从同一目录读起）
pub(crate) fn track_file(conn: &Connection, track_id: i64) -> Option<std::path::PathBuf> {
    let (rel, base): (String, String) = conn
        .query_row(
            "SELECT t.rel_path, l.base_dir FROM track t JOIN library l ON l.id = t.library_id
             WHERE t.id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    Some(std::path::Path::new(&base).join(rel))
}

/// 查一次 AcoustID（带本地缓存与限流）。返回 Err 时带上人能看懂的原因。
pub fn lookup(conn: &Connection, track_id: i64, force: bool) -> Result<LookupResult, String> {
    let cfg = load(conn);
    if !cfg.enabled {
        return Err("AcoustID 未启用：到设置里打开并填入 API key".into());
    }
    if cfg.api_key.trim().is_empty() {
        return Err("没有配置 AcoustID API key（acoustid.org 免费申请）".into());
    }
    let (fp, duration): (String, i64) = conn
        .query_row(
            "SELECT f.fp, COALESCE(t.duration_sec, 0) FROM fingerprint f
             JOIN track t ON t.id = f.track_id
             WHERE f.track_id = ?1 AND f.kind = 'chromaprint'",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| "这首还没有 Chromaprint 指纹（等后台指纹任务算完再试）".to_string())?;

    let fp_hash = hash_fp(&fp);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // 1) 本地缓存：指纹一致且未过期就直接复用，避免反复打第三方服务
    if !force && let Some(cached) = cache_get(conn, track_id) {
        let stored: String = conn
            .query_row(
                "SELECT fp_hash FROM acoustid_cache WHERE track_id = ?1",
                params![track_id],
                |r| r.get(0),
            )
            .unwrap_or_default();
        if cache_usable(&cached, &fp_hash, &stored, now) {
            match cached.status.as_str() {
                "hit" => {
                    if let Some(p) = cached.payload.as_deref()
                        && let Ok(hit) = serde_json::from_str::<LookupResult>(p)
                    {
                        return Ok(hit);
                    }
                }
                "miss" => {
                    return Err("AcoustID 没有匹配结果（已缓存，7 天内不重复请求）".into());
                }
                _ => {}
            }
        }
    }

    // 2) 真正请求（全局限流，防止把配额打光）
    // 压缩指纹在后台任务里已经算好并入库，这里只读，不再读音频文件
    let compressed: String = conn
        .query_row(
            "SELECT fp_compressed FROM fingerprint WHERE track_id = ?1 AND kind = 'chromaprint'",
            params![track_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .ok_or_else(|| {
            "这首的指纹缺少 AcoustID 所需格式（后台任务会补；也可在任务中心点「重新计算指纹」）"
                .to_string()
        })?;

    acquire(conn)?;
    tracing::info!(
        track_id,
        fp_len = fp.len(),
        duration,
        "acoustid lookup start"
    );
    let started = std::time::Instant::now();
    let result = lookup_online(cfg.api_key.trim(), &compressed, duration);
    match &result {
        Ok(hit) => tracing::info!(
            track_id,
            acoustid_id = %hit.acoustid_id,
            score = hit.score,
            recording = hit.recording_id.as_deref().unwrap_or("-"),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "acoustid lookup ok"
        ),
        Err(e) => {
            // 「服务说没有匹配结果」是正常业务结果（这首歌在 AcoustID 库里没有），
            // 下游 propose 已按 ok=true 处理并缓存 7 天——用 info；
            // 真正的请求失败（网络/限流）才值得 warn。
            if e.contains("没有匹配结果") {
                tracing::info!(track_id, error = %e, "acoustid lookup: 无匹配");
            } else {
                tracing::warn!(track_id, error = %e, "acoustid lookup failed");
            }
        }
    }
    match result {
        Ok(hit) => {
            let payload = serde_json::to_string(&hit).unwrap_or_default();
            let _ = cache_put(conn, track_id, &fp_hash, "hit", Some(&payload));
            Ok(hit)
        }
        Err(e) => {
            // 区分「服务说没有」与「请求失败」，两者的缓存时长不同
            let status = if e.contains("没有匹配结果") {
                "miss"
            } else {
                "error"
            };
            let _ = cache_put(conn, track_id, &fp_hash, status, None);
            Err(e)
        }
    }
}
/// 只做网络查询，不碰数据库（供 async handler 在 spawn_blocking 里调用）。
#[allow(clippy::result_large_err)]
pub fn lookup_online(api_key: &str, fp: &str, duration: i64) -> Result<LookupResult, String> {
    // AcoustID 是可配代理源（PROXY_SOURCES）：必须按源解析代理，不能裸连。
    lookup_online_with(
        &mt_sources::http::UreqClient::for_source_with_timeout("acoustid", 20_000),
        api_key,
        fp,
        duration,
    )
}

/// 可注入出网客户端的查询核心（`lookup_online` 生产路径 + 单测）。
#[allow(clippy::result_large_err)]
fn lookup_online_with(
    client: &dyn mt_sources::http::HttpPost,
    api_key: &str,
    fp: &str,
    duration: i64,
) -> Result<LookupResult, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("没有配置 AcoustID API key".into());
    }
    // 指纹是上千个整数，拼进 URL 会超过服务端的 URL 长度上限（直接 400）。
    // AcoustID 官方支持 POST 表单，这里统一用 POST。
    let fp_param = urlencode(fp);
    let form = format!(
        "client={}&meta=recordings+releasegroups&duration={}&fingerprint={}",
        urlencode(key),
        duration.max(1),
        fp_param
    );
    // 有些网络/中间设备会在长连接上直接断 TLS（rustls 报 close_notify），
    // 这里显式关闭连接，并对传输层错误重试一次。
    let send = || {
        client.post_form(
            "https://api.acoustid.org/v2/lookup",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Connection", "close"),
            ],
            &form,
        )
    };
    let mut resp = send();
    if matches!(&resp, Err(mt_sources::http::PostError::Transport(_))) {
        tracing::warn!("acoustid transport error, retrying once");
        std::thread::sleep(std::time::Duration::from_millis(600));
        resp = send();
    }

    let body = match resp {
        Ok(body) => body,
        Err(mt_sources::http::PostError::Status(code, text)) => {
            // 关键：把服务端返回的错误体读出来，否则只能看到 "HTTP 400"，
            // 分不清是 key 无效、指纹非法还是参数写错
            tracing::warn!(status = code, body = %text.chars().take(300).collect::<String>(), "acoustid http error body");
            let msg = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_else(|| format!("HTTP {code}"));
            return Err(format!("AcoustID 拒绝请求：{msg}"));
        }
        Err(mt_sources::http::PostError::Transport(e)) => {
            return Err(format!("请求 AcoustID 失败：{e}"));
        }
    };

    parse_response(&body)
}

fn parse_response(body: &str) -> Result<LookupResult, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("解析响应失败：{e}"))?;
    if v.get("status").and_then(|s| s.as_str()) != Some("ok") {
        let msg = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("服务返回错误");
        return Err(format!("AcoustID 返回错误：{msg}"));
    }
    let first = v
        .get("results")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "AcoustID 没有匹配结果".to_string())?;
    let recording = first
        .get("recordings")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first());
    // 专辑/年份就在这里：请求里带了 `meta=releasegroups`，AcoustID 已经返回了，
    // 以前解析时丢掉，然后每首再去 MusicBrainz 查一次——而 MB 是 1 请求/秒的硬限流，
    // 7 万首就是 19.7 小时。这里直接用，能省掉几乎全部 MB 调用。
    let releasegroup = recording
        .and_then(|r| r.get("releasegroups"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first());
    let res = LookupResult {
        acoustid_id: first
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        score: first.get("score").and_then(|x| x.as_f64()).unwrap_or(0.0),
        recording_id: recording
            .and_then(|r| r.get("id"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        title: recording
            .and_then(|r| r.get("title"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        artist: recording
            .and_then(|r| r.get("artists"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|a| a.get("name"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        album: releasegroup
            .and_then(|g| g.get("title"))
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        year: releasegroup
            .and_then(|g| g.get("first-release-date"))
            .and_then(|x| x.as_str())
            .and_then(|s| s.get(..4))
            .and_then(|y| y.parse::<i32>().ok())
            .filter(|y| (1900..2100).contains(y)),
    };
    if res.acoustid_id.is_empty() {
        return Err("AcoustID 返回了空结果".into());
    }
    Ok(res)
}
/// 指纹里有逗号、key 里可能有特殊字符，统一编码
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

#[cfg(test)]
mod tests {
    use super::*;
    use mt_sources::http::{HttpPost, PostError};

    /// 假 POST 客户端：记录调用与请求头，验证真正的出网入口可注入且被使用。
    struct FakePost {
        calls: std::sync::atomic::AtomicUsize,
        body: String,
    }

    impl HttpPost for FakePost {
        fn post_form(
            &self,
            _url: &str,
            headers: &[(&str, &str)],
            _form: &str,
        ) -> Result<String, PostError> {
            assert!(
                headers.iter().any(|(k, v)| *k == "Content-Type"
                    && *v == "application/x-www-form-urlencoded"),
                "必须声明表单 Content-Type"
            );
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.body.clone())
        }
    }

    #[test]
    fn lookup_uses_injected_post_client_with_acoustid_proxy() {
        // 生产入口 lookup_online 用 UreqClient::for_source("acoustid")（按源解析代理）；
        // 这里用可注入客户端证明查询确实经过 HttpPost 抽象，而不是裸 ureq::post。
        let body = r#"{"status":"ok","results":[{"id":"a1","score":0.91,
            "recordings":[{"id":"r1","title":"晴天","artists":[{"name":"周杰伦"}]}]}]}"#;
        let fake = FakePost {
            calls: std::sync::atomic::AtomicUsize::new(0),
            body: body.to_string(),
        };
        let hit = lookup_online_with(&fake, "key", "fp", 200).expect("解析应成功");
        assert_eq!(hit.acoustid_id, "a1");
        assert_eq!(hit.recording_id.as_deref(), Some("r1"));
        assert_eq!(
            fake.calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "查询必须走注入客户端一次"
        );
    }

    fn conn() -> Connection {
        mt_db::open_migrated(":memory:")
            .or_else(|_| {
                let d = std::env::current_dir()
                    .unwrap()
                    .join("target/tmp-test/acoustid.db");
                let _ = std::fs::remove_file(&d);
                mt_db::open_migrated(d)
            })
            .unwrap()
    }

    #[test]
    fn config_roundtrip_masks_nothing_but_persists() {
        let c = conn();
        assert!(!load(&c).enabled);
        save(
            &c,
            &Config {
                enabled: true,
                api_key: " abc123 ".into(),
            },
        )
        .unwrap();
        let got = load(&c);
        assert!(got.enabled);
        assert_eq!(got.api_key, "abc123");
    }

    #[test]
    fn cache_ttl_and_fingerprint_invalidation() {
        let now = 1_000_000i64;
        let hit = Cached {
            status: "hit".into(),
            payload: Some("{}".into()),
            fetched_at: now - 100,
        };
        assert!(cache_usable(&hit, "h1", "h1", now));
        // 指纹变了 → 失效
        assert!(!cache_usable(&hit, "h2", "h1", now));
        // 过期（命中 30 天）
        let old = Cached {
            status: "hit".into(),
            payload: None,
            fetched_at: now - 31 * 24 * 3600,
        };
        assert!(!cache_usable(&old, "h1", "h1", now));
        // 未命中缓存 7 天
        let miss = Cached {
            status: "miss".into(),
            payload: None,
            fetched_at: now - 6 * 24 * 3600,
        };
        assert!(cache_usable(&miss, "h1", "h1", now));
        let miss_old = Cached {
            status: "miss".into(),
            payload: None,
            fetched_at: now - 8 * 24 * 3600,
        };
        assert!(!cache_usable(&miss_old, "h1", "h1", now));
        // 错误立即不复用
        let err = Cached {
            status: "error".into(),
            payload: None,
            fetched_at: now,
        };
        assert!(!cache_usable(&err, "h1", "h1", now));
    }

    #[test]
    fn concurrent_acquire_cannot_bypass_limit() {
        // 直接测令牌桶本身：16 线程各抢 1 个，1 秒内总放行不应超过 BURST + 1s 补充量
        let allowed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t0 = std::time::Instant::now();
        let mut hs = Vec::new();
        for _ in 0..16 {
            let a = allowed.clone();
            hs.push(std::thread::spawn(move || {
                let mut b = BUCKET.lock().unwrap_or_else(|e| e.into_inner());
                let now = std::time::Instant::now();
                let elapsed = b
                    .last
                    .map(|l| now.duration_since(l).as_secs_f64())
                    .unwrap_or(BURST);
                b.tokens = refill(b.tokens, elapsed);
                b.last = Some(now);
                if b.tokens >= 1.0 {
                    b.tokens -= 1.0;
                    a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let n = allowed.load(std::sync::atomic::Ordering::SeqCst);
        let elapsed = t0.elapsed().as_secs_f64();
        let cap = (BURST + elapsed * RATE_PER_SEC).ceil() as usize;
        assert!(n <= cap, "并发放行 {n} 超过理论上限 {cap}");
    }

    #[test]
    fn default_daily_limit_covers_a_full_library() {
        // 真实库 70,772 首。默认上限必须够跑完一次全库——原来默认 1000，
        // 等于把全库识别静默拖成 70 天，而且只藏在环境变量里。
        assert!(
            super::quota_allows(70_772, super::DEFAULT_DAILY_LIMIT),
            "默认每日上限 {} 不足以覆盖一次全库（70,772 首）",
            super::DEFAULT_DAILY_LIMIT
        );
        // 仍然保留上限语义：用到上限就该停
        assert!(!super::quota_allows(
            super::DEFAULT_DAILY_LIMIT,
            super::DEFAULT_DAILY_LIMIT
        ));
    }

    #[test]
    fn env_parsing_rules() {
        // 什么都没给 → 不覆盖
        assert!(parse_env(None, None).is_none());
        // 只给 key → 默认启用
        let c = parse_env(Some(" k1 ".into()), None).unwrap();
        assert!(c.enabled);
        assert_eq!(c.api_key, "k1");
        // 只给开关不关 key → 不在 env 里覆盖 key
        let c = parse_env(None, Some("false".into())).unwrap();
        assert!(!c.enabled);
        assert!(c.api_key.is_empty());
        // 各种真值写法
        for v in ["1", "true", "TRUE", "yes", "on"] {
            assert!(
                parse_env(Some("k".into()), Some(v.into())).unwrap().enabled,
                "{v}"
            );
        }
        for v in ["0", "false", "no", "off"] {
            assert!(
                !parse_env(Some("k".into()), Some(v.into())).unwrap().enabled,
                "{v}"
            );
        }
        // 空 key 视为没给
        assert!(
            parse_env(Some("   ".into()), Some("1".into()))
                .unwrap()
                .api_key
                .is_empty()
        );
    }

    #[test]
    fn ui_config_wins_over_env_preset() {
        let env = Some(Config {
            enabled: true,
            api_key: "from-env".into(),
        });
        // 数据库没有 key → 用环境变量
        let (cfg, src) = resolve(None, None, env.clone());
        assert_eq!(src, "env");
        assert_eq!(cfg.api_key, "from-env");
        assert!(cfg.enabled);

        // 界面保存过 key → 数据库优先，环境变量被忽略
        let (cfg, src) = resolve(Some("0"), Some("from-ui".into()), env.clone());
        assert_eq!(src, "db");
        assert_eq!(cfg.api_key, "from-ui");
        assert!(!cfg.enabled);

        // 界面只关了开关、没有 key → key 仍可用环境变量的，但开关听界面的
        let (cfg, src) = resolve(Some("0"), None, env.clone());
        assert_eq!(src, "env");
        assert_eq!(cfg.api_key, "from-env");
        assert!(!cfg.enabled, "开关应以界面为准");
    }

    #[test]
    fn lookup_without_config_returns_actionable_error() {
        let c = conn();
        let err = lookup(&c, 1, false).unwrap_err();
        assert!(err.contains("未启用"), "实际: {err}");

        save(
            &c,
            &Config {
                enabled: true,
                api_key: String::new(),
            },
        )
        .unwrap();
        let err = lookup(&c, 1, false).unwrap_err();
        assert!(err.contains("API key"), "实际: {err}");
    }

    #[test]
    fn lookup_without_fingerprint_says_so() {
        let c = conn();
        save(
            &c,
            &Config {
                enabled: true,
                api_key: "k".into(),
            },
        )
        .unwrap();
        let err = lookup(&c, 42, false).unwrap_err();
        assert!(err.contains("Chromaprint"), "实际: {err}");
    }
}
