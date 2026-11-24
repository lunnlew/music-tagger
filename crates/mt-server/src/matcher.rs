//! 匹配（/api/match）：用 MusicBrainz 真查候选，按标题/艺术家相似度打分。
//!
//! 说明：网络调用是阻塞的（mt-sources 用 ureq），handler 里放 spawn_blocking。

use rusqlite::{Connection, params};

use mt_sources::{HttpGet, MusicBrainz, ReleaseQuery, UreqClient};

#[derive(Debug, Clone, serde::Serialize)]
pub struct MatchCand {
    pub source: String,
    pub release_id: String,
    pub title: String,
    pub artist: Option<String>,
    /// 专辑（只有指纹/MusicBrainz 那条链路拿得到，文本源没有）
    #[serde(default)]
    pub album: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    pub score: f64,
}

const MB_BASE: &str = "https://musicbrainz.org";
const UA: &str = "MusicShelf/0.2 (https://github.com/musicshelf)";

/// 采纳判定：**第一名领先第二名不够多就不认**。
///
/// 出处：Picard 的 `find_best_match_with_margin`、beets 的 `rec_gap_thresh`。
/// 它们的共同结论是：相似度阈值只能挡住「明显不像」，挡不住「两个都很像」——
/// 同名不同歌手、Live 与录音室版、同专辑的不同版次都是这种情况。
/// 那时猜第一名就是在赌，正确做法是标成「不确定」交给人工。
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    /// 采纳的候选下标（`None` = 没有够格的）
    pub best: Option<usize>,
    /// 第一名与第二名的分差（只有一个候选时等于它的分数）
    pub margin: f64,
    /// 分数够但分差不够 → 交给人工，不要自动写
    pub ambiguous: bool,
}

/// 采纳阈值与最小分差。分差取 0.05：实测真实候选里「同名但不同版」的差距
/// 通常就是 0.03–0.10 这一档，0.05 能把它们拦住而不误伤确定匹配。
pub const MIN_SCORE: f64 = 0.6;
pub const MIN_MARGIN: f64 = 0.05;

/// 从已排好序（分数降序）的候选里挑一个。
pub fn pick(sorted: &[MatchCand]) -> Pick {
    let Some(first) = sorted.first() else {
        return Pick {
            best: None,
            margin: 0.0,
            ambiguous: false,
        };
    };
    let second = sorted.get(1).map(|c| c.score).unwrap_or(0.0);
    let margin = first.score - second;
    if first.score < MIN_SCORE {
        return Pick {
            best: None,
            margin,
            ambiguous: false,
        };
    }
    Pick {
        best: Some(0),
        margin,
        ambiguous: margin < MIN_MARGIN,
    }
}

/// 从曲目标签里取查询条件（album 优先，退回 title；artist 同取）。
pub fn query_for(conn: &Connection, track_id: i64) -> Result<ReleaseQuery, String> {
    let (title, album, artist): (Option<String>, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT title, album, artist FROM tag WHERE track_id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| "曲目没有标签，无法匹配".to_string())?;
    let q = album.or(title).filter(|s| !s.trim().is_empty());
    match q {
        Some(t) => Ok(ReleaseQuery { title: t, artist }),
        None => Err("缺少专辑/标题，无法匹配".into()),
    }
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn score(title: &str, artist: Option<&str>, q: &ReleaseQuery) -> f64 {
    let qt = norm(&q.title);
    let ct = norm(title);
    let mut s: f64 = if qt == ct {
        0.6
    } else if ct.contains(&qt) || qt.contains(&ct) {
        0.35
    } else {
        0.0
    };
    if let (Some(a), Some(b)) = (q.artist.as_deref(), artist) {
        let (na, nb) = (norm(a), norm(b));
        if !na.is_empty() && na == nb {
            s += 0.35;
        } else if !na.is_empty() && (na.contains(&nb) || nb.contains(&na)) {
            s += 0.15;
        }
    }
    s.clamp(0.0, 1.0)
}

pub fn search(q: &ReleaseQuery) -> Result<Vec<MatchCand>, String> {
    let mb = MusicBrainz::with_client(
        Box::new(UreqClient::default()) as Box<dyn HttpGet>,
        MB_BASE.into(),
        UA.into(),
    );
    let cands = mb.search_release(q).map_err(|e| e.to_string())?;
    let mut out: Vec<MatchCand> = cands
        .into_iter()
        .map(|c| MatchCand {
            source: c.source.unwrap_or_else(|| "musicbrainz".into()),
            score: score(&c.title, c.artist.as_deref(), q),
            release_id: c.release_id,
            title: c.title,
            artist: c.artist,
            album: None,
            year: c.year,
            track_count: c.track_count,
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(out)
}

/// 曲目的相对路径（用来从文件名生成查询假设）。取不到就返回空串。
pub fn rel_path_of(conn: &Connection, track_id: i64) -> String {
    conn.query_row(
        "SELECT rel_path FROM track WHERE id=?1",
        params![track_id],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

/// 曲目标题与艺术家（文本源兜底用）。
pub fn tag_of(conn: &Connection, track_id: i64) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT title, artist FROM tag WHERE track_id=?1",
        params![track_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((None, None))
}

/// 指纹候选：**按声音认歌**，是整条链路里最准的一层。
///
/// 实测（真实曲目、已配 AcoustID key）：两首分别拿到 0.98 / 0.99 分，
/// 而且文件名怎么写都不影响——「一千个伤心的理由-张学友-刻骨铭心.mp3」
/// 这种整串文件名，文本搜索一条都查不到，指纹直接认出「一千個傷心的理由 / 張學友」。
///
/// 有 `recording_id` 时再用 MusicBrainz 补专辑/年份（AcoustID 只给标题和艺术家，
/// 且常是繁体）。MB 不可达就退回 AcoustID 自己给的那两个字段。
pub fn fingerprint_cand(conn: &Connection, track_id: i64) -> Option<MatchCand> {
    let hit = crate::acoustid::lookup(conn, track_id, false).ok()?;
    if hit.score < 0.5 {
        return None;
    }
    let mut title = hit.title.clone().unwrap_or_default();
    let mut artist = hit.artist.clone();
    let mut album = hit.album.clone();
    let mut year = hit.year;

    // AcoustID 已经给了专辑就不查 MusicBrainz（MB 1 请求/秒，一次几秒）。
    // 它没给时才回退查一次，补专辑/年份。
    if album.is_none()
        && let Some(rid) = hit.recording_id.as_deref()
        && let Ok(mb) = crate::musicbrainz::recording(conn, rid)
    {
        if let Some(t) = mb.title.clone().filter(|t| !t.trim().is_empty()) {
            title = t;
        }
        artist = mb.artist.clone().or(artist);
        album = mb.album.clone();
        year = mb.year;
    }
    if title.trim().is_empty() {
        return None;
    }

    Some(MatchCand {
        source: "acoustid".into(),
        release_id: hit.recording_id.unwrap_or_default(),
        title,
        artist,
        album,
        year,
        track_count: None,
        score: hit.score,
    })
}

/// 文本源兜底候选：MusicBrainz 连不上或没结果时，用**免 key** 的中文源。
///
/// 为什么重要：MusicBrainz 对中文流行覆盖极差（本库实测只匹配到 0.4%），
/// 而且它本身会整站 503/不可达。网易云搜索实测 146ms 就能精确命中
/// （「万疆 / 李玉刚 / 万疆」），QQ 音乐接口目前返回 500，所以两者都试、谁通用谁。
///
/// 返回的候选 `source` 标 `netease` / `qq`，界面据此显示来源；
/// `release_id` 放站内 id（没有就是空串），不会和 MusicBrainz 的 release 混淆。
pub fn search_text(title: &str, artist: Option<&str>) -> Vec<MatchCand> {
    let title = title.trim();
    if title.is_empty() {
        return Vec::new();
    }
    let q = ReleaseQuery {
        title: title.to_string(),
        artist: artist.map(|s| s.to_string()),
    };
    let mut term = title.to_string();
    if let Some(a) = artist.filter(|a| !a.trim().is_empty()) {
        term.push(' ');
        term.push_str(a.trim());
    }

    let mut out: Vec<MatchCand> = Vec::new();

    // 与刮削路径共用同一套节奏/熔断：手动点「匹配」也是打同一个源。
    // 被限流时宁可少给候选，也不能把「源不可用」当成「没有这个人」。
    let netease_ok = crate::qqsource::rate_guard::cooling_secs("netease").is_none();
    if netease_ok {
        crate::qqsource::rate_guard::pace("netease");
        if let Ok(hits) = mt_sources::NetEase::default().search_tracks(&term, 8) {
            for h in hits {
                let artist_joined = h.artists.join(" & ");
                out.push(MatchCand {
                    source: "netease".into(),
                    release_id: h.song_id.unwrap_or_default(),
                    title: h.title.clone(),
                    artist: Some(artist_joined.clone()),
                    album: h.album.clone(),
                    year: None,
                    track_count: None,
                    score: score(&h.title, Some(&artist_joined), &q),
                });
            }
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));

    // 网易云已经给出像样答案就不必再等 QQ：QQ 的搜索接口目前返回 500，
    // 每次都要走完重试才放弃，白白拖几秒。
    let netease_good = out.first().map(|c| c.score).unwrap_or(0.0) >= 0.6;
    if !netease_good && let Ok(hits) = mt_sources::QQMusic::default().search_tracks(&term, 8) {
        for h in hits {
            let artist_joined = h.artists.join(" & ");
            out.push(MatchCand {
                source: "qq".into(),
                release_id: String::new(),
                title: h.title.clone(),
                artist: Some(artist_joined.clone()),
                album: h.album.clone(),
                year: h.year,
                track_count: None,
                score: score(&h.title, Some(&artist_joined), &q),
            });
        }
    }

    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    // 同一首歌会被不同站内 id 重复返回（伴奏/翻唱除外，标题不同自然留得下）
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| {
        let key = format!(
            "{}|{}",
            norm(&c.title),
            norm(c.artist.as_deref().unwrap_or_default())
        );
        seen.insert(key)
    });
    out.truncate(12);
    out
}

/// 多假设匹配：一次查询不行就换几种读法再查，取分最高的候选。
///
/// 为什么需要：本库 86% 的音频平铺在根目录、标签为空，标题是从文件名推断的。
/// 实测 18 个「整串标题查不到」的曲目，按 `歌名-歌手-专辑` 拆开后 7 个拿到满分命中
/// （`一千个伤心的理由-张学友-刻骨铭心` 这类下载工具的命名习惯）。
///
/// 成本控制：只在第一次查询没有像样候选时才继续试，最多试 4 种假设；
/// MusicBrainz 每秒 1 次的限流由 `MusicBrainz` 客户端自己保证。
pub fn search_multi(
    base: &ReleaseQuery,
    rel: &str,
    search_one: &dyn Fn(&ReleaseQuery) -> Result<Vec<MatchCand>, String>,
) -> Result<Vec<MatchCand>, String> {
    const GOOD_ENOUGH: f64 = 0.6;
    const MAX_TRIES: usize = 4;

    let mut first = search_one(base)?;
    first.sort_by(|a, b| b.score.total_cmp(&a.score));
    if first.first().map(|c| c.score).unwrap_or(0.0) >= GOOD_ENOUGH {
        return Ok(first);
    }

    let mut all = first;
    let mut tried = 1usize;
    for h in mt_core::infer::hypotheses(rel) {
        if tried >= MAX_TRIES {
            break;
        }
        // 和初始查询重复的跳过
        if h.title == base.title && h.artist == base.artist {
            continue;
        }
        if h.artist.is_none() && h.why == "整串" && base.title == h.title {
            continue;
        }
        let q = ReleaseQuery {
            title: h.title.clone(),
            artist: h.artist.clone(),
        };
        let Ok(mut cands) = search_one(&q) else {
            continue;
        };
        tried += 1;
        // 用**这条假设**给候选打分：候选是冲着这个查询来的，得按它评
        for c in cands.iter_mut() {
            c.score = score(&c.title, c.artist.as_deref(), &q);
        }
        all.append(&mut cands);
        if all.iter().map(|c| c.score).fold(0.0, f64::max) >= 0.95 {
            break;
        }
    }

    // 同一个 release 只留最高分那条
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = std::collections::HashSet::new();
    all.retain(|c| seen.insert(c.release_id.clone()));
    all.truncate(20);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoring_prefers_exact() {
        let q = ReleaseQuery {
            title: "叶惠美".into(),
            artist: Some("周杰伦".into()),
        };
        assert!(score("叶惠美", Some("周杰伦"), &q) > 0.9);
        assert!(score("叶惠美", Some("王菲"), &q) < 0.7);
        assert!(score("范特西", Some("周杰伦"), &q) < 0.5);
    }

    fn cand(id: &str, title: &str, artist: &str, sc: f64) -> MatchCand {
        MatchCand {
            source: "musicbrainz".into(),
            release_id: id.into(),
            title: title.into(),
            artist: Some(artist.into()),
            album: None,
            year: None,
            track_count: None,
            score: sc,
        }
    }

    /// 场景化评估：这些是真实库里最容易认错的几种情况。
    /// 参照 Picard 的 `scripts/eval_matching`（场景 + 退化 + 期望结果），
    /// 只保留我们这条链路（标题/艺术家相似度）能验证的部分。
    fn scenarios() -> Vec<(&'static str, Vec<MatchCand>, Option<usize>, bool)> {
        vec![
            // (场景, 候选（已按分数降序）, 期望采纳下标, 期望是否「不确定」)
            (
                "同名不同歌手：第一名明显领先",
                vec![
                    cand("a", "Hello", "Adele", 0.95),
                    cand("b", "Hello", "Lionel Richie", 0.60),
                ],
                Some(0),
                false,
            ),
            (
                "Live 与录音室版几乎同分 → 不该猜",
                vec![
                    cand("a", "Song", "X", 0.62),
                    cand("b", "Song (Live)", "X", 0.60),
                ],
                Some(0),
                true,
            ),
            (
                "feat 版本与正版几乎同分 → 不该猜",
                vec![
                    cand("a", "Song", "A", 0.70),
                    cand("b", "Song feat. B", "A", 0.68),
                ],
                Some(0),
                true,
            ),
            (
                "两个候选同分 → 不该猜",
                vec![cand("a", "Song", "A", 0.80), cand("b", "Song", "A", 0.80)],
                Some(0),
                true,
            ),
            (
                "只有一个像样候选 → 直接采纳",
                vec![cand("a", "Song", "A", 0.80), cand("b", "别的歌", "B", 0.05)],
                Some(0),
                false,
            ),
            (
                "全都低于阈值 → 不采纳",
                vec![cand("a", "Song", "A", 0.40), cand("b", "Other", "B", 0.30)],
                None,
                false,
            ),
            ("空候选 → 不采纳", vec![], None, false),
        ]
    }

    #[test]
    fn scenario_eval_matches_expectations() {
        let mut failures = Vec::new();
        for (name, cands, want_best, want_ambiguous) in scenarios() {
            let p = pick(&cands);
            let ok = p.best == want_best && p.ambiguous == want_ambiguous;
            if !ok {
                failures.push(format!(
                    "{name}: 期望 best={want_best:?} ambiguous={want_ambiguous}，实际 best={:?} ambiguous={} margin={:.3}",
                    p.best, p.ambiguous, p.margin
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "场景评估有 {} 个不符合预期：\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn threshold_and_margin_are_documented() {
        // 阈值/分差是产品决策，改动必须显式：这里锁住语义
        assert!((MIN_SCORE - 0.6).abs() < 1e-9);
        assert!((MIN_MARGIN - 0.05).abs() < 1e-9);
    }

    #[test]
    fn multi_search_falls_back_to_hypotheses() {
        // 整串标题查不到，拆成 歌名-歌手-专辑 之后命中
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let search = |q: &ReleaseQuery| -> Result<Vec<MatchCand>, String> {
            calls.borrow_mut().push(format!(
                "{}|{}",
                q.title,
                q.artist.clone().unwrap_or_default()
            ));
            if q.title == "一千个伤心的理由" && q.artist.as_deref() == Some("张学友") {
                Ok(vec![cand("rel-1", "一千个伤心的理由", "张学友", 0.0)])
            } else {
                Ok(Vec::new())
            }
        };
        let base = ReleaseQuery {
            title: "一千个伤心的理由-张学友-刻骨铭心".into(),
            artist: None,
        };
        let out = search_multi(&base, "一千个伤心的理由-张学友-刻骨铭心.mp3", &search).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].release_id, "rel-1");
        assert!(out[0].score > 0.9, "候选应按命中它那条假设评分");
        assert!(calls.borrow().len() > 1, "应该试过不止一种假设");
    }

    #[test]
    fn multi_search_short_circuits_on_good_first_hit() {
        let calls = std::cell::RefCell::new(0usize);
        let search = |_q: &ReleaseQuery| -> Result<Vec<MatchCand>, String> {
            *calls.borrow_mut() += 1;
            Ok(vec![cand("rel-9", "叶惠美", "周杰伦", 1.0)])
        };
        let base = ReleaseQuery {
            title: "叶惠美".into(),
            artist: Some("周杰伦".into()),
        };
        let out = search_multi(&base, "周杰伦/叶惠美/01 - 以父之名.flac", &search).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(*calls.borrow(), 1, "第一次就够好，不该再查");
    }
}
