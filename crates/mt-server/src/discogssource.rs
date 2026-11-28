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
    /// 碟内曲目顺序（详情 tracklist；用来推出曲序建议）
    #[serde(default)]
    pub track_titles: Vec<String>,
    /// 全部图片（primary 优先、大图优先；封面候选的第三个来源）
    #[serde(default)]
    pub images: Vec<mt_sources::DiscogsImage>,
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
    let enabled = crate::config::cached("discogs.enabled")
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
        track_titles: Vec::new(),
        // 搜索接口没有图片；详情补齐
        images: Vec::new(),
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
            Box::new(mt_sources::UreqClient::for_source("discogs")),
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
    // 详情补强（一次；同一专辑后续走缓存）。
    // 缓存命中时 lookup_with 已带回详情字段（见下方回写），不再重复打网络。
    if info.track_count.is_none()
        && info.images.is_empty()
        && let Ok(id) = info.release_id.parse::<i64>()
    {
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
                    info.track_titles = rel.track_titles;
                }
                if rel.cover_url.is_some() {
                    info.cover_url = rel.cover_url;
                }
                if !rel.images.is_empty() {
                    info.images = rel.images;
                }
            }
            Err(e) => tracing::debug!(release_id = id, error = %e, "Discogs 详情失败（忽略）"),
        }
    }
    // 关键：lookup_with 在搜索命中时先存了一份只有搜索字段的快照；
    // 详情补强后必须回写，否则缓存命中永远拿不到 catno/track_count，
    // 每个曲目都要重打详情接口（#42 的扩展字段提案依赖这里）。
    let _ = store(conn, &cache_key(album, artist), &info);
    Ok(Some(info))
}

/// 用 Discogs `tracklist` 反推曲序：命中第几首（从 1 开始）。
///
/// 归一化后比较（简繁/大小写/标点），只认「唯一命中」——
/// 同一发行里两首同名时无法判断是哪一个，宁可返回 None 也不猜。
pub fn track_no_from_tracklist(title: &str, track_titles: &[String]) -> Option<u32> {
    let want = mt_core::search::normalized(title);
    if want.is_empty() {
        return None;
    }
    let hits: Vec<u32> = track_titles
        .iter()
        .enumerate()
        .filter(|(_, t)| mt_core::search::normalized(t) == want)
        .map(|(i, _)| i as u32 + 1)
        .collect();
    // 唯一命中才采纳：两首同名时无法判断是哪一个
    match hits.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// 由 tracklist 推出的曲序建议：与当前序号相同则不产生（避免噪音）。
pub fn track_no_proposal(
    info: &DiscogsInfo,
    current_title: Option<&str>,
    current_track_no: Option<i32>,
) -> Option<Proposal> {
    let title = current_title.map(str::trim).filter(|t| !t.is_empty())?;
    let want = track_no_from_tracklist(title, &info.track_titles)?;
    if current_track_no == Some(want as i32) {
        return None;
    }
    Some(Proposal {
        script_only: false,
        field: "track_no".to_string(),
        from: current_track_no.map(|n| n.to_string()),
        to: want.to_string(),
        source: "discogs".to_string(),
    })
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

/// 由 Discogs 的 label / catno / track_count 生成扩展字段建议（#42）。
///
/// 字段名必须是 `mt_core::Field::from_key` 认得的 `extra:<key>` 形式——
/// `extra:label` / `extra:catalog_no` / `extra:track_total`。写入链
/// （`Field::Extra` → `TagSet::set_extra`）会把它们落到强类型列，
/// 直接写 `label` / `catno` 则会被当未知字段丢掉。
/// 只补本地为空的字段：空串、占位符与非法曲目数一律不产生建议，
/// 已有本地值时保留原值，不静默覆盖。
pub fn extra_field_proposals(
    info: &DiscogsInfo,
    current_label: Option<&str>,
    current_catno: Option<&str>,
    current_track_total: Option<i32>,
) -> Vec<Proposal> {
    const PLACEHOLDERS: &[&str] = &[
        "-",
        "--",
        "n/a",
        "na",
        "none",
        "null",
        "unknown",
        "various",
        "not available",
    ];
    fn clean(v: Option<&str>) -> Option<String> {
        let s = v.map(str::trim).filter(|s| !s.is_empty())?;
        if PLACEHOLDERS.contains(&s.to_ascii_lowercase().as_str()) {
            return None;
        }
        Some(s.to_string())
    }
    // 本地占位符（N/A / - / unknown…）也视为空：真实 Discogs 值应能纠正它
    let is_missing = |v: Option<&str>| clean(v).is_none();
    let make = |field: &str, to: String| Proposal {
        script_only: false,
        field: field.to_string(),
        from: None,
        to,
        source: "discogs".to_string(),
    };
    let mut out = Vec::new();
    if is_missing(current_label)
        && let Some(v) = clean(info.label.as_deref())
    {
        out.push(make("extra:label", v));
    }
    if is_missing(current_catno)
        && let Some(v) = clean(info.catno.as_deref())
    {
        out.push(make("extra:catalog_no", v));
    }
    if current_track_total.unwrap_or(0) <= 0
        && let Some(n) = info.track_count.filter(|n| *n > 0)
    {
        out.push(make("extra:track_total", n.to_string()));
    }
    out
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
    fn track_no_matches_exact_title() {
        // 碟里第 2 首就是当前曲目 → 建议 2
        let titles = vec!["冲开一切".to_string(), "交织千个心".to_string()];
        assert_eq!(track_no_from_tracklist("交织千个心", &titles), Some(2));
    }

    #[test]
    fn track_no_gives_up_when_title_repeats() {
        // 同一张碟里两首同名（如两版录音）：无法判断是哪一个，不猜
        let titles = vec![
            "孤单一吻".to_string(),
            "灰色轨迹".to_string(),
            "孤单一吻".to_string(),
        ];
        assert_eq!(track_no_from_tracklist("孤单一吻", &titles), None);
    }

    #[test]
    fn track_no_ignores_near_matches() {
        // 只认归一化后完全相等：现场版/混音版指到录音室曲目会写错序号，
        // 宁可不建议（这是刻意的取舍，不是漏实现）
        let titles = vec!["冲开一切".to_string(), "交织千个心".to_string()];
        assert_eq!(track_no_from_tracklist("冲开一切 (Live)", &titles), None);
        assert_eq!(track_no_from_tracklist("冲开一切", &[]), None);
    }

    #[test]
    fn track_no_normalizes_script_and_punctuation() {
        // 简繁 + 全角括号都应视为同一首
        let titles = vec!["樂與怒".to_string(), "海阔天空".to_string()];
        assert_eq!(track_no_from_tracklist("乐与怒", &titles), Some(1));
    }

    fn info_with_tracks(titles: &[&str]) -> DiscogsInfo {
        DiscogsInfo {
            release_id: "1".into(),
            album: "乐与怒".into(),
            artist: Some("Beyond".into()),
            year: Some(1993),
            label: None,
            catno: None,
            cover_url: None,
            track_count: Some(titles.len() as u32),
            track_titles: titles.iter().map(|s| s.to_string()).collect(),
            images: Vec::new(),
        }
    }

    #[test]
    fn track_no_proposal_only_when_different() {
        let info = info_with_tracks(&["冲开一切", "交织千个心"]);
        // 当前没有序号 → 建议第 1 首
        let p = track_no_proposal(&info, Some("冲开一切"), None).expect("应给出建议");
        assert_eq!(p.field, "track_no");
        assert_eq!(p.to, "1");
        assert_eq!(p.source, "discogs");
        // 序号已经对了 → 不产生无意义建议
        assert!(track_no_proposal(&info, Some("冲开一切"), Some(1)).is_none());
        // 序号错了 → 建议改正
        let p = track_no_proposal(&info, Some("交织千个心"), Some(1)).expect("应纠正");
        assert_eq!(p.to, "2");
        // 标题在碟里找不到 → 不建议
        assert!(track_no_proposal(&info, Some("不存在的歌"), None).is_none());
        // 没有 tracklist（缓存里旧数据）→ 不建议
        assert!(track_no_proposal(&info_with_tracks(&[]), Some("冲开一切"), None).is_none());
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
            track_titles: Vec::new(),
            images: Vec::new(),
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

    fn info_with_extras() -> DiscogsInfo {
        DiscogsInfo {
            release_id: "1".into(),
            album: "乐与怒".into(),
            artist: Some("Beyond".into()),
            year: Some(1993),
            label: Some(" 环球唱片 ".into()),
            catno: Some("PCS-7088".into()),
            cover_url: None,
            track_count: Some(13),
            track_titles: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn extra_field_proposals_fill_empty_label_catno_track_total() {
        let info = info_with_extras();
        let p = extra_field_proposals(&info, None, None, None);
        assert_eq!(p.len(), 3, "应有三条扩展字段建议：{p:?}");
        let by = |f: &str| p.iter().find(|x| x.field == f).cloned().expect(f);
        let label = by("extra:label");
        assert_eq!(label.to, "环球唱片", "值应去掉首尾空白");
        assert_eq!(label.source, "discogs");
        assert_eq!(label.from, None);
        assert!(!label.script_only);
        assert_eq!(by("extra:catalog_no").to, "PCS-7088");
        assert_eq!(by("extra:track_total").to, "13");
    }

    #[test]
    fn extra_field_proposals_keep_local_values() {
        let info = info_with_extras();
        let p = extra_field_proposals(&info, Some("华纳"), Some("A-1"), Some(11));
        assert!(p.is_empty(), "本地已有值时不应静默覆盖：{p:?}");
        let p = extra_field_proposals(&info, Some("华纳"), None, Some(11));
        assert_eq!(p.len(), 1, "只补本地为空的字段：{p:?}");
        assert_eq!(p[0].field, "extra:catalog_no");
        // 本地占位符算空：应允许 Discogs 的真实值纠正
        let p = extra_field_proposals(&info, Some("N/A"), Some("-"), None);
        assert_eq!(p.len(), 3, "本地占位符应视为空：{p:?}");
    }

    #[test]
    fn extra_field_proposals_filter_placeholders_and_implausible_counts() {
        let mut info = info_with_extras();
        info.label = Some(" N/A ".into());
        info.catno = Some("-".into());
        info.track_count = Some(0);
        assert!(
            extra_field_proposals(&info, None, None, None).is_empty(),
            "占位符与 0 曲目数不应产生建议"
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
