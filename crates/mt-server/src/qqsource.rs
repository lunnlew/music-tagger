//! 文本源兜底：MusicBrainz 没结果时，用中文源（QQ 音乐 / 网易云）再试。
//!
//! 为什么需要它：真实库 70,736 首里 MB 只匹配到约 0.4%，中文流行在 MB 里
//! 覆盖极差。QQ 与网易云都不需要 key，且各返回标题/艺术家/专辑/时长。
//!
//! 与 `textsource` 一致：只产出 **Review 级** 提案（不自动写盘），
//! 分数来自 `textsearch::pick_best` 的打分；每条提案的 `source` 标明
//! `qq` 或 `netease`，写进 `tag_field_source` 后界面能看出是哪个源给的。

use rusqlite::{Connection, params};

// clippy::type_complexity：五元组在本文件多处出现，抽别名
type CandidateTuple = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<u32>,
);

use crate::musicbrainz::Proposal;
use crate::textsource::Fallback;

/// 各源候选归一后的形状，供 `textsearch::pick_best` 统一打分。
pub struct Cand {
    title: String,
    artists: Vec<String>,
    album: Option<String>,
    year: Option<i32>,
    duration_sec: Option<u32>,
}

impl mt_sources::textsearch::TextHit for Cand {
    fn hit_title(&self) -> &str {
        &self.title
    }
    fn hit_artists(&self) -> &[String] {
        &self.artists
    }
    fn hit_duration_sec(&self) -> Option<u32> {
        self.duration_sec
    }
}

/// QQ 音乐兜底。
pub fn maybe(conn: &Connection, track_id: i64) -> Fallback {
    if !enabled("MT_QQ_FALLBACK", "qq.fallback", track_id, "qq") {
        return Fallback::Disabled;
    }
    maybe_with(conn, track_id, "qq", |q, limit| {
        mt_sources::QQMusic::default()
            .search_tracks(q, limit)
            .map(|hits| {
                hits.into_iter()
                    .map(|h| Cand {
                        title: h.title,
                        artists: h.artists,
                        album: h.album,
                        year: h.year,
                        duration_sec: h.duration_sec,
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    })
}

/// 网易云兜底（搜索接口不给年份，只补标题/艺术家/专辑）。
pub fn maybe_netease(conn: &Connection, track_id: i64) -> Fallback {
    if !enabled(
        "MT_NETEASE_FALLBACK",
        "netease.fallback",
        track_id,
        "netease",
    ) {
        return Fallback::Disabled;
    }
    maybe_with(conn, track_id, "netease", |q, limit| {
        mt_sources::NetEase::default()
            .search_tracks(q, limit)
            .map(|hits| {
                hits.into_iter()
                    .map(|h| Cand {
                        title: h.title,
                        artists: h.artists,
                        album: h.album,
                        year: None,
                        duration_sec: h.duration_sec,
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    })
}

/// 该源是否启用：界面配置 > 环境变量 > 默认开。
/// `env` 只是兜底（界面对应项清空时用），`key` 是配置表里的键。
fn enabled(env: &str, key: &str, track_id: i64, label: &str) -> bool {
    if let Some(v) = crate::config::cached(key) {
        let on = !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        );
        if !on {
            tracing::debug!(target: "mt_server::fallback", track_id, source = label,
                "fallback: 已关闭");
            return false;
        }
        return true;
    }
    if std::env::var(env).ok().as_deref() == Some("0") {
        tracing::debug!(target: "mt_server::fallback", track_id, source = label,
            "fallback: 已关闭");
        return false;
    }
    true
}

pub fn maybe_with<F>(conn: &Connection, track_id: i64, label: &'static str, search: F) -> Fallback
where
    F: FnOnce(&str, u32) -> Result<Vec<Cand>, String>,
{
    let (title, artist, album, year, duration): CandidateTuple = conn
        .query_row(
            "SELECT g.title, g.artist, g.album, g.year, CAST(t.duration_sec AS INTEGER)
             FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((None, None, None, None, None));

    let Some(title) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            "fallback: 曲目没有标题，跳过");
        return Fallback::NoTitle;
    };
    // 去掉「(Remastered)」「[Live]」这类后缀，检索命中率明显更高
    let query_title = strip_brackets(title);
    let query = match artist.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) => format!("{query_title} {a}"),
        None => query_title.clone(),
    };

    let hits = match search(&query, 10) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(target: "mt_server::fallback", track_id, source = label,
                query = %query, error = %e, "fallback: 搜索失败");
            return Fallback::Failed(e);
        }
    };
    tracing::debug!(target: "mt_server::fallback", track_id, source = label,
        query = %query, hits = hits.len(), "fallback: 搜索返回");

    let Some((idx, score, margin)) = mt_sources::textsearch::pick_best_with_margin(
        &query_title,
        artist.as_deref(),
        duration,
        &hits,
    ) else {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            query = %query, hits = hits.len(), "fallback: 无可用候选");
        return Fallback::NoHit;
    };
    // 分差太小说明还有一条几乎同样像的候选（同名不同版、Live 与录音室、feat 版本）。
    // 这时按第一名写下去就是在赌，宁可不给建议，交给人看。
    // 阈值 0.05 与 matcher::MIN_MARGIN 一致。
    if margin < 0.05 {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            query = %query, hit = %hits[idx].title, score, margin,
            "fallback: 两个候选太接近，判为不确定");
        return Fallback::NoHit;
    }
    let hit = &hits[idx];
    tracing::info!(target: "mt_server::fallback", track_id, source = label,
        query = %query, hit = %hit.title, artist = ?hit.artists.first(), score = score,
        "fallback: 命中");

    let mut props = Vec::new();
    let mut push = |field: &str, from: Option<&str>, to: &str| {
        let to = to.trim();
        if to.is_empty() || from.map(str::trim) == Some(to) {
            return;
        }
        props.push(Proposal {
            field: field.to_string(),
            from: from.map(str::to_string),
            to: to.to_string(),
            source: label.to_string(),
            script_only: is_script_only(from, to),
        });
    };
    push("title", Some(title), &hit.title);
    push(
        "artist",
        artist.as_deref(),
        hit.artists.first().map(String::as_str).unwrap_or(""),
    );
    if let Some(a) = hit.album.as_deref() {
        push("album", album.as_deref(), a);
    }
    if let Some(y) = hit.year {
        push(
            "year",
            year.map(|v| v.to_string()).as_deref(),
            &y.to_string(),
        );
    }
    if props.is_empty() {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            hit = %hit.title, "fallback: 命中但与现有标签无差异");
        return Fallback::NoHit;
    }
    tracing::info!(target: "mt_server::fallback", track_id, source = label,
        fields = props.len(), "fallback: 产出提案");
    Fallback::Hit(
        score,
        props,
        format!("{}：{} 分 {:.2}", label_name(label), hit.title, score),
    )
}

fn label_name(label: &str) -> &str {
    match label {
        "qq" => "QQ 音乐",
        "netease" => "网易云音乐",
        other => other,
    }
}

/// 只是繁体/简体写法不同（归一化后完全一致），不是真正的信息修正。
fn is_script_only(from: Option<&str>, to: &str) -> bool {
    match from {
        Some(f) => {
            let a = mt_core::search::normalized(f.trim());
            let b = mt_core::search::normalized(to.trim());
            // 只有真正的简繁差异才算：`Beyond`→`BEYOND` 只是大小写，
            // 标成 script_only 会让界面默认跳过它，等于丢了一次修正。
            !a.is_empty()
                && a == b
                && f.trim() != to.trim()
                && f.to_lowercase() != to.to_lowercase()
        }
        None => false,
    }
}

/// 去掉标题里的括号后缀：`稻香 (Live)` → `稻香`。
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with(title: &str, artist: &str) -> Connection {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1,'t','/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, status, duration_sec)
             VALUES (1,1,'a.flac','k1','active',223)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, album, year) VALUES (1,?1,?2,NULL,1992)",
            params![title, artist],
        )
        .unwrap();
        conn
    }

    fn cand(title: &str, artist: &str, album: Option<&str>, year: Option<i32>) -> Cand {
        Cand {
            title: title.into(),
            artists: vec![artist.into()],
            album: album.map(str::to_string),
            year,
            duration_sec: Some(223),
        }
    }

    #[test]
    fn produces_proposals_tagged_with_source() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| {
            Ok(vec![cand("稻香", "周杰伦", Some("魔杰座"), Some(2008))])
        });
        let Fallback::Hit(score, props, reason) = f else {
            panic!("应命中");
        };
        assert!(score > 0.9);
        assert!(reason.contains("QQ"));
        let album = props.iter().find(|p| p.field == "album").unwrap();
        assert_eq!(album.to, "魔杰座");
        assert_eq!(album.source, "qq");
        let year = props.iter().find(|p| p.field == "year").unwrap();
        assert_eq!(year.to, "2008");
    }

    #[test]
    fn source_label_is_carried_for_netease() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, "netease", |_q, _n| {
            Ok(vec![cand("稻香", "周杰伦", Some("魔杰座"), None)])
        });
        let Fallback::Hit(_, props, reason) = f else {
            panic!("应命中");
        };
        assert!(reason.contains("网易云"));
        assert!(props.iter().all(|p| p.source == "netease"));
    }

    #[test]
    fn no_hit_when_candidate_unrelated() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| {
            Ok(vec![cand("完全无关", "别人", None, None)])
        });
        assert!(matches!(&f, Fallback::NoHit), "实际 {f:?}");
    }

    #[test]
    fn search_error_is_reported() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| Err("网络错误: 超时".into()));
        assert!(
            matches!(&f, Fallback::Failed(e) if e.contains("超时")),
            "实际 {f:?}"
        );
    }

    #[test]
    fn case_only_difference_is_not_script_only() {
        assert!(!is_script_only(Some("Beyond"), "BEYOND"));
        assert!(is_script_only(Some("為了你"), "为了你"));
    }

    #[test]
    fn strips_bracket_suffixes() {
        assert_eq!(strip_brackets("稻香 (Live)"), "稻香");
        assert_eq!(strip_brackets("光辉岁月【现场版】"), "光辉岁月");
        assert_eq!(strip_brackets("普通标题"), "普通标题");
    }
}
