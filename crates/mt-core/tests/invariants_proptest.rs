//! T07b — SPEC-m-core.md §Acceptance 的三条 proptest 不变量：
//! 任意 TagSet 渲染模板不 panic；同一输入两次打分完全相等；
//! diff(a,b) 与 diff(b,a) 的增删集合互反。

use mt_core::{FieldChange, TagSet, Template, TrackMeta, Weights, diff, score_pair};
use proptest::prelude::*;

fn arb_tagset() -> impl Strategy<Value = TagSet> {
    (
        (
            prop::option::of(any::<String>()), // title
            prop::option::of(any::<String>()), // artist
            prop::option::of(any::<String>()), // album_artist
            prop::option::of(any::<String>()), // album
        ),
        (
            prop::option::of(any::<String>()), // genre
            prop::option::of(any::<String>()), // composer
            prop::option::of(any::<String>()), // lyricist
            prop::option::of(any::<String>()), // comment
        ),
        prop::option::of(any::<String>()), // lyrics
        (
            prop::option::of(any::<u32>()), // track_no
            prop::option::of(any::<u32>()), // disc_no
            prop::option::of(any::<i32>()), // year
        ),
        prop::collection::btree_map(any::<String>(), any::<String>(), 0..4),
    )
        .prop_map(|(strs1, strs2, lyrics, nums, extras)| TagSet {
            title: strs1.0,
            artist: strs1.1,
            album_artist: strs1.2,
            album: strs1.3,
            genre: strs2.0,
            composer: strs2.1,
            lyricist: strs2.2,
            comment: strs2.3,
            lyrics,
            track_no: nums.0,
            disc_no: nums.1,
            year: nums.2,
            extras,
            ..Default::default()
        })
}

fn arb_meta() -> impl Strategy<Value = TrackMeta> {
    (
        prop::option::of(any::<String>()),
        prop::option::of(any::<String>()),
        prop::option::of(any::<String>()),
        any::<u32>(),
        prop::option::of(any::<u32>()),
        prop::option::of(any::<i32>()),
        0.0f32..=1.0f32,
    )
        .prop_map(
            |(title, artist, album, duration_sec, track_no, year, source_trust)| TrackMeta {
                title,
                artist,
                album,
                duration_sec,
                track_no,
                year,
                source_trust,
                album_artist: None,
                disc_no: None,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// 任意 TagSet + 合法模板：渲染不 panic，且 render_path 每段都不含反斜杠
    /// （字段值里的 `\` 必须被安全化成 `_`，层级只能来自字面量 `/`）。
    #[test]
    fn any_tagset_renders_templates_without_panic(tags in arb_tagset()) {
        let templates = [
            "{artist}/{album}/{track:02} - {title}",
            "{album}[ ({year})]/{track:02} {title}",
            "[{artist} - ]{title} [{ext}]",
            "{composer}/{lyricist}/{genre}/{disc:03}",
        ];
        for src in templates {
            let t = Template::parse(src).expect("fixed template parses");
            let _ = t.render(&tags, Some("mp3"));
            let path = t.render_path(&tags, Some("mp3"));
            for comp in path.split('/').filter(|s| !s.is_empty()) {
                prop_assert!(!comp.contains('\\'), "path component leaked a backslash: {comp:?}");
            }
        }
    }

    /// 同一输入两次打分必须逐位相等（纯函数、无隐藏状态）。
    #[test]
    fn scoring_is_deterministic(a in arb_meta(), b in arb_meta()) {
        let w = Weights::default();
        let (s1, d1) = score_pair(&a, &b, &w);
        let (s2, d2) = score_pair(&a, &b, &w);
        prop_assert_eq!(s1, s2);
        prop_assert_eq!(d1, d2);
    }

    /// diff(a,b) 与 diff(b,a) 的增删集合互反：每个变更都有同字段、from/to 对调的逆变更。
    #[test]
    fn diff_is_antisymmetric(a in arb_tagset(), b in arb_tagset()) {
        let ab = diff(&a, &b);
        let ba = diff(&b, &a);
        prop_assert_eq!(ab.changes.len(), ba.changes.len());
        for ch in &ab.changes {
            prop_assert!(
                ba.changes.iter().any(|o: &FieldChange| o.field == ch.field
                    && o.from == ch.to
                    && o.to == ch.from),
                "missing inverse change for {ch:?}"
            );
        }
    }
}
