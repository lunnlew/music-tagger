//! QQ 音乐兜底：MusicBrainz 文本搜索没结果时，用中文源再试一次。
//!
//! 为什么需要它：真实库 70,736 首里 MB 只匹配到约 0.4%，中文流行在 MB 里
//! 覆盖极差。QQ 音乐不需要 key、检索质量高（首条常是原版且带发行年）。
//!
//! 与 `textsource` 一致：只产出 **Review 级** 提案（不自动写盘），
//! 分数来自候选打分；每条提案的 `source` 都标 `qq`，写进
//! `tag_field_source` 后界面能看出这条是中文源给的。

use rusqlite::{Connection, params};

use crate::musicbrainz::Proposal;
use crate::textsource::Fallback;

/// 用 QQ 音乐给一首曲目生成兜底提案。
pub fn maybe(conn: &Connection, track_id: i64) -> Fallback {
    maybe_with(conn, track_id, |q, limit| {
        mt_sources::QQMusic::default()
            .search_tracks(q, limit)
            .map_err(|e| e.to_string())
    })
}

/// 可注入搜索器的版本（测试用 fake，避免真网络）。
pub fn maybe_with(
    conn: &Connection,
    track_id: i64,
    search: impl FnOnce(&str, u32) -> Result<Vec<mt_sources::QQTrackHit>, String>,
) -> Fallback {
    if std::env::var("MT_QQ_FALLBACK").ok().as_deref() == Some("0") {
        tracing::debug!(target: "mt_server::qqsource", track_id, "qq fallback: 已关闭(MT_QQ_FALLBACK=0)");
        return Fallback::Disabled;
    }
    let (title, artist, album, year, duration): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<u32>,
    ) = conn
        .query_row(
            "SELECT g.title, g.artist, g.album, g.year, CAST(t.duration_sec AS INTEGER)
             FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((None, None, None, None, None));

    let Some(title) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        tracing::info!(target: "mt_server::qqsource", track_id, "qq fallback: 曲目没有标题，跳过");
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
            tracing::warn!(target: "mt_server::qqsource", track_id, query = %query, error = %e,
                "qq fallback: 搜索失败");
            return Fallback::Failed(e);
        }
    };
    tracing::debug!(target: "mt_server::qqsource", track_id, query = %query, hits = hits.len(),
        "qq fallback: 搜索返回");
    let Some((idx, score)) = mt_sources::qqmusic::pick_best(
        &query_title,
        artist.as_deref(),
        duration,
        &hits,
    ) else {
        tracing::info!(target: "mt_server::qqsource", track_id, query = %query, hits = hits.len(),
            "qq fallback: 无可用候选");
        return Fallback::NoHit;
    };
    let hit = &hits[idx];
    tracing::info!(target: "mt_server::qqsource", track_id, query = %query, hit = %hit.title,
        artist = ?hit.artists.first(), score = score, "qq fallback: 命中");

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
            source: "qq".to_string(),
            script_only: is_script_only(from, to),
        });
    };
    push("title", Some(title), &hit.title);
    push("artist", artist.as_deref(), hit.artists.first().map(String::as_str).unwrap_or(""));
    if let Some(a) = hit.album.as_deref() {
        push("album", album.as_deref(), a);
    }
    if let Some(y) = hit.year {
        push("year", year.map(|v| v.to_string()).as_deref(), &y.to_string());
    }
    if props.is_empty() {
        tracing::info!(target: "mt_server::qqsource", track_id, hit = %hit.title,
            "qq fallback: 命中但与现有标签无差异");
        return Fallback::NoHit;
    }
    tracing::info!(target: "mt_server::qqsource", track_id, fields = props.len(),
        sources = "qq", "qq fallback: 产出提案");
    Fallback::Hit(score, props, format!("QQ 音乐：{} 分 {:.2}", hit.title, score))
}

/// 只是繁体/简体写法不同（归一化后完全一致），不是真正的信息修正。
fn is_script_only(from: Option<&str>, to: &str) -> bool {
    match from {
        Some(f) => {
            let a = mt_core::search::normalized(f.trim());
            let b = mt_core::search::normalized(to.trim());
            // 只有真正的简繁差异才算 script_only：Beyond→BEYOND 只是大小写，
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
        conn.execute("INSERT INTO library (id, name, base_dir) VALUES (1,'t','/m')", []).unwrap();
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

    fn hit(title: &str, artist: &str, album: Option<&str>, year: Option<i32>, dur: u32) -> mt_sources::QQTrackHit {
        mt_sources::QQTrackHit {
            song_mid: Some("mid".into()),
            title: title.into(),
            artists: vec![artist.into()],
            album: album.map(str::to_string),
            album_mid: None,
            year,
            duration_sec: Some(dur),
        }
    }

    #[test]
    fn produces_qq_sourced_proposals() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, |_q, _n| {
            Ok(vec![hit("稻香", "周杰伦", Some("魔杰座"), Some(2008), 223)])
        });
        let f_dbg = format!("{f:?}");
        let Fallback::Hit(score, props, reason) = f else {
            panic!("应命中，实际 {f_dbg}");
        };
        assert!(score > 0.9, "分数 {score}");
        assert!(reason.contains("QQ 音乐"));
        let album = props.iter().find(|p| p.field == "album").expect("应补专辑");
        assert_eq!(album.to, "魔杰座");
        assert_eq!(album.source, "qq");
        // 年份从 1992 纠正为 2008
        let year = props.iter().find(|p| p.field == "year").expect("应补年份");
        assert_eq!(year.to, "2008");
    }

    #[test]
    fn no_hit_when_candidate_unrelated() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, |_q, _n| {
            Ok(vec![hit("完全无关", "别人", None, None, 100)])
        });
        assert!(matches!(&f, Fallback::NoHit), "实际 {f:?}");
    }

    #[test]
    fn search_error_is_reported() {
        let conn = db_with("稻香", "周杰伦");
        let f = maybe_with(&conn, 1, |_q, _n| Err("网络错误: 超时".into()));
        assert!(matches!(&f, Fallback::Failed(e) if e.contains("超时")), "实际 {f:?}");
    }

    #[test]
    fn strips_bracket_suffixes() {
        assert_eq!(strip_brackets("稻香 (Live)"), "稻香");
        assert_eq!(strip_brackets("光辉岁月【现场版】"), "光辉岁月");
        assert_eq!(strip_brackets("普通标题"), "普通标题");
    }

    #[test]
    fn case_only_difference_is_not_script_only() {
        assert!(!is_script_only(Some("Beyond"), "BEYOND"));
        assert!(is_script_only(Some("為了你"), "为了你"));
    }
}
