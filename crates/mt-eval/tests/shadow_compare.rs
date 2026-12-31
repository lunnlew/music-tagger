//! 影子比对的行为测试（#15 AC2）：改变条数、现行错误数、样例三件事。
//!
//! 口径见 `crates/mt-eval/src/shadow.rs` 顶部：
//! - 「逐曲独立」= 现行线上口径（`mt_core::recognize`）；
//! - 「专辑级对齐」= v2 口径（`mt_core::align` + `score_album` + `decide`）。
//!
//! 期望值来源：手算的夹具（见各用例注释）+ 契约文字，不是「跑一遍看它输出什么」。

use std::path::{Path, PathBuf};

use mt_eval::replay::{CandidateAlbum, CandidateExpected, FixtureCandidate, FixtureTrack};
use mt_eval::shadow;

/// 本地曲目（artist/album/year 从专辑层继承，与夹具格式一致）。
fn track(title: &str, dur: u32, no: u32) -> FixtureTrack {
    FixtureTrack {
        title: Some(title.to_string()),
        artist: None,
        album: None,
        duration_sec: dur,
        track_no: Some(no),
        year: None,
        source_trust: None,
    }
}

/// 候选 release（曲目缺省字段从 release 层继承）。
fn candidate(release_id: &str, tracks: Vec<FixtureTrack>) -> FixtureCandidate {
    FixtureCandidate {
        release_id: release_id.to_string(),
        source_id: None,
        external_id: None,
        title: Some("叶惠美".to_string()),
        artist: Some("周杰伦".to_string()),
        year: Some(2003),
        track_count: Some(tracks.len() as u32),
        source_trust: 0.9,
        tracks,
    }
}

fn album(
    id: &str,
    tracks: Vec<FixtureTrack>,
    candidates: Vec<FixtureCandidate>,
    expected_release: Option<&str>,
) -> CandidateAlbum {
    CandidateAlbum {
        id: id.to_string(),
        hard_case: "shadow_probe".to_string(),
        note: String::new(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        year: Some(2003),
        tracks,
        candidates,
        expected: CandidateExpected {
            decision: if expected_release.is_some() {
                "auto".to_string()
            } else {
                "none".to_string()
            },
            release_id: expected_release.map(str::to_string),
            fields: None,
        },
        fusion: None,
    }
}

/// 手算：本地两首，候选里有一个**残缺** release（只有第 1 首）。
///
/// - 逐曲独立：第 1 首在「残缺 release」与「完整 release」里各有一条完全一样的曲目，
///   同分 → 分差 0 → 判歧义交人工；第 2 首只有完整 release 里有 → 采纳。
/// - 专辑级对齐：整张专辑只能配到一个 release；残缺 release 只能配上一首
///   （平均分被摊薄到 0.5 以下），完整 release 两首都配上 → 判 auto。
///
/// 于是：第 1 首两边选法不同（改变条数 = 1），第 2 首一致。
#[test]
fn shadow_reports_divergence_between_engines() {
    let a = album(
        "shadow-divergence",
        vec![track("以父之名", 342, 1), track("夜曲", 300, 2)],
        vec![
            candidate("r-partial", vec![track("以父之名", 342, 1)]),
            candidate(
                "r-full",
                vec![track("以父之名", 342, 1), track("夜曲", 300, 2)],
            ),
        ],
        Some("r-full"),
    );

    let rep = shadow::compare_default(std::slice::from_ref(&a));
    assert_eq!(rep.albums, 1);
    assert_eq!(rep.tracks, 2);

    let item = &rep.items[0];
    assert_eq!(
        item.v2_decision, "auto",
        "完整 release 两首都配上 → 判 auto"
    );
    assert_eq!(item.changed, 1, "只有第 1 首两边选法不同");
    assert_eq!(
        item.legacy_ambiguous, 1,
        "逐曲独立遇到同分候选 → 分差 0 → 判歧义"
    );
    assert_eq!(item.legacy_errors, 0, "歧义要交人工，不算引擎的错误");
    assert_eq!(item.v2_errors, 0, "专辑级对齐选到了期望 release");
    assert_eq!(
        item.changed_confident, 0,
        "现行引擎这一首是歧义，不是「自信地选了别的」"
    );

    assert_eq!(item.samples.len(), 1, "样例只留改动的那一首");
    assert_eq!(item.samples[0].track_index, 0);
    assert_eq!(
        item.samples[0].legacy_release_id.as_deref(),
        Some("r-partial"),
        "逐曲独立取的是候选池里先出现的那条"
    );
    assert_eq!(
        item.samples[0].v2_release_id.as_deref(),
        Some("r-full"),
        "专辑级对齐整张专辑只用一个 release"
    );
}

/// 手算：夹具给了期望 release，但候选完全对不上 → 两个引擎都没给出选择。
///
/// 期望值存在却没选到 = 这一首没有结果 = 错误（missed）；
/// 两边都没选 → 不算「改动」。
#[test]
fn shadow_counts_missing_pick_as_error() {
    let unrelated = FixtureCandidate {
        release_id: "r-unrelated".to_string(),
        source_id: None,
        external_id: None,
        title: Some("完全无关的专辑".to_string()),
        artist: Some("别人".to_string()),
        year: Some(1999),
        track_count: None,
        source_trust: 0.5,
        tracks: Vec::new(),
    };
    let a = album(
        "shadow-missed",
        vec![track("晴天", 269, 1)],
        vec![unrelated],
        Some("r-expected"),
    );

    let rep = shadow::compare_default(&[a]);
    let item = &rep.items[0];
    assert_eq!(item.legacy_errors, 1, "没给出选择 = 这一首没有结果");
    assert_eq!(item.v2_errors, 1);
    assert_eq!(item.changed, 0, "两边都没选，不算改动");
    assert_eq!(item.samples.len(), 0, "没有改动就没有样例");
}

/// 手算：这张专辑**本来就不该有匹配**（夹具没有期望 release），
/// 但候选里有一条同名同长的曲目 → 逐曲独立会自信地采纳它（错），
/// 专辑级对齐看到「整张专辑只有一首对得上」→ 判 none，不采纳（对）。
///
/// 这是现行口径最危险的一种错：静默把别人的歌认成自己的。
#[test]
fn shadow_counts_unwanted_pick_as_error() {
    let bootleg = FixtureCandidate {
        release_id: "r-bootleg".to_string(),
        source_id: None,
        external_id: None,
        title: Some("叶惠美 (Live)".to_string()),
        artist: Some("周杰伦".to_string()),
        year: Some(2003),
        track_count: Some(1),
        source_trust: 0.9,
        tracks: vec![track("晴天", 269, 1)],
    };
    let a = album(
        "shadow-unwanted",
        vec![track("晴天", 269, 1), track("夜曲", 300, 2)],
        vec![bootleg],
        None,
    );

    let rep = shadow::compare_default(&[a]);
    let item = &rep.items[0];
    assert_eq!(
        item.v2_decision, "none",
        "整张专辑只对上一首 → 专辑级判 none"
    );
    assert_eq!(item.legacy_errors, 1, "逐曲独立自信地采纳了同名曲目 = 错");
    assert_eq!(item.v2_errors, 0, "专辑级对齐没选 → 没有错");
    assert_eq!(item.changed, 1, "第 1 首两边选法不同");
    assert_eq!(
        item.changed_confident, 1,
        "现行引擎这一首是自信采纳 → 属于真正的语义改动"
    );
    assert_eq!(
        item.samples[0].legacy_release_id.as_deref(),
        Some("r-bootleg")
    );
    assert_eq!(item.samples[0].v2_release_id, None);
}

/// #995（#594 第 5 项）：`changed_confident` 必须要求现行引擎**真的选了某条**。
///
/// 构造：本地三首，候选 release 有三首配得上（专辑级判 auto），但第 3 首
/// 单曲分数落在 `MIN_TRACK_PAIR`(0.5) 与 `MIN_SCORE`(0.6) 之间 —— 专辑级
/// `min_pair` 这一票放行（≥0.5），逐曲独立却低于 `MIN_SCORE`（0.6）不采纳。
/// 于是第 3 首两边选法不同（改变条数 = 1），但旧引擎是「漏选」不是「自信选了别的」，
/// 不该计入自信改动。旧实现（只判 `!ambiguous && decision != review`）会把它算成 1。
#[test]
fn shadow_confident_change_requires_legacy_pick() {
    // 第 3 首本地「晴天」对候选「夜曲 / no=99」单曲分 ≈ 0.58（< MIN_SCORE 0.6，
    // ≥ MIN_TRACK_PAIR 0.5）—— 专辑级放行、逐曲独立不采纳。
    let a = album(
        "shadow-confident-requires-pick",
        vec![
            track("以父之名", 342, 1),
            track("夜曲", 300, 2),
            track("晴天", 269, 3),
        ],
        vec![candidate(
            "r-full",
            vec![
                track("以父之名", 342, 1),
                track("夜曲", 300, 2),
                track("夜曲", 269, 99),
            ],
        )],
        Some("r-full"),
    );

    let rep = shadow::compare_default(std::slice::from_ref(&a));
    let item = &rep.items[0];
    assert_eq!(item.v2_decision, "auto", "整张专辑三首配得上 → 判 auto");
    assert_eq!(item.changed, 1, "第 3 首两边选法不同");
    assert_eq!(
        item.changed_confident, 0,
        "旧引擎第 3 首是漏选（release_id 为空），不是自信地选了别的 → 不计自信改动"
    );
}

/// #995（#594 第 6 项）：判 review 时取最高分候选，与 `decide` 内部**同一套排序**
/// （分数降序、同分按输入序稳定取第一个）——不能像 `max_by` 那样同分取最后一个。
///
/// 构造：两个候选完全同分（同曲目表）→ `decide` 判 review（分差 0 < margin）。
/// 稳定排序第一名 = 输入序第一个候选；`max_by` 却取最后一个。逐曲独立在
/// 同分候选上也判歧义（取第一个），于是新实现两边一致 → 改变条数 0；
/// 旧实现（`max_by`）专辑级取最后一个 → 与逐曲独立不一致 → 改变条数 > 0。
#[test]
fn shadow_review_picks_first_on_full_tie() {
    // 两个候选完全同分（同一首曲目）。
    let same = vec![track("晴天", 269, 1)];
    let a = album(
        "shadow-review-tie-first",
        vec![track("晴天", 269, 1)],
        vec![
            candidate("r-tie-first", same.clone()),
            candidate("r-tie-second", same),
        ],
        Some("r-tie-first"),
    );

    let rep = shadow::compare_default(std::slice::from_ref(&a));
    let item = &rep.items[0];
    assert_eq!(item.v2_decision, "review", "完全同分 → 判 review");
    assert_eq!(
        item.changed, 0,
        "review 分支取输入序第一个（与 decide 稳定排序一致），逐曲独立也取第一个 → 两边一致"
    );
    assert_eq!(
        item.changed_confident, 0,
        "判 review 的专辑逐曲都不算自信改动"
    );
}

/// 报告是确定性的：输入顺序换了，输出必须逐字节相同（与 replay 同一条纪律）。
#[test]
fn shadow_report_is_independent_of_input_order() {
    let a = album(
        "shadow-a",
        vec![track("晴天", 269, 1)],
        vec![candidate("r-a", vec![track("晴天", 269, 1)])],
        Some("r-a"),
    );
    let b = album(
        "shadow-b",
        vec![track("夜曲", 300, 2)],
        vec![candidate("r-b", vec![track("夜曲", 300, 2)])],
        Some("r-b"),
    );

    let forward = shadow::compare_default(&[a.clone(), b.clone()]);
    let backward = shadow::compare_default(&[b, a]);
    assert_eq!(
        serde_json::to_string(&forward).expect("应能序列化"),
        serde_json::to_string(&backward).expect("应能序列化"),
        "输入顺序不该影响报告"
    );
    assert_eq!(forward.items[0].id, "shadow-a", "条目按 id 升序");
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mt-eval")
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1")
}

/// 端到端：`mt-eval shadow` 跑真实夹具，报告要有改变条数、现行错误数、样例三件事，
/// 且连续两次输出逐字节一致。
#[test]
fn shadow_cli_writes_deterministic_report() {
    let tmp = std::env::temp_dir();
    let first = tmp.join(format!("mt-eval-shadow-{}-a.json", std::process::id()));
    let second = tmp.join(format!("mt-eval-shadow-{}-b.json", std::process::id()));

    for out in [&first, &second] {
        let status = std::process::Command::new(bin())
            .arg("shadow")
            .arg("--dir")
            .arg(fixture_dir())
            .arg("--json")
            .arg(out)
            .stdout(std::process::Stdio::piped())
            .status()
            .expect("应能启动 mt-eval shadow");
        assert!(status.success(), "shadow 子命令应成功退出");
    }

    let a = std::fs::read(&first).expect("第一次报告应存在");
    let b = std::fs::read(&second).expect("第二次报告应存在");
    assert_eq!(a, b, "同输入连续两次的影子报告必须逐字节一致");

    let v: serde_json::Value = serde_json::from_slice(&a).expect("报告应是合法 JSON");
    assert_eq!(v["schema"], "mt-eval/shadow/v1");
    assert!(
        v["albums"].as_u64().expect("应有 albums") > 0,
        "真实夹具应非空"
    );
    assert!(!v["items"].as_array().expect("items 应是数组").is_empty());
    // 三件事都要在报告里：改变条数 / 现行错误数 / 样例
    assert!(v.get("changed").is_some(), "报告要有改变条数");
    assert!(v.get("legacy_errors").is_some(), "报告要有现行错误数");
    assert!(
        v["items"]
            .as_array()
            .expect("items 应是数组")
            .iter()
            .any(|i| i.get("samples").is_some()),
        "每条都应带样例字段"
    );

    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
}
