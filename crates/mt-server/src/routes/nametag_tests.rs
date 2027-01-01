//! 从 `nametag.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use axum::body::to_bytes;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 与解析结果一致的完整标签：用来验证「已有值不被默认覆盖」。
fn seed_tags() -> mt_core::TagSet {
    mt_core::TagSet {
        artist: Some("陆云舟".into()),
        title: Some("旧标题".into()),
        track_no: Some(3),
        ..Default::default()
    }
}

/// 文件名解析出来的那套值（`03 - 陆云舟 - 晚风.flac`）：
/// 用来模拟「扫描已把文件名推断值写进 tag 行」的状态。
fn parsed_tags() -> mt_core::TagSet {
    mt_core::TagSet {
        artist: Some("陆云舟".into()),
        title: Some("晚风".into()),
        track_no: Some(3),
        ..Default::default()
    }
}

/// 夹具的播种方式。
enum Seed {
    /// 全新曲目：无 tag 行、无版本。
    Empty,
    /// 生产写入路径的状态：`save_version` 在同一事务里写 tag 行 + tag_version。
    Versioned(mt_core::TagSet),
    /// 生产上最常见的扫描推断值状态：只有 tag 行、没有 tag_version
    /// （scanim.rs:555/583：推断值不建版本；真实库 99.6% 曲目如此）。
    TagRowOnly(mt_core::TagSet),
}

/// 内存库 + 一条曲目（`rel_path` 决定解析结果）。
///
/// `Versioned` 走 `mt_db::repo::save_version`（生产写库路径）播种，
/// 避免手写版本行造出生产上不可能出现的形状。
fn state(rel_path: &str, seed: Seed, read_only: bool) -> AppState {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, '主库', '/music')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (library_id, path) VALUES (1, '/music')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, ?1, ?1)",
        params![rel_path],
    )
    .unwrap();
    match seed {
        Seed::Empty => {}
        Seed::Versioned(tags) => {
            let commit = mt_db::repo::create_commit(&conn, Some(1), "test", Some("seed"))
                .expect("播种 commit");
            mt_db::repo::save_version(&conn, mt_core::TrackId(1), commit, &tags).expect("播种版本");
        }
        Seed::TagRowOnly(tags) => {
            // 复刻 scanim 的推断值写入：upsert tag 行，但不建版本。
            let mut inferred = tags;
            inferred
                .extras
                .insert("InferredFrom".into(), "filename".into());
            let extras = serde_json::to_string(&inferred.extras).unwrap();
            let hash = mt_db::repo::tags_hash(&inferred).unwrap();
            mt_db::repo::upsert_tag_row(&conn, 1, &inferred, &extras, &hash).unwrap();
        }
    }
    let db = Arc::new(Mutex::new(conn));
    AppState {
        data_dir: PathBuf::from("."),
        db_path: PathBuf::from(":memory:"),
        music_dir: None,
        read_only,
        db: db.clone(),
        auth: Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
    }
}

async fn body_json(res: Response) -> serde_json::Value {
    let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    serde_json::from_slice(bytes.as_ref()).unwrap()
}

fn version_count(st: &AppState) -> i64 {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    mt_db::repo::count_versions(&conn, mt_core::TrackId(1)).unwrap()
}

fn total_changes(st: &AppState) -> u64 {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    conn.total_changes()
}

fn tags_now(st: &AppState) -> mt_core::TagSet {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    mt_db::repo::current_tags(&conn, mt_core::TrackId(1))
        .unwrap()
        .expect("应有一份标签快照")
}

/// 契约：preview 只算不给——空字段进 `fillable`、解析规则字段可解释，
/// 且不落任何标签/版本行。
#[tokio::test]
async fn preview_lists_fillable_fields_without_writing() {
    let st = state("03 - 陆云舟 - 晚风.flac", Seed::Empty, false);
    let changes_before = total_changes(&st);
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "预览应成功");
    let body = body_json(res).await;
    let item = &body["items"][0];

    assert_eq!(item["parsed"]["rule"], "artist-title", "规则要能解释来源");
    assert_eq!(
        item["parsed"]["raw"], "03 - 陆云舟 - 晚风.flac",
        "原始文件名要保留"
    );
    assert_eq!(item["parsed"]["artist"], "陆云舟");
    assert_eq!(item["parsed"]["title"], "晚风");
    assert_eq!(item["parsed"]["track_no"], 3);

    let mut fields: Vec<String> = item["fillable"]
        .as_array()
        .expect("fillable 数组")
        .iter()
        .map(|v| v["field"].as_str().unwrap().to_string())
        .collect();
    fields.sort();
    assert_eq!(
        fields,
        ["artist", "title", "track_no"],
        "空标签下三个字段都可补：{item:?}"
    );
    assert!(
        item["fillable"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["from"].is_null()),
        "fillable 只能来自空字段：{}",
        item["fillable"]
    );
    assert!(
        item["conflicts"].as_array().unwrap().is_empty(),
        "没有现值就不该有冲突：{}",
        item["conflicts"]
    );

    // 只算不给：预览不得改写**任何**表。只数 tag/tag_version 证明不了全库只读，
    // 用 SQLite 的 total_changes（连接建立以来的写行数）比对调用前后。
    assert_eq!(
        total_changes(&st),
        changes_before,
        "预览不得产生任何写操作（全库 total_changes 不变）"
    );
    assert_eq!(version_count(&st), 0, "预览不得建版本行");
}

/// 契约：与现值不同的字段进 `conflicts`（预览不替用户决定覆盖）。
#[tokio::test]
async fn preview_puts_differing_values_into_conflicts() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::Versioned(seed_tags()),
        false,
    );
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let item = &body["items"][0];

    assert!(
        item["fillable"].as_array().unwrap().is_empty(),
        "三个字段都有现值，没有可补的：{}",
        item["fillable"]
    );
    let conflicts = item["conflicts"].as_array().expect("conflicts 数组");
    assert_eq!(conflicts.len(), 1, "只有标题与现值不同：{conflicts:?}");
    assert_eq!(conflicts[0]["field"], "title");
    assert_eq!(conflicts[0]["from"], "旧标题");
    assert_eq!(conflicts[0]["to"], "晚风");
    assert_eq!(conflicts[0]["differs"], true);
}

/// 契约：apply 默认 `overwrite=false`——已有 title 不动，整曲计入 skipped，
/// 不追加版本行。
#[tokio::test]
async fn apply_default_keeps_existing_title_and_counts_skipped() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::Versioned(seed_tags()),
        false,
    );
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "采纳应成功");
    let body = body_json(res).await;
    assert_eq!(body["applied"], 0, "默认不覆盖，没有可写的字段");
    assert_eq!(body["skipped"], 1, "无可写字段的曲目要计入 skipped");
    assert_eq!(body["failed"], 0);
    assert!(
        body["items"].as_array().unwrap().is_empty(),
        "skipped 的曲目不写条目：{}",
        body["items"]
    );

    let cur = tags_now(&st);
    assert_eq!(
        cur.title.as_deref(),
        Some("旧标题"),
        "已有标题不得被默认覆盖"
    );
    assert_eq!(version_count(&st), 1, "没写库就不该追加版本行");
}

/// 契约：`overwrite=true` 时写库走 `accept_proposal`——applied 计数、
/// 版本链追加一行、`current_tags` 读回新值。
#[tokio::test]
async fn apply_with_overwrite_writes_new_title_through_patch_gate() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::Versioned(seed_tags()),
        false,
    );
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1], "overwrite": true })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["applied"], 1, "显式覆盖应写入：{body:?}");
    assert_eq!(body["skipped"], 0);
    assert_eq!(body["failed"], 0);
    assert_eq!(body["items"][0]["outcome"], "written");

    let cur = tags_now(&st);
    assert_eq!(cur.title.as_deref(), Some("晚风"), "覆盖后读回新标题");
    assert_eq!(cur.artist.as_deref(), Some("陆云舟"));
    assert_eq!(cur.track_no, Some(3));
    assert_eq!(version_count(&st), 2, "写入必须追加版本行（append-only）");

    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let row_title: Option<String> = conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(row_title.as_deref(), Some("晚风"), "tag 行要同步更新");
}

/// 契约：`st.read_only` 时采纳必须 403（只读挂载闸门），且不写库。
#[tokio::test]
async fn apply_in_read_only_mode_is_forbidden_and_writes_nothing() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::Versioned(seed_tags()),
        true,
    );
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1], "overwrite": true })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "只读模式必须 403");
    let body = body_json(res).await;
    assert_eq!(body["code"], 3);
    assert!(
        body["message"].as_str().unwrap_or("").contains("只读"),
        "错误信息要说清是只读：{body:?}"
    );

    assert_eq!(
        tags_now(&st).title.as_deref(),
        Some("旧标题"),
        "403 不得写库"
    );
    assert_eq!(version_count(&st), 1);
}

/// 契约：目录名当专辑（`Album/01 Title.flac` 形态）——`album` 既出现在
/// `parsed.album`，也进 `fillable`。此前 album 零覆盖：删掉字段元组或
/// 预览 JSON 的 `"album"` 键都不会变红。
#[tokio::test]
async fn preview_covers_album_from_directory() {
    let st = state("晨雾岭/03 晚风.flac", Seed::Empty, false);
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "预览应成功");
    let body = body_json(res).await;
    let item = &body["items"][0];

    assert_eq!(
        item["parsed"]["album"], "晨雾岭",
        "目录名要作为专辑进入解析结果"
    );
    assert_eq!(item["parsed"]["title"], "晚风");
    assert_eq!(item["parsed"]["track_no"], 3);
    assert_eq!(item["parsed"]["rule"], "dir-album");

    let fillable = item["fillable"].as_array().expect("fillable 数组");
    let mut fields: Vec<&str> = fillable
        .iter()
        .map(|v| v["field"].as_str().unwrap())
        .collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        ["album", "title", "track_no"],
        "album 必须出现在 fillable：{item:?}"
    );
    let album = fillable
        .iter()
        .find(|v| v["field"] == "album")
        .expect("album 条目");
    assert_eq!(album["from"], serde_json::Value::Null);
    assert_eq!(album["to"], "晨雾岭");
}

/// 契约（#314）：扫描推断值只写 `tag` 行、不建 `tag_version` 时
/// （scanim.rs:555/583：推断值不建版本，真实库 99.6% 曲目如此），
/// 预览的「现值」必须与采纳的写入基线**同源**——两处都读 `tag` 行。
/// 旧实现预览读 `current_tags`（版本快照），于是把库里已显示的值全报成
/// `fillable`，用户点采纳却只得到 `applied=0 / skipped=1`（noop）。
#[tokio::test]
async fn tag_row_only_state_preview_and_apply_agree() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::TagRowOnly(parsed_tags()),
        false,
    );

    // preview：tag 行已有 artist/title/track_no，且与文件名推断值一致
    // → 既没有可补的空字段，也没有冲突。
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let item = &body["items"][0];
    assert!(
        item["fillable"].as_array().unwrap().is_empty(),
        "tag 行已有值时不得再报可补：{item:?}"
    );
    assert!(
        item["conflicts"].as_array().unwrap().is_empty(),
        "与现值同名同值不算冲突：{item:?}"
    );

    // apply：没有要改的字段 → skipped，且不再造一条「建议值 == 现值」的 noop 条目。
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["applied"], 0, "同名同值不该写：{body:?}");
    assert_eq!(body["skipped"], 1, "没有可写字段的曲目计入 skipped");
    assert_eq!(body["failed"], 0);
    assert!(
        body["items"].as_array().unwrap().is_empty(),
        "preview 说没得补，apply 就不该产生条目：{body:?}"
    );
    assert_eq!(version_count(&st), 0, "noop 不追加版本行");

    // tag 行原样保留（推断值不被「补空」路径改写）。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let row_title: Option<String> = conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(row_title.as_deref(), Some("晚风"));
}

/// 契约（#314）：`tag` 行的值与文件名推断值不同时，预览必须看见它并报进
/// `conflicts`。旧实现读版本快照，无版本行时完全看不见 tag 行，于是这些字段
/// 被错报成 `fillable`（预览与采纳两个接口对同一首给出矛盾答案）。
#[tokio::test]
async fn preview_reads_tag_row_as_current_value() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::TagRowOnly(seed_tags()),
        false,
    );
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let item = &body["items"][0];

    assert!(
        item["fillable"].as_array().unwrap().is_empty(),
        "三个字段在 tag 行里都有值，没有一个可补：{item:?}"
    );
    let conflicts = item["conflicts"].as_array().expect("conflicts 数组");
    assert_eq!(conflicts.len(), 1, "只有标题与现值不同：{conflicts:?}");
    assert_eq!(conflicts[0]["field"], "title");
    assert_eq!(conflicts[0]["from"], "旧标题", "现值取自 tag 行");
    assert_eq!(conflicts[0]["to"], "晚风");
    assert_eq!(conflicts[0]["differs"], true);
}

/// 契约（#314）：`overwrite=true` 仍能覆盖扫描推断值——写入基线与预览同源
/// （tag 行），版本链 0 → 1 追加（append-only）。
#[tokio::test]
async fn apply_with_overwrite_supersedes_inferred_tag_row_value() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::TagRowOnly(seed_tags()),
        false,
    );
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1], "overwrite": true })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["applied"], 1, "显式覆盖应写入：{body:?}");
    assert_eq!(body["skipped"], 0);
    assert_eq!(body["failed"], 0);
    assert_eq!(body["items"][0]["outcome"], "written");
    assert_eq!(
        version_count(&st),
        1,
        "推断值没有版本行，写入后应恰好追加一行"
    );

    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let row_title: Option<String> = conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(row_title.as_deref(), Some("晚风"), "tag 行要同步更新");
}

/// 契约（#314，补评审轮 1 的阻塞项）：`tag` 行**部分填充**时，预览只为真正为空的
/// 字段报可补，采纳也只补这些空字段——「要么 apply 真的补上」这半边。
///
/// 用一条把判定退化成「有 tag 行就整首不报可补」的变异可证明它承重：预览会说
/// 「没有可补的空字段」，采纳却照写（`applied=1`），两接口再次不一致。
#[tokio::test]
async fn partial_tag_row_reports_only_empty_fields_and_apply_fills_them() {
    let st = state(
        "03 - 陆云舟 - 晚风.flac",
        Seed::TagRowOnly(mt_core::TagSet {
            title: Some("旧标题".into()),
            ..Default::default()
        }),
        false,
    );
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let item = &body["items"][0];
    let mut fields: Vec<&str> = item["fillable"]
        .as_array()
        .expect("fillable 数组")
        .iter()
        .map(|v| v["field"].as_str().unwrap())
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["artist", "track_no"], "只有空字段可补：{item:?}");
    assert!(
        item["fillable"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["from"].is_null()),
        "fillable 只能来自空字段：{item:?}"
    );
    let conflicts = item["conflicts"].as_array().expect("conflicts 数组");
    assert_eq!(conflicts.len(), 1, "已有标题与推断值不同：{conflicts:?}");
    assert_eq!(conflicts[0]["field"], "title");

    // 采纳默认（overwrite=false）：只补 artist / track_no，已有标题不动。
    let res = api_nametag_apply(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["applied"], 1, "预览说可补的字段必须真的补上：{body:?}");
    assert_eq!(body["skipped"], 0);
    assert_eq!(body["items"][0]["outcome"], "written");
    assert_eq!(version_count(&st), 1, "补空写入追加一行版本");

    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let (title, artist, track_no): (Option<String>, Option<String>, Option<i64>) = conn
        .query_row(
            "SELECT title, artist, track_no FROM tag WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(title.as_deref(), Some("旧标题"), "默认不覆盖已有标题");
    assert_eq!(artist.as_deref(), Some("陆云舟"), "空字段补上推断值");
    assert_eq!(track_no, Some(3), "空字段补上推断值");
}

/// 契约：只读挂载**仍能预览**——403 只属于采纳（写路径）。若把只读闸门
/// 抬到两个 handler 共用的位置，这条要红。
#[tokio::test]
async fn preview_is_allowed_in_read_only_mode() {
    let st = state("03 - 陆云舟 - 晚风.flac", Seed::Empty, true);
    let res = api_nametag_preview(
        State(st.clone()),
        Json(serde_json::json!({ "track_ids": [1] })),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载仍能预览");
    let body = body_json(res).await;
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
}
