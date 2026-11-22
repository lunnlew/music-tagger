//! AcoustID 查询：把本地 Chromaprint 指纹发给官方服务，换回 MusicBrainz 录音 ID。
//!
//! 需要用户在设置里填 API key（https://acoustid.org/new-application 免费申请）。
//! 未配置 key 时不发请求，直接返回明确原因，避免用户以为是"没匹配到"。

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
/// - `MT_ACOUSTID_ENABLED`：1/0/true/false
pub fn env_override() -> Option<Config> {
    parse_env(
        std::env::var("MT_ACOUSTID_KEY").ok(),
        std::env::var("MT_ACOUSTID_ENABLED").ok(),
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
        enabled: db_enabled == Some("1"),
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
    resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_KEY),
        env_override(),
    )
    .0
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
    Ok(())
}

/// 限流：第三方服务通常允许 ~3 请求/秒，这里统一压到 <=2.5/s，
/// 且同一进程内串行，避免并发点击把配额打光。
static LAST_CALL: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
const MIN_INTERVAL_MS: u64 = 400;

fn throttle() {
    let mut last = LAST_CALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev) = *last {
        let elapsed = prev.elapsed().as_millis() as u64;
        if elapsed < MIN_INTERVAL_MS {
            std::thread::sleep(std::time::Duration::from_millis(MIN_INTERVAL_MS - elapsed));
        }
    }
    *last = Some(std::time::Instant::now());
}

fn hash_fp(fp: &str) -> String {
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
fn result_key(track_id: i64) -> String {
    format!("acoustid.result.{track_id}")
}

pub fn cached_result(conn: &Connection, track_id: i64) -> Option<LookupResult> {
    let raw = get_pref(&conn, &result_key(track_id))?;
    serde_json::from_str(&raw).ok()
}

pub fn store_result(
    conn: &Connection,
    track_id: i64,
    res: &LookupResult,
) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(res).unwrap_or_else(|_| "{}".into());
    set_pref(conn, &result_key(track_id), &raw)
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
    if !force {
        if let Some(cached) = cache_get(conn, track_id) {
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
                        if let Some(p) = cached.payload.as_deref() {
                            if let Ok(hit) = serde_json::from_str::<LookupResult>(p) {
                                return Ok(hit);
                            }
                        }
                    }
                    "miss" => {
                        return Err("AcoustID 没有匹配结果（已缓存，7 天内不重复请求）".into());
                    }
                    _ => {}
                }
            }
        }
    }

    // 2) 真正请求（全局限流，防止把配额打光）
    throttle();
    let result = lookup_online(cfg.api_key.trim(), &fp, duration);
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
pub fn lookup_online(api_key: &str, fp: &str, duration: i64) -> Result<LookupResult, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("没有配置 AcoustID API key".into());
    }
    let url = format!(
        "https://api.acoustid.org/v2/lookup?client={}&meta=recordings+releasegroups&duration={}&fingerprint={}",
        urlencode(key.trim()),
        duration.max(1),
        urlencode(fp)
    );
    let body = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .map_err(|e| format!("请求 AcoustID 失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取 AcoustID 响应失败：{e}"))?;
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

    fn conn() -> Connection {
        let c = mt_db::open_migrated(":memory:")
            .or_else(|_| {
                let d = std::env::current_dir()
                    .unwrap()
                    .join("target/tmp-test/acoustid.db");
                let _ = std::fs::remove_file(&d);
                mt_db::open_migrated(d)
            })
            .unwrap();
        c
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
    fn throttle_keeps_min_interval() {
        let t0 = std::time::Instant::now();
        throttle();
        throttle();
        let elapsed = t0.elapsed().as_millis() as u64;
        assert!(
            elapsed >= MIN_INTERVAL_MS,
            "两次调用至少间隔 {MIN_INTERVAL_MS}ms，实际 {elapsed}ms"
        );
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
