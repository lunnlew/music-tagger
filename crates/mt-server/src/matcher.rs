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
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    pub score: f64,
}

const MB_BASE: &str = "https://musicbrainz.org";
const UA: &str = "MusicShelf/0.2 (https://github.com/musicshelf)";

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
            year: c.year,
            track_count: c.track_count,
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(out)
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
}
