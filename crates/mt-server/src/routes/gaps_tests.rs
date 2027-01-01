//! 从 `gaps.rs` 拆出的内联测试模块（#1036，纯搬迁，行为零变更）。

use super::*;

const LIB: i64 = 1;

/// 只跑这些 handler 的最小 `AppState`：内存库 + 无音乐目录（与 tests::state() 同构）。
fn state() -> AppState {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // read_conn 会按 db_path 另开连接；测试库必须是文件（`:memory:` 打不开同一份库）。
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(format!(
            "mt-gaps-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    AppState {
        data_dir: dir,
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    }
}

fn count(st: &AppState, sql: &str) -> i64 {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(sql, params![LIB], |r| r.get(0)).unwrap()
}

fn exec(st: &AppState, sql: &str) {
    st.db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .execute(sql, params![LIB])
        .unwrap();
}

/// 无占位符的语句（`PRAGMA` 之类）。
fn exec_raw(st: &AppState, sql: &str) {
    st.db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .execute(sql, [])
        .unwrap();
}

/// 建库 + 一个库根 + 一首曲目（删库前后的行数断言都靠它）。
fn seed_library(st: &AppState) {
    exec(
        st,
        "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
    );
    exec(
        st,
        "INSERT INTO library_root (library_id, path, is_active) VALUES (?1, '/m', 1)",
    );
    exec(
        st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (1, ?1, 'a', 'a.flac')",
    );
}

/// 缺口 SQL 契约：`GAP_KINDS` 每个 kind 都必须给出 FROM 子句，且拼上的列
/// 在真实 schema 上能 prepare——`gap_sql` 只拼 FROM/WHERE，列名或表被改坏
/// 时平时要到运行时才 500，这里在编译期 schema 上就红。
///
/// 计数形状与 `api_library_gaps` 一致；清单形状与 `api_library_gap_items`
/// 的真实投影一致（含 `g.title`），孤儿文件没有 track 行，按 kind 选列。
/// issue #304：orphan_track 的 FROM 曾漏了 tag join，这条契约因此直接红。
#[test]
fn every_gap_kind_has_sql_that_prepares_against_real_schema() {
    let conn = mt_db::open_migrated(":memory:").unwrap();
    const LIMIT: i64 = 50;
    for kind in GAP_KINDS {
        let from = gap_sql(kind, LIB).unwrap_or_else(|| panic!("缺口 {kind} 必须给出 FROM 子句"));
        conn.prepare(&format!("SELECT count(*) {from}"))
            .unwrap_or_else(|e| panic!("缺口 {kind} 的计数 SQL 无法 prepare: {e}"));
        let list = if kind == "orphan_file" {
            format!(
                "SELECT 0 AS track_id, w.rel_path, NULL AS title \
                 {from} ORDER BY w.rel_path LIMIT {LIMIT}"
            )
        } else {
            format!(
                "SELECT t.id AS track_id, t.rel_path, g.title \
                 {from} ORDER BY t.rel_path LIMIT {LIMIT}"
            )
        };
        conn.prepare(&list)
            .unwrap_or_else(|e| panic!("缺口 {kind} 的清单 SQL 无法 prepare: {e}"));
    }
    // 未知 kind 必须 None：handler 才能回 400，而不是拿空 SQL 去查库
    assert!(gap_sql("no_such_gap", LIB).is_none());
}

/// #888：曲库完整性 T80 切片——「缺曲序」「缺时长」两类缺口要真的能数出来、
/// 也能拉出对应清单，而不是只有封面/专辑/年份那几类有出口。
///
/// 夹具刻意让两类缺口各命中一首、互不覆盖：
/// 1 号（`seed_library` 建的）没 tag 行也没时长 ⇒ 两类都算；2 号轨号 3、时长 245 ⇒ 都不算；
/// 3 号有 tag 行但轨号空、时长 180 ⇒ 只算缺曲序；4 号轨号 7、时长 0 ⇒ 只算缺时长。
#[tokio::test]
async fn track_no_and_duration_gaps_count_and_list_the_right_tracks() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path, duration_sec)
         VALUES (2, ?1, 'b', 'b.flac', 245)",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, track_no) VALUES (2, 3)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path, duration_sec)
         VALUES (3, ?1, 'c', 'c.flac', 180)",
    );
    exec_raw(&st, "INSERT INTO tag (track_id) VALUES (3)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path, duration_sec)
         VALUES (4, ?1, 'd', 'd.flac', 0)",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, track_no) VALUES (4, 7)");

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_track_no"], 2,
        "缺曲序应命中 1 号（无 tag 行）与 3 号（轨号空）：{json}"
    );
    assert_eq!(
        counts["no_duration"], 2,
        "缺时长应命中 1 号与 4 号（均为 0 时长）：{json}"
    );
    // 有了新 kind 不等于旧 kind 变味：2 号轨号/时长都齐，两类都不该数它
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let paths = |json: &serde_json::Value| -> Vec<String> {
        json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| it["rel_path"].as_str().unwrap().to_string())
            .collect()
    };
    let (status, list) = gap_items(&st, "no_duration").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paths(&list), vec!["a.flac", "d.flac"], "缺时长清单");
    let (status, list) = gap_items(&st, "no_track_no").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paths(&list), vec!["a.flac", "c.flac"], "缺曲序清单");
}

/// #893：曲库完整性 T80 切片——「缺作词」「缺编曲」两类缺口要真的能数出来、
/// 也能拉出对应清单（数据早在库里：`tag.lyricist` / `tag.composer`）。
///
/// 夹具同时覆盖两种「缺」的形态（NULL 与显式空串），并让两类互不覆盖：
/// 1 号没 tag 行 ⇒ 两类都算；2 号两项都填 ⇒ 都不算；
/// 3 号只有编曲（作词是 NULL）⇒ 只算缺作词；4 号只有作词（编曲是 NULL）⇒ 只算缺编曲；
/// 5 号两项都是空串 ⇒ 两类都算（`COALESCE` 的意义就在这里）。
#[tokio::test]
async fn lyricist_and_composer_gaps_count_and_list_the_right_tracks() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, lyricist, composer)
         VALUES (2, '作词人A', '作曲人B')",
    );
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, composer) VALUES (3, '作曲人C')",
    );
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, lyricist) VALUES (4, '作词人D')",
    );
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (5, ?1, 'e', 'e.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, lyricist, composer) VALUES (5, '', '')",
    );

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_lyricist"], 3,
        "缺作词应命中 1 号（无 tag 行）、3 号（NULL）、5 号（空串）：{json}"
    );
    assert_eq!(
        counts["no_composer"], 3,
        "缺编曲应命中 1 号、4 号（NULL）、5 号（空串）：{json}"
    );
    // 两项都填的 2 号两类都不该数它
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let paths = |json: &serde_json::Value| -> Vec<String> {
        json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| it["rel_path"].as_str().unwrap().to_string())
            .collect()
    };
    let (status, list) = gap_items(&st, "no_lyricist").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        paths(&list),
        vec!["a.flac", "c.flac", "e.flac"],
        "缺作词清单"
    );
    let (status, list) = gap_items(&st, "no_composer").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        paths(&list),
        vec!["a.flac", "d.flac", "e.flac"],
        "缺编曲清单"
    );
}

/// #899：曲库完整性 T80 切片——「缺碟号」要有出口（数据在 `tag.disc_no`）。
///
/// 夹具覆盖三种「缺」的形态并让 `disc_no >= 1` 的曲目不落入清单：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `disc_no` 是 NULL ⇒ 算缺；3 号 `disc_no` 是 0 ⇒ 算缺；
/// 4 号 `disc_no = 2` ⇒ 不算缺（这是「有碟号」的正例，防止条件写反时全套仍绿）。
#[tokio::test]
async fn disc_no_gap_counts_and_lists_tracks_without_disc_number() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, disc_no) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, disc_no) VALUES (3, 0)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, disc_no) VALUES (4, 2)");

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_disc_no"], 3,
        "缺碟号应命中 1 号（无 tag 行）、2 号（NULL）、3 号（0）：{json}"
    );
    assert_eq!(
        counts["no_tags"], 1,
        "只有 1 号没有 tag 行，新 kind 不改旧 kind 的口径：{json}"
    );

    let (status, list) = gap_items(&st, "no_disc_no").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺碟号清单不该含 disc_no=2 的 d.flac：{list}"
    );
}

/// #905：缺口页新增「缺艺术家」——`tag.artist` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有**艺术家的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `artist` 是 NULL ⇒ 算缺；3 号 `artist` 是空串 ⇒ 算缺；
/// 4 号 `artist = '陆云舟'` ⇒ 不算缺。
#[tokio::test]
async fn artist_gap_counts_and_lists_tracks_without_artist() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, artist) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, artist) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, artist) VALUES (4, '陆云舟')",
    );

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_artist"], 3,
        "缺艺术家应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有 album_artist，只有 1 号没有 tag 行。
    assert_eq!(
        counts["no_album_artist"], 4,
        "album_artist 口径不变：{json}"
    );
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_artist").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺艺术家清单不该含 artist=陆云舟 的 d.flac：{list}"
    );
}

/// #909：缺口页新增「缺语言」——`tag.language` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有**语言的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `language` 是 NULL ⇒ 算缺；3 号 `language` 是空串 ⇒ 算缺；
/// 4 号 `language = 'zh'` ⇒ 不算缺。
#[tokio::test]
async fn language_gap_counts_and_lists_tracks_without_language() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, language) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, language) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, language) VALUES (4, 'zh')");

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_language"], 3,
        "缺语言应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有 artist，只有 1 号没有 tag 行。
    assert_eq!(counts["no_artist"], 4, "artist 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_language").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺语言清单不该含 language=zh 的 d.flac：{list}"
    );
}

/// #920：缺口页新增「缺厂牌」——`tag.label` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有**厂牌的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `label` 是 NULL ⇒ 算缺；3 号 `label` 是空串 ⇒ 算缺；
/// 4 号 `label = 'LYRA'` ⇒ 不算缺。
#[tokio::test]
async fn label_gap_counts_and_lists_tracks_without_label() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, label) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, label) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, label) VALUES (4, 'LYRA')");

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_label"], 3,
        "缺厂牌应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有 artist，只有 1 号没有 tag 行。
    assert_eq!(counts["no_artist"], 4, "artist 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_label").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺厂牌清单不该含 label=LYRA 的 d.flac：{list}"
    );
}

/// #923：缺口页新增「缺 BPM」——`tag.bpm` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有** BPM 的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `bpm` 是 NULL ⇒ 算缺；3 号 `bpm` 是 0（旧数据形态）⇒ 算缺；
/// 4 号 `bpm = 128` ⇒ 不算缺。
#[tokio::test]
async fn bpm_gap_counts_and_lists_tracks_without_bpm() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, bpm) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, bpm) VALUES (3, 0)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, bpm) VALUES (4, 128)");

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_bpm"], 3,
        "缺 BPM 应命中 1 号（无 tag 行）、2 号（NULL）、3 号（0）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有厂牌，只有 1 号没有 tag 行。
    assert_eq!(counts["no_label"], 4, "label 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_bpm").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺 BPM 清单不该含 bpm=128 的 d.flac：{list}"
    );
}

/// #924：缺口页新增「缺 ISRC」——`tag.isrc` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有** ISRC 的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `isrc` 是 NULL ⇒ 算缺；3 号 `isrc` 是空串 ⇒ 算缺；
/// 4 号 `isrc = 'USRC17607839'` ⇒ 不算缺。
#[tokio::test]
async fn isrc_gap_counts_and_lists_tracks_without_isrc() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, isrc) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, isrc) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, isrc) VALUES (4, 'USRC17607839')",
    );

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_isrc"], 3,
        "缺 ISRC 应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有厂牌，只有 1 号没有 tag 行。
    assert_eq!(counts["no_label"], 4, "label 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_isrc").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺 ISRC 清单不该含有 ISRC 的 d.flac：{list}"
    );
}

/// #951：缺口页新增「缺条码」——`tag.barcode` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有**条码的曲目当反例（条件写反 / 写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `barcode` 是 NULL ⇒ 算缺；3 号是空串 ⇒ 算缺；
/// 4 号 `barcode = '4601234567890'` ⇒ 不算缺。
#[tokio::test]
async fn barcode_gap_counts_and_lists_tracks_without_barcode() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, barcode) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, barcode) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, barcode) VALUES (4, '4601234567890')",
    );

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_barcode"], 3,
        "缺条码应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有厂牌，只有 1 号没有 tag 行。
    assert_eq!(counts["no_label"], 4, "label 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_barcode").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺条码清单不该含有条码的 d.flac：{list}"
    );
}

/// #929：缺口页新增「缺标题」——`tag.title` 为空的曲目要有出口。
///
/// 夹具覆盖三种「缺」的形态，并留一首**有**标题的曲目当反例（条件写反/写成恒真时红）：
/// 1 号没 tag 行 ⇒ 算缺；2 号 `title` 是 NULL ⇒ 算缺；3 号 `title` 是空串 ⇒ 算缺；
/// 4 号 `title = '春街雨'` ⇒ 不算缺。
#[tokio::test]
async fn title_gap_counts_and_lists_tracks_without_title() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, ?1, 'b', 'b.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, title) VALUES (2, NULL)");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (3, ?1, 'c', 'c.flac')",
    );
    exec_raw(&st, "INSERT INTO tag (track_id, title) VALUES (3, '')");
    exec(
        &st,
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (4, ?1, 'd', 'd.flac')",
    );
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, title) VALUES (4, '春街雨')",
    );

    let res = api_library_gaps(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();
    let counts = &json["counts"];
    assert_eq!(
        counts["no_title"], 3,
        "缺标题应命中 1 号（无 tag 行）、2 号（NULL）、3 号（空串）：{json}"
    );
    // 邻居 kind 的口径不能被新分支带偏：四首都没有专辑，只有 1 号没有 tag 行。
    assert_eq!(counts["no_album"], 4, "album 口径不变：{json}");
    assert_eq!(counts["no_tags"], 1, "只有 1 号没有 tag 行：{json}");

    let (status, list) = gap_items(&st, "no_title").await;
    assert_eq!(status, StatusCode::OK);
    let paths: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["a.flac", "b.flac", "c.flac"],
        "缺标题清单不该含有标题的 d.flac：{list}"
    );
}

/// 走真实 handler 取某个缺口的清单，返回状态码与 JSON body。
async fn gap_items(st: &AppState, kind: &str) -> (StatusCode, serde_json::Value) {
    let res = api_library_gap_items(
        State(st.clone()),
        AxumPath((LIB, kind.to_string())),
        axum::extract::Query(std::collections::HashMap::new()),
    )
    .await;
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let json = serde_json::from_slice(body.as_ref()).unwrap_or_else(|e| {
        panic!(
            "缺口 {kind} 的清单响应不是 JSON（status={status}）: {e}; body={}",
            String::from_utf8_lossy(body.as_ref())
        )
    });
    (status, json)
}

/// issue #304：`orphan_track` 的清单投影取 `g.title`，但 FROM 当时没有
/// tag join → handler prepare 失败回 500。这里走真实 handler 覆盖
/// 「监听事件 → 清单 → title 取自 tag」的完整链路。
#[tokio::test]
async fn gap_items_orphan_track_returns_tag_title_instead_of_500() {
    let st = state();
    seed_library(&st);
    exec_raw(
        &st,
        "INSERT INTO tag (track_id, title) VALUES (1, '孤儿曲目')",
    );
    exec(
        &st,
        "INSERT INTO watch_event (library_id, rel_path, kind, status)
         VALUES (?1, 'a.flac', 'missing', 'open')",
    );

    let (status, json) = gap_items(&st, "orphan_track").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "orphan_track 清单不能 500：{}",
        json["message"].as_str().unwrap_or_default()
    );
    let items = json["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "tag 至多一行，LEFT JOIN 不得让清单重复");
    assert_eq!(items[0]["track_id"], 1);
    assert_eq!(items[0]["rel_path"], "a.flac");
    assert_eq!(
        items[0]["title"], "孤儿曲目",
        "title 应取 tag 表的值，而不是 NULL"
    );
}

/// 孤儿曲目可以没有 tag 行：此时清单仍然要成功返回，title 为 null。
#[tokio::test]
async fn gap_items_orphan_track_without_tag_has_null_title() {
    let st = state();
    seed_library(&st);
    exec(
        &st,
        "INSERT INTO watch_event (library_id, rel_path, kind, status)
         VALUES (?1, 'a.flac', 'missing', 'open')",
    );

    let (status, json) = gap_items(&st, "orphan_track").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "无 tag 的孤儿曲目也不能 500：{}",
        json["message"].as_str().unwrap_or_default()
    );
    let items = json["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["track_id"], 1);
    assert!(
        items[0]["title"].is_null(),
        "没有 tag 行时 title 必须是 null，实际为 {}",
        items[0]["title"]
    );
}

/// 只读挂载：`status='missing'` 是元数据动作，不属于文件写入（#313 / ADR-0003）。
///
/// 这条同时补上此前**完全缺失**的覆盖：`api_track_mark_missing` 在 base 上
/// 既没有只读用例，也没有任何用例断言它真的把状态改成 missing。
/// 只读挂载的语义是「不碰音频文件」，改库里的状态行不在此列。
#[tokio::test]
async fn mark_missing_works_in_read_only_mode_and_only_touches_db() {
    let mut st = state();
    seed_library(&st);
    // 对应的监听事件也要确认掉，否则「孤儿记录」会一直挂在缺口页上。
    exec(
        &st,
        "INSERT INTO watch_event (library_id, rel_path, kind, status)
         VALUES (?1, 'a.flac', 'missing', 'open')",
    );
    st.read_only = true;

    let res = api_track_mark_missing(State(st.clone()), AxumPath(1)).await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "只读挂载下标记「文件已失」只改库，不得 403"
    );
    let status: String = st
        .db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row("SELECT status FROM track WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "missing", "标记必须真的落库");
    // 曲目行不能被删：文件可能在移动盘上、可能挂载断了。
    assert_eq!(
        count(&st, "SELECT count(*) FROM track WHERE library_id=?1"),
        1,
        "标记「文件已失」不得删行"
    );
    // 用户可见：标记之后缺口页的孤儿记录必须消失，不能一直挂着。
    let open: i64 = st
        .db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row(
            "SELECT count(*) FROM watch_event WHERE kind='missing' AND status='open'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(open, 0, "标记「文件已失」必须同时确认掉监听事件");
}

/// 只读挂载：删空库只删两表行，不动任何文件，所以不设 403（ADR-0003 / #313）。
///
/// 这条是裁决的直接推论：`delete_track` 会移动文件（进回收站）→ 仍 403；
/// `delete_library` 只删库行 → 放行。两者的差别正是「会不会写文件」。
#[tokio::test]
async fn delete_library_is_allowed_in_read_only_mode() {
    let mut st = state();
    seed_library(&st);
    exec(&st, "DELETE FROM track WHERE library_id=?1");
    st.read_only = true;

    let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "删空库只删元数据行，只读挂载下不得 403"
    );
    assert_eq!(count(&st, "SELECT count(*) FROM library WHERE id=?1"), 0);
    assert_eq!(
        count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
        0
    );
}

/// 删曲目会移动文件（进回收站），只读挂载下必须仍然 403。
///
/// 与上一条成对：证明放行的是「只动元数据」的那一类，闸门本身没被整体拆掉。
#[tokio::test]
async fn delete_track_still_forbidden_in_read_only_mode() {
    let mut st = state();
    seed_library(&st);
    st.read_only = true;

    let res = api_delete_track(State(st.clone()), AxumPath(1)).await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "删曲目要移动文件，只读挂载下必须 403"
    );
    assert_eq!(
        count(&st, "SELECT count(*) FROM track WHERE library_id=?1"),
        1,
        "403 时不得改任何行"
    );
}

/// 删库契约：非空库 409 且**一行不动**（空库才删），清空曲目后
/// `library` 与 `library_root` 都要真的删掉——只删其中一张表就是坏行为。
#[tokio::test]
async fn delete_library_refuses_non_empty_then_removes_library_rows() {
    let st = state();
    seed_library(&st);

    let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(
        res.status(),
        StatusCode::CONFLICT,
        "库里还有曲目时必须 409，不能连曲目一起删"
    );
    assert_eq!(count(&st, "SELECT count(*) FROM library WHERE id=?1"), 1);
    assert_eq!(
        count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
        1,
        "409 分支不得先删库根"
    );
    assert_eq!(
        count(&st, "SELECT count(*) FROM track WHERE library_id=?1"),
        1
    );

    exec(&st, "DELETE FROM track WHERE library_id=?1");

    let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK, "空库应删除成功");
    assert_eq!(
        count(&st, "SELECT count(*) FROM library WHERE id=?1"),
        0,
        "library 行必须删掉"
    );
    assert_eq!(
        count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
        0,
        "library_root 行必须跟着删掉"
    );
}

/// 库根必须由 handler 自己删：生产连接开了 `PRAGMA foreign_keys=ON`，
/// `library_root.library_id ON DELETE CASCADE` 会顺手清掉库根，于是上面那条
/// 断言分不清「handler 删的」与「级联删的」。这里关掉外键按最坏情况验一次。
#[tokio::test]
async fn delete_library_removes_roots_without_foreign_key_cascade() {
    let st = state();
    seed_library(&st);
    exec(&st, "DELETE FROM track WHERE library_id=?1");
    exec_raw(&st, "PRAGMA foreign_keys=OFF");

    let res = api_delete_library(State(st.clone()), AxumPath(LIB)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        count(&st, "SELECT count(*) FROM library_root WHERE library_id=?1"),
        0,
        "库根不能只靠外键级联，handler 自己也要删"
    );
    assert_eq!(count(&st, "SELECT count(*) FROM library WHERE id=?1"), 0);
}
