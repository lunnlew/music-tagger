//! CLI 行为回归：`main.rs` 把 `golden::load` 从函数入口下沉到各子命令分支后的行为差异。
//!
//! 评审 M-351-5：`golden::load` 与 `create_dir_all(&cli.out)` 下沉后，
//! - `scan-dir` **不再**依赖 golden 夹具（`--set` 指向不存在的目录也能跑）；
//! - `gate` 失败时**不再**创建输出目录（`create_dir_all` 在门禁判定之后）；
//! - `report` / `gate` / `scan` 仍走 `golden::load`，「加载失败即报错」的旧语义保留。
//!
//! 这三条各自钉住一个事实，避免重构后行为再被无声改掉。

use std::path::PathBuf;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mt-eval")
}

/// 建一个干净的临时目录（同名旧目录先删）。
fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mt-eval-cli-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("应能建临时目录");
    p
}

#[test]
fn scan_dir_does_not_require_golden_fixtures() {
    // 行为变更（M-351-5）：scan-dir 不加载 golden 夹具。
    let root = tmp_dir("scan-dir");
    let missing_set = root.join("no-such-golden-set");
    assert!(!missing_set.exists());

    let out = Command::new(bin())
        .arg("--set")
        .arg(&missing_set)
        .arg("scan-dir")
        .arg("--dir")
        .arg(&root)
        .output()
        .expect("应能启动 mt-eval");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "scan-dir 喟昂依赖 golden 夹具：stderr={stderr}"
    );
    assert!(
        stdout.contains("scanned files="),
        "scan-dir 应正常输出扫描计数：stdout={stdout}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn gate_failure_does_not_create_output_dir() {
    // 行为变更（M-351-5）：输出目录在门禁判定**之后**才创建 → 门禁失败时不建目录。
    let set = tmp_dir("gate-fail");
    let out_dir = set.join("out");

    // 一条注定判错的金标：expected 指向另一个艺术家的专辑 → 引擎不会 auto 到它。
    // id 必须落在 train（holdout 不参与门禁判定）。
    let id = (0..)
        .map(|i| format!("cli-gate-fail-{i}"))
        .find(|id| !mt_eval::golden::is_holdout_id(id))
        .expect("总能找到落进 train 的 id");
    let line = format!(
        r#"{{"id":"{id}","fidelity":"known-good","artist":"諐鯋龃","album":"濑莄墆","year":2003,"tracks":[{{"title":"踗惂","duration_sec":269}}],"expected":{{"decision":"auto","release":{{"artist":"鹎簎","album":"锇嶭","year":2000,"source_trust":0.9}}}}}}"#
    );
    std::fs::write(set.join("known-good.jsonl"), format!("{line}\n")).expect("应能写金标");

    let out = Command::new(bin())
        .arg("--set")
        .arg(&set)
        .arg("--out")
        .arg(&out_dir)
        .arg("gate")
        .output()
        .expect("应能启动 mt-eval");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "门禁失败必须非 0 退出：stdout={:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !out_dir.exists(),
        "门禁失败时不得创建输出目录：stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&set);
}

#[test]
fn report_still_requires_golden_fixtures() {
    // 旧语义保留：report 仍走 golden::load，加载失败即报错。
    let root = tmp_dir("report");
    let missing_set = root.join("no-such-golden-set");

    let out = Command::new(bin())
        .arg("--set")
        .arg(&missing_set)
        .arg("--out")
        .arg(root.join("out"))
        .arg("report")
        .output()
        .expect("应能启动 mt-eval");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "report 仍应要求 golden 夹具（加载失败即报错）"
    );
    // 不写死 OS 错误文案：`No such file` 只是 POSIX 的说法，Windows 对「父目录不存在」
    // 报的是 ERROR_PATH_NOT_FOUND（且随系统语言本地化）。这里用同一系统调用取本机的
    // 原生文案，再要求它出现在 stderr 里——报错必须指向 golden 文件读取失败。
    let native = std::fs::read_to_string(missing_set.join("known-good.jsonl"))
        .expect_err("夹具目录不存在，读取必然失败")
        .to_string();
    assert!(
        stderr.contains("io:") && stderr.contains(&native),
        "报错应来自 golden 加载失败：stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
