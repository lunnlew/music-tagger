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

/// 环境变量（优先级高于数据库，便于容器/CI 部署）：
/// - `MT_ACOUSTID_KEY`：API key
/// - `MT_ACOUSTID_ENABLED`：1/0/true/false
pub fn env_override() -> Option<Config> {
    let key = std::env::var("MT_ACOUSTID_KEY").ok().filter(|s| !s.trim().is_empty());
    let enabled = std::env::var("MT_ACOUSTID_ENABLED").ok();
    if key.is_none() && enabled.is_none() {
        return None;
    }
    let enabled = enabled
        .as_deref()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(true); // 只给了 key 时默认视为启用
    Some(Config {
        enabled,
        api_key: key.unwrap_or_default(),
    })
}

pub fn load(conn: &Connection) -> Config {
    let db = Config {
        enabled: get_pref(conn, KEY_ENABLED).as_deref() == Some("1"),
        api_key: get_pref(conn, KEY_KEY).unwrap_or_default(),
    };
    match env_override() {
        // 环境变量给了 key：以它为准；没给 key 只给了开关，则沿用库里的 key
        Some(env) if !env.api_key.is_empty() => env,
        Some(env) => Config {
            enabled: env.enabled,
            api_key: db.api_key,
        },
        None => db,
    }
}

/// 配置来源：env 时界面应提示「由环境变量提供」，避免用户改了没生效
pub fn config_source() -> &'static str {
    if env_override().is_some() { "env" } else { "db" }
}

pub fn save(conn: &Connection, cfg: &Config) -> Result<(), rusqlite::Error> {
    set_pref(conn, KEY_ENABLED, if cfg.enabled { "1" } else { "0" })?;
    set_pref(conn, KEY_KEY, cfg.api_key.trim())?;
    Ok(())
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

/// 查一次 AcoustID（带缓存）。返回 Err 时带上人能看懂的原因。
pub fn lookup(conn: &Connection, track_id: i64, force: bool) -> Result<LookupResult, String> {
    let cfg = load(conn);
    if !cfg.enabled {
        return Err("AcoustID 未启用：到设置里打开并填入 API key".into());
    }
    if cfg.api_key.trim().is_empty() {
        return Err("没有配置 AcoustID API key（acoustid.org 免费申请）".into());
    }
    if !force {
        if let Some(hit) = cached_result(conn, track_id) {
            return Ok(hit);
        }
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
    let hit = lookup_online(cfg.api_key.trim(), &fp, duration)?;
    let _ = store_result(conn, track_id, &hit);
    Ok(hit)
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
