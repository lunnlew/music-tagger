//! 多源字段候选模型（#97）。
//!
//! 一条提案不再是「第一源赢」的扁平值，而是「首个候选 + alternatives」。
//! JSON 形状保持向后兼容：字段名/来源/建议值仍在顶层（`to` 即值），
//! 旧消费方不改也能读第一个候选。

use serde::{Deserialize, Serialize};

/// 同一字段的一个来源候选。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldCandidate {
    /// 如 `title` / `year` / `album`
    pub field: String,
    /// 来源标识：`musicbrainz` / `discogs` / `nfo` / `qq` …
    pub source: String,
    /// 建议值。沿用提案 payload 的键名 `to`，旧消费方无需改即可读首个候选。
    /// `Option` 是必需的：`crates/mt-server/src/patches.rs` 会把 `FieldChange.to`
    /// （`Option<String>`）原样写进 payload，旧记录里确实存在 `"to": null`。
    pub to: Option<String>,
    /// 分数/可信度；缺字段的旧提案为 `None`。
    #[serde(default)]
    pub score: Option<f64>,
    /// 同一字段的其它来源候选。首个候选在顶层，旧消费方看不见这里也无妨。
    /// 旧记录没有这个键时按空数组处理；序列化时始终写出，下游无需判空字段。
    #[serde(default)]
    pub alternatives: Vec<FieldCandidate>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_serde_round_trip_preserves_alternatives() {
        let c = FieldCandidate {
            field: "year".into(),
            source: "musicbrainz".into(),
            to: Some("1998".into()),
            score: Some(0.9),
            alternatives: vec![FieldCandidate {
                field: "year".into(),
                source: "discogs".into(),
                to: Some("1999".into()),
                score: Some(0.7),
                alternatives: Vec::new(),
            }],
        };
        let json = serde_json::to_string(&c).expect("serialize candidate");
        let back: FieldCandidate = serde_json::from_str(&json).expect("deserialize candidate");
        assert_eq!(back, c);
    }

    #[test]
    fn legacy_proposal_payload_still_deserializes() {
        // 旧 payload：没有 score / alternatives，且带若干已废弃字段。
        let legacy = r#"{"field":"title","from":"旧标题","to":"新标题","source":"musicbrainz","script_only":false,"origin":"automation","reason":"low_confidence"}"#;
        let c: FieldCandidate =
            serde_json::from_str(legacy).expect("old proposal payload must still deserialize");
        assert_eq!(c.field, "title");
        assert_eq!(c.source, "musicbrainz");
        assert_eq!(c.to.as_deref(), Some("新标题"));
        assert_eq!(c.score, None);
        assert!(c.alternatives.is_empty());

        // 新契约始终带 alternatives 键；旧记录读回来也要显式写成空数组，
        // 下游不必区分「字段不存在」和「没有其它候选」。
        let v = serde_json::to_value(&c).expect("serialize legacy candidate");
        assert_eq!(v["alternatives"], serde_json::json!([]));
    }

    #[test]
    fn legacy_payload_with_null_value_still_deserializes() {
        let legacy = r#"{"field":"genre","from":null,"to":null,"source":"automation","reason":"low_confidence"}"#;
        let c: FieldCandidate =
            serde_json::from_str(legacy).expect("legacy null-value payload must deserialize");
        assert_eq!(c.to, None);
        assert!(c.alternatives.is_empty());
    }

    #[test]
    fn serialized_candidate_keeps_first_candidate_at_top_level() {
        let c = FieldCandidate {
            field: "album".into(),
            source: "musicbrainz".into(),
            to: Some("Willow Lane".into()),
            score: None,
            alternatives: vec![FieldCandidate {
                field: "album".into(),
                source: "nfo".into(),
                to: Some("Willow Lane (Remaster)".into()),
                score: None,
                alternatives: Vec::new(),
            }],
        };
        let v = serde_json::to_value(&c).expect("serialize candidate");
        assert_eq!(v["field"], "album");
        assert_eq!(v["source"], "musicbrainz");
        assert_eq!(v["to"], "Willow Lane");
        assert_eq!(v["alternatives"][0]["source"], "nfo");
    }
}
