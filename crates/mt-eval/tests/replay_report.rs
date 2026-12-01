//! 端到端：`mt-eval replay-gate` 的人读报告与字段级 F1（#8 切片B）。
//!
//! 钉住三件事实：
//! 1. 门禁失败时**仍然**写出人读报告，且报告能定位失败样例（id / 失败字段 / 期望 vs 实际 / 判据）；
//! 2. 字段级 F1 在机器可读 JSON 与人读报告里都有，且数字来自真实计算（这里用手算夹具）；
//! 3. 新增 `replay-gate` 不改变既有 `replay` 命令的退出码语义（`replay` 仍恒 exit 0）、
//!    人读报告默认落 `artifacts/`（相对当前目录，不写死主机绝对路径）。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mt_eval::replay::REQUIRED_HARD_CASES;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mt-eval")
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1")
}

/// 建一个干净的临时目录（同名旧目录先删）。
fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mt-eval-report-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("应能建临时目录");
    p
}

fn train_id(prefix: &str) -> String {
    (0..)
        .map(|i| format!("{prefix}-{i}"))
        .find(|id| !mt_eval::golden::is_holdout_id(id))
        .expect("总能找到落进 train 的 id")
}

/// 一条「会通过」的候选夹具：本地标签与唯一候选逐字段一致 → auto 命中。
fn auto_line(id: &str, hard_case: &str) -> String {
    format!(
        r#"{{"id":"{id}","hard_case":"{hard_case}","artist":"Artist","album":"Album","year":2000,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],"candidates":[{{"release_id":"r-{id}","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}}],"expected":{{"decision":"auto","release_id":"r-{id}"}}}}"#
    )
}

/// 一条「会失败」的候选夹具：expected 指向差异版 r-truth，引擎会 auto 到 r-pick。
/// 与 `replay.rs::tests::field_probe` 同一形态，字段差异可手算。
fn failing_line(id: &str) -> String {
    format!(
        r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],"candidates":[{{"release_id":"r-pick","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}},{{"release_id":"r-truth","title":"Album (Deluxe)","artist":"Artist","year":2001,"track_count":2,"source_trust":0.9,"tracks":[{{"title":"One (Live)","duration_sec":100,"track_no":1}},{{"title":"Two (Live)","duration_sec":120,"track_no":2}}]}}],"expected":{{"decision":"auto","release_id":"r-truth"}}}}"#
    )
}

/// 一条 `#366` 场景夹具：候选 `release_id` 带**尾随空格**，expected 不带。
///
/// 夹具本身合法（`validate_album` 按 trim 后的集合比对），但 auto 之后报告里的
/// `got_release_id` 会带上那份空白 —— M-362-1 的「带空白条目静默掉出字段分母」场景。
fn whitespace_line(id: &str, hard_case: &str) -> String {
    let line = auto_line(id, hard_case);
    let needle = format!(r#""release_id":"r-{id}""#);
    let spaced = format!(r#""release_id":"r-{id} ""#);
    let replaced = line.replacen(&needle, &spaced, 1);
    assert_ne!(replaced, line, "必须真的改到候选的 release_id");
    replaced
}

/// 一条 **pred 侧**空白夹具（#387 / R396-L2）：`expected` 指向**干净**候选
/// `r-truth-{id}`，而引擎自动采纳的是**带尾随空格**的另一个候选 `r-pick-{id} `。
///
/// 与 [`whitespace_line`] 的关键差别：那里 `expected` 与命中候选是**同一个**
/// （候选 `release_id` 带空格），`truth_trimmed` 也为真 ⇒ 把 `trimmed_to_align`
/// 砍成只剩 `truth_trimmed` 时它照样计 1，对 pred 分支**没有鉴别力**（R380-01 根因）。
/// 只有「truth 侧干净、pred 侧带空白」这一形态才钉得住 `|| pred_trimmed`。
fn pred_only_whitespace_line(id: &str) -> String {
    format!(
        r#"{{"id":"{id}","hard_case":"script_variant","artist":"Artist","album":"Album","year":2000,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}],"candidates":[{{"release_id":"r-pick-{id} ","title":"Album","artist":"Artist","year":2000,"track_count":2,"source_trust":0.9,"tracks":[{{"title":"One","duration_sec":100,"track_no":1}},{{"title":"Two","duration_sec":120,"track_no":2}}]}},{{"release_id":"r-truth-{id}","title":"Album (Deluxe)","artist":"Artist","year":2001,"track_count":2,"source_trust":0.9,"tracks":[{{"title":"One (Live)","duration_sec":100,"track_no":1}},{{"title":"Two (Live)","duration_sec":120,"track_no":2}}]}}],"expected":{{"decision":"auto","release_id":"r-truth-{id}"}}}}"#
    )
}

/// 10 张夹具：8 类硬例各一条（全过）+ 2 条 `release_id` 带尾随空格的条目（#366 / #387）：
/// truth 侧带空白 1 条、**只有 pred 侧**带空白 1 条。
///
/// 两条都要有，否则把 `trimmed_to_align` 砍成 `truth_trimmed` 时本 helper 端到端仍全绿
/// （R396-L2：in-module 探针有覆盖，但端到端只有 truth 侧，pred 分支没人守）。
fn write_whitespace_fixture_set(dir: &Path) -> (String, String) {
    std::fs::create_dir_all(dir).expect("应能建夹具目录");
    let victim = train_id("cand-cli-whitespace");
    let pred_victim = train_id("cand-cli-pred-whitespace");
    for hard_case in REQUIRED_HARD_CASES {
        let id = train_id(&format!("cand-{hard_case}-ws"));
        let body = if hard_case == "script_variant" {
            format!(
                "{}\n{}\n{}\n",
                auto_line(&id, hard_case),
                whitespace_line(&victim, hard_case),
                pred_only_whitespace_line(&pred_victim),
            )
        } else {
            format!("{}\n", auto_line(&id, hard_case))
        };
        std::fs::write(dir.join(format!("{hard_case}.jsonl")), body).expect("应能写夹具");
    }
    (victim, pred_victim)
}

/// 9 张夹具：8 类硬例各一条（全过）+ 1 条 train 失败（script_variant）。
fn write_failing_fixture_set(dir: &Path) -> String {
    std::fs::create_dir_all(dir).expect("应能建夹具目录");
    for hard_case in REQUIRED_HARD_CASES {
        let id = train_id(&format!("cand-{hard_case}-cli"));
        std::fs::write(
            dir.join(format!("{hard_case}.jsonl")),
            format!("{}\n", auto_line(&id, hard_case)),
        )
        .expect("应能写夹具");
    }
    let failing_id = train_id("cand-cli-failing");
    std::fs::write(
        dir.join("script_variant.jsonl"),
        format!(
            "{}\n{}\n",
            auto_line(&train_id("cand-script_variant-cli"), "script_variant"),
            failing_line(&failing_id)
        ),
    )
    .expect("应能写失败夹具");
    failing_id
}

fn run_gate(dir: &Path, json: &Path, report: &Path) -> Output {
    Command::new(bin())
        .arg("replay-gate")
        .arg("--dir")
        .arg(dir)
        .arg("--json")
        .arg(json)
        .arg("--report")
        .arg(report)
        .output()
        .expect("应能启动 mt-eval replay-gate")
}

#[test]
fn replay_gate_failure_writes_human_report_that_locates_samples() {
    let dir = tmp_dir("gate-fail");
    let failing_id = write_failing_fixture_set(&dir);
    let json = dir.join("out/replay.json");
    let report = dir.join("out/replay.md");

    let out = run_gate(&dir, &json, &report);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "train 有失败样例时门禁必须非 0 退出：stdout={stdout} stderr={stderr}"
    );
    assert!(
        stderr.contains("train 失败") && stderr.contains(&failing_id),
        "门禁失败信息必须点名失败样例：stderr={stderr}"
    );

    // 人读报告：总计/通过/失败 + 失败样例的 id/字段/期望值 vs 实际值/判据。
    let md = std::fs::read_to_string(&report).expect("门禁失败时人读报告仍必须生成");
    let must_have = [
        "门禁判定：**失败**".to_string(),
        "总计：9 条（train 9 / holdout 0）· 通过 8 · 失败 1".to_string(),
        "## 失败样例（1）".to_string(),
        failing_id.clone(),
        "`release_id`".to_string(),
        "期望 `r-truth`".to_string(),
        "实际 `r-pick`".to_string(),
        "`album`".to_string(),
        "Album (Deluxe)".to_string(),
        "`title`".to_string(),
        "One (Live)".to_string(),
        "One / Two".to_string(),
        "auto ≥ 0.80".to_string(),
        "review ≥ 0.50".to_string(),
        "margin ≥ 0.05".to_string(),
        "Wilson 95% 下界".to_string(),
        "字段级 F1".to_string(),
        "| title |".to_string(),
    ];
    for needle in &must_have {
        assert!(
            md.contains(needle.as_str()),
            "人读报告缺 «{needle}»：\n{md}"
        );
    }

    // 机器可读报告：字段级 F1 与失败样例的字段差异都必须可机读。
    let raw = std::fs::read_to_string(&json).expect("JSON 报告必须生成");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("报告应是合法 JSON");
    assert_eq!(v["total"].as_u64(), Some(9));
    // 9 条全是 auto（8 条命中 + 1 条选错 release）→ 全部进字段级分母。
    assert_eq!(
        v["train_stats"]["field_f1"]["judged_items"].as_u64(),
        Some(9)
    );
    // album：8 条命中各贡献 1 TP；失败那条贡献 1 FP + 1 FN（Album (Deluxe) vs Album）。
    assert_eq!(
        v["train_stats"]["field_f1"]["fields"]["album"]["tp"].as_u64(),
        Some(8)
    );
    assert_eq!(
        v["train_stats"]["field_f1"]["fields"]["album"]["fp"].as_u64(),
        Some(1)
    );
    assert_eq!(
        v["train_stats"]["field_f1"]["fields"]["album"]["fn"].as_u64(),
        Some(1)
    );
    assert_eq!(
        v["train_stats"]["field_f1"]["fields"]["title"]["fn"].as_u64(),
        Some(2)
    );
    assert_eq!(
        v["train_stats"]["field_f1"]["fields"]["track_no"]["f1"].as_f64(),
        Some(1.0)
    );
    let id_json = serde_json::json!(failing_id);
    let failed = v["items"]
        .as_array()
        .expect("items 应是数组")
        .iter()
        .find(|item| item["id"] == id_json)
        .expect("失败样例必须能在 items 里定位");
    assert_eq!(failed["pass"], false);
    let diffs = failed["field_diffs"]
        .as_array()
        .expect("失败样例必须带 field_diffs");
    let title_diff = diffs
        .iter()
        .find(|d| d["field"] == "title")
        .expect("title 差异必须可机读");
    assert_eq!(
        title_diff["expected"],
        serde_json::json!(["One (Live)", "Two (Live)"])
    );
    assert_eq!(title_diff["got"], serde_json::json!(["One", "Two"]));

    let _ = std::fs::remove_dir_all(&dir);
}

/// `#366` / M-362-1：夹具 `release_id` 带尾随空格时，该条目**必须**仍进字段级分母，
/// 且人读报告里要能看出「有 N 条靠 trim 才对齐」「有 N 条因 id 对不上被跳过」。
///
/// 两条带空白的条目（truth 侧 / **只有 pred 侧**，见 [`write_whitespace_fixture_set`]）
/// 都要进分母并计入 `id_trimmed_items`。
#[test]
fn whitespace_release_id_stays_in_field_f1_denominator_and_is_visible() {
    let dir = tmp_dir("ws-release-id");
    let (victim, pred_victim) = write_whitespace_fixture_set(&dir);
    let json = dir.join("out/replay.json");
    let report = dir.join("out/replay.md");

    let out = run_gate(&dir, &json, &report);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // #366 只修字段级口径，不动决策口径：release_id 字面不同仍算决策失败（失败方向保守）。
    assert!(
        !out.status.success(),
        "release_id 字面不同仍应让门禁失败（不夹带决策语义变更）：stdout={} stderr={stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    for id in [&victim, &pred_victim] {
        assert!(
            stderr.contains(id),
            "门禁失败信息必须点名该条（{id}）：stderr={stderr}"
        );
    }

    // 机器可读：10 条 auto 全部进分母（8 条命中 + 2 条带空白），没有一条静默消失。
    let raw = std::fs::read_to_string(&json).expect("JSON 报告必须生成");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("报告应是合法 JSON");
    let f1 = &v["train_stats"]["field_f1"];
    assert_eq!(
        f1["judged_items"].as_u64(),
        Some(10),
        "带空白的条目必须仍进分母：{raw}"
    );
    assert_eq!(f1["unjudged_items"].as_u64(), Some(0), "{raw}");
    assert_eq!(f1["id_unaligned_items"].as_u64(), Some(0), "{raw}");
    assert_eq!(
        f1["id_trimmed_items"].as_u64(),
        Some(2),
        "报告必须记录「靠 trim 才对齐」的条目数（truth 侧 1 条 + pred 侧 1 条）：{raw}"
    );
    let auto = v["train_stats"]["auto"].as_u64().expect("auto 计数");
    let accounted = f1["judged_items"].as_u64().expect("judged")
        + f1["unjudged_items"].as_u64().expect("unjudged")
        + f1["id_unaligned_items"].as_u64().expect("unaligned");
    assert_eq!(
        accounted, auto,
        "judged + unjudged + 跳过必须等于自动采纳条数，否则有条目静默掉出分母"
    );

    // 人读报告：「分母少算」的两种解释都要可观测；「因 id 无法对齐」在正常加载路径
    // 恒 0（#376 / R370-01）⇒ 不得输出恒 0 的告警行。
    let md = std::fs::read_to_string(&report).expect("人读报告必须生成");
    let must_have = [
        "参与统计 10 条".to_string(),
        "- id 带首尾空白、trim 后才对齐并计入分母 2 条".to_string(),
    ];
    for needle in &must_have {
        assert!(
            md.contains(needle.as_str()),
            "人读报告缺 «{needle}»（#366 要求可观测）：\n{md}"
        );
    }
    assert!(
        !md.lines()
            .any(|l| l.trim_start().starts_with("- 因 id 无法对齐而跳过")),
        "正常加载路径下 id 必然对齐（validate_album 保证 expected 必是某候选 trim 后的值），\
         计数恒 0 ⇒ 不得输出恒 0 的告警行（#376 / R370-01）；按行级前缀断言，\
         正文里提到这几个字不算违规（#387 / R380-03），缩进也不能把告警行藏过去\
         （#396 / R396-L1：先 trim_start 再比前缀）：\n{md}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn human_report_is_byte_identical_across_runs() {
    let dir = tmp_dir("gate-determinism");
    let _ = write_failing_fixture_set(&dir);
    let first_md = dir.join("a.md");
    let second_md = dir.join("b.md");
    let _ = run_gate(&dir, &dir.join("a.json"), &first_md);
    let _ = run_gate(&dir, &dir.join("b.json"), &second_md);
    let a = std::fs::read(&first_md).expect("第一次人读报告应存在");
    let b = std::fs::read(&second_md).expect("第二次人读报告应存在");
    assert_eq!(a, b, "同输入连续两次人读报告必须逐字节一致");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn human_report_defaults_under_artifacts() {
    // 默认路径必须相对当前目录落在 artifacts/ 下（不写死主机绝对路径）。
    let cwd = tmp_dir("gate-default-path");
    let out = Command::new(bin())
        .arg("replay-gate")
        .arg("--dir")
        .arg(fixture_dir())
        .current_dir(&cwd)
        .output()
        .expect("应能启动 mt-eval replay-gate");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "出厂夹具应通过门禁：stdout={stdout} stderr={stderr}"
    );
    let report = cwd.join("artifacts/mt-eval/replay-gate.md");
    let json = cwd.join("target/eval/replay-gate.json");
    assert!(report.is_file(), "默认人读报告应落在 {report:?}");
    assert!(json.is_file(), "默认 JSON 报告应落在 {json:?}");
    let md = std::fs::read_to_string(&report).expect("默认人读报告应可读");
    assert!(md.contains("门禁判定：**通过**"), "{md}");
    assert!(md.contains("## 失败样例（0）"), "{md}");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn plain_replay_exit_code_semantics_unchanged() {
    // 既有 `replay` 只写报告、恒 exit 0；门禁语义只在新增的 `replay-gate` 上。
    let dir = tmp_dir("plain-replay");
    let _ = write_failing_fixture_set(&dir);
    let out = Command::new(bin())
        .arg("replay")
        .arg("--dir")
        .arg(&dir)
        .arg("--json")
        .arg(dir.join("replay.json"))
        .output()
        .expect("应能启动 mt-eval replay");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "既有 replay 命令必须保持 exit 0（不得因为新增门禁改变退出码语义）：stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
