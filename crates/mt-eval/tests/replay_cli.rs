//! 端到端：`mt-eval replay` 连续跑两次，JSON 报告必须逐字节一致（#8 切片A）。
//!
//! 库内测试守「replay() 两次序列化一致」；这里守真正入口（main + 文件写出）也一致。

use std::path::{Path, PathBuf};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mt-eval")
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/candidates/v1")
}

fn run_replay(out: &Path) -> std::process::ExitStatus {
    std::process::Command::new(bin())
        .arg("replay")
        .arg("--dir")
        .arg(fixture_dir())
        .arg("--json")
        .arg(out)
        .status()
        .expect("应能启动 mt-eval replay")
}

#[test]
fn replay_cli_is_byte_identical_across_runs() {
    let tmp = std::env::temp_dir();
    let first = tmp.join(format!("mt-eval-replay-{}-a.json", std::process::id()));
    let second = tmp.join(format!("mt-eval-replay-{}-b.json", std::process::id()));
    assert!(run_replay(&first).success(), "第一次 replay 应成功");
    assert!(run_replay(&second).success(), "第二次 replay 应成功");
    let a = std::fs::read(&first).expect("第一次报告应存在");
    let b = std::fs::read(&second).expect("第二次报告应存在");
    assert_eq!(a, b, "同输入连续 replay 的 JSON 必须逐字节一致");

    let v: serde_json::Value = serde_json::from_slice(&a).expect("报告应是合法 JSON");
    assert_eq!(v["schema"], "mt-eval/candidate-replay/v1");
    let items = v["items"].as_array().expect("items 应是数组");
    assert_eq!(v["total"].as_u64(), Some(items.len() as u64));
    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
}
