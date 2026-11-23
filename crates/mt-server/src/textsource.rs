//! MB 发行文本搜索兜底（后续实施路线 A）：
//!
//! 当 AcoustID 不可用（未配置 key、网络失败、指纹查不到）时，按
//! 「标题+艺术家」直接用 MusicBrainz 发行搜索兜底，给出 **Review 级**建议。
//!
//! 两条硬约束：
//! - 文本命中永远不进 Auto（前端按 ok=false 的提案展示、人工确认）；
//! - MusicBrainz 1 rps 限速由 mt-sources 内置，结果有内存 TTL 缓存。

use rusqlite::{Connection, params};

use crate::musicbrainz::{MbRecording, Proposal};

/// 文本搜索候选（用于生成建议）。
pub struct TextCandidate<'a> {
    pub release_id: &'a str,
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub year: Option<i32>,
}

/// 当前本地标签（建议的对照基线）。
pub struct CurrentTags<'a> {
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub year: Option<i32>,
}

/// 供测试/诊断：候选 → 建议（纯函数，不碰网络）。
pub fn candidate_to_proposals(
    cand: &TextCandidate<'_>,
    current: &CurrentTags<'_>,
) -> Vec<Proposal> {
    let mb = MbRecording {
        recording_id: cand.release_id.to_string(),
        title: Some(cand.title.to_string()),
        artist: cand.artist.map(str::to_string),
        album: Some(cand.title.to_string()),
        year: cand.year,
    };
    crate::musicbrainz::proposals(
        &mb,
        current.title,
        current.artist,
        current.album,
        current.year,
    )
}

/// 文本兜底：有 title 才值得查；任何失败都吞掉（不掩盖原指纹错误）。
/// 返回 (score=0.5, proposals, reason)，props 为空时返回 None。
pub fn maybe_fallback(conn: &Connection, track_id: i64) -> Option<(f32, Vec<Proposal>, String)> {
    maybe_fallback_with(conn, track_id, |q| {
        mt_sources::MusicBrainz::default()
            .search_release(q)
            .map_err(|e| e.to_string())
    })
}

/// 可注入搜索器的版本（测试用 fake，避免真网络）。
pub fn maybe_fallback_with(
    conn: &Connection,
    track_id: i64,
    search: impl FnOnce(
        &mt_sources::musicbrainz::ReleaseQuery,
    ) -> Result<Vec<mt_sources::Candidate>, String>,
) -> Option<(f32, Vec<Proposal>, String)> {
    if std::env::var("MT_TEXT_FALLBACK").ok().as_deref() == Some("0") {
        return None;
    }
    let (title, artist, album, year): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
    ) = conn
        .query_row(
            "SELECT title, artist, album, year FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((None, None, None, None));

    let title = title.filter(|t| !t.trim().is_empty())?;
    let q = mt_sources::musicbrainz::ReleaseQuery {
        title: title.clone(),
        artist: artist.clone(),
    };
    let hits = match search(&q) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(track_id, error = %e, "MB 文本兜底搜索失败");
            return None;
        }
    };
    let cand = hits.first()?;

    let props = candidate_to_proposals(
        &TextCandidate {
            release_id: &cand.release_id,
            title: &cand.title,
            artist: cand.artist.as_deref(),
            year: cand.year,
        },
        &CurrentTags {
            title: Some(title.as_str()),
            artist: artist.as_deref(),
            album: album.as_deref(),
            year,
        },
    );
    if props.is_empty() {
        return None;
    }
    let reason = format!(
        "AcoustID 不可用，已用 MusicBrainz 文本搜索兜底（候选「{}」，待人工确认）",
        cand.title
    );
    Some((0.5, props, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_candidate_generates_review_proposals() {
        // 当前标签缺艺术家/年份 → 应补建议
        let p = candidate_to_proposals(
            &TextCandidate {
                release_id: "mb-1",
                title: "乐与怒",
                artist: Some("Beyond"),
                year: Some(1993),
            },
            &CurrentTags {
                title: Some("乐与怒"),
                artist: None,
                album: None,
                year: None,
            },
        );
        assert!(p.iter().any(|x| x.field == "artist" && x.to == "Beyond"));
        assert!(p.iter().any(|x| x.field == "year" && x.to == "1993"));
        assert!(p.iter().all(|x| x.source == "musicbrainz"));
    }

    #[test]
    fn text_candidate_no_dup_when_identical() {
        let p = candidate_to_proposals(
            &TextCandidate {
                release_id: "mb-2",
                title: "乐与怒",
                artist: Some("Beyond"),
                year: Some(1993),
            },
            &CurrentTags {
                title: Some("乐与怒"),
                artist: Some("Beyond"),
                album: Some("乐与怒"),
                year: Some(1993),
            },
        );
        // 与当前标签完全一致 → 无建议
        assert!(p.is_empty(), "一致不应产生建议，实际 {p:?}");
    }

    #[test]
    fn fallback_builds_review_proposals_from_text_hit() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(1, '晴天', NULL, NULL, NULL);",
        )
        .unwrap();
        let hit = mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: "rel-1".into(),
            title: "叶惠美".into(),
            artist: Some("周杰伦".into()),
            year: Some(2003),
            track_count: Some(11),
            extra: Default::default(),
        };
        let out = maybe_fallback_with(&conf, 1, move |q| {
            assert_eq!(q.title, "晴天");
            Ok(vec![hit])
        })
        .expect("应有兜底建议");
        assert!(out.0 < 0.85, "兜底必须是 Review 级（低于 auto 阈值）");
        assert!(
            out.1
                .iter()
                .any(|x| x.field == "artist" && x.to == "周杰伦")
        );
        assert!(out.1.iter().any(|x| x.field == "album" && x.to == "叶惠美"));
        assert!(out.2.contains("文本搜索兜底"));
    }

    #[test]
    fn fallback_returns_none_on_search_error() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(2, '冷门曲', NULL, NULL, NULL);",
        )
        .unwrap();
        let out = maybe_fallback_with(&conf, 2, |_| Err("offline".into()));
        assert!(out.is_none(), "搜索失败应静默返回 None");
    }

    #[test]
    fn fallback_returns_none_without_title() {
        // 库里没有该曲目（无 title）→ 不应触发任何网络，直接 None
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        assert!(maybe_fallback(&conf, 1).is_none());
    }
}
