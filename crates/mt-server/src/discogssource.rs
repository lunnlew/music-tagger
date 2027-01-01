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
    /// 与 `track_titles` 同序的原始 position（`A1` / `1-01` / `2-03`），用于还原碟号
    #[serde(default)]
    pub track_positions: Vec<Option<String>>,
    /// 与 `track_titles` 同序的作曲者（Discogs extraartists；旧缓存为空）
    #[serde(default)]
    pub track_composers: Vec<Option<String>>,
    /// 发行流派（Discogs genres + styles；旧缓存没有 ⇒ 空）
    #[serde(default)]
    pub genres: Vec<String>,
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
        // issue #102："启用 Discogs" 的判定与统一 source_enabled 共用同一套真值解析，
        // 避免界面写 "true"/"yes"/"on" 时统一判定认为开、运行时这里却当作关而零请求。
        enabled: db_enabled
            .map(crate::config::parse_enabled)
            .unwrap_or(false),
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

/// 开关的**三态**（#338）：`None` = 用户从没在设置里动过（停在默认位置），
/// `Some(true/false)` = 显式开 / 显式关。
///
/// 开/关以统一判定 `config::source_enabled` 为准（与运行时请求门闩同源，
/// 清单不能和实际出网行为分叉）；「有没有动过」由 preference 里有没有这一行决定：
/// - 界面写过 → 显式（开和关都算用户动过）；
/// - 没写过、但环境变量显式打开 → 也算开（明确要它开）；
/// - 其它 → 默认位置，用户从没动过。
///
/// `resolve()` 里那个 `unwrap_or(false)` 把「从没动过」折成了「关掉」，
/// 清单据此才敢说「已在设置中关闭」——那是在替用户编造操作（issue #338 选项 A）。
pub fn switch_state(conn: &Connection) -> Option<bool> {
    let on = crate::config::source_enabled(conn, "discogs").unwrap_or(false);
    if crate::config::stored(conn, KEY_ENABLED).is_some() {
        return Some(on);
    }
    if on {
        return Some(true);
    }
    None
}

/// Discogs 的四档状态（#338）：与 provider 清单、设置页用的是同一套判定。
///
/// 凭据优先：没有 token 时无论开关在哪一档都是 `Unconfigured`——
/// 两种「没 token」卡在同一件事上（先弄到 token），界面只需说这一句。
pub fn source_state(conn: &Connection) -> mt_sources::provider::SourceState {
    use mt_sources::provider::SourceState;
    let cfg = load(conn);
    if cfg.token.trim().is_empty() {
        return SourceState::Unconfigured;
    }
    match switch_state(conn) {
        Some(true) => SourceState::Enabled,
        Some(false) => SourceState::Disabled,
        None => SourceState::DefaultOff,
    }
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

fn store(
    conn: &Connection,
    key: &str,
    info: &DiscogsInfo,
    now: i64,
) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(info).unwrap_or_default();
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, raw, now],
    )?;
    Ok(())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 详情状态独立存一份：成功一次后同一专辑不再打详情；失败写短 TTL，
/// 避免专辑里每首曲目都重复请求（限流/故障时尤其重要）。
const DETAIL_RETRY_SECS: i64 = 15 * 60;

/// "ok" 状态冷却不得长于缓存 TTL：状态与缓存由同一个 now 写入，
/// 若冷却更长，缓存过期后状态仍显示新鲜，会反复只回基础信息（R18-F89-2）。
const DETAIL_OK_TTL_SECS: i64 = TTL_SECS;

fn detail_state(conn: &Connection, key: &str) -> Option<(String, i64)> {
    conn.query_row(
        "SELECT value, updated_at FROM preference WHERE key = ?1",
        params![format!("{key}.detailfail")],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

/// 原子抢占详情请求权：同一专辑的并发曲目只有抢到的那个连接去打详情。
/// pending 也带超时，避免请求方崩溃后永久卡住。
fn claim_detail(conn: &Connection, key: &str) -> bool {
    let now = now_secs();
    let state_key = format!("{key}.detailfail");
    if let Some((state, updated)) = detail_state(conn, key) {
        // R18-F89-2：.detailfail 与 cache 曾各自调用 SQL unixepoch()，状态可能偏新。
        // "ok" 表示详情已写入 cache，新鲜度应以 cache 行为准；取两者较小值，
        // 杜绝 cache 已过期而 ok 仍显示新鲜、反复只回基础信息。
        let cache_updated: i64 = conn
            .query_row(
                "SELECT updated_at FROM preference WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .unwrap_or(updated);
        let effective = updated.min(cache_updated);
        let fresh = match state.as_str() {
            "ok" => now - effective < DETAIL_OK_TTL_SECS,
            "fail" | "pending" => now - updated < DETAIL_RETRY_SECS,
            _ => false,
        };
        if fresh {
            return false;
        }
    }
    // 条件 UPDATE（已存在但过期）→ INSERT OR IGNORE（尚不存在），两条语句各自原子；
    // SQLite 串行化写入，第二个竞争者在 UPDATE 时会看到刚写入的 pending 而退出。
    // "ok" 分支同样以 cache 行为准，兼容历史 skew 数据。
    let updated = conn
        .execute(
            "UPDATE preference SET value = 'pending', updated_at = ?2
             WHERE key = ?1 AND (
               (value = 'ok' AND min(updated_at, COALESCE((SELECT updated_at FROM preference WHERE key = ?5), updated_at)) <= ?3)
               OR (value IN ('fail', 'pending') AND updated_at <= ?4))",
            params![state_key, now, now - DETAIL_OK_TTL_SECS, now - DETAIL_RETRY_SECS, key],
        )
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Discogs 详情抢占 UPDATE 失败（视为未抢到）");
            0
        });
    if updated > 0 {
        return true;
    }
    conn.execute(
        "INSERT OR IGNORE INTO preference (key, value, updated_at) VALUES (?1, 'pending', ?2)",
        params![state_key, now],
    )
    .map(|n| n > 0)
    .unwrap_or_else(|e| {
        tracing::warn!(error = %e, "Discogs 详情抢占 INSERT OR IGNORE 失败（视为未抢到）");
        false
    })
}

fn set_detail_state(conn: &Connection, key: &str, state: &str, now: i64) {
    if let Err(e) = conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![format!("{key}.detailfail"), state, now],
    ) {
        tracing::debug!(error = %e, "Discogs 详情状态写入失败（忽略）");
    }
}

fn apply_detail(info: &mut DiscogsInfo, rel: mt_sources::DiscogsRelease) {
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
        info.track_positions = rel.track_positions;
        info.track_composers = rel.track_composers;
    }
    if !rel.genres.is_empty() {
        info.genres = rel.genres;
    }
    if rel.cover_url.is_some() {
        info.cover_url = rel.cover_url;
    }
    if !rel.images.is_empty() {
        info.images = rel.images;
    }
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
        track_positions: Vec::new(),
        track_composers: Vec::new(),
        genres: Vec::new(),
        // 搜索接口没有图片；详情补齐
        images: Vec::new(),
    };
    // R19-F89-2 / #218：搜索可能很慢，期间另一个 lookup_with_detail 可能已把带详情的
    // 条目写入缓存（track_titles / images / track_count 只有详情路径才会填充）。
    // 此时再 store 基础信息会覆盖掉详情。写回前重读缓存；已是详情条目则直接返回它。
    if let Some(fresh) = cached(conn, &key)
        .filter(|f| !f.track_titles.is_empty() || !f.images.is_empty() || f.track_count.is_some())
    {
        return Ok(Some(fresh));
    }
    let _ = store(conn, &key, &info, now_secs());
    Ok(Some(info))
}

/// 搜索 + 详情的可注入版本。详情成功写回完整缓存并标记 done；
/// 失败保留基础建议，写短 TTL 失败状态，后续曲目在冷却内不重复打详情。
pub fn lookup_with_detail(
    conn: &Connection,
    album: &str,
    artist: Option<&str>,
    search: impl FnOnce(&mt_sources::DiscogsQuery) -> Result<Vec<mt_sources::Candidate>, String>,
    detail: impl FnOnce(i64) -> Result<mt_sources::DiscogsRelease, String>,
) -> Result<Option<DiscogsInfo>, String> {
    // R18-F89-2：缓存与详情状态必须由同一个 now 写入，避免两次 unixepoch() 产生 skew。
    let now = now_secs();
    let Some(mut info) = lookup_with(conn, album, artist, search)? else {
        return Ok(None);
    };
    let Ok(id) = info.release_id.parse::<i64>() else {
        return Ok(Some(info));
    };
    let key = cache_key(album.trim(), artist);
    if !claim_detail(conn, &key) {
        // 详情已成功/失败冷却中/另一并发曲目已抢占 → 用现有（可能仍为基础）信息返回
        return Ok(Some(info));
    }
    match detail(id) {
        Ok(rel) => {
            apply_detail(&mut info, rel);
            // 详情写回本地缓存失败时不能标 "ok"：那会让后续曲目 7 天内都不再取详情。
            // 与详情请求失败同样写短冷却 "fail"，保留基础建议并允许后续重试。
            match store(conn, &key, &info, now) {
                Ok(()) => set_detail_state(conn, &key, "ok", now),
                Err(e) => {
                    tracing::warn!(release_id = id, error = %e, "Discogs 详情缓存写入失败（保留基础建议，稍后重试）");
                    set_detail_state(conn, &key, "fail", now);
                }
            }
        }
        Err(e) => {
            tracing::debug!(release_id = id, error = %e, "Discogs 详情失败（保留基础建议）");
            set_detail_state(conn, &key, "fail", now);
        }
    }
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
    // issue #102：运行时开关统一走 source_enabled（界面/bare/legacy 键 + 环境 + 默认），
    // 不再只信 resolve() 里的单一键解析；未知 id 时回落到 resolve 的结果。
    let on = crate::config::source_enabled(conn, "discogs").unwrap_or(cfg.enabled);
    if !on || cfg.token.trim().is_empty() {
        return Ok(None);
    }
    let dg = || {
        mt_sources::Discogs::with_client(
            Box::new(crate::config::client_discogs()),
            "https://api.discogs.com".to_string(),
            mt_sources::DISCOGS_USER_AGENT.to_string(),
            Some(cfg.token.clone()),
        )
    };
    lookup_with_detail(
        conn,
        album,
        artist,
        |q| dg().search_release(q).map_err(|e| e.to_string()),
        |id| dg().release(id).map_err(|e| e.to_string()),
    )
}

/// 把 Discogs `position` 解析成 `(碟号, 曲序号)`。
///
/// 常见形态：`1-01` / `2.03` / `CD1-05` / `A1` / `03`。
/// 黑胶的 `A1` 无法可靠映射到碟号（A/B 是面，不是碟），只返回曲序号。
pub fn split_position(position: &str) -> (Option<u32>, Option<u32>) {
    let s = position.trim();
    if s.is_empty() {
        return (None, None);
    }
    let lower = s.to_ascii_lowercase();
    let core = lower.strip_prefix("cd").unwrap_or(&lower);
    for sep in ['-', '.', '/'] {
        if let Some((a, b)) = core.split_once(sep)
            && let (Ok(disc), Ok(track)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
            && disc > 0
            && track > 0
        {
            return (Some(disc), Some(track));
        }
    }
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    // 黑胶的 `A1` / `B2` 是「面 + 曲序」，不是碟号；按整表顺序更安全。
    if s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return (None, None);
    }
    match digits.parse::<u32>() {
        Ok(track) if track > 0 && track <= 999 => (None, Some(track)),
        _ => (None, None),
    }
}

/// 用 Discogs `tracklist` 反推 `(碟号, 曲序号)`：标题唯一命中后，优先用 position。
fn unique_track_index(title: &str, track_titles: &[String]) -> Option<usize> {
    let want = mt_core::search::normalized(title);
    if want.is_empty() {
        return None;
    }
    let hits: Vec<usize> = track_titles
        .iter()
        .enumerate()
        .filter(|(_, t)| mt_core::search::normalized(t) == want)
        .map(|(i, _)| i)
        .collect();
    match hits.as_slice() {
        [index] => Some(*index),
        _ => None,
    }
}

fn track_position_from_tracklist(
    title: &str,
    track_titles: &[String],
    track_positions: &[Option<String>],
) -> Option<(Option<u32>, Option<u32>)> {
    let index = unique_track_index(title, track_titles)?;
    let (disc, track) = track_positions
        .get(index)
        .and_then(|p| p.as_deref())
        .map(split_position)
        .unwrap_or((None, None));
    Some((disc, track.or(Some(index as u32 + 1))))
}

/// 用 Discogs `tracklist` 反推曲序：命中第几首（从 1 开始）。
///
/// 归一化后比较（简繁/大小写/标点），只认「唯一命中」——
/// 同一发行里两首同名时无法判断是哪一个，宁可返回 None 也不猜。
#[cfg(test)]
pub fn track_no_from_tracklist(title: &str, track_titles: &[String]) -> Option<u32> {
    track_position_from_tracklist(title, track_titles, &[]).and_then(|(_, track)| track)
}

/// 由 tracklist 推出的曲序建议：与当前序号相同则不产生（避免噪音）。
pub fn track_no_proposal(
    info: &DiscogsInfo,
    current_title: Option<&str>,
    current_track_no: Option<i32>,
) -> Option<Proposal> {
    let title = current_title.map(str::trim).filter(|t| !t.is_empty())?;
    let (_, want) =
        track_position_from_tracklist(title, &info.track_titles, &info.track_positions)?;
    let want = want?;
    if current_track_no == Some(want as i32) {
        return None;
    }
    Some(Proposal {
        script_only: false,
        field: "track_no".to_string(),
        from: current_track_no.map(|n| n.to_string()),
        to: want.to_string(),
        source: "discogs".to_string(),
        alternatives: Vec::new(),
    })
}

/// 由 Discogs `position` 推出的碟号建议：与当前碟号相同则不产生。
pub fn disc_no_proposal(
    info: &DiscogsInfo,
    current_title: Option<&str>,
    current_disc_no: Option<i32>,
) -> Option<Proposal> {
    let title = current_title.map(str::trim).filter(|t| !t.is_empty())?;
    // 单碟发行的 position 也常写成 `1-01`；此时 disc=1 是结构性事实，不是
    // 需要用户确认的「碟号修正」。只有源里出现 ≥2 个碟号时才给建议。
    let discs: std::collections::BTreeSet<u32> = info
        .track_positions
        .iter()
        .filter_map(|p| p.as_deref())
        .filter_map(|p| split_position(p).0)
        .collect();
    if discs.len() < 2 {
        return None;
    }
    let (disc, _) =
        track_position_from_tracklist(title, &info.track_titles, &info.track_positions)?;
    let disc = disc?;
    if current_disc_no == Some(disc as i32) {
        return None;
    }
    Some(Proposal {
        script_only: false,
        field: "disc_no".to_string(),
        from: current_disc_no.map(|n| n.to_string()),
        to: disc.to_string(),
        source: "discogs".to_string(),
        alternatives: Vec::new(),
    })
}

/// 作曲者建议：只在本地为空时补（Discogs `extraartists` 的 Composed/Written）。
pub fn composer_proposal(
    info: &DiscogsInfo,
    current_title: Option<&str>,
    current_composer: Option<&str>,
) -> Option<Proposal> {
    if current_composer
        .map(str::trim)
        .is_some_and(|c| !c.is_empty())
    {
        return None;
    }
    let title = current_title.map(str::trim).filter(|t| !t.is_empty())?;
    let index = unique_track_index(title, &info.track_titles)?;
    let composer = info
        .track_composers
        .get(index)
        .and_then(|c| c.as_deref())
        .map(str::trim)
        .filter(|c| !c.is_empty())?;
    Some(Proposal {
        script_only: false,
        field: "composer".to_string(),
        from: None,
        to: composer.to_string(),
        source: "discogs".to_string(),
        alternatives: Vec::new(),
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
        alternatives: Vec::new(),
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
        let titles = vec!["划破长夜".to_string(), "点亮万盏灯".to_string()];
        assert_eq!(track_no_from_tracklist("点亮万盏灯", &titles), Some(2));
    }

    #[test]
    fn track_no_gives_up_when_title_repeats() {
        // 同一张碟里两首同名（如两版录音）：无法判断是哪一个，不猜
        let titles = vec![
            "寂静无声".to_string(),
            "昨日的回响".to_string(),
            "寂静无声".to_string(),
        ];
        assert_eq!(track_no_from_tracklist("寂静无声", &titles), None);
    }

    #[test]
    fn track_no_ignores_near_matches() {
        // 只认归一化后完全相等：现场版/混音版指到录音室曲目会写错序号，
        // 宁可不建议（这是刻意的取舍，不是漏实现）
        let titles = vec!["划破长夜".to_string(), "点亮万盏灯".to_string()];
        assert_eq!(track_no_from_tracklist("划破长夜 (Live)", &titles), None);
        assert_eq!(track_no_from_tracklist("划破长夜", &[]), None);
    }

    #[test]
    fn track_no_normalizes_script_and_punctuation() {
        // 简繁 + 全角括号都应视为同一首
        let titles = vec!["風暴夜".to_string(), "云淡风轻".to_string()];
        assert_eq!(track_no_from_tracklist("风暴夜", &titles), Some(1));
    }

    #[test]
    fn composer_proposal_fills_only_empty_and_known_track() {
        let mut info = info_with_tracks(&["划破长夜"]);
        info.track_composers = vec![Some("程远山".into())];
        let p = composer_proposal(&info, Some("划破长夜"), None).expect("空作曲者应给建议");
        assert_eq!(p.field, "composer");
        assert_eq!(p.to, "程远山");
        assert!(
            composer_proposal(&info, Some("划破长夜"), Some("程远山")).is_none(),
            "已有作曲者不覆盖"
        );
        assert!(
            composer_proposal(&info, Some("不存在"), None).is_none(),
            "不在 tracklist 里的曲目不能猜"
        );
    }

    #[test]
    fn split_position_handles_disc_and_side() {
        assert_eq!(split_position("1-01"), (Some(1), Some(1)));
        assert_eq!(split_position("2.03"), (Some(2), Some(3)));
        assert_eq!(split_position("CD2-3"), (Some(2), Some(3)));
        assert_eq!(
            split_position("A1"),
            (None, None),
            "黑胶面号不当作碟号/曲序"
        );
        assert_eq!(split_position("03"), (None, Some(3)));
        assert_eq!(split_position(""), (None, None));
    }

    #[test]
    fn multi_disc_position_drives_track_and_disc_proposals() {
        let info = DiscogsInfo {
            release_id: "1".into(),
            album: "2CD 现场".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            label: None,
            catno: None,
            cover_url: None,
            track_count: Some(2),
            track_titles: vec!["第一首".into(), "第二首".into()],
            track_positions: vec![Some("1-01".into()), Some("2-02".into())],
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: Vec::new(),
        };
        let p = track_no_proposal(&info, Some("第二首"), None).expect("应给出曲序");
        assert_eq!(p.field, "track_no");
        assert_eq!(p.to, "2", "取 position 的曲序号，不是整表平铺序号");
        let d = disc_no_proposal(&info, Some("第二首"), Some(1)).expect("应给出碟号");
        assert_eq!(d.field, "disc_no");
        assert_eq!(d.to, "2");
        assert!(disc_no_proposal(&info, Some("第二首"), Some(2)).is_none());

        // 单碟发行（position 全是 1-xx）不该冒出「碟号改为 1」的噪音。
        let single = info_with_tracks(&["第一首", "第二首"]);
        assert!(disc_no_proposal(&single, Some("第二首"), None).is_none());
    }

    fn info_with_tracks(titles: &[&str]) -> DiscogsInfo {
        DiscogsInfo {
            release_id: "1".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            label: None,
            catno: None,
            cover_url: None,
            track_count: Some(titles.len() as u32),
            track_titles: titles.iter().map(|s| s.to_string()).collect(),
            track_positions: (1..=titles.len())
                .map(|i| Some(format!("1-{i:02}")))
                .collect(),
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn track_no_proposal_only_when_different() {
        let info = info_with_tracks(&["划破长夜", "点亮万盏灯"]);
        // 当前没有序号 → 建议第 1 首
        let p = track_no_proposal(&info, Some("划破长夜"), None).expect("应给出建议");
        assert_eq!(p.field, "track_no");
        assert_eq!(p.to, "1");
        assert_eq!(p.source, "discogs");
        // 序号已经对了 → 不产生无意义建议
        assert!(track_no_proposal(&info, Some("划破长夜"), Some(1)).is_none());
        // 序号错了 → 建议改正
        let p = track_no_proposal(&info, Some("点亮万盏灯"), Some(1)).expect("应纠正");
        assert_eq!(p.to, "2");
        // 标题在碟里找不到 → 不建议
        assert!(track_no_proposal(&info, Some("不存在的歌"), None).is_none());
        // 没有 tracklist（缓存里旧数据）→ 不建议
        assert!(track_no_proposal(&info_with_tracks(&[]), Some("划破长夜"), None).is_none());
    }

    #[test]
    fn picks_best_match_and_rejects_unrelated() {
        let cands = vec![
            cand("1", "完全无关的专辑", "别人", 1990),
            cand("2", "风暴夜", "Echowave", 1993),
        ];
        let best = pick_best("风暴夜", Some("Echowave"), &cands).expect("应命中");
        assert_eq!(best.release_id, "2");
        // 全都不像 → None
        assert!(pick_best("风暴夜", Some("Echowave"), &cands[..1]).is_none());
    }

    #[test]
    fn second_lookup_hits_cache() {
        let c = mem();
        let mut calls = 0;
        let first = lookup_with(&c, "风暴夜", Some("Echowave"), |q| {
            calls += 1;
            assert_eq!(q.title, "风暴夜");
            Ok(vec![cand("9", "风暴夜", "Echowave", 1993)])
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(first.year, Some(1993));
        let second = lookup_with(&c, " 风暴夜 ", Some("echowave"), |_| {
            panic!("应命中缓存")
        })
        .unwrap();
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

    // R19-F89-2 / #218：搜索可能很慢；期间并发 lookup_with_detail 可能已把带详情的条目
    // 写入缓存。搜索结束时若无条件 store 基础信息，会覆盖掉 track_titles/images。
    #[test]
    fn base_lookup_preserves_enriched_entry_written_during_search() {
        let c = mem();
        let key = cache_key("风暴夜", Some("Echowave"));
        let enriched = DiscogsInfo {
            release_id: "9".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            label: Some("青禾".into()),
            catno: Some("cat-9".into()),
            cover_url: Some("https://img/cover.jpg".into()),
            track_count: Some(2),
            track_titles: vec!["划破长夜".into(), "云淡风轻".into()],
            track_positions: vec![Some("1-01".into()), Some("1-02".into())],
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: vec![mt_sources::DiscogsImage {
                uri: "https://img/large.jpg".into(),
                thumb: Some("https://img/thumb.jpg".into()),
                width: 800,
                height: 800,
                primary: true,
            }],
        };
        let returned = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            // 模拟并发 writer：在首次缓存 miss 之后、搜索返回之前写入 enriched 条目。
            // 用闭包注入代替真实线程/睡眠，竞态窗口完全确定（无 flake）。
            store(&c, &key, &enriched, now_secs()).unwrap();
            Ok(vec![cand("9", "风暴夜", "Echowave", 1990)])
        })
        .unwrap()
        .unwrap();

        // 缓存里必须仍是 enriched 条目，不能被基础搜索结果覆盖。
        let cached_after = cached(&c, &key).unwrap();
        assert_eq!(cached_after.track_titles, enriched.track_titles);
        assert_eq!(cached_after.images, enriched.images);
        assert_eq!(cached_after.track_count, Some(2));
        assert_eq!(cached_after.year, Some(1993));
        // 返回值也应反映缓存中的详情，而不是陈旧的基础信息。
        assert_eq!(returned, enriched);
    }

    #[test]
    fn proposals_only_fill_missing_album() {
        let info = DiscogsInfo {
            release_id: "1".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            label: None,
            catno: None,
            cover_url: None,
            track_count: None,
            track_titles: Vec::new(),
            track_positions: Vec::new(),
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: Vec::new(),
        };
        let p = proposals(
            &info,
            Some("程远山原作精选集"),
            Some("Echowave"),
            Some(1993),
        );
        assert!(p.iter().all(|x| x.field != "album"));
        let p = proposals(&info, Some(""), Some("Echowave"), None);
        assert!(p.iter().any(|x| x.field == "album" && x.to == "风暴夜"));
        assert!(p.iter().any(|x| x.field == "year"));
        assert!(
            p.iter().all(|x| x.source == "discogs"),
            "来源应标为 discogs"
        );
    }

    fn info_with_extras() -> DiscogsInfo {
        DiscogsInfo {
            release_id: "1".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            label: Some(" 蓝鲸唱片 ".into()),
            catno: Some("XZ-1024".into()),
            cover_url: None,
            track_count: Some(13),
            track_titles: Vec::new(),
            track_positions: Vec::new(),
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: Vec::new(),
        }
    }

    fn detail(year: i32, tracks: &[&str]) -> mt_sources::DiscogsRelease {
        mt_sources::DiscogsRelease {
            id: 9,
            title: "风暴夜".into(),
            year: Some(year),
            artists: vec!["Echowave".into()],
            labels: vec![("青禾".into(), "cat-9".into())],
            formats: vec!["CD".into()],
            track_titles: tracks.iter().map(|s| s.to_string()).collect(),
            track_positions: (1..=tracks.len())
                .map(|i| Some(format!("1-{i:02}")))
                .collect(),
            track_composers: Vec::new(),
            genres: Vec::new(),
            cover_url: Some("https://img/cover.jpg".into()),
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
        assert_eq!(label.to, "蓝鲸唱片", "值应去掉首尾空白");
        assert_eq!(label.source, "discogs");
        assert_eq!(label.from, None);
        assert!(!label.script_only);
        assert_eq!(by("extra:catalog_no").to, "XZ-1024");
        assert_eq!(by("extra:track_total").to, "13");
    }

    #[test]
    fn extra_field_proposals_keep_local_values() {
        let info = info_with_extras();
        let p = extra_field_proposals(&info, Some("青禾"), Some("A-1"), Some(11));
        assert!(p.is_empty(), "本地已有值时不应静默覆盖：{p:?}");
        let p = extra_field_proposals(&info, Some("青禾"), None, Some(11));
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
    fn detail_enrichment_is_cached_for_later_tracks() {
        let c = mem();
        let mut detail_calls = 0;
        let first = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| {
                detail_calls += 1;
                Ok(detail(1993, &["划破长夜", "云淡风轻"]))
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.year, Some(1993));
        assert_eq!(first.track_count, Some(2));
        assert_eq!(first.catno.as_deref(), Some("cat-9"));
        assert_eq!(detail_calls, 1);
        let second = lookup_with_detail(
            &c,
            " 风暴夜 ",
            Some("echowave"),
            |_| panic!("搜索应命中缓存"),
            |_| panic!("详情应命中缓存，不应重复请求"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(second, first);
        assert_eq!(detail_calls, 1);
    }

    // R18-F89-1：store() 失败时不得把详情状态标成 "ok"（那会让后续 7 天都不再取详情）。
    #[test]
    fn detail_store_failure_keeps_state_retryable_and_refetches() {
        let c = mem();
        // 用触发器让缓存写入失败：store 写的是 JSON（值以 '{' 开头），
        // 详情状态写的是 "pending"/"fail"/"ok"（不含 '{'），不受影响，可独立断言。
        c.execute_batch(
            "CREATE TRIGGER reject_cache_write_ins BEFORE INSERT ON preference
             WHEN NEW.value LIKE '{%' BEGIN SELECT RAISE(ABORT, 'simulated store failure'); END;
             CREATE TRIGGER reject_cache_write_upd BEFORE UPDATE ON preference
             WHEN NEW.value LIKE '{%' BEGIN SELECT RAISE(ABORT, 'simulated store failure'); END;",
        )
        .unwrap();

        let mut detail_calls = 0;
        let first = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| {
                detail_calls += 1;
                Ok(detail(1993, &["划破长夜"]))
            },
        )
        .unwrap()
        .unwrap();
        // 本次调用内存里仍拿到详情字段
        assert_eq!(first.track_count, Some(1));
        assert_eq!(detail_calls, 1);

        // 缓存写失败时详情状态绝不能是 "ok"（ok 会冷却 7 天）
        let state: String = c
            .query_row(
                "SELECT value FROM preference WHERE key LIKE '%.detailfail'",
                params![],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(
            state, "ok",
            "缓存写失败不得标记 ok，否则 7 天内后续曲目都不再取详情"
        );

        // 短冷却过期后，后续曲目必须重新抢占并取详情
        c.execute_batch(
            "UPDATE preference SET updated_at = unixepoch() - 3600 WHERE key LIKE '%.detailfail'",
        )
        .unwrap();
        let second = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| {
                detail_calls += 1;
                Ok(detail(1994, &["划破长夜", "云淡风轻"]))
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(detail_calls, 2, "缓存写失败后应允许重新取详情");
        assert_eq!(second.track_count, Some(2));
        assert_eq!(second.year, Some(1994));
    }

    #[test]
    fn detail_failure_keeps_basic_proposals_and_cooldowns() {
        let c = mem();
        let first = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| Err("429".into()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.year, Some(1990), "详情失败不应丢掉基础字段建议");
        assert!(first.track_titles.is_empty());
        let second = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| panic!("搜索应命中缓存"),
            |_| panic!("失败冷却内不应每首重打详情"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(second, first);
        // 冷却过期后允许重试详情
        c.execute_batch(
            "UPDATE preference SET updated_at = unixepoch() - 3600 WHERE key LIKE '%.detailfail'",
        )
        .unwrap();
        let third = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| panic!("搜索应命中缓存"),
            |_| Ok(detail(1993, &["划破长夜"])),
        )
        .unwrap()
        .unwrap();
        assert_eq!(third.year, Some(1993));
        assert_eq!(third.track_count, Some(1));
    }

    #[test]
    fn no_search_hit_skips_detail() {
        let c = mem();
        let out = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![]),
            |_| panic!("无候选不应取详情"),
        )
        .unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn expired_detail_ok_is_refetched() {
        let c = mem();
        let first = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| Ok(detail(1993, &["划破长夜"])),
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.track_count, Some(1));
        // 缓存与详情状态一起过期（8 天 > TTL_SECS 7 天）
        c.execute_batch("UPDATE preference SET updated_at = unixepoch() - 8*24*3600")
            .unwrap();
        let mut calls = 0;
        let second = lookup_with_detail(
            &c,
            "风暴夜",
            Some("Echowave"),
            |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
            |_| {
                calls += 1;
                Ok(detail(1994, &["划破长夜", "云淡风轻"]))
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(calls, 1, "缓存过期后必须重新取详情");
        assert_eq!(second.track_count, Some(2));
        assert_eq!(second.year, Some(1994));
    }

    // R18-F89-2：cache 与 .detailfail 曾各自调用 SQL unixepoch()，SQLite 争用下
    // .detailfail=ok 可比 cache 新数秒；7 天边界上 cache 已过期而 ok 仍显示新鲜，
    // claim_detail 反复拒绝抢占 → 永远只回基础信息。此处放大 skew 到 10s，
    // 避免测试与 claim_detail 内部 now_secs() 的秒级抖动让断言不稳定。
    #[test]
    fn detail_state_skew_at_ttl_boundary_still_claims_detail() {
        let c = mem();
        let key = cache_key("风暴夜", Some("Echowave"));
        let now = now_secs();
        let cache_t = now - TTL_SECS - 5; // cache 已过期 5s
        let detail_t = cache_t + 10; // skew：detailfail 比 cache 新 10s
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, '{}', ?2)",
            params![key, cache_t],
        )
        .unwrap();
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, 'ok', ?2)",
            params![format!("{key}.detailfail"), detail_t],
        )
        .unwrap();

        // 旧逻辑按 detailfail 自身时间判定：now - detail_t = TTL-5 < TTL → 不抢占（BUG）。
        // 修复后以 cache 时间为准：now - cache_t = TTL+5 > TTL → 必须抢占。
        assert!(
            claim_detail(&c, &key),
            "cache 已过期时即使 detailfail=ok 仍显示新鲜，也必须重新抢占详情"
        );
    }

    #[test]
    fn concurrent_tracks_share_one_detail_request() {
        // CARGO_MANIFEST_DIR 是 <workspace>/crates/mt-server：必须回到 workspace 根，
        // 否则会在 crates/ 下建 target/，被 Cargo 当成 workspace member 并破坏后续命令。
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp-test/issue41-concurrent.sqlite");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);
        let setup = Connection::open(&path).unwrap();
        setup
            .execute_batch(
                "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
            )
            .unwrap();
        drop(setup);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let p = path.clone();
            let calls = calls.clone();
            handles.push(std::thread::spawn(move || {
                let c = Connection::open(p).unwrap();
                lookup_with_detail(
                    &c,
                    "风暴夜",
                    Some("Echowave"),
                    |_| Ok(vec![cand("9", "风暴夜", "Echowave", 1990)]),
                    |_| {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        Ok(detail(1993, &["划破长夜"]))
                    },
                )
                .unwrap()
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(&path);
    }

    // issue #102：Discogs 运行时开关必须和统一判定 source_enabled 一致——
    // 统一判定把 "true"/"yes"/"on" 都视为开，resolve 只认 "1" 会让界面显示开、运行时却零请求。
    #[test]
    fn resolve_accepts_same_truthy_values_as_unified_source_enabled() {
        for truthy in ["1", "true", "TRUE", "yes", "on"] {
            let (cfg, src) = resolve(Some(truthy), Some("dbtok".into()), None);
            assert!(cfg.enabled, "{truthy} 应与统一判定一样视为启用");
            assert_eq!(src, "db");
        }
        for falsy in ["0", "false", "no", "off", ""] {
            let (cfg, _) = resolve(Some(falsy), Some("dbtok".into()), None);
            assert!(!cfg.enabled, "{falsy} 应与统一判定一样视为关闭");
        }
    }

    #[test]
    fn lookup_gate_and_unified_source_enabled_agree_on_truthy_values() {
        let c = mem();
        set_pref(&c, KEY_TOKEN, "tok").unwrap();
        for truthy in ["1", "true", "TRUE", "yes", "on"] {
            set_pref(&c, KEY_ENABLED, truthy).unwrap();
            assert_eq!(
                crate::config::source_enabled(&c, "discogs"),
                Some(true),
                "{truthy} 统一判定应为开"
            );
            assert!(load(&c).enabled, "{truthy} load 应与统一判定一致");
        }
        for falsy in ["0", "false", "no", "off", ""] {
            set_pref(&c, KEY_ENABLED, falsy).unwrap();
            assert_eq!(
                crate::config::source_enabled(&c, "discogs"),
                Some(false),
                "{falsy} 统一判定应为关"
            );
            assert!(!load(&c).enabled, "{falsy} load 应与统一判定一致");
        }
    }

    /// issue #338：四档状态——缺凭据 / 用户显式关掉 / 从没动过开关 / 可用。
    #[test]
    fn source_state_distinguishes_four_states() {
        use mt_sources::provider::SourceState;
        let c = mem();
        // 从没配过：缺凭据。
        assert_eq!(source_state(&c), SourceState::Unconfigured);
        // 只写了 token、开关行从未写过：用户从没动过开关（不是他关的）。
        set_pref(&c, KEY_TOKEN, "tok-only").unwrap();
        assert_eq!(source_state(&c), SourceState::DefaultOff);
        // 用户显式关掉。
        set_pref(&c, KEY_ENABLED, "0").unwrap();
        assert_eq!(source_state(&c), SourceState::Disabled);
        // 用户打开。
        set_pref(&c, KEY_ENABLED, "1").unwrap();
        assert_eq!(source_state(&c), SourceState::Enabled);
        // 开关开了但没 token：仍然是缺凭据（凭据优先——两者卡在同一件事上）。
        set_pref(&c, KEY_TOKEN, "").unwrap();
        assert_eq!(source_state(&c), SourceState::Unconfigured);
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

    /// issue #14 AC1：「启用 Discogs」开关（统一判定里的 `discogs` 源 id）
    /// 显式关闭后，Discogs 必须**零请求**。
    ///
    /// 观测方式：门闩在**构造客户端之前**就返回 `Ok(None)`，于是
    /// - 关闭时：立刻 `Ok(None)`，既没有出网，也没有写下任何缓存行
    ///   （缓存只在真的查到之后才写）；
    /// - 打开时：同一夹具会真的走到出网路径——出网被改道到「已关闭的回环端口」，
    ///   连接立刻被拒绝 → `Err`。这证明上面的 `None` 是**开关**造成的，
    ///   而不是「环境本来就查不到」。
    #[test]
    fn discogs_switch_off_makes_zero_requests() {
        let c = mem();
        // 整条用例都在「出网被改道到已关闭的回环端口」下跑：万一门闩被绕过，
        // 请求也只会撞上本机一个立刻拒绝连接的端口，不会真的打到 Discogs。
        let _overrides = crate::tests::ProxyOverridesGuard::acquire();
        crate::tests::block_source_egress("discogs");

        // token 必须在：这样「查不到」只可能来自开关，而不是「没配 token」
        // （后者是另一道门闩，见 `lookup` 里的 `cfg.token.trim().is_empty()`）。
        set_pref(&c, KEY_TOKEN, "probe-token").unwrap();
        set_pref(&c, KEY_ENABLED, "0").unwrap();
        assert_eq!(
            crate::config::source_enabled(&c, "discogs"),
            Some(false),
            "统一判定必须读到界面刚写入的关闭值"
        );
        assert!(!load(&c).enabled, "运行时判定也必须读到关闭");
        assert_eq!(
            load(&c).token,
            "probe-token",
            "前置条件：token 必须保留，排除「没配 token」这个原因"
        );

        // 专辑名每次运行都不同：进程级 Discogs 缓存按 (token 指纹, URL) 共享，
        // 固定名字会命中别的用例留下的缓存，让「开关打开时真的出网」这条对照失效。
        let album = format!(
            "srcoff-discogs-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let key = cache_key(&album, Some("探针歌手"));

        // 关闭：立刻返回 None，不出网、不写缓存。
        let off = lookup(&c, &album, Some("探针歌手")).expect("源关闭不应变成错误");
        assert!(off.is_none(), "开关关闭后不得返回 Discogs 结果：{off:?}");
        let rows: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM preference WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            rows, 0,
            "开关关闭后不得写出任何 Discogs 缓存行（缓存只在真的查到之后才写）"
        );

        // 对照组：开关打开 → 同一夹具会真的出网（改道到已关闭的回环端口 → 连接被拒）。
        set_pref(&c, KEY_ENABLED, "1").unwrap();
        assert_eq!(crate::config::source_enabled(&c, "discogs"), Some(true));
        let on = lookup(&c, &album, Some("探针歌手"));
        assert!(
            on.is_err(),
            "对照组：开关打开后必须真的走到出网路径（离线桩 → 连接被拒 → Err），实际：{on:?}"
        );
    }

    // F89-4 / #194：claim_detail 里两处被吞掉的 SQL 错误必须留下 warn，
    // 否则 SQLITE_BUSY / IO 错误会被当成“另一持有者已抢占 claim”而彻底静默。
    #[test]
    fn claim_detail_warns_on_discarded_sql_errors() {
        let src = include_str!("discogssource.rs");
        let start = src
            .find("fn claim_detail(")
            .expect("claim_detail 定义必须存在");
        let tail = &src[start..];
        let end = tail.find("\nfn ").unwrap_or(tail.len());
        let body = &tail[..end];

        let warn_count = body.matches("tracing::warn!").count();
        assert!(
            warn_count >= 2,
            "claim_detail 的条件 UPDATE 与 INSERT OR IGNORE 两个错误分支都应有 tracing::warn!，实际 {warn_count}；源码：\n{body}"
        );
        assert!(
            body.matches("unwrap_or_else").count() >= 2,
            "错误分支应用 unwrap_or_else 保留原来的 0 / false 返回值，不改变控制流；源码：\n{body}"
        );
    }
}
