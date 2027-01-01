//! 多源候选融合（M1 第三片）：把各源的候选合成一条带置信度的建议。
//!
//! 设计见 `docs/design/multi-source-integration.md` §3.3。
//! 这一片是纯函数：输入候选与当前标签，输出建议，不碰网络与数据库。
//!
//! 取舍规则（刻意简单，便于解释与测试）：
//! 1. **票数优先**：同意的源越多越可信；
//! 2. **源优先级次之**：票数相同时，按「谁更权威」——MusicBrainz 的发行数据 >
//!    Discogs 的具体发行 > iTunes 的通用数字版；
//! 3. **不同值一律留作备选**，不静默丢弃——用户要能看到分歧。
//!
//! **共享位置**：本模块从 `mt-server::fuse` 迁出，供 `mt-server` 与 `mt-eval`
//! 复用同一份融合逻辑（#1031 第 4 片）；`mt-server::fuse` 保留同名 re-export，
//! 既有单测与 API 不变。

use crate::provider::SourceCandidate;

/// (字段名, 取值函数, 当前值) —— 融合时逐字段比对的表
type FieldGetter<'a> = (
    &'static str,
    fn(&SourceCandidate) -> Option<String>,
    Option<&'a str>,
);

/// 当前标签（用来判断「值是否真的变了」）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Current {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
}

/// 一条融合后的建议。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusedProposal {
    pub field: String,
    pub value: String,
    /// 采纳值来自哪个源
    pub from: Option<String>,
    /// 其它源给出的不同值：(source_id, value)
    pub alternatives: Vec<(String, String)>,
    /// 支持该值的源（按优先级排序）
    pub sources: Vec<String>,
    /// 0..1
    pub confidence: f32,
}

/// 源的权威度：数字越小越权威。
fn priority(source_id: &str) -> u8 {
    match source_id {
        "musicbrainz" => 0,
        "discogs" => 1,
        "itunes" => 2,
        "coverart" => 3,
        _ => 9,
    }
}

/// 归一化比较：大小写、空白、简繁都不算差异。
fn norm(s: &str) -> String {
    mt_core::score::normalize(s)
}

/// 一个字段的取值集合。
struct Group {
    value: String,
    sources: Vec<String>,
}

/// 融合置信度分档下限（#1031 第 3b-2 片，对齐 LenoMusic `tier`）。
///
/// 只用于**展示/解释**多源融合置信度，不改变采纳判定（采纳仍由
/// `/api/match` 的 `MIN_SCORE`/`MIN_MARGIN` 与后台刮削的 `MIN_SCORE` 决定）。
/// 迭代 8 起的「信任校准」（来源信任表 + auto/review/none 决策）在
/// [`crate::trust`] 模块，单独约束后台刮削自动采纳，不改这里的 confidence。
/// LenoMusic 的四档：≥85 高置信 / 70–84 建议核对 / 50–69 低分 / <50 未匹配。
pub const TIER_HIGH_MIN: f32 = 0.85;
pub const TIER_REVIEW_MIN: f32 = 0.70;
pub const TIER_LOW_MIN: f32 = 0.50;

/// 融合置信度档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceTier {
    /// ≥ 0.85：多源一致/多数支持，高置信。
    High,
    /// ≥ 0.70：建议核对。
    Review,
    /// ≥ 0.50：低分。
    Low,
    /// < 0.50：未匹配。
    Unmatched,
}

impl ConfidenceTier {
    /// API 契约里的稳定字符串（前端按它分档，不解析文案）。
    pub fn as_str(self) -> &'static str {
        match self {
            ConfidenceTier::High => "high",
            ConfidenceTier::Review => "review",
            ConfidenceTier::Low => "low",
            ConfidenceTier::Unmatched => "unmatched",
        }
    }

    /// 中文展示文案。
    pub fn label_zh(self) -> &'static str {
        match self {
            ConfidenceTier::High => "高置信",
            ConfidenceTier::Review => "建议核对",
            ConfidenceTier::Low => "低置信",
            ConfidenceTier::Unmatched => "未匹配",
        }
    }
}

/// 把融合置信度映射到档位（对齐 LenoMusic `tier`）。
///
/// `NaN` 与小于 0.50 的值都落到 `Unmatched`（比较为 false，安全兜底）。
pub fn confidence_tier(confidence: f32) -> ConfidenceTier {
    if confidence >= TIER_HIGH_MIN {
        ConfidenceTier::High
    } else if confidence >= TIER_REVIEW_MIN {
        ConfidenceTier::Review
    } else if confidence >= TIER_LOW_MIN {
        ConfidenceTier::Low
    } else {
        ConfidenceTier::Unmatched
    }
}

/// 融合候选，按字段产出建议（只产出「与现值不同」的字段）。
pub fn fuse_candidates(cands: &[SourceCandidate], cur: &Current) -> Vec<FusedProposal> {
    let mut out = Vec::new();

    let fields: [FieldGetter<'_>; 4] = [
        ("title", |c| c.title.clone(), cur.title.as_deref()),
        ("artist", |c| c.artist.clone(), cur.artist.as_deref()),
        ("album", |c| c.album.clone(), cur.album.as_deref()),
        (
            "year",
            |c| c.year.map(|y| y.to_string()),
            None, // year 单独处理
        ),
    ];

    for (field, getter, current) in fields {
        // 收集 (source, value)，按值归一化分组，保持首次出现顺序
        let mut groups: Vec<(String, Group)> = Vec::new();
        for c in cands {
            let Some(raw) = getter(c) else { continue };
            let value = raw.trim();
            if value.is_empty() {
                continue;
            }
            let key = norm(value);
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, g)) => {
                    if !g.sources.contains(&c.source_id) {
                        g.sources.push(c.source_id.clone());
                    }
                }
                None => groups.push((
                    key,
                    Group {
                        value: value.to_string(),
                        sources: vec![c.source_id.clone()],
                    },
                )),
            }
        }
        if groups.is_empty() {
            continue;
        }

        // 票数优先，其次源优先级
        groups.sort_by(|a, b| {
            let by_votes = b.1.sources.len().cmp(&a.1.sources.len());
            if by_votes != std::cmp::Ordering::Equal {
                return by_votes;
            }
            let pa = a.1.sources.iter().map(|s| priority(s)).min().unwrap_or(9);
            let pb = b.1.sources.iter().map(|s| priority(s)).min().unwrap_or(9);
            pa.cmp(&pb)
        });

        let (win_key, winner) = &groups[0];

        // 与现值相同就不提
        let same_as_current = match field {
            "year" => match cur.year {
                Some(y) => y.to_string() == winner.value,
                None => false,
            },
            _ => current.map(|c| norm(c) == *win_key).unwrap_or(false),
        };
        if same_as_current {
            continue;
        }

        let total: usize = groups.iter().map(|(_, g)| g.sources.len()).sum();
        let support = winner.sources.len();
        // 满信心必须「至少两个源且全部一致」：单源自己说自己对，不算笃定
        let confidence = if support == total && total >= 2 {
            1.0
        } else if support >= 2 {
            0.8
        } else {
            0.5
        };

        let mut sources = winner.sources.clone();
        sources.sort_by_key(|s| priority(s));

        out.push(FusedProposal {
            field: field.to_string(),
            value: winner.value.clone(),
            from: sources.first().cloned(),
            alternatives: groups
                .iter()
                .skip(1)
                .filter_map(|(_, g)| g.sources.first().map(|s| (s.clone(), g.value.clone())))
                .collect(),
            sources,
            confidence,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::SourceCandidate;

    fn cand(source_id: &str, title: &str, artist: &str, album: &str, year: i32) -> SourceCandidate {
        SourceCandidate {
            source_id: source_id.to_string(),
            external_id: format!("{source_id}-1"),
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album: Some(album.to_string()),
            year: Some(year),
            track_count: None,
            duration_sec: None,
            isrc: None,
            cover_urls: Vec::new(),
            score_hint: 0.0,
            raw: serde_json::Value::Null,
        }
    }

    /// #1031 第 3b-2 片：置信度分档对齐 LenoMusic `tier`（≥0.85 高置信 /
    /// ≥0.70 建议核对 / ≥0.50 低置信 / <0.50 未匹配），且只用于展示。
    #[test]
    fn confidence_tier_matches_lenomusic_bands() {
        assert_eq!(confidence_tier(1.0), ConfidenceTier::High);
        assert_eq!(confidence_tier(0.85), ConfidenceTier::High);
        assert_eq!(confidence_tier(0.849), ConfidenceTier::Review);
        assert_eq!(confidence_tier(0.80), ConfidenceTier::Review);
        assert_eq!(confidence_tier(0.70), ConfidenceTier::Review);
        assert_eq!(confidence_tier(0.699), ConfidenceTier::Low);
        assert_eq!(confidence_tier(0.50), ConfidenceTier::Low);
        assert_eq!(confidence_tier(0.499), ConfidenceTier::Unmatched);
        assert_eq!(confidence_tier(0.0), ConfidenceTier::Unmatched);
        assert_eq!(confidence_tier(f32::NAN), ConfidenceTier::Unmatched);
        // 契约字符串与中文文案互不混淆。
        assert_eq!(ConfidenceTier::High.as_str(), "high");
        assert_eq!(ConfidenceTier::Review.as_str(), "review");
        assert_eq!(ConfidenceTier::Low.as_str(), "low");
        assert_eq!(ConfidenceTier::Unmatched.as_str(), "unmatched");
        assert_eq!(ConfidenceTier::High.label_zh(), "高置信");
        assert_eq!(ConfidenceTier::Review.label_zh(), "建议核对");
        assert_eq!(ConfidenceTier::Unmatched.label_zh(), "未匹配");
    }

    #[test]
    fn single_source_proposal_is_moderate_confidence() {
        let cands = vec![cand(
            "itunes",
            "Willow Lane",
            "The Lanterns",
            "Willow Lane",
            1969,
        )];
        let out = fuse_candidates(&cands, &Current::default());
        // 现值为空 -> 四个字段都会给出建议
        assert_eq!(
            out.len(),
            4,
            "实际字段: {:?}",
            out.iter().map(|p| &p.field).collect::<Vec<_>>()
        );
        let p = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(p.value, "Willow Lane");
        assert_eq!(p.from.as_deref(), Some("itunes"));
        // 只有一个源 -> 不能算笃定
        assert!(
            p.confidence < 1.0,
            "单源置信度应低于 1.0，实际 {}",
            p.confidence
        );
    }

    /// #100 的「单源」一类：单源命中必须钉住「没有备选」与「不笃定」。
    ///
    /// 既有的 `single_source_proposal_is_moderate_confidence` 只断言字段数、取值、
    /// 来源与 `confidence < 1.0`，**既不钉 `alternatives` 的内容**，也不涉及 Review
    /// 标记（Review 标记是 scrape 侧 `proposal_status` 的事）。这里把缺口补上：
    /// 单源时**没有第二个来源**，`alternatives` 必为空；票数只有 1，置信度恰为 0.5。
    ///
    /// 待 M1 接线片落地后本守卫才承重（当前 `fuse` 模块未接入任何生产路径）。
    #[test]
    fn single_source_proposal_has_no_alternatives_and_half_confidence() {
        let cands = vec![cand(
            "itunes",
            "Willow Lane",
            "The Lanterns",
            "Willow Lane",
            1969,
        )];
        let out = fuse_candidates(&cands, &Current::default());
        assert_eq!(
            out.len(),
            4,
            "现值为空 -> 四个字段都会给出建议，实际字段: {:?}",
            out.iter().map(|p| &p.field).collect::<Vec<_>>()
        );
        for p in &out {
            assert!(
                p.alternatives.is_empty(),
                "单源没有第二个来源，alternatives 必须为空：field={} alternatives={:?}",
                p.field,
                p.alternatives
            );
            assert_eq!(
                p.confidence, 0.5,
                "单源只有一票，置信度必须恰为 0.5：field={} confidence={}",
                p.field, p.confidence
            );
            assert_eq!(
                p.sources.len(),
                1,
                "单源只支持一个来源：field={} sources={:?}",
                p.field,
                p.sources
            );
        }
    }

    #[test]
    fn agreeing_sources_give_full_confidence() {
        let cands = vec![
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "discogs",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand("itunes", "Willow Lane", "The Lanterns", "Willow Lane", 1969),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(title.value, "Willow Lane");
        assert_eq!(title.confidence, 1.0, "三方一致应满信心");
        assert_eq!(title.sources.len(), 3);
        assert!(title.alternatives.is_empty(), "一致时没有备选");
    }

    #[test]
    fn conflicting_sources_pick_by_priority_and_keep_alternatives() {
        let cands = vec![
            // MB 排在最前（发行权威）
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            // iTunes 说另一回事
            cand(
                "itunes",
                "Willow Lane (Remastered)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(title.value, "Willow Lane", "应按源优先级选 MB 的值");
        assert_eq!(title.from.as_deref(), Some("musicbrainz"));
        assert_eq!(title.confidence, 0.5, "两源冲突、只有一票 -> 0.5");
        assert_eq!(
            title.alternatives,
            vec![("itunes".to_string(), "Willow Lane (Remastered)".to_string())],
            "冲突值要留作备选，不能悄悄丢掉"
        );
    }

    #[test]
    fn majority_wins_over_priority() {
        let cands = vec![
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "discogs",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "itunes",
                "Willow Lane (Remastered)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(title.value, "Willow Lane", "两票胜过一票");
        assert_eq!(title.confidence, 0.8, "两票对一票但不完全一致 -> 0.8");
    }

    #[test]
    fn same_value_as_current_is_not_a_proposal() {
        let cands = vec![cand(
            "itunes",
            "Willow Lane",
            "The Lanterns",
            "Willow Lane",
            1969,
        )];
        let cur = Current {
            title: Some("Willow Lane".into()),
            artist: Some("The Lanterns".into()),
            album: Some("Willow Lane".into()),
            year: Some(1969),
        };
        let out = fuse_candidates(&cands, &cur);
        assert!(out.is_empty(), "与现值相同就不该提建议，实际 {:?}", out);
    }

    #[test]
    fn empty_candidates_produce_nothing() {
        assert!(fuse_candidates(&[], &Current::default()).is_empty());
    }

    #[test]
    fn normalization_ignores_case_and_spacing() {
        let cands = vec![cand(
            "itunes",
            "  willow   lane ",
            "The Lanterns",
            "Willow Lane",
            1969,
        )];
        let cur = Current {
            title: Some("Willow Lane".into()),
            ..Default::default()
        };
        // 值只是大小写/空格不同 -> 不提建议
        let out = fuse_candidates(&cands, &cur);
        assert!(
            out.iter().all(|p| p.field != "title"),
            "归一化后相同就不该提 title 建议，实际 {:?}",
            out
        );
    }

    /// #100 四类之一：两源同值。
    ///
    /// 与 `agreeing_sources_give_full_confidence`（三源）互补：两个源一致就已经
    /// 是「至少两个源且全部一致」，应满信心；一致时没有备选，`sources` 按优先级排序。
    #[test]
    fn two_sources_with_same_value_are_full_confidence_and_keep_no_alternatives() {
        let cands = vec![
            cand("itunes", "Willow Lane", "The Lanterns", "Willow Lane", 1969),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(title.value, "Willow Lane");
        assert_eq!(title.confidence, 1.0, "两源一致应满信心");
        assert_eq!(
            title.sources,
            vec!["musicbrainz".to_string(), "itunes".to_string()],
            "支持该值的源按优先级排序"
        );
        assert_eq!(title.from.as_deref(), Some("musicbrainz"));
        assert!(title.alternatives.is_empty(), "一致时没有备选");
    }

    /// #100 回归守卫：「回退为第一源赢」必须 RED。
    ///
    /// 低优先源（iTunes）的候选排在输入最前，高优先源（MusicBrainz）在后。
    /// 正确规则先按票数（各 1 票打平）、再按源优先级 → 选 MB。若实现退化成
    /// 「第一个候选直接赢」（丢弃排序），会用 iTunes 的标题，本用例必须失败。
    /// 注意既有的 `conflicting_sources_pick_by_priority_and_keep_alternatives`
    /// 把 MB 放在最前，赢家本来就是第一个，**抓不住**这个回归。
    /// 待 M1 接线片落地后本守卫才承重（当前 `fuse` 模块未接入任何生产路径）。
    #[test]
    fn conflict_prefers_source_priority_even_when_low_priority_source_is_first() {
        let cands = vec![
            cand(
                "itunes",
                "Willow Lane (Remastered)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(
            title.value, "Willow Lane",
            "应按源优先级选 MusicBrainz，而不是输入里的第一个源"
        );
        assert_eq!(title.from.as_deref(), Some("musicbrainz"));
        assert_eq!(title.sources, vec!["musicbrainz".to_string()]);
        assert_eq!(title.confidence, 0.5, "两源冲突只有一票 -> 0.5");
        assert_eq!(
            title.alternatives,
            vec![("itunes".to_string(), "Willow Lane (Remastered)".to_string())],
            "落选值要留作备选"
        );
    }

    /// #100：alternatives 必须完整保留每一个不同的来源值（不只留一个）。
    #[test]
    fn conflict_keeps_every_distinct_source_value_in_alternatives() {
        let cands = vec![
            cand(
                "itunes",
                "Willow Lane III",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "discogs",
                "Willow Lane II",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(title.value, "Willow Lane");
        assert_eq!(title.confidence, 0.5);
        assert_eq!(
            title.alternatives,
            vec![
                ("discogs".to_string(), "Willow Lane II".to_string()),
                ("itunes".to_string(), "Willow Lane III".to_string()),
            ],
            "三个不同值：胜者留在顶层，其余两个都进 alternatives"
        );
    }

    /// #100 回归锁（既有用例的盲区）：**高票组后出现**，仍必须按票数赢。
    ///
    /// 既有 `majority_wins_over_priority` 把两票组（MB + Discogs）放在输入最前，
    /// 赢家本来就是首现组——若排序退化成「首现顺序即胜者」，它依旧全绿，抓不住回归。
    /// 这里把两票组放到最后、两个一票组（iTunes / NFO）放前面：丢掉票数排序，
    /// 首现的 iTunes 值就会赢。同时钉住 alternatives 的**顺序**：
    /// 先按票数降序、再按源优先级升序，每个 distinct 值与其来源都要在。
    #[test]
    fn majority_group_later_in_input_still_wins_by_votes() {
        let cands = vec![
            cand(
                "itunes",
                "Willow Lane (Remastered)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "nfo",
                "Willow Lane (Local NFO)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "discogs",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(
            title.value, "Willow Lane",
            "两票组（MB + Discogs）后出现，仍必须按票数赢过首现的一票组"
        );
        assert_eq!(title.from.as_deref(), Some("musicbrainz"));
        assert_eq!(
            title.sources,
            vec!["musicbrainz".to_string(), "discogs".to_string()],
            "支持该值的源按优先级排序"
        );
        assert_eq!(
            title.confidence, 0.8,
            "支持 2 票 / 总票 4 票且不完全一致 -> 0.8，实际 {}",
            title.confidence
        );
        assert_eq!(
            title.alternatives,
            vec![
                ("itunes".to_string(), "Willow Lane (Remastered)".to_string()),
                ("nfo".to_string(), "Willow Lane (Local NFO)".to_string()),
            ],
            "alternatives 按 (票数降序, 源优先级升序) 保序；两个 distinct 值都不能丢"
        );
    }

    /// #100 回归锁：票数打平时按**每组最权威的源**（组内 min priority）决胜，
    /// 而不是「组内第一个出现的源」，也不是输入首现顺序。
    ///
    /// 两组各两票（2:2）。高优先组 `[iTunes(2), MusicBrainz(0)]` 的 **min=0**，
    /// 但组内首源是 iTunes(2)；低优先组 `[Discogs(1), NFO(9)]` 的 min=1，
    /// 首源也是 1。于是两种退化实现会给出不同结论，本用例都能区分：
    /// - 丢掉票数排序（退化为输入首现顺序）：低优先组先出现 -> 选 `Willow Lane II`，RED；
    /// - 用「组内首源的优先级」而不是组内 min：1 < 2 -> 也选低优先组，RED。
    ///
    /// 另：alternatives 只带落选组的**首个**来源（`sources.first()`，按插入顺序），
    /// 同组第二个来源（nfo）不会出现——这是当前 `Vec<(String, String)>` 结构的
    /// 已知边界，见本轮报告，不在纯测试切片里改生产代码。
    #[test]
    fn priority_tie_break_uses_group_min_priority_even_when_strong_group_is_later() {
        let cands = vec![
            cand(
                "discogs",
                "Willow Lane II",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand("nfo", "Willow Lane II", "The Lanterns", "Willow Lane", 1969),
            // 高优先组排在输入最后，且组内先出现的是优先级更低的 iTunes。
            cand("itunes", "Willow Lane", "The Lanterns", "Willow Lane", 1969),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        assert_eq!(
            title.value, "Willow Lane",
            "2:2 平票时按组内最权威源（min priority 0 < 1）选 MusicBrainz 组"
        );
        assert_eq!(
            title.from.as_deref(),
            Some("musicbrainz"),
            "获胜组内也按优先级取来源，而不是组内首现的 iTunes"
        );
        assert_eq!(
            title.sources,
            vec!["musicbrainz".to_string(), "itunes".to_string()],
            "支持该值的源按优先级排序"
        );
        assert_eq!(title.confidence, 0.8, "支持 2 票 / 总票 4 票 -> 0.8");
        assert_eq!(
            title.alternatives,
            vec![("discogs".to_string(), "Willow Lane II".to_string())],
            "落选的 distinct 值要留作备选"
        );
    }

    /// #100 四类之一：本地 NFO 与网络源同字段不同值。
    ///
    /// 当前 `priority()` 没有 NFO 规则（NFO 落到默认最低优先级 9），
    /// 「NFO 优先」需要 #99 的产品裁决与生产行为，故这里**不**断言谁赢，
    /// 只锁定「两边的值都还在」——冲突不能静默丢一边。
    #[test]
    fn nfo_vs_network_conflict_keeps_both_values_as_evidence() {
        let cands = vec![
            cand(
                "nfo",
                "Willow Lane (Local NFO)",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
            cand(
                "musicbrainz",
                "Willow Lane",
                "The Lanterns",
                "Willow Lane",
                1969,
            ),
        ];
        let out = fuse_candidates(&cands, &Current::default());
        let title = out.iter().find(|p| p.field == "title").unwrap();
        let mut seen: Vec<(String, String)> =
            vec![(title.from.clone().unwrap_or_default(), title.value.clone())];
        seen.extend(title.alternatives.iter().cloned());
        assert!(
            seen.contains(&("nfo".to_string(), "Willow Lane (Local NFO)".to_string())),
            "NFO 的值必须在顶层或 alternatives 里：{seen:?}"
        );
        assert!(
            seen.contains(&("musicbrainz".to_string(), "Willow Lane".to_string())),
            "网络源的值必须在顶层或 alternatives 里：{seen:?}"
        );
        assert_eq!(title.confidence, 0.5, "冲突不是笃定");
        // 备注：断言「取 NFO 值」需 #99 生产行为（NFO 优先），本测试不覆盖。
    }
}
