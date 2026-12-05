//! AcoustID 查询：把本地 Chromaprint 指纹发给官方服务，换回 MusicBrainz 录音 ID。
//!
//! 需要用户在设置里填 API key（https://acoustid.org/new-application 免费申请）。
//! 未配置 key 时不发请求，直接返回明确原因，避免用户以为是"没匹配到"。

use std::path::Path;

use rusqlite::{Connection, params};

pub const KEY_ENABLED: &str = "acoustid.enabled";
pub const KEY_KEY: &str = "acoustid.key";
/// 2027-01-01 起 AcoustID lookup 要求 user key；先预留读取与请求参数，平滑升级。
pub const KEY_USER_KEY: &str = "acoustid.user_key";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct Config {
    pub enabled: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub user_key: String,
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
        ..Config::default()
    })
}

/// 优先级：界面（数据库）> 环境变量 > 默认。
/// 界面里保存过 key 就以数据库为准；只有在数据库还没配置 key 时才用环境变量预设。
///
/// ⚠️ 这里算出来的 `enabled` **不再是运行时的开关真值**（#102）：
/// 运行时的开关一律以 `config::source_enabled(conn, "acoustid")` 为准
/// （见 `load`）。本函数只负责**凭据（key）从哪来**。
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
        ..Config::default()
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
                ..Config::default()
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
    let mut cfg = resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_KEY),
        env_override(),
    )
    .0;
    // #102：AcoustID 的运行时开关统一走 `config::source_enabled`（唯一真值）。
    //
    // 之前这里用 `resolve` 自己算的 enabled：它把「从没配过这个键」当成**关**，
    // 而统一判定与调优页（`/api/config` 的生效值）都按 spec 默认读成**开**
    // （`acoustid.enabled` 的 default = 1，`docs/10-config-and-proxy.md` 同口径）。
    // 于是同一个「启用 AcoustID」在两个设置页显示相反的状态：
    // 数据源页显示「关」、调优页显示「开（默认）」，运行时再回一句
    // 「AcoustID 未启用：到设置里打开并填入 API key」——用户照着做也开不了。
    //
    // 统一之后：运行时 = 数据源页 = 调优页，三处同源同值。
    cfg.enabled = crate::config::source_enabled(conn, "acoustid").unwrap_or(false);
    cfg.user_key = get_pref(conn, KEY_USER_KEY)
        .or_else(|| std::env::var("MT_ACOUSTID_USER_KEY").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    cfg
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
    set_pref(conn, KEY_USER_KEY, cfg.user_key.trim())?;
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

/// 可识别的取号失败原因。`QuotaExceeded` 让调用方区分「明天自动恢复」与瞬时故障。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    QuotaExceeded {
        used: i64,
        limit: i64,
    },
    RateLimited,
    /// 配额写库失败必须传播，绝不能静默放行（否则并发下会超发）。
    Db(String),
}

impl AcquireError {
    /// 稳定的配额耗尽判别式：调用方不要用 Display 文案做控制流。
    pub fn is_quota_exceeded(&self) -> bool {
        matches!(self, Self::QuotaExceeded { .. })
    }

    /// 稳定的本地限流判别式：与配额耗尽区分，但对外同属 429 类错误。
    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::RateLimited)
    }
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QuotaExceeded { used, limit } => write!(
                f,
                "今日 AcoustID 查询已达上限（{used}/{limit}），明天自动恢复；可用 MT_ACOUSTID_DAILY_LIMIT 调整"
            ),
            Self::RateLimited => write!(f, "请求太频繁（限 3 次/秒），请稍后再试"),
            Self::Db(e) => write!(f, "AcoustID 配额写入失败：{e}"),
        }
    }
}
impl std::error::Error for AcquireError {}

/// `lookup` 的错误载体：消息保持原文，配额/限流语义由类型位携带。
/// `Display` 与 `Deref<str>` 只服务展示/兼容性；控制流必须走类型位判别式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupError {
    message: String,
    quota_exceeded: bool,
    rate_limited: bool,
}

impl LookupError {
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 稳定的配额耗尽判别式；与中文文案、标点无关。
    pub fn is_quota_exceeded(&self) -> bool {
        self.quota_exceeded
    }

    /// 稳定的本地限流判别式；worker 退避语义不因该位改变。
    pub fn is_rate_limited(&self) -> bool {
        self.rate_limited
    }

    /// 对外状态码语义：配额耗尽与本地限流都属于“请求过多”。
    pub fn is_too_many_requests(&self) -> bool {
        self.quota_exceeded || self.is_rate_limited()
    }

    /// 仅供测试构造「文案被改写、但类型位仍是配额耗尽」的错误载体。
    #[cfg(test)]
    pub(crate) fn for_test(message: impl Into<String>, quota_exceeded: bool) -> Self {
        Self {
            message: message.into(),
            quota_exceeded,
            rate_limited: false,
        }
    }
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LookupError {}

impl From<AcquireError> for LookupError {
    fn from(e: AcquireError) -> Self {
        let quota_exceeded = e.is_quota_exceeded();
        let rate_limited = e.is_rate_limited();
        Self {
            message: e.to_string(),
            quota_exceeded,
            rate_limited,
        }
    }
}

impl From<String> for LookupError {
    fn from(message: String) -> Self {
        Self {
            message,
            quota_exceeded: false,
            rate_limited: false,
        }
    }
}

impl From<&str> for LookupError {
    fn from(message: &str) -> Self {
        Self {
            message: message.to_string(),
            quota_exceeded: false,
            rate_limited: false,
        }
    }
}

impl std::ops::Deref for LookupError {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.message
    }
}

/// 原子占用一个当日配额名额：单条 UPSERT 的 `WHERE` 让 SQLite 自己完成读-改-写，
/// 多线程共享同一库时不会超发或丢更新。返回 false = 已达上限（没有行被写入）。
/// `limit <= 0` 表示不限制。
pub(crate) fn try_claim_quota(conn: &Connection, limit: i64) -> rusqlite::Result<bool> {
    if limit <= 0 {
        return Ok(true);
    }
    let key = quota_key(&day_key(now_secs()));
    let changed = conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, '1', unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1, updated_at = unixepoch()
         WHERE CAST(value AS INTEGER) < ?2",
        params![key, limit],
    )?;
    Ok(changed > 0)
}

/// 取一个请求名额：先拿令牌（限流拒绝不消耗配额），再原子占配额。
pub fn acquire(conn: &Connection) -> Result<(), AcquireError> {
    let limit = daily_limit();
    // 快速失败：配额已耗尽时不等令牌、不消耗名额（真正占用仍由下方原子 SQL 决定）。
    let used_now = quota_used(conn);
    if !quota_allows(used_now, limit) {
        return Err(AcquireError::QuotaExceeded {
            used: used_now,
            limit,
        });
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
            return Err(AcquireError::RateLimited);
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
        waited += 120;
    }

    if !try_claim_quota(conn, limit).map_err(|e| AcquireError::Db(e.to_string()))? {
        tracing::warn!(limit, "acoustid quota exhausted");
        return Err(AcquireError::QuotaExceeded {
            used: quota_used(conn),
            limit,
        });
    }
    Ok(())
}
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

/// AcoustID 的 fingerprint 参数只接受 fpcalc 默认输出的「压缩」格式，
/// 不接受 -raw 的整数序列（会返回 invalid fingerprint）。
/// 所以查询时对文件重跑一次 fpcalc（不带 -raw）。
#[allow(dead_code)]
fn fpcalc_compressed(path: &Path) -> Option<String> {
    let out = crate::hidden_command("fpcalc")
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
#[allow(clippy::result_large_err)]
pub fn lookup(conn: &Connection, track_id: i64, force: bool) -> Result<LookupResult, LookupError> {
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

    acquire(conn).map_err(LookupError::from)?;
    tracing::info!(
        track_id,
        fp_len = fp.len(),
        duration,
        "acoustid lookup start"
    );
    let started = std::time::Instant::now();
    let result = lookup_online(
        cfg.api_key.trim(),
        cfg.user_key.trim(),
        &compressed,
        duration,
    );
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
            Err(e.into())
        }
    }
}
/// 只做网络查询，不碰数据库（供 async handler 在 spawn_blocking 里调用）。
#[allow(clippy::result_large_err)]
pub fn lookup_online(
    api_key: &str,
    user_key: &str,
    fp: &str,
    duration: i64,
) -> Result<LookupResult, String> {
    // AcoustID 是可配代理源（PROXY_SOURCES）：必须按源解析代理，不能裸连。
    lookup_online_with(
        &mt_sources::http::UreqClient::for_source_with_timeout("acoustid", 20_000),
        api_key,
        user_key,
        fp,
        duration,
    )
}

/// 可注入出网客户端 + sleep 的查询核心（`lookup_online` 生产路径 + 单测）。
#[allow(clippy::result_large_err)]
fn lookup_online_with(
    client: &dyn mt_sources::http::HttpPost,
    api_key: &str,
    user_key: &str,
    fp: &str,
    duration: i64,
) -> Result<LookupResult, String> {
    lookup_online_with_sleep(client, api_key, user_key, fp, duration, std::thread::sleep)
}

const ACOUSTID_USER_AGENT: &str =
    "music-shelf/0.2 (AcoustID client; https://github.com/lunnlew/music-tagger)";

/// 服务端 `Retry-After` 的绝对上限。AcoustID 429 后服务端明确要求等 60 秒时，
/// 必须真的等 60 秒；不能再被指数退避的 6 秒上限截断成每首歌永久失败。
const RETRY_AFTER_MAX: std::time::Duration = std::time::Duration::from_secs(60);

/// 本次失败后的实际等待（纯函数，不 sleep）：
/// 服务端给了 `Retry-After` 就只受 `RETRY_AFTER_MAX`（60s）约束；
/// 没有则退回指数退避，仍沿用 `policy.max_delay`（6s）。
/// `None` 表示该状态码不可重试。
fn effective_wait(
    policy: &mt_sources::retry::RetryPolicy,
    attempt: u32,
    status: u16,
    retry_after_secs: Option<u64>,
) -> Option<std::time::Duration> {
    let wait = mt_sources::retry::delay_after(policy, attempt, status, retry_after_secs)?;
    Some(if retry_after_secs.is_some() {
        wait.min(RETRY_AFTER_MAX)
    } else {
        wait.min(policy.max_delay)
    })
}

#[allow(clippy::result_large_err)]
fn lookup_online_with_sleep(
    client: &dyn mt_sources::http::HttpPost,
    api_key: &str,
    user_key: &str,
    fp: &str,
    duration: i64,
    mut sleep: impl FnMut(std::time::Duration),
) -> Result<LookupResult, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("没有配置 AcoustID API key".into());
    }
    let fp_param = urlencode(fp);
    let mut form = format!(
        "client={}&meta=recordings+releasegroups&duration={}&fingerprint={}",
        urlencode(key),
        duration.max(1),
        fp_param
    );
    // 2027-01-01 起要求的 user key：只进表单参数，不进 UA / 日志。
    if !user_key.trim().is_empty() {
        form.push_str(&format!("&user={}", urlencode(user_key.trim())));
    }
    // key 只在表单的 client= 参数里；UA 不含 key，日志也不打 form。
    let headers = [
        ("Content-Type", "application/x-www-form-urlencoded"),
        ("Connection", "close"),
        ("User-Agent", ACOUSTID_USER_AGENT),
    ];
    let policy = mt_sources::retry::RetryPolicy::default();
    let mut transport_retried = false;
    let mut status_retries = 0u32;

    loop {
        let resp = client.post_form("https://api.acoustid.org/v2/lookup", &headers, &form);
        let (code, text, retry_after) = match resp {
            Ok(body) => return parse_response(&body),
            Err(mt_sources::http::PostError::Transport(e)) => {
                // 长连接上直接断 TLS 的抖动，重试一次
                if transport_retried {
                    return Err(format!("请求 AcoustID 失败：{e}"));
                }
                transport_retried = true;
                tracing::warn!("acoustid transport error, retrying once");
                sleep(std::time::Duration::from_millis(600));
                continue;
            }
            Err(mt_sources::http::PostError::Status(code, text, retry_after)) => {
                (code, text, retry_after)
            }
        };
        // 429/5xx 才重试：Retry-After 优先，指数退避兜底；400/401/403 立即返回。
        let Some(wait) = effective_wait(&policy, status_retries, code, retry_after) else {
            let msg = error_message(&text).unwrap_or_else(|| format!("HTTP {code}"));
            return Err(format!("AcoustID 拒绝请求：{msg}"));
        };
        status_retries += 1;
        if status_retries >= policy.attempts {
            let msg = error_message(&text).unwrap_or_else(|| format!("HTTP {code}"));
            return Err(format!("AcoustID 拒绝请求：{msg}（重试仍失败）"));
        }
        // Retry-After 用 60s 绝对上限，指数退避仍用 policy.max_delay（6s）。
        sleep(wait);
    }
}

fn error_message(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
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
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| *k == "User-Agent" && v.contains("music-shelf")),
                "必须声明 User-Agent"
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
        let hit = lookup_online_with(&fake, "key", "", "fp", 200).expect("解析应成功");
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
        // #102：新装库从没设过这个键 ⇒ 跟 spec 默认走（`acoustid.enabled` 的
        // default = 1，`docs/10-config-and-proxy.md` 同口径）。
        // 之前这里断言「关」——那是 `resolve` 自己的一套判定，与调优页显示的
        // 生效值相反（同一个开关两个页面显示相反）。
        assert!(load(&c).enabled);
        assert_eq!(
            load(&c).enabled,
            crate::config::source_enabled(&c, "acoustid").unwrap_or(false),
            "运行时开关必须与统一判定同值"
        );
        save(
            &c,
            &Config {
                enabled: true,
                api_key: " abc123 ".into(),
                ..Config::default()
            },
        )
        .unwrap();
        let got = load(&c);
        assert!(got.enabled);
        assert_eq!(got.api_key, "abc123");
    }

    /// #102：同一个「启用 AcoustID」开关，两个设置页必须显示同一个状态。
    ///
    /// - 数据源页读 `/api/acoustid/config` → `acoustid::load(..).enabled`
    /// - 调优页读 `/api/config` → `acoustid.enabled` 的生效值（spec 默认 1）
    ///
    /// 两边必须同源同值，否则用户在一个页面看到「已启用」、在另一个页面看到
    /// 「未启用」，运行时还会回一句「到设置里打开并填入 API key」——照着做也开不了。
    #[test]
    fn both_settings_pages_show_the_same_switch_value() {
        let c = conn();
        let spec = crate::config::find("acoustid.enabled").expect("spec 里必须有这一项");
        // 调优页的复选框口径：`cur === "1" || cur === "true"`。
        let tuning_page_shows_on = |c: &Connection| {
            let v = crate::config::effective(c, spec).0;
            v == "1" || v == "true"
        };
        for (state, value) in [
            ("从没设置过", None),
            ("显式打开", Some("1")),
            ("显式关闭", Some("0")),
        ] {
            crate::config::save(&c, "acoustid.enabled", value).unwrap();
            assert_eq!(
                tuning_page_shows_on(&c),
                load(&c).enabled,
                "{state}：两个设置页对「启用 AcoustID」必须显示同一个状态"
            );
        }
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

    /// 契约：**`cache_put` / `cache_get` 这条结果缓存路径只写 `acoustid_cache` 表**。
    ///
    /// 历史上这里还有一套 `acoustid.result.{track_id}` 的 preference 影子缓存
    /// （`result_key` / `cached_result` / `store_result`），调用点拆掉后成了死代码，
    /// 已于 2026-12-01 删除。本用例只覆盖 `cache_put` 这条生产写路径：落库后必须能从
    /// `cache_get` 原样取回，且 preference 表里不出现该前缀的影子行。
    /// 覆盖不到的部分（有人把影子写入加回 `lookup()` 等别处）由源码级用例
    /// `production_code_has_no_preference_result_key` 兜住。
    #[test]
    fn result_cache_lives_in_acoustid_cache_not_preference() {
        let c = conn();
        c.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (7, 1, 'a', 'a.flac')",
            [],
        )
        .unwrap();

        cache_put(&c, 7, "fp-hash", "miss", None).unwrap();
        let got = cache_get(&c, 7).expect("结果缓存必须落在 acoustid_cache 表里");
        assert_eq!(got.status, "miss");
        assert_eq!(got.payload, None);

        let shadowed: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM preference WHERE key LIKE 'acoustid.result.%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            shadowed, 0,
            "结果缓存只能落 acoustid_cache；preference 里不允许再出现 acoustid.result.* 影子行"
        );
    }

    /// 源码级守卫：被删的 preference 结果缓存键名不得以任何形式回到**生产代码**里。
    ///
    /// 行为用例只覆盖 `cache_put` 一条路径；有人把影子键加回 `lookup()` 或别的生产位置，
    /// 行为用例看不出来。这里用 `include_str!` 读编译期快照，断言切分点之前的生产代码
    /// 里不存在该键名的字面量。
    ///
    /// 自我误伤规避：只取 `mod tests` 模块**之前**的片段做断言，本测试模块（含本条用例、
    /// 以及上面 doc 里提到该键名的地方）都在切分点之后，不会被自己匹配到。
    /// 切分点用 `#[cfg(test)]` + `mod tests {` 的组合标记（本文件另有一处独立的
    /// `#[cfg(test)]` 测试辅助函数，单用前者会切早），该组合在文件中唯一。
    /// 同时断言切出来的片段确实含 `fn cache_put` / `acoustid_cache`，防止切分点位置
    /// 意外变化后断言变空转。
    #[test]
    fn production_code_has_no_preference_result_key() {
        let src = include_str!("acoustid.rs");
        let cut = src
            .find("#[cfg(test)]\nmod tests {")
            .expect("本文件必须仍有 `#[cfg(test)] mod tests` 模块作为切分点");
        let production = &src[..cut];
        assert!(
            production.contains("fn cache_put") && production.contains("acoustid_cache"),
            "切分点应落在结果缓存实现之后；否则本断言会退化成空转"
        );
        assert!(
            !production.contains("acoustid.result."),
            "生产代码里不允许再出现 preference 结果缓存键名：结果缓存只走 acoustid_cache"
        );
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
            ..Config::default()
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
        // #102：开关跟 spec 默认走（`acoustid.enabled` 默认 = 1），所以
        // 「什么都没配」卡在**没 key** 这一关——报错要指向真正的下一步
        // （去申请 key），而不是「去打开开关」：开关本来就是开的。
        let err = lookup(&c, 1, false).unwrap_err();
        assert!(err.contains("API key"), "实际: {err}");

        // 显式关掉开关 ⇒ 报「未启用」，下一步才是去打开开关。
        crate::config::save(&c, "acoustid.enabled", Some("0")).unwrap();
        let err = lookup(&c, 1, false).unwrap_err();
        assert!(err.contains("未启用"), "实际: {err}");

        save(
            &c,
            &Config {
                enabled: true,
                api_key: String::new(),
                ..Config::default()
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
                ..Config::default()
            },
        )
        .unwrap();
        let err = lookup(&c, 42, false).unwrap_err();
        assert!(err.contains("Chromaprint"), "实际: {err}");
    }

    /// 可编排响应序列的假客户端：记录请求头，验证 UA/key 边界。
    struct SeqPost {
        replies: std::sync::Mutex<std::vec::IntoIter<Result<String, PostError>>>,
        headers: std::sync::Mutex<Vec<Vec<(String, String)>>>,
        forms: std::sync::Mutex<Vec<String>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl HttpPost for SeqPost {
        fn post_form(
            &self,
            _url: &str,
            headers: &[(&str, &str)],
            form: &str,
        ) -> Result<String, PostError> {
            self.forms
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(form.to_string());
            self.headers.lock().unwrap_or_else(|e| e.into_inner()).push(
                headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            );
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.replies
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .next()
                .unwrap_or_else(|| Err(PostError::Transport("没有更多响应".into())))
        }
    }

    const HIT: &str = r#"{"status":"ok","results":[{"id":"a1","score":0.9,"recordings":[{"id":"r1","title":"t"}]}]}"#;

    #[test]
    fn retry_behaviour_is_table_driven_and_bounded() {
        // (名称, 响应码序列 0=成功, 首响应的 Retry-After, 期望调用数, 期望 sleep 毫秒)
        type Case = (
            &'static str,
            &'static [u16],
            Option<u64>,
            usize,
            &'static [u64],
        );
        let cases: &[Case] = &[
            ("400 确定性失败不重试", &[400], None, 1, &[]),
            ("429 遵循 Retry-After", &[429, 0], Some(2), 2, &[2000]),
            (
                "429 Retry-After=60 不被 6s 退避上限截断",
                &[429, 0],
                Some(60),
                2,
                &[60_000],
            ),
            ("503 有界退避", &[503, 0], None, 2, &[1200]),
            ("500 三次后放弃", &[500, 500, 500], None, 3, &[1200, 2400]),
        ];
        for (name, codes, retry_after, want_calls, want_sleeps) in cases {
            let replies: Vec<Result<String, PostError>> = codes
                .iter()
                .map(|&code| {
                    if code == 0 {
                        Ok(HIT.to_string())
                    } else {
                        Err(PostError::Status(code, "busy".into(), *retry_after))
                    }
                })
                .collect();
            let fake = SeqPost {
                replies: std::sync::Mutex::new(replies.into_iter()),
                headers: std::sync::Mutex::new(Vec::new()),
                forms: std::sync::Mutex::new(Vec::new()),
                calls: std::sync::atomic::AtomicUsize::new(0),
            };
            let sleeps: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
            let result =
                lookup_online_with_sleep(&fake, "secret-key", "user-secret", "fp", 200, |d| {
                    sleeps
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(d.as_millis() as u64);
                });
            assert_eq!(
                fake.calls.load(std::sync::atomic::Ordering::SeqCst),
                *want_calls,
                "{name}: 调用次数"
            );
            let got: Vec<u64> = sleeps.into_inner().unwrap_or_else(|e| e.into_inner());
            assert_eq!(got, *want_sleeps, "{name}: 退避序列");
            let headers = fake.headers.into_inner().unwrap_or_else(|e| e.into_inner());
            let ua = headers[0]
                .iter()
                .find(|(k, _)| k == "User-Agent")
                .map(|(_, v)| v.as_str())
                .expect("必须有 User-Agent");
            assert!(!ua.contains("secret-key"), "{name}: UA 不得含 key");
            assert!(
                !headers[0].iter().any(|(_, v)| v.contains("secret-key")),
                "{name}: 任何请求头都不得含 key"
            );
            let forms = fake.forms.into_inner().unwrap_or_else(|e| e.into_inner());
            assert!(
                forms[0].contains("client=secret-key"),
                "{name}: key 只在表单"
            );
            assert!(
                forms[0].contains("user=user-secret"),
                "{name}: user key 只在表单"
            );
            if *want_calls == 1 {
                assert!(result.unwrap_err().contains("HTTP 400"), "{name}");
            } else if codes.last() == Some(&0) {
                assert_eq!(result.expect("{name} 应成功").acoustid_id, "a1");
            } else {
                assert!(result.unwrap_err().contains("重试仍失败"), "{name}");
            }
        }
    }

    #[test]
    fn effective_wait_table_driven_retry_after_cap_and_ladder_cap() {
        let policy = mt_sources::retry::RetryPolicy::default();
        // (名称, 状态码, Retry-After 秒, 第几次失败, 期望等待)
        type Case = (
            &'static str,
            u16,
            Option<u64>,
            u32,
            Option<std::time::Duration>,
        );
        let cases: &[Case] = &[
            (
                "429 Retry-After=60 原样保留，不能被 6s 截断",
                429,
                Some(60),
                0,
                Some(std::time::Duration::from_secs(60)),
            ),
            (
                "429 Retry-After 超过 60s 也封顶 60s",
                429,
                Some(600),
                0,
                Some(std::time::Duration::from_secs(60)),
            ),
            (
                "503 无 Retry-After 走指数退避首档 1.2s",
                503,
                None,
                0,
                Some(std::time::Duration::from_millis(1200)),
            ),
            (
                "5xx 指数退避仍封顶 policy.max_delay=6s",
                500,
                None,
                9,
                Some(std::time::Duration::from_secs(6)),
            ),
            (
                "400 确定性错误不重试，即便带 Retry-After",
                400,
                Some(60),
                0,
                None,
            ),
        ];
        for (name, status, retry_after, attempt, want) in cases {
            let got = effective_wait(&policy, *attempt, *status, *retry_after);
            assert_eq!(got, *want, "{name}");
            assert!(
                got.is_none_or(|d| d <= RETRY_AFTER_MAX),
                "{name}: 任何等待都不应超过 60s"
            );
        }
        // #246 端到端：真实 HTTP 头 "600" 必须先被解析成封顶的 Some(60)，
        // 不能退化成 None（否则 effective_wait 会退回 <=6s 的指数退避）。
        let parsed_600 =
            mt_sources::http::parse_retry_after_seconds("600", std::time::SystemTime::now());
        assert_eq!(
            parsed_600,
            Some(60),
            "600 秒 Retry-After 必须封顶为 Some(60)，不能丢掉服务端提示"
        );
        assert_eq!(
            effective_wait(&policy, 0, 429, parsed_600),
            Some(std::time::Duration::from_secs(60)),
            "封顶后的服务端提示必须胜过 6s 指数退避"
        );
    }

    #[test]
    fn quota_claim_is_atomic_under_concurrency() {
        let path = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/acoustid-quota.db");
        let _ = std::fs::remove_file(&path);
        let conn = mt_db::open_migrated(&path).expect("迁移应成功");
        let limit = 8i64;
        let granted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut hs = Vec::new();
        for _ in 0..16 {
            let p = path.clone();
            let g = granted.clone();
            hs.push(std::thread::spawn(move || {
                let c = mt_db::open_migrated(&p).expect("迁移应成功");
                if try_claim_quota(&c, limit).expect("原子占用不应报错") {
                    g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
        }
        for h in hs {
            h.join().expect("线程不应 panic");
        }
        assert_eq!(
            granted.load(std::sync::atomic::Ordering::SeqCst),
            limit as usize,
            "并发 16 线程只能拿到 {limit} 个名额"
        );
        assert_eq!(quota_used(&conn), limit, "落库计数恰好等于上限");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn quota_db_error_is_propagated_not_ignored() {
        let c = conn();
        c.execute_batch("DROP TABLE preference")
            .expect("删除测试表");
        assert!(try_claim_quota(&c, 5).is_err(), "写库失败必须返回 Err");
        match acquire(&c) {
            Err(AcquireError::Db(_)) => {}
            other => panic!("配额写库失败应映射为 AcquireError::Db，实际: {other:?}"),
        }
    }

    #[test]
    fn quota_exceeded_is_identifiable_with_recovery_hint() {
        let e = AcquireError::QuotaExceeded { used: 3, limit: 3 };
        assert!(matches!(e, AcquireError::QuotaExceeded { .. }));
        let msg = e.to_string();
        assert!(
            msg.contains("已达上限") && msg.contains("明天自动恢复"),
            "{msg}"
        );
    }

    #[test]
    fn acquire_error_predicate_classifies_quota_without_text() {
        assert!(AcquireError::QuotaExceeded { used: 3, limit: 3 }.is_quota_exceeded());
        assert!(!AcquireError::RateLimited.is_quota_exceeded());
        assert!(AcquireError::RateLimited.is_rate_limited());
        assert!(!AcquireError::Db("disk full".into()).is_quota_exceeded());
    }

    #[test]
    fn lookup_error_keeps_message_and_stable_quota_kind() {
        let quota = LookupError::from(AcquireError::QuotaExceeded {
            used: 100_000,
            limit: 100_000,
        });
        assert!(quota.is_quota_exceeded());
        assert_eq!(
            quota.to_string(),
            "今日 AcoustID 查询已达上限（100000/100000），明天自动恢复；可用 MT_ACOUSTID_DAILY_LIMIT 调整"
        );

        let rate_limited = LookupError::from(AcquireError::RateLimited);
        assert!(!rate_limited.is_quota_exceeded());
        assert!(rate_limited.is_rate_limited());
        assert!(rate_limited.is_too_many_requests());
        assert_eq!(
            rate_limited.to_string(),
            "请求太频繁（限 3 次/秒），请稍后再试"
        );

        let offline = LookupError::from("AcoustID 未启用");
        assert!(!offline.is_quota_exceeded());
        assert_eq!(offline.to_string(), "AcoustID 未启用");
    }

    #[test]
    fn user_key_is_persisted_and_loaded_for_future_requirement() {
        let c = conn();
        save(
            &c,
            &Config {
                enabled: true,
                api_key: "k".into(),
                user_key: "u-2027".into(),
            },
        )
        .expect("保存应成功");
        assert_eq!(load(&c).user_key, "u-2027", "user key 应从偏好读取");
    }

    /// 带 Chromaprint 指纹的曲目：让 `lookup` 能一路走到**真正发请求**的那一步
    /// （配额占用 → HTTP POST）。只写偏好键，不走 `acoustid::save`：
    /// 后者会 `config::reload` 改进程级配置缓存，污染并行用例。
    fn fp_fixture(c: &Connection) {
        c.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, duration_sec)
             VALUES (1, 1, 'k', 'x.mp3', 200)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO fingerprint (track_id, kind, fp, fp_compressed)
             VALUES (1, 'chromaprint', 'fp-raw', 'fp-compressed')",
            [],
        )
        .unwrap();
    }

    /// issue #14 AC1：「启用 AcoustID」开关（统一判定里的 `acoustid` 源 id）
    /// 显式关闭后，AcoustID 必须**零请求**。
    ///
    /// 观测方式：**每日配额**在真正发 HTTP POST 之前就被占用
    /// （`acoustid::lookup` → `acquire()` → `lookup_online`），所以
    /// 「配额计数没有增加」严格等价于「一次请求都没发出去」——
    /// 这不是「没报错」当证据，也不是「没拿到结果」当证据。
    ///
    /// 对照组（开关打开）用同一个夹具证明请求路径确实会被走到：
    /// 配额被占用了一次。出网被改道到「已关闭的回环端口」，
    /// 所以对照臂也**不出网**（连接立刻被拒绝）。
    ///
    /// #102：AcoustID 的门闩现在**统一走** `config::source_enabled`（唯一真值），
    /// 与调优页显示的生效值同源。切换之前这里走的是 `acoustid::load` → `resolve`
    /// 自己的一套判定，两者读同一个旧键 `acoustid.enabled`，但真值来源不统一。
    #[test]
    fn acoustid_switch_off_makes_zero_requests() {
        let c = conn();
        fp_fixture(&c);
        // 整条用例都在「出网被改道到已关闭的回环端口」下跑：
        // 万一门闩被绕过（例如有人删掉 `if !cfg.enabled` 分支），
        // 请求也只会撞上本机一个立刻拒绝连接的端口，不会真的打到 AcoustID。
        let _overrides = crate::tests::ProxyOverridesGuard::acquire();
        crate::tests::block_source_egress("acoustid");

        // 开关关掉，但 **API key 保留**：这样「没发请求」只可能来自开关，
        // 而不是「没配 key」（后者在另一个门闩上，属于另一个用例）。
        crate::config::save(&c, "acoustid.enabled", Some("0")).unwrap();
        crate::config::save(&c, "acoustid.key", Some("probe-key")).unwrap();
        assert_eq!(
            crate::config::source_enabled(&c, "acoustid"),
            Some(false),
            "统一判定必须读到界面刚写入的关闭值"
        );
        assert!(
            !load(&c).enabled,
            "运行时判定也必须读到关闭（否则门闩根本不生效）"
        );
        assert_eq!(
            load(&c).enabled,
            crate::config::source_enabled(&c, "acoustid").unwrap_or(false),
            "运行时判定必须与统一判定同值（#102：唯一真值）"
        );
        assert_eq!(
            load(&c).api_key,
            "probe-key",
            "前置条件：key 必须保留，排除「没配 key」这个原因"
        );

        let err = lookup(&c, 1, false).unwrap_err();
        assert!(
            err.contains("未启用"),
            "开关关闭后必须报「未启用」，实际: {err}"
        );
        assert_eq!(
            quota_used(&c),
            0,
            "开关关闭后不得占用任何请求配额（配额在真正发请求之前占用 ⇒ 零请求）"
        );

        // 对照组：把开关打开，同一个夹具必须走进请求路径（配额被占用一次）。
        // 出网已改道到已关闭的回环端口：连接立刻被拒绝，全程不出网。
        crate::config::save(&c, "acoustid.enabled", Some("1")).unwrap();
        assert!(load(&c).enabled, "对照组：开关必须真的打开");
        let err_on = lookup(&c, 1, false).unwrap_err();
        assert!(
            !err_on.contains("未启用"),
            "对照组：开关打开后不得再报「未启用」，实际: {err_on}"
        );
        assert_eq!(
            quota_used(&c),
            1,
            "对照组：开关打开后必须占用一次请求配额（证明上面的 0 是开关造成的，不是环境问题）"
        );
    }
}
