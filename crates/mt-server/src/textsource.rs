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

/// 供测试/诊断：候选 → 建议（纯函数，不碰网络）。
pub fn candidate_to_proposals(
    release_id: &str,
    cand_title: &str,
    cand_artist: Option<&str>,
    cand_year: Option<i32>,
    current_title: Option<&str>,
    current_artist: Option<&str>,
    current_album: Option<&str>,
    current_year: Option<i32>,
) -> Vec<Proposal> {
    let mb = MbRecording {
        recording_id: release_id.to_string(),
        title: Some(cand_title.to_string()),
        artist: cand_artist.map(|s| s.to_string()),
        album: Some(cand_title.to_string()),
        year: cand_year,
    };
    crate::musicbrainz::proposals(
        &mb,
        current_title,
        current_artist,
        current_album,
        current_year,
    )
}

/// 文本兜底：有 title 才值得查；任何失败都吞掉（不掩盖原指纹错误）。
/// 返回 (score=0.5, proposals, reason)，props 为空时返回 None。
pub fn maybe_fallback(conn: &Connection, track_id: i64) -> Option<(f32, Vec<Proposal>, String)> {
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
    let mb = mt_sources::MusicBrainz::default();
    let q = mt_sources::musicbrainz::ReleaseQuery {
        title: title.clone(),
        artist: artist.clone(),
    };
    let hits = match mb.search_release(&q) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(track_id, error = %e, "MB 文本兜底搜索失败");
            return None;
        }
    };
    let cand = hits.first()?;

    let props = candidate_to_proposals(
        &cand.release_id,
        &cand.title,
        cand.artist.as_deref(),
        cand.year,
        Some(title.as_str()),
        artist.as_deref(),
        album.as_deref(),
        year,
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
            "mb-1",
            "乐与怒",
            Some("Beyond"),
            Some(1993),
            Some("乐与怒"),
            None,
            None,
            None,
        );
        assert!(p.iter().any(|x| x.field == "artist" && x.to == "Beyond"));
        assert!(p.iter().any(|x| x.field == "year" && x.to == "1993"));
        assert!(p.iter().all(|x| x.source == "musicbrainz"));
    }

    #[test]
    fn text_candidate_no_dup_when_identical() {
        let p = candidate_to_proposals(
            "mb-2",
            "乐与怒",
            Some("Beyond"),
            Some(1993),
            Some("乐与怒"),
            Some("Beyond"),
            Some("乐与怒"),
            Some(1993),
        );
        // 与当前标签完全一致 → 无建议
        assert!(p.is_empty(), "一致不应产生建议，实际 {p:?}");
    }

    #[test]
    fn fallback_returns_none_without_title() {
        // 库里没有该曲目（无 title）→ 不应触发任何网络，直接 None
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        assert!(maybe_fallback(&conf, 1).is_none());
    }
}
