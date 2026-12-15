//! 从 `patches.rs` 拆出的内联测试模块 `origin_audit_tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_api::{ConfirmSourceDto, FieldChangeDto, PatchRequest};

/// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
fn accept_for_test(
    conn: &Connection,
    _data_dir: &Path,
    _music_dir: Option<&Path>,
    req: &PatchRequest,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal(conn, req, None)
}

fn accept_for_test_with_origin(
    conn: &Connection,
    _data_dir: &Path,
    _music_dir: Option<&Path>,
    req: &PatchRequest,
    origin: Option<&str>,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal(conn, req, origin)
}

/// 与其它测试模块同款的 wav 生成（各模块独立一份，文件里既有约定）。
fn silence_wav(path: &Path) {
    use std::io::Write;
    let samples: u32 = 400;
    let data_len = samples * 2;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&8000u32.to_le_bytes());
    b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    b.extend(std::iter::repeat_n(0u8, data_len as usize));
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&b).unwrap();
}

struct Env {
    dir: std::path::PathBuf,
    conn: Connection,
}

fn env(name: &str) -> Env {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(format!("mt-origin-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    silence_wav(&dir.join("root/a.wav"));
    let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
    conn.execute(
        "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
        params![dir.join("root").to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
        params![dir.join("root").to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
        [],
    )
    .unwrap();
    Env { dir, conn }
}

/// 回退必须在审计里能认出来。
///
/// 之前所有写入的 commit reason 都是硬编码 "api-patch"，decision 里也只有
/// 级别/置信度/来源——用户回退一版之后，历史里看不出那条是回退来的。
/// 这是「库治理与安全」能力地图里记的最后一个缺口。
#[test]
fn origin_is_recorded_for_revert() {
    let e = env("revert");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("回退后的标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("origin-revert".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    let r = accept_for_test_with_origin(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &req,
        Some("revert:42"),
    )
    .unwrap();
    assert_eq!(r.outcome, "written", "写入应成功");

    let reason: String = e
        .conn
        .query_row(
            "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(reason, "revert:42", "commit reason 应记下回退来源");

    let raw: String = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(d["origin"], "revert:42", "决策审计应带 origin");
}

/// 不传 origin（界面手工改）保持老行为：别把普通编辑也标成回退。
#[test]
fn manual_edit_keeps_default_reason() {
    let e = env("manual");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "artist".into(),
            from: None,
            to: Some("手工改的艺术家".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("origin-manual".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &req,
    )
    .unwrap();

    let reason: String = e
        .conn
        .query_row(
            "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(reason, "api-patch", "手工编辑沿用原 reason");

    let raw: String = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(d["origin"].is_null(), "手工编辑的 origin 应为 null");
}

/// 界面按动作带上的来源必须落到审计里（#498 验收 3）。
///
/// 之前界面发起的写请求什么来源都不带，于是 `/history` 的每条版本都显示
/// 「手动编辑」——匹配写入、复核接受、编码修复、批量刮削长得一模一样。
/// 这条用例钉住「请求自带 origin → commit reason 与 decision.origin 同值」。
#[test]
fn request_origin_reaches_audit() {
    let e = env("request-origin");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("匹配写入的标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("origin-request-match".into()),
        confidence: None,
        margin: None,
        origin: Some("match".into()),
        batch_id: None,
    };
    accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &req,
    )
    .unwrap();

    let reason: String = e
        .conn
        .query_row(
            "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(reason, "match", "commit reason 应记下请求自带的来源");

    let raw: String = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    let d: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(d["origin"], "match", "决策审计应带请求自带的来源");
}

/// 服务端自己知道的来源（batch / scrape / revert…）压过请求里的值。
///
/// 界面无权把一次批量动作标成「手动编辑」或别的什么：调用方显式传的
/// `origin` 是权威口径，请求字段只在它缺省时生效。
#[test]
fn explicit_origin_beats_request_origin() {
    let e = env("origin-precedence");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("批量动作的标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("origin-precedence-1".into()),
        confidence: None,
        margin: None,
        // 界面谎称是手工改的
        origin: Some("manual".into()),
        batch_id: None,
    };
    accept_for_test_with_origin(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &req,
        Some("batch"),
    )
    .unwrap();

    let reason: String = e
        .conn
        .query_row(
            "SELECT reason FROM commit_log ORDER BY id DESC LIMIT 1",
            [],
            |x| x.get(0),
        )
        .unwrap();
    assert_eq!(reason, "batch", "调用方显式来源应压过请求字段");
}
