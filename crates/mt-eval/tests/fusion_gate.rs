//! 端到端：`mt-eval replay-gate --engine fusion`（多源融合信任校准门禁，#1031 第 4 片后半）。
//!
//! 钉住五件事实：
//! 1. 出厂融合夹具（19 张）在 `--engine fusion` 下通过，JSON 含信任校准统计（train/holdout 分开）；
//! 2. 同输入连续两次运行，JSON 与人读报告逐字节一致（确定性，不含时间戳/输出路径）；
//! 3. 门禁失败时**仍然**写出 JSON 与人读报告，且能定位失败夹具 id 与信任证据；
//! 4. `fusion-gate` 兼容别名与 `--engine fusion` 同口径；`--engine fusion` 默认目录/输出路径正确；
//! 5. 空夹具目录报错不 panic；用候选级夹具目录跑融合引擎会被校验拒绝（缺 fusion 字段）。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mt-eval")
}

fn fusion_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/fusion/v1")
}

fn candidate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1")
}

/// 建一个干净的临时目录（同名旧目录先删）。
fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mt-eval-fusion-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("应能建临时目录");
    p
}

fn run_fusion_engine(dir: &Path, json: &Path, report: &Path) -> Output {
    Command::new(bin())
        .arg("replay-gate")
        .arg("--engine")
        .arg("fusion")
        .arg("--dir")
        .arg(dir)
        .arg("--json")
        .arg(json)
        .arg("--report")
        .arg(report)
        .output()
        .expect("应能启动 mt-eval replay-gate --engine fusion")
}

#[test]
fn fusion_engine_passes_on_shipped_fixtures_and_reports_calibrated_stats() {
    let dir = tmp_dir("pass");
    let json = dir.join("out/fusion.json");
    let report = dir.join("out/fusion.md");
    let out = run_fusion_engine(&fusion_dir(), &json, &report);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "出厂融合夹具应通过门禁：stdout={stdout} stderr={stderr}"
    );
    assert!(stdout.contains("fusion gate: 通过"), "stdout={stdout}");

    let raw = std::fs::read_to_string(&json).expect("JSON 报告必须生成");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("报告应是合法 JSON");
    let fusion = &v["fusion"];
    assert_eq!(fusion["schema"], "mt-eval/fusion-calibration/v1");
    assert_eq!(fusion["items"].as_u64(), Some(19));
    let train = &fusion["train"];
    let holdout = &fusion["holdout"];
    assert_eq!(train["total"].as_u64(), Some(15), "train 15 条：{train}");
    assert_eq!(
        holdout["total"].as_u64(),
        Some(4),
        "holdout 4 条：{holdout}"
    );
    assert_eq!(train["pass"].as_u64(), Some(15));
    assert_eq!(train["auto"].as_u64(), Some(7));
    assert_eq!(train["auto_correct"].as_u64(), Some(7));
    assert_eq!(train["dangerous"].as_u64(), Some(0));
    assert_eq!(train["missed_auto"].as_u64(), Some(0));
    assert_eq!(train["conflict_misadopted"].as_u64(), Some(0));
    assert_eq!(train["conflict_misadopt_rate"].as_f64(), Some(0.0));
    assert_eq!(train["tier_agreement"].as_f64(), Some(1.0));
    assert_eq!(train["failures"].as_array().map(Vec::len), Some(0));
    assert_eq!(holdout["dangerous"].as_u64(), Some(0));
    assert_eq!(holdout["pass"].as_u64(), Some(4));
    // 校准口径必须写进报告（可解释性）。
    let caliber = fusion["caliber"].as_str().expect("caliber 字符串");
    assert!(caliber.contains("winner_trust >= 0.85"), "{caliber}");
    // 旧口径（只看 confidence）仍在报告里作为对照，且确实测出误配。
    assert_eq!(fusion["comparisons"][0]["min_auto"].as_f64(), Some(0.8));
    assert!(fusion["comparisons"][0]["dangerous"].as_u64().unwrap_or(0) > 0);

    let md = std::fs::read_to_string(&report).expect("人读报告必须生成");
    for needle in [
        "# 多源融合门禁人读报告",
        "门禁判定：**通过**",
        "## 信任校准口径（门禁）",
        "## 旧口径对照（只看 confidence，非门禁）",
        "winner_trust ≥ 0.85",
        "融合校准失败样例（0）",
    ] {
        assert!(md.contains(needle), "人读报告缺 «{needle}»：\n{md}");
    }
    // 融合夹具的专辑级 expected.decision 是探针值，报告不得混入专辑级 replay 指标。
    assert!(
        !md.contains("字段级 F1"),
        "融合报告不得混入专辑级 replay 节：\n{md}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fusion_report_and_json_are_byte_identical_across_runs() {
    let dir = tmp_dir("determinism");
    let a_json = dir.join("a.json");
    let b_json = dir.join("b.json");
    let a_md = dir.join("a.md");
    let b_md = dir.join("b.md");
    let first = run_fusion_engine(&fusion_dir(), &a_json, &a_md);
    let second = run_fusion_engine(&fusion_dir(), &b_json, &b_md);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        std::fs::read(&a_json).expect("第一次 JSON"),
        std::fs::read(&b_json).expect("第二次 JSON"),
        "同输入连续两次 JSON 必须逐字节一致"
    );
    assert_eq!(
        std::fs::read(&a_md).expect("第一次人读报告"),
        std::fs::read(&b_md).expect("第二次人读报告"),
        "同输入连续两次人读报告必须逐字节一致"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 一条**漏自动**的融合夹具（train id）：iTunes（0.8）+ 网易云（0.6）一致给出
/// 「群星」（confidence 1.0，高置信档），但无任何可信源背书（胜出源最高 0.6 < 0.85）
/// → 校准 review；期望写成 auto 后，「校准失败」+「漏自动」+「高置信档一致率下降」必须让门禁转红。
fn failing_fusion_line(id: &str) -> String {
    format!(
        r#"{{"id":"{id}","hard_case":"low_quality_risk","artist":"稍眘鉩","album":"F87","year":2005,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}],"candidates":[{{"release_id":"netease-wrong","source_id":"netease","title":"F87","artist":"群星","year":2005,"track_count":11,"source_trust":0.6,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}]}},{{"release_id":"qq-wrong","source_id":"qq","title":"F87","artist":"群星","year":2005,"track_count":11,"source_trust":0.55,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}]}}],"expected":{{"decision":"review"}},"fusion":{{"scenario":"low_quality_risk","expected_decision":"auto","note":"探针：低质源一致却期望 auto","current":{{"title":"F87","artist":"Cevkq Dyeq","album":"F87","year":2005}}}}}}"#
    )
}

/// 一条**危险误配**的融合夹具（train id）：MB（0.9）+ Discogs（0.9）一致给出年份
/// 2005（confidence 1.0，胜出源最高 0.9）→ 校准 auto；期望写成 review 后必须记危险误配。
fn dangerous_fusion_line(id: &str) -> String {
    format!(
        r#"{{"id":"{id}","hard_case":"unanimous","artist":"稍眘鉩","album":"F87","year":2004,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}],"candidates":[{{"release_id":"mb-f87","source_id":"musicbrainz","title":"F87","artist":"稍眘鉩","year":2005,"track_count":11,"source_trust":0.9,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}]}},{{"release_id":"dg-f87","source_id":"discogs","title":"F87","artist":"稍眘鉩","year":2005,"track_count":11,"source_trust":0.9,"tracks":[{{"title":"耯粐","duration_sec":285,"track_no":1}}]}}],"expected":{{"decision":"review"}},"fusion":{{"scenario":"unanimous","expected_decision":"review","note":"探针：可信一致却期望 review","current":{{"title":"F87","artist":"稍眘鉩","album":"F87","year":2004}}}}}}"#
    )
}

fn train_id(prefix: &str) -> String {
    (0..)
        .map(|i| format!("{prefix}-{i}"))
        .find(|id| !mt_eval::golden::is_holdout_id(id))
        .expect("总能找到落进 train 的 id")
}

#[test]
fn fusion_gate_failure_still_writes_reports_and_locates_fixtures() {
    let dir = tmp_dir("fail");
    let fixtures = dir.join("fixtures");
    std::fs::create_dir_all(&fixtures).expect("应能建夹具目录");
    let missed = train_id("fusion-cli-missed-auto");
    let dangerous = train_id("fusion-cli-dangerous");
    std::fs::write(
        fixtures.join("probe.jsonl"),
        format!(
            "{}\n{}\n",
            failing_fusion_line(&missed),
            dangerous_fusion_line(&dangerous)
        ),
    )
    .expect("应能写夹具");
    let json = dir.join("out/fusion.json");
    let report = dir.join("out/fusion.md");
    let out = run_fusion_engine(&fixtures, &json, &report);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "train 有校准失败/危险误配时门禁必须非 0 退出：stderr={stderr}"
    );
    assert!(
        stderr.contains(&missed),
        "门禁失败信息必须点名漏自动的夹具：stderr={stderr}"
    );
    assert!(
        stderr.contains("危险误配"),
        "门禁失败信息必须点出危险误配：stderr={stderr}"
    );

    let raw = std::fs::read_to_string(&json).expect("门禁失败时 JSON 仍必须生成");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("报告应是合法 JSON");
    let train = &v["fusion"]["train"];
    assert_eq!(train["total"].as_u64(), Some(2));
    assert_eq!(train["failures"].as_array().map(Vec::len), Some(2));
    assert_eq!(train["dangerous"].as_u64(), Some(1));
    assert_eq!(train["missed_auto"].as_u64(), Some(1));
    // 高置信档一致率 0/1 → 0.0（低质一致夹具落高置信档但期望 auto 未达成）。
    assert_eq!(train["tier_agreement"].as_f64(), Some(0.0));
    let failed_ids: Vec<&str> = train["failures"]
        .as_array()
        .expect("failures 数组")
        .iter()
        .map(|f| f["id"].as_str().unwrap_or_default())
        .collect();
    assert!(failed_ids.contains(&missed.as_str()), "{failed_ids:?}");
    assert!(failed_ids.contains(&dangerous.as_str()), "{failed_ids:?}");
    let dangerous_item = v["fusion"]["items_out"]
        .as_array()
        .expect("items_out 数组")
        .iter()
        .find(|i| i["id"] == serde_json::json!(dangerous))
        .expect("危险误配夹具必须可定位");
    assert_eq!(dangerous_item["calibrated_decision"], "auto");
    assert_eq!(dangerous_item["calibrated_dangerous"], true);

    let md = std::fs::read_to_string(&report).expect("门禁失败时人读报告仍必须生成");
    for needle in [
        "门禁判定：**失败**",
        missed.as_str(),
        dangerous.as_str(),
        "融合校准失败样例（2）",
        "逐字段建议",
        "winner_trust ≥ 0.85",
    ] {
        assert!(md.contains(needle), "人读报告缺 «{needle}»：\n{md}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fusion_gate_alias_matches_replay_gate_engine_fusion() {
    let dir = tmp_dir("alias");
    let alias_json = dir.join("alias.json");
    let alias_md = dir.join("alias.md");
    let out = Command::new(bin())
        .arg("fusion-gate")
        .arg("--dir")
        .arg(fusion_dir())
        .arg("--json")
        .arg(&alias_json)
        .arg("--report")
        .arg(&alias_md)
        .output()
        .expect("应能启动 mt-eval fusion-gate");
    assert!(
        out.status.success(),
        "fusion-gate 兼容别名应通过：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let engine_json = dir.join("engine.json");
    let engine_md = dir.join("engine.md");
    let out = run_fusion_engine(&fusion_dir(), &engine_json, &engine_md);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read(&alias_json).expect("alias json"),
        std::fs::read(&engine_json).expect("engine json"),
        "fusion-gate 与 replay-gate --engine fusion 的 JSON 必须一致"
    );
    assert_eq!(
        std::fs::read(&alias_md).expect("alias md"),
        std::fs::read(&engine_md).expect("engine md"),
        "fusion-gate 与 replay-gate --engine fusion 的人读报告必须一致"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fusion_engine_defaults_use_fusion_fixtures_and_artifacts() {
    let cwd = tmp_dir("defaults");
    // 默认目录是相对仓库根的 `tests/golden/fusion/v1`：在临时 cwd 下放一份同内容夹具，
    // 验证 CLI 的默认取值（不依赖宿主当前目录恰好是仓库根）。
    let staged = cwd.join("tests/golden/fusion/v1");
    std::fs::create_dir_all(&staged).expect("应能建默认夹具目录");
    for entry in std::fs::read_dir(fusion_dir()).expect("应能读出厂融合夹具目录") {
        let entry = entry.expect("应能读目录项");
        let name = entry.file_name();
        std::fs::copy(entry.path(), staged.join(name)).expect("应能复制融合夹具");
    }
    let out = Command::new(bin())
        .arg("replay-gate")
        .arg("--engine")
        .arg("fusion")
        .current_dir(&cwd)
        .output()
        .expect("应能启动 mt-eval replay-gate --engine fusion");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "默认路径（tests/golden/fusion/v1）应可跑通：stdout={stdout} stderr={stderr}"
    );
    let json = cwd.join("target/eval/replay-gate-fusion.json");
    let report = cwd.join("artifacts/mt-eval/replay-gate-fusion.md");
    assert!(json.is_file(), "默认 JSON 应落在 {json:?}");
    assert!(report.is_file(), "默认人读报告应落在 {report:?}");
    let md = std::fs::read_to_string(&report).expect("默认人读报告应可读");
    assert!(md.contains("门禁判定：**通过**"), "{md}");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn fusion_engine_rejects_empty_and_candidate_dirs_without_panicking() {
    // 空目录：校验错误（非 panic）。
    let empty = tmp_dir("empty");
    let out = run_fusion_engine(&empty, &empty.join("f.json"), &empty.join("f.md"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "空目录必须报错退出");
    assert!(
        stderr.contains("没有 *.jsonl") && !stderr.contains("panicked"),
        "空目录应给出校验错误而不是 panic：stderr={stderr}"
    );
    assert!(
        !empty.join("f.json").exists(),
        "加载失败时不得写出 JSON 报告"
    );
    let _ = std::fs::remove_dir_all(&empty);

    // 候选级夹具目录（无 fusion 字段）：校验拒绝。
    let dir = tmp_dir("candidate-dir");
    let out = run_fusion_engine(&candidate_dir(), &dir.join("f.json"), &dir.join("f.md"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "候选级夹具缺 fusion 字段应被拒绝");
    assert!(
        stderr.contains("融合夹具缺 fusion 字段") && !stderr.contains("panicked"),
        "stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
