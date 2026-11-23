//! Discogs 源的服务端配置与建议（M3 增强）。
//!
//! 配置优先级与 AcoustID 一致：**界面（数据库）> 环境变量预设 > 默认**。
//! 环境变量：`MT_DISCOGS_KEY`（个人 token）、`MT_DISCOGS_ENABLED`（0/1/true/false）。
//!
//! 用途：作为 MusicBrainz 之外的**第二意见**，只补 MB 没给出的字段
//! （album 缺失时补专辑名 / year / artist），并且始终是 Review 级。

use rusqlite::{Connection, params};

use crate::musicbrainz::Proposal;

pub const KEY_ENABLED: &str = "discogs.enabled";
pub const KEY_TOKEN: &str = "discogs.key";

/// 一次 Discogs 查询的结果（只保留对建议有用的字段）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct DiscogsInfo {
    pub release_id: String,
    pub album: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    /// 厂牌（可能为空），写进 extras 供用户参考
    pub label: Option<String>,
    /// 目录号
    pub catno: Option<String>,
    /// 主图
    pub cover_url: Option<String>,
    /// 曲目数（来自详情 tracklist；搜索接口没有）
    #[serde(default)]
    pub track_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub enabled: bool,
    pub token: String,
}

const TTL_SECS: i64 = 7 * 24 * 3600;

fn get_pref(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key = ?1",
        params![key],
        |r| r.get(0),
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

/// 环境变量预设（只给默认值，不覆盖界面里保存过的）。
pub fn env_override() -> Option<Config> {
    let token = std::env::var("MT_DISCOGS_KEY").ok()?;
    if token.trim().is_empty() {
        return None;
    }
    let enabled = std::env::var("MT_DISCOGS_ENABLED")
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(true);
    Some(Config {
        enabled,
        token: token.trim().to_string(),
    })
}

/// 优先级：界面（数据库）> 环境变量 > 默认。
pub fn resolve(
    db_enabled: Option<&str>,
    db_token: Option<String>,
    env: Option<Config>,
) -> (Config, &'static str) {
    let db = Config {
        enabled: db_enabled == Some("1"),
        token: db_token.unwrap_or_default().trim().to_string(),
    };
    if !db.token.is_empty() {
        return (db, "db");
    }
    match env {
        Some(env) if !env.token.is_empty() => (
            Config {
                // 开关仍以界面为准（界面没设过才用环境变量的默认值）
                enabled: if db_enabled.is_some() {
                    db.enabled
                } else {
                    env.enabled
                },
                token: env.token,
            },
            "env",
        ),
        _ => (db, "db"),
    }
}

pub fn load(conn: &Connection) -> Config {
    resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_TOKEN),
        env_override(),
    )
    .0
}

/// 配置来源：`env` = key 来自环境变量（界面填 key 会覆盖），`db` = 存在数据库。
pub fn config_source(conn: &Connection) -> &'static str {
    resolve(
        get_pref(conn, KEY_ENABLED).as_deref(),
        get_pref(conn, KEY_TOKEN),
        env_override(),
    )
    .1
}

pub fn save(conn: &Connection, cfg: &Config) -> Result<(), rusqlite::Error> {
    set_pref(conn, KEY_ENABLED, if cfg.enabled { "1" } else { "0" })?;
    set_pref(conn, KEY_TOKEN, cfg.token.trim())
}

fn cache_key(album: &str, artist: Option<&str>) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |s: &str| {
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(&normalize(album));
    feed("\u{1}");
    feed(&normalize(artist.unwrap_or("")));
    format!("discogs.release.{h:016x}")
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn cached(conn: &Connection, key: &str) -> Option<DiscogsInfo> {
    let (raw, updated): (String, i64) = conn
        .query_row(
            "SELECT value, updated_at FROM preference WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if now - updated > TTL_SECS {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

fn store(conn: &Connection, key: &str, info: &DiscogsInfo) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(info).unwrap_or_default();
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![key, raw],
    )?;
    Ok(())
}

/// 在候选里挑最像的一个：标题相似度为主、艺术家相似度为辅，阈值 0.6。
pub fn pick_best(
    album: &str,
    artist: Option<&str>,
    cands: &[mt_sources::Candidate],
) -> Option<mt_sources::Candidate> {
    let mut best: Option<(f32, mt_sources::Candidate)> = None;
    for c in cands {
        let t = mt_core::score::text_similarity(album, &c.title);
        if t < 0.6 {
            continue;
        }
        let a = match (artist, c.artist.as_deref()) {
            (Some(want), Some(got)) => mt_core::score::text_similarity(want, got),
            // 艺术家未知时不奖不罚
            _ => 0.5,
        };
        let score = t * 0.7 + a * 0.3;
        if best.as_ref().map(|(b, _)| score > *b).unwrap_or(true) {
            best = Some((score, c.clone()));
        }
    }
    best.map(|(_, c)| c)
}

/// 查询专辑（先缓存；命中阈值才返回）。`search` 可注入以便测试。
pub fn lookup_with(
    conn: &Connection,
    album: &str,
    artist: Option<&str>,
    search: impl FnOnce(&mt_sources::DiscogsQuery) -> Result<Vec<mt_sources::Candidate>, String>,
) -> Result<Option<DiscogsInfo>, String> {
    let album = album.trim();
    if album.is_empty() {
        return Ok(None);
    }
    let key = cache_key(album, artist);
    if let Some(hit) = cached(conn, &key) {
        return Ok(Some(hit));
    }
    let q = mt_sources::DiscogsQuery {
        title: album.to_string(),
        artist: artist.map(str::to_string),
    };
    let cands = search(&q)?;
    let Some(c) = pick_best(album, artist, &cands) else {
        return Ok(None);
    };
    let info = DiscogsInfo {
        release_id: c.release_id,
        album: c.title,
        artist: c.artist,
        year: c.year,
        label: c.extra.get("label").cloned(),
        catno: c.extra.get("catno").cloned(),
        cover_url: c.extra.get("cover_image").cloned(),
        track_count: None,
    };
    let _ = store(conn, &key, &info);
    Ok(Some(info))
}

/// 真实网络版本：按配置决定是否可用（未启用/无 token 直接返回 None）。
///
/// 搜索命中后再取一次 `/releases/{id}` 详情：拿到更准的年份、主厂牌 + 目录号、
/// 曲目数与主图。详情失败不影响主流程（缺字段就缺）。
pub fn lookup(
    conn: &Connection,
    album: &str,
    artist: Option<&str>,
) -> Result<Option<DiscogsInfo>, String> {
    let cfg = load(conn);
    if !cfg.enabled || cfg.token.trim().is_empty() {
        return Ok(None);
    }
    let dg = || {
        mt_sources::Discogs::with_client(
            Box::new(mt_sources::UreqClient::default()),
            "https://api.discogs.com".to_string(),
            mt_sources::DISCOGS_USER_AGENT.to_string(),
            Some(cfg.token.clone()),
        )
    };
    let Some(mut info) = lookup_with(conn, album, artist, |q| {
        dg().search_release(q).map_err(|e| e.to_string())
    })?
    else {
        return Ok(None);
    };
    // 详情补强（一次；同一专辑后续走缓存）
    if let Ok(id) = info.release_id.parse::<i64>() {
        match dg().release(id) {
            Ok(rel) => {
                if rel.year.is_some() {
                    info.year = rel.year;
                }
                if let Some((name, catno)) = rel.labels.first() {
                    info.label = Some(name.clone());
                    if !catno.is_empty() {
                        info.catno = Some(catno.clone());
                    }
                }
                if !rel.track_titles.is_empty() {
                    info.track_count = Some(rel.track_titles.len() as u32);
                }
                if rel.cover_url.is_some() {
                    info.cover_url = rel.cover_url;
                }
            }
            Err(e) => tracing::debug!(release_id = id, error = %e, "Discogs 详情失败（忽略）"),
        }
    }
    Ok(Some(info))
}

/// 由 Discogs 信息生成建议：album（仅缺失时）/ artist / year。
/// 复用 `musicbrainz::proposals` 以保证 `script_only` 等判定一致。
pub fn proposals(
    info: &DiscogsInfo,
    current_album: Option<&str>,
    current_artist: Option<&str>,
    current_year: Option<i32>,
) -> Vec<Proposal> {
    let mb = crate::musicbrainz::MbRecording {
        recording_id: info.release_id.clone(),
        title: None,
        artist: info.artist.clone(),
        album: Some(info.album.clone()),
        year: info.year,
    };
    let album_missing = current_album.map(|a| a.trim().is_empty()).unwrap_or(true);
    crate::musicbrainz::proposals(&mb, None, current_artist, current_album, current_year)
        .into_iter()
        .filter(|p| p.field != "album" || album_missing)
        .map(|mut p| {
            p.source = "discogs".into();
            p
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        c
    }

    fn cand(id: &str, title: &str, artist: &str, year: i32) -> mt_sources::Candidate {
        mt_sources::Candidate {
            source: Some("discogs".into()),
            release_id: id.into(),
            title: title.into(),
            artist: Some(artist.into()),
            year: Some(year),
            track_count: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn picks_best_match_and_rejects_unrelated() {
        let cands = vec![
            cand("1", "完全无关的专辑", "别人", 1990),
            cand("2", "乐与怒", "Beyond", 1993),
        ];
        let best = pick_best("乐与怒", Some("Beyond"), &cands).expect("应命中");
        assert_eq!(best.release_id, "2");
        // 全都不像 → None
        assert!(pick_best("乐与怒", Some("Beyond"), &cands[..1]).is_none());
    }

    #[test]
    fn second_lookup_hits_cache() {
        let c = mem();
        let mut calls = 0;
        let first = lookup_with(&c, "乐与怒", Some("Beyond"), |q| {
            calls += 1;
            assert_eq!(q.title, "乐与怒");
            Ok(vec![cand("9", "乐与怒", "Beyond", 1993)])
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(first.year, Some(1993));
        let second = lookup_with(&c, " 乐与怒 ", Some("beyond"), |_| panic!("应命中缓存")).unwrap();
        assert_eq!(second, Some(first));
    }

    #[test]
    fn empty_album_skips_network() {
        let c = mem();
        assert!(
            lookup_with(&c, "  ", None, |_| panic!("不应查网络"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn proposals_only_fill_missing_album() {
        let info = DiscogsInfo {
            release_id: "1".into(),
            album: "乐与怒".into(),
            artist: Some("Beyond".into()),
            year: Some(1993),
            label: None,
            catno: None,
            cover_url: None,
            track_count: None,
        };
        let p = proposals(&info, Some("黄家驹原作精选集"), Some("Beyond"), Some(1993));
        assert!(p.iter().all(|x| x.field != "album"));
        let p = proposals(&info, Some(""), Some("Beyond"), None);
        assert!(p.iter().any(|x| x.field == "album" && x.to == "乐与怒"));
        assert!(p.iter().any(|x| x.field == "year"));
        assert!(
            p.iter().all(|x| x.source == "discogs"),
            "来源应标为 discogs"
        );
    }

    #[test]
    fn env_preset_is_used_only_when_db_empty() {
        // 无界面配置 → 用环境预设
        let (cfg, src) = resolve(
            None,
            None,
            Some(Config {
                enabled: true,
                token: "envtok".into(),
            }),
        );
        assert_eq!(src, "env");
        assert_eq!(cfg.token, "envtok");
        // 界面填过 → 界面优先
        let (cfg, src) = resolve(
            Some("0"),
            Some("dbtok".into()),
            Some(Config {
                enabled: true,
                token: "envtok".into(),
            }),
        );
        assert_eq!(src, "db");
        assert_eq!(cfg.token, "dbtok");
        assert!(!cfg.enabled);
    }
}
