//! QQ 音乐搜索（文本检索）：中文流行曲目的元数据兜底源。
//!
//! 为什么需要它：真实库 7 万首里 MusicBrainz 只匹配到约 0.4%
//! （no_match 70,446 / total 70,736）——中文曲目在 MB 里覆盖极差。
//!
//! 实测要点（2026-11）：
//! - `GET https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w=<词>&format=json&n=<条数>&cr=1`
//! - **必须带 `Referer: https://y.qq.com/`**，否则返回空；
//! - 带 `format=json` 时响应是标准 JSON（不是 JSONP）；
//! - 每条结果含 `songname / songmid / singer[].name / albumname / albummid /
//!   interval（秒）/ pubtime（发行年）`，正好够补标题、艺术家、专辑、年份、
//!   时长与"站内 id"（写进 external_ids 便于日后回查）；
//! - 检索是模糊的：`周杰伦 稻香` 首条可能是翻唱（如"稻香(治愈版)"），
//!   调用方必须按标题/艺术家/时长相似度打分，不能取第一条。

use std::time::Duration;

use serde::Deserialize;

use crate::SourceError;
use crate::cache::TtlCache;
use crate::http::{HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::retry::{RetryPolicy, run_isolated};

pub const QQ_USER_AGENT: &str = "MusicShelf/0.2 +https://github.com/lunnlew/music-tagger";

/// 一条 QQ 音乐搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackHit {
    pub song_mid: Option<String>,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_mid: Option<String>,
    /// 发行年份（QQ 叫 pubtime，只给年份）
    pub year: Option<i32>,
    /// 时长（秒）
    pub duration_sec: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct SearchResp {
    #[serde(default)]
    data: Option<SearchData>,
}

#[derive(Debug, Deserialize)]
struct SearchData {
    #[serde(default)]
    song: Option<SongBlock>,
}

#[derive(Debug, Deserialize)]
struct SongBlock {
    #[serde(default)]
    list: Vec<RawSong>,
}

#[derive(Debug, Deserialize)]
struct RawSong {
    #[serde(default)]
    songname: Option<String>,
    #[serde(default)]
    songmid: Option<String>,
    #[serde(default)]
    albumname: Option<String>,
    #[serde(default)]
    albummid: Option<String>,
    #[serde(default)]
    interval: Option<u32>,
    #[serde(default)]
    pubtime: Option<i32>,
    #[serde(default)]
    singer: Vec<RawSinger>,
}

#[derive(Debug, Deserialize)]
struct RawSinger {
    #[serde(default)]
    name: Option<String>,
}

pub struct QQMusic {
    client: Box<dyn HttpGet>,
    rate: RateLimiter,
    cache: TtlCache,
    base: String,
    ua: String,
}

impl Default for QQMusic {
    fn default() -> Self {
        Self::with_client(
            Box::new(UreqClient::default()),
            "https://c.y.qq.com".to_string(),
            QQ_USER_AGENT.to_string(),
        )
    }
}

impl QQMusic {
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self {
            client,
            // 非官方接口：保守 1.5 次/秒，避免触发风控
            rate: RateLimiter::new(1.5),
            cache: TtlCache::new(Duration::from_hours(24 * 7)),
            base,
            ua: ua.trim().to_string(),
        }
    }

    /// 按「标题 + 艺术家」搜曲目。调用方需自行打分择优。
    pub fn search_tracks(&self, term: &str, limit: u32) -> Result<Vec<TrackHit>, SourceError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 30);
        let url = format!(
            "{}/soso/fcgi-bin/client_search_cp?w={}&format=json&n={}&cr=1&t=0",
            self.base,
            urlencode(term),
            limit
        );
        let body = match self.cache.get(&url) {
            Some(b) => b,
            None => {
                let b = run_isolated(RetryPolicy::default(), || {
                    self.rate.wait();
                    self.client.get(
                        &url,
                        &[
                            ("User-Agent", self.ua.as_str()),
                            ("Referer", "https://y.qq.com/"),
                            ("Accept", "application/json"),
                        ],
                    )
                })
                .map_err(SourceError::from)?;
                self.cache.put(&url, b.clone());
                b
            }
        };
        parse_search(body.as_bytes())
    }
}

/// 解析搜索响应。抽成纯函数便于用固定样本做单测（不联网）。
pub fn parse_search(body: &[u8]) -> Result<Vec<TrackHit>, SourceError> {
    let text = String::from_utf8_lossy(body);
    // 少数情况下会带 JSONP 包装：callback({...})，剥掉外壳
    let json = if text.trim_start().starts_with('{') {
        text.to_string()
    } else if let (Some(a), Some(b)) = (text.find('('), text.rfind(')')) {
        text[a + 1..b].to_string()
    } else {
        text.to_string()
    };
    let resp: SearchResp = serde_json::from_str(&json)
        .map_err(|e| SourceError::Unavailable(format!("QQ 音乐响应解析失败：{e}")))?;
    let list = resp
        .data
        .and_then(|d| d.song)
        .map(|s| s.list)
        .unwrap_or_default();
    Ok(list
        .into_iter()
        .filter_map(|s| {
            let title = s.songname?;
            Some(TrackHit {
                song_mid: s.songmid,
                title,
                artists: s.singer.into_iter().filter_map(|a| a.name).collect(),
                album: s.albumname.clone().filter(|v| !v.is_empty()),
                album_mid: s.albummid.filter(|v| !v.is_empty()),
                year: normalize_year(s.pubtime),
                duration_sec: s.interval.filter(|v| *v > 0),
            })
        })
        .collect())
}

/// 把一条 QQ 命中映射成「字段名 → 值」，供刮削层生成提案。
///
/// 只输出**确定可用**的值：
/// - 空标题、空专辑、空艺术家不出；
/// - 年份 < 1900 视为脏数据（QQ 有些条目给 0）；
/// - 多个艺术家用 / 连接（与现有 artist 字段约定一致）。
pub fn hit_to_fields(hit: &TrackHit) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let title = hit.title.trim();
    if !title.is_empty() {
        out.push(("title".to_string(), title.to_string()));
    }
    let artists: Vec<&str> = hit
        .artists
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if !artists.is_empty() {
        out.push(("artist".to_string(), artists.join("/")));
    }
    if let Some(album) = hit
        .album
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push(("album".to_string(), album.to_string()));
    }
    if let Some(y) = hit.year.filter(|y| *y >= 1900) {
        out.push(("year".to_string(), y.to_string()));
    }
    out
}

/// 在候选里挑最好的那条：返回 (下标, 分数)。
///
/// 打分 = 0.60·标题相似 + 0.25·艺术家相似 + 0.15·时长接近度。
/// 标题相似低于 0.5 直接淘汰——QQ 的检索很宽，稻香 会带回
/// 稻香(治愈版) 这类翻唱，光看艺术家会把翻唱当原版。
pub fn pick_best(
    title: &str,
    artist: Option<&str>,
    duration_sec: Option<u32>,
    hits: &[TrackHit],
) -> Option<(usize, f32)> {
    let q_title = normalize(title);
    if q_title.is_empty() {
        return None;
    }
    let q_artist = artist.map(normalize).filter(|s| !s.is_empty());
    let mut best: Option<(usize, f32)> = None;
    for (i, h) in hits.iter().enumerate() {
        let t_sim = similarity(&q_title, &normalize(&h.title));
        if t_sim < 0.5 {
            continue;
        }
        let a_sim = match (&q_artist, h.artists.is_empty()) {
            (Some(q), false) => best_artist_similarity(q, &h.artists),
            (Some(_), true) => 0.0,
            (None, _) => 1.0,
        };
        // 标题一致也可能是同名不同人：艺术家完全不搭就淘汰。
        // 没有艺术家信息的曲目不受这条限制（否则冷门曲目永远匹配不上）。
        if q_artist.is_some() && !h.artists.is_empty() && a_sim < 0.35 {
            continue;
        }
        let d_sim = match (duration_sec, h.duration_sec) {
            (Some(a), Some(b)) => 1.0 - ((a as f32 - b as f32).abs() / 60.0).min(1.0),
            _ => 0.5,
        };
        let score = 0.60 * t_sim + 0.25 * a_sim + 0.15 * d_sim;
        if score >= 0.60 && best.is_none_or(|(_, b)| score > b) {
            best = Some((i, score));
        }
    }
    best
}

/// QQ 把合唱写成「甲;乙;丙」这种一整串，直接整串比相似度会误杀。
/// 先按分隔符拆成单个艺术家，再取最相似的那个。
fn best_artist_similarity(query: &str, artists: &[String]) -> f32 {
    let mut best = 0.0f32;
    for raw in artists {
        for token in raw.split([';', '；', '/', '、', ',', '，', '&']) {
            let t = normalize(token);
            if t.is_empty() {
                continue;
            }
            let sim = similarity(query, &t);
            // 一方包含另一方（如「周杰伦」vs「周杰伦乐队」）也算强匹配
            let sim = if t.contains(query) || query.contains(&t) {
                sim.max(0.9)
            } else {
                sim
            };
            best = best.max(sim);
        }
    }
    best
}

/// 归一化：小写、只保留字母数字与汉字。
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 相似度 = 1 - 编辑距离/较长长度。
fn similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let dist = prev[m] as f32;
    1.0 - dist / n.max(m) as f32
}

/// QQ 的 pubtime 有时是年份（2008），有时是秒级时间戳（820425600）。
/// 统一成公历年；认不出来就当没有。
fn normalize_year(raw: Option<i32>) -> Option<i32> {
    let v = raw?;
    if (1900..=2100).contains(&v) {
        return Some(v);
    }
    if v <= 100_000_000 {
        return None;
    }
    Some(civil_year_from_unix(v as i64))
}

/// 时间戳 → 年份（Howard Hinnant 的 civil_from_days）。
fn civil_year_from_unix(ts: i64) -> i32 {
    // QQ 的时间戳是北京时间当天零点：按 UTC 算会掉到前一年
    // （820425600 = 1996-01-01 北京 = 1995-12-31 UTC），所以先加 8 小时。
    let days = (ts + 8 * 3600).div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }) as i32
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "code": 0,
      "data": {
        "song": {
          "list": [
            {"songname": "稻香", "songmid": "003aAYrm3GE0Ac", "albumname": "魔杰座",
             "albummid": "002a1b3K3PU4v6", "interval": 223, "pubtime": 2008,
             "singer": [{"name": "周杰伦"}]},
            {"songname": "稻香(治愈版)", "songmid": "004Xyz", "albumname": "终究意难平",
             "interval": 200, "pubtime": 2023, "singer": [{"name": "周杰伦."}, {"name": "街道办GDC"}]}
          ]
        }
      }
    }"#;

    #[test]
    fn parses_songs_with_year_and_artist() {
        let hits = parse_search(SAMPLE.as_bytes()).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "稻香");
        assert_eq!(hits[0].artists, vec!["周杰伦".to_string()]);
        assert_eq!(hits[0].album.as_deref(), Some("魔杰座"));
        assert_eq!(hits[0].year, Some(2008));
        assert_eq!(hits[0].duration_sec, Some(223));
        assert_eq!(hits[0].song_mid.as_deref(), Some("003aAYrm3GE0Ac"));
    }

    #[test]
    fn tolerates_jsonp_wrapper_and_empty() {
        let wrapped = format!("callback({SAMPLE})");
        assert_eq!(parse_search(wrapped.as_bytes()).unwrap().len(), 2);
        assert!(parse_search(b"{\"code\":0}").unwrap().is_empty());
    }

    fn hit(title: &str, artists: &[&str], album: Option<&str>, year: Option<i32>) -> TrackHit {
        TrackHit {
            song_mid: Some("mid-1".into()),
            title: title.to_string(),
            artists: artists.iter().map(|s| s.to_string()).collect(),
            album: album.map(str::to_string),
            album_mid: None,
            year,
            duration_sec: Some(200),
        }
    }

    #[test]
    fn maps_clean_hit_to_tag_fields() {
        let h = hit("稻香", &["周杰伦"], Some("魔杰座"), Some(2008));
        let f = hit_to_fields(&h);
        assert!(f.contains(&("title".to_string(), "稻香".to_string())));
        assert!(f.contains(&("artist".to_string(), "周杰伦".to_string())));
        assert!(f.contains(&("album".to_string(), "魔杰座".to_string())));
        assert!(f.contains(&("year".to_string(), "2008".to_string())));
        assert_eq!(f.len(), 4);
    }

    #[test]
    fn drops_dirty_values() {
        // 年份 0、空专辑、没有艺术家：都不应产出字段
        let h = hit("某曲", &[], Some(""), Some(0));
        let f = hit_to_fields(&h);
        assert_eq!(f, vec![("title".to_string(), "某曲".to_string())]);
    }

    #[test]
    fn joins_multiple_artists() {
        let h = hit("合唱歌", &["甲", "乙"], None, None);
        let f = hit_to_fields(&h);
        assert!(f.contains(&("artist".to_string(), "甲/乙".to_string())));
    }

    #[test]
    fn pick_best_skips_cover_versions() {
        // 实测：搜「周杰伦 稻香」首条常是翻唱「稻香(治愈版)」
        let hits = vec![
            TrackHit {
                song_mid: None,
                title: "稻香(治愈版)".into(),
                artists: vec!["周杰伦.".into(), "街道办GDC".into()],
                album: Some("终究意难平".into()),
                album_mid: None,
                year: Some(2023),
                duration_sec: Some(200),
            },
            TrackHit {
                song_mid: None,
                title: "稻香".into(),
                artists: vec!["周杰伦".into()],
                album: Some("魔杰座".into()),
                album_mid: None,
                year: Some(2008),
                duration_sec: Some(223),
            },
        ];
        let (idx, score) = pick_best("稻香", Some("周杰伦"), Some(223), &hits).expect("应命中");
        assert_eq!(idx, 1, "应选原版而不是翻唱");
        assert!(score > 0.9, "原版分数应很高，实际 {score}");
    }

    #[test]
    fn pick_best_rejects_unrelated() {
        let hits = vec![TrackHit {
            song_mid: None,
            title: "完全无关的歌".into(),
            artists: vec!["别的歌手".into()],
            album: None,
            album_mid: None,
            year: None,
            duration_sec: Some(180),
        }];
        assert!(pick_best("稻香", Some("周杰伦"), Some(223), &hits).is_none());
    }

    #[test]
    fn pick_best_prefers_duration_match_when_titles_tie() {
        let mk = |dur: u32, year: i32| TrackHit {
            song_mid: None,
            title: "光辉岁月".into(),
            artists: vec!["Beyond".into()],
            album: Some("命运派对".into()),
            album_mid: None,
            year: Some(year),
            duration_sec: Some(dur),
        };
        let hits = vec![mk(200, 2010), mk(300, 1990)];
        let (idx, _) = pick_best("光辉岁月", Some("Beyond"), Some(302), &hits).unwrap();
        assert_eq!(idx, 1, "时长接近的那条应胜出");
    }

    #[test]
    fn normalises_year_and_timestamp_pubtime() {
        assert_eq!(normalize_year(Some(2008)), Some(2008));
        // QQ 有时给秒级时间戳
        assert_eq!(normalize_year(Some(820_425_600)), Some(1996));
        assert_eq!(normalize_year(Some(0)), None);
        assert_eq!(normalize_year(None), None);
    }

    #[test]
    fn rejects_same_title_different_artist() {
        // 标题完全一致但艺术家毫不相干：不能只凭标题就认定命中
        let hits = vec![TrackHit {
            song_mid: None,
            title: "波爷".into(),
            artists: vec!["完全不同的歌手".into()],
            album: None,
            album_mid: None,
            year: Some(2020),
            duration_sec: Some(223),
        }];
        assert!(
            pick_best("波爷", Some("周杰伦"), Some(223), &hits).is_none(),
            "艺术家不匹配应淘汰"
        );
    }

    #[test]
    fn accepts_multi_artist_hit_when_one_matches() {
        // QQ 常把合唱写成 "甲;乙;丙"，拆开后只要有一个对上就算匹配
        let hits = vec![TrackHit {
            song_mid: None,
            title: "波爷".into(),
            artists: vec!["周杰伦;曾志伟;麦烝玮(MAI MAI)".into()],
            album: Some("天台".into()),
            album_mid: None,
            year: Some(2013),
            duration_sec: Some(223),
        }];
        let (idx, score) = pick_best("波爷", Some("周杰伦"), Some(223), &hits).expect("应命中");
        assert_eq!(idx, 0);
        assert!(score > 0.9, "分数 {score}");
    }
}
