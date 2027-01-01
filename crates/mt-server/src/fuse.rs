//! `mt-server::fuse` 转发层：纯函数实现已迁至 [`mt_sources::fuse`]，
//! 供 `mt-server` 与 `mt-eval` 复用同一份融合逻辑（#1031 第 4 片）。
//! 保留同名 re-export，既有调用方与单测口径不变。

#[allow(unused_imports)]
pub use mt_sources::fuse::{Current, FusedProposal, fuse_candidates};

#[cfg(test)]
mod tests {
    use super::*;
    use mt_sources::provider::SourceCandidate;

    #[test]
    fn reexported_fuse_candidates_matches_shared_implementation() {
        let cand = SourceCandidate {
            source_id: "musicbrainz".to_string(),
            external_id: "mb-1".to_string(),
            title: Some("Willow Lane".to_string()),
            artist: Some("The Lanterns".to_string()),
            album: Some("Willow Lane".to_string()),
            year: Some(1969),
            track_count: None,
            duration_sec: None,
            isrc: None,
            cover_urls: Vec::new(),
            score_hint: 0.0,
            raw: serde_json::Value::Null,
        };
        let out = fuse_candidates(&[cand], &Current::default());
        let title = out
            .iter()
            .find(|p| p.field == "title")
            .expect("应有 title 建议");
        assert_eq!(title.value, "Willow Lane");
        assert_eq!(title.confidence, 0.5);
    }
}
