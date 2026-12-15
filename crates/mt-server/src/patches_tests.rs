//! 从 `patches.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use std::io::Write;

/// 测试兼容垫片：旧用例里的「写入」现在就是**接受建议**（只写库，ADR-0001）。
/// 文件路径参数保留是为了让旧用例少改（接受路径不再需要它们）。
fn accept_for_test(
    conn: &Connection,
    _data_dir: &Path,
    _music_dir: Option<&Path>,
    req: &PatchRequest,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal(conn, req, None)
}

fn silence_wav(path: &Path) {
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
    dir: PathBuf,
    conn: Connection,
}

fn env(name: &str) -> Env {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(format!("mt-patch-{name}"));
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

fn req(track_id: i32, changes: Vec<(&str, Option<&str>)>) -> PatchRequest {
    PatchRequest {
        track_id,
        changes: changes
            .into_iter()
            .map(|(f, to)| mt_api::FieldChangeDto {
                field: f.to_string(),
                from: None,
                to: to.map(|s| s.to_string()),
            })
            .collect(),
        source: ConfirmSourceDto::User,
        request_id: None,
        // 手动写入：不需要置信度（绕过分级）
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    }
}

/// ADR-0001 核心：**接受建议只写库**。
///
/// 断言：文件 mtime 与内容不变、`tag` 表已更新、`pending_write=1`、
/// 落的是**标签级**版本（snapshot=NULL）、幂等重放不重复。
#[test]
fn accept_writes_db_only_and_marks_pending() {
    let e = env("accept-db");
    let mtime_before = std::fs::metadata(e.dir.join("root/a.wav"))
        .unwrap()
        .modified()
        .unwrap();
    let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

    let mut r = req(
        1,
        vec![
            ("title", Some("晴天")),
            ("artist", Some("周杰伦")),
            ("year", Some("2003")),
        ],
    );
    r.request_id = Some("rid-1".to_string());
    let dto = accept_proposal(&e.conn, &r, None).unwrap();
    assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
    assert_eq!(dto.fields, 3);
    assert!(dto.version_id.is_some());

    // ① 音频文件一个字节都没变
    assert_eq!(
        std::fs::read(e.dir.join("root/a.wav")).unwrap(),
        bytes_before,
        "接受建议不得改动音频文件"
    );
    let mtime_after = std::fs::metadata(e.dir.join("root/a.wav"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(mtime_before, mtime_after, "文件 mtime 不得变化");

    // ② tag 表已更新
    let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(tags.title.as_deref(), Some("晴天"));
    assert_eq!(tags.artist.as_deref(), Some("周杰伦"));

    // ③ 待写盘置位
    assert!(
        mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
        "接受后必须标待写盘"
    );

    // ④ 标签级版本：恰好一条，snapshot 为 NULL
    let (n, snap): (i64, Option<String>) = e
        .conn
        .query_row(
            "SELECT count(*), max(snapshot) FROM tag_version WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(n, 1);
    assert!(snap.is_none(), "只写库的版本是标签级（snapshot=NULL）");

    // 幂等重放：不新增版本
    let replay = accept_proposal(&e.conn, &r, None).unwrap();
    assert_eq!(replay.version_id, dto.version_id);
    let n2: i64 = e
        .conn
        .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n2, 1, "重放不得重复写版本");
    let _ = std::fs::remove_dir_all(e.dir);
}

/// 回归（issue #228 / #255）：Discogs/额外候选字段写成 `extra:label`、
/// `extra:catalog_no`、`extra:track_total`，而详情面板按裸 key 查字段来源。
/// 接受建议后 `tag_field_source` 必须存归一化字段名 **和完整的
/// (source, confidence)**：空 source 或 NULL confidence 会丢徽标（issue #255）。
/// 被闸门跳过的 extra 字段不得留下 canonical 来源行（issue #247）。
#[test]
fn accept_normalizes_extra_prefix_in_field_source() {
    let e = env("accept-extra-prefix-source");
    // 工程锁连手动编辑也拦：`extra:barcode` 是本批的 gate-skipped 字段。
    e.conn
        .execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('engine','readonly','field',?1,'sys')",
            params![crate::locks::field_key(1, "extra:barcode")],
        )
        .unwrap();

    let r = req(
        1,
        vec![
            ("extra:label", Some("环球唱片")),
            ("extra:catalog_no", Some("PCS-7088")),
            ("extra:track_total", Some("12")),
            ("extra:barcode", Some("9787000000000")),
        ],
    );
    let dto = accept_proposal(&e.conn, &r, None).unwrap();
    assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
    assert_eq!(dto.fields, 3, "只应写入三个 accepted 字段");
    assert_eq!(dto.skipped.len(), 1, "另一个 extra 字段应被闸门跳过");
    assert_eq!(dto.skipped[0].field, "extra:barcode");
    assert_eq!(dto.skipped[0].reason, "locked:field");

    let sources = mt_db::repo::field_sources(&e.conn, 1).unwrap();
    // 全元组断言：field / source / confidence 任一不对都失败——
    // 旧测试只断言 field == "label"，空 source / NULL confidence 也能过（issue #255）。
    let tuples: Vec<(&str, &str, Option<f64>)> = sources
        .iter()
        .map(|row| (row.0.as_str(), row.1.as_str(), row.2))
        .collect();
    assert_eq!(
        tuples,
        vec![
            ("catalog_no", "user", Some(1.0)),
            ("label", "user", Some(1.0)),
            ("track_total", "user", Some(1.0)),
        ],
        "extra 前缀必须归一化，且 (field, source, confidence) 必须完整：{tuples:?}"
    );
    assert!(
        !sources
            .iter()
            .any(|row| row.0 == "barcode" || row.0 == "extra:barcode"),
        "gate-skipped extra 不得留下 canonical 来源行：{sources:?}"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// 回归（issue #247）：混合请求里被闸门跳过的 extra 字段不能留下字段来源。
/// 只写 kept 的标签，来源记录也必须只覆盖真正写过的字段。
#[test]
fn accept_records_field_source_only_for_written_extra_fields() {
    let e = env("accept-extra-source-kept-only");
    // 工程锁连手动编辑也拦：`extra:catalog_no` 是本批的 gate-skipped 字段。
    e.conn
        .execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('engine','readonly','field',?1,'sys')",
            params![crate::locks::field_key(1, "extra:catalog_no")],
        )
        .unwrap();

    let r = req(
        1,
        vec![
            ("extra:label", Some("环球唱片")),
            ("extra:catalog_no", Some("PCS-7088")),
        ],
    );
    let dto = accept_proposal(&e.conn, &r, None).unwrap();
    assert_eq!(dto.outcome, "written", "接受成功：{:?}", dto.skipped);
    assert_eq!(dto.fields, 1, "只应写入一个 accepted 字段");
    assert_eq!(dto.skipped.len(), 1, "另一个 extra 字段应被闸门跳过");
    assert_eq!(dto.skipped[0].field, "extra:catalog_no");
    assert_eq!(dto.skipped[0].reason, "locked:field");

    let sources = mt_db::repo::field_sources(&e.conn, 1).unwrap();
    let accepted = sources
        .iter()
        .find(|row| row.0 == "label")
        .expect("accepted extra 必须有字段来源");
    assert_eq!(
        (accepted.0.as_str(), accepted.1.as_str(), accepted.2),
        ("label", "user", Some(1.0)),
        "accepted 行的字段/来源/置信度必须正确"
    );
    assert!(
        !sources
            .iter()
            .any(|row| row.0 == "catalog_no" || row.0 == "extra:catalog_no"),
        "gate-skipped extra 不得留下 canonical 来源行：{sources:?}"
    );
    assert_eq!(sources.len(), 1, "只应记录真正写过的字段：{sources:?}");
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **写入文件**：把库里已接受的值刷进音频文件；成功后清待写盘、
/// 落一条**文件级**版本（snapshot 非空，I6）。
#[test]
fn write_tags_to_file_flushes_db_and_clears_pending() {
    let e = env("write-file");
    // 先接受（只写库）
    let r = req(1, vec![("title", Some("晴天")), ("artist", Some("周杰伦"))]);
    accept_proposal(&e.conn, &r, None).unwrap();
    assert!(mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap());
    let before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

    let dto = write_tags_to_file(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        1,
        Some("write-file"),
        Some("wf-1"),
    )
    .unwrap();
    assert_eq!(dto.outcome, "written", "写文件成功：{:?}", dto.skipped);
    assert!(dto.version_id.is_some());

    // ① 文件真的变了
    let after = std::fs::read(e.dir.join("root/a.wav")).unwrap();
    assert_ne!(before, after, "写文件必须改动音频文件");
    let tags = mt_tagger::read::read_file(e.dir.join("root/a.wav"))
        .unwrap()
        .tags;
    assert_eq!(tags.title.as_deref(), Some("晴天"));
    assert_eq!(tags.artist.as_deref(), Some("周杰伦"));

    // ② 待写盘已清
    assert!(
        !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
        "写文件成功后必须清待写盘"
    );

    // ③ 版本：接受 1 条（标签级）+ 写文件 1 条（文件级），append-only
    let (n, file_level): (i64, i64) = e
        .conn
        .query_row(
            "SELECT count(*), count(snapshot) FROM tag_version WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(n, 2, "接受 + 写文件各一条版本（I6）");
    assert_eq!(file_level, 1, "只有写文件落文件级版本（snapshot 非空）");

    // ④ 一次写盘 = **一个** commit，且版本行带决策审计（#1002）：
    // 这四步（commit / tag 行 / 版本 / 待写盘）现在同一个事务，缺一步就整笔回退。
    let commits: i64 = e
        .conn
        .query_row(
            "SELECT count(*) FROM commit_log WHERE reason='write-file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(commits, 1, "一次写盘只能落一个 commit");
    let decision: Option<String> = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version WHERE track_id=1 AND snapshot='file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        decision.as_deref().is_some_and(|d| !d.is_empty()),
        "写文件版本必须带决策审计（以前是 `let _ =` 尽力而为）"
    );

    // 幂等重放：返回同一结果、不新增版本
    let replay = write_tags_to_file(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        1,
        Some("write-file"),
        Some("wf-1"),
    )
    .unwrap();
    assert_eq!(replay.version_id, dto.version_id);
    let n2: i64 = e
        .conn
        .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n2, 2, "重放不得重复写版本");
    let _ = std::fs::remove_dir_all(e.dir);
}

/// 库与文件已经一致时，「写入文件」是 noop，并顺手清掉残留的待写盘标记。
#[test]
fn write_tags_to_file_is_noop_when_db_matches_file() {
    let e = env("wf-noop");
    // 文件先有标题，DB 与文件一致但 pending 位残留在 1
    let r = req(1, vec![("title", Some("同步的标题"))]);
    accept_proposal(&e.conn, &r, None).unwrap();
    // 手动把 pending 位留在 1、把文件改成与库一致（模拟用户手工对齐）
    let title: String = e
        .conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |x| x.get(0))
        .unwrap();
    let cp = mt_core::ConfirmedPatch::new(
        mt_core::TagPatch {
            changes: vec![mt_core::FieldChange {
                field: mt_core::Field::Title,
                from: None,
                to: Some(title),
            }],
        },
        mt_core::ConfirmSource::User,
    );
    mt_tagger::write_tags(
        &e.dir.join("root/a.wav"),
        &cp,
        mt_tagger::write::WriteOptions::default(),
    )
    .unwrap();

    let dto = write_tags_to_file(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        1,
        None,
        None,
    )
    .unwrap();
    assert_eq!(dto.outcome, "noop");
    assert!(
        !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
        "库与文件一致后待写盘应被清掉"
    );
    let n: i64 = e
        .conn
        .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "无写入不落版本（I6 口径：只算成功写盘）");
    let _ = std::fs::remove_dir_all(e.dir);
}

/// F1 回归（红线）：**写入文件不得抹掉文件里有、数据库里没有的标签**。
///
/// 曾经的 bug：写入文件用 `diff(file_tags, db_tags)` 组补丁，对「文件有值、
/// DB 无值」的字段产出 `to: None` —— 写进文件就是把该标签清空。
/// DB 的 tag 行稀疏时必然发生（扫描没读到标签、set_pending_write 建空行）。
/// 现在：只写 DB 里有的字段，DB 没有的字段保持文件原值。
#[test]
fn write_tags_to_file_keeps_fields_absent_in_db() {
    let e = env("wf-sparse-db");
    // 文件先带上标题与艺术家
    let cp = mt_core::ConfirmedPatch::new(
        mt_core::TagPatch {
            changes: vec![
                mt_core::FieldChange {
                    field: mt_core::Field::Title,
                    from: None,
                    to: Some("文件里的标题".to_string()),
                },
                mt_core::FieldChange {
                    field: mt_core::Field::Artist,
                    from: None,
                    to: Some("文件里的艺术家".to_string()),
                },
            ],
        },
        mt_core::ConfirmSource::User,
    );
    mt_tagger::write_tags(
        &e.dir.join("root/a.wav"),
        &cp,
        mt_tagger::write::WriteOptions::default(),
    )
    .unwrap();
    // DB 里只有 title（稀疏：artist 没有值），并且待写盘
    e.conn
        .execute(
            "INSERT INTO tag (track_id, title) VALUES (1, '库里的标题')",
            [],
        )
        .unwrap();
    e.conn
        .execute("UPDATE tag SET pending_write = 1 WHERE track_id = 1", [])
        .unwrap();

    let dto = write_tags_to_file(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        1,
        None,
        None,
    )
    .unwrap();
    assert_eq!(dto.outcome, "written", "应该写入：文件标题与库标题不同");

    // 读回文件：库里的 title 写进去了，但 artist 必须还在（DB 没有 ≠ 文件要清空）
    let tags = mt_tagger::read::read_file(e.dir.join("root/a.wav"))
        .unwrap()
        .tags;
    assert_eq!(
        tags.title.as_deref(),
        Some("库里的标题"),
        "DB 里的 title 应写进文件"
    );
    assert_eq!(
        tags.artist.as_deref(),
        Some("文件里的艺术家"),
        "DB 里没有的字段不得被清空（F1 红线）"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

#[test]
fn empty_patch_is_noop_and_bad_field_rejected() {
    let e = env("noop");
    let dto = accept_for_test(&e.conn, &e.dir.join("data"), None, &req(1, vec![])).unwrap();
    assert_eq!(dto.outcome, "noop");
    assert_eq!(dto.fields, 0);

    let bad = req(1, vec![("no_such_field", Some("x"))]);
    assert!(matches!(
        accept_for_test(&e.conn, &e.dir.join("data"), None, &bad),
        Err(PatchError::BadField(_))
    ));
    let _ = std::fs::remove_dir_all(e.dir);
}

#[test]
fn missing_track_is_rejected() {
    let e = env("missing");
    assert!(matches!(
        accept_for_test(
            &e.conn,
            &e.dir.join("data"),
            None,
            &req(999, vec![("title", Some("x"))])
        ),
        Err(PatchError::TrackNotFound)
    ));
    let _ = std::fs::remove_dir_all(e.dir);
}
