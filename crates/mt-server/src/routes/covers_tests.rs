//! 从 `covers.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;

fn db() -> rusqlite::Connection {
    let conn = mt_db::open_migrated(":memory:").unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
        [],
    )
    .unwrap();
    conn
}

fn track(conn: &rusqlite::Connection, id: i64, cover_at: Option<i64>, embedded: Option<i64>) {
    conn.execute(
        "INSERT INTO track (id, library_id, path_key, rel_path, cover_at, cover_embedded)
         VALUES (?1, 1, ?1, ?1, ?2, ?3)",
        params![id, cover_at, embedded],
    )
    .unwrap();
}

/// P5：GET `/api/tracks/{id}/cover/candidates` 对不存在的曲目回 404「曲目不存在」，
/// 而不是把「曲目不存在」说成 400「曲目没有专辑名」；存在的曲目缺专辑仍回 400。
#[tokio::test]
async fn cover_candidates_404_for_nonexistent_track_400_for_missing_album() {
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use std::sync::Arc;
    use tower::ServiceExt;

    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test")
        .join(format!("mt-covers-candidates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).expect("migrated db");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, '占位库', '/<LOCAL_WORK>')",
        [],
    )
    .expect("library");
    track(&conn, 2, None, None);
    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(crate::Auth::new(Some("t".into()), None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let app = crate::routes::build(state);
    let get = |id: i64| {
        app.clone().oneshot(
            HttpRequest::get(format!("/api/tracks/{id}/cover/candidates"))
                .header("authorization", "Bearer t")
                .body(Body::empty())
                .expect("request"),
        )
    };

    let res = get(999_999_999).await.expect("response");
    assert_eq!(res.status(), StatusCode::NOT_FOUND, "不存在的曲目应回 404");
    let body = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .expect("body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
    assert!(
        json["message"]
            .as_str()
            .is_some_and(|m| m.contains("曲目不存在")),
        "错误信息应说明曲目不存在：{json:?}"
    );

    let res = get(2).await.expect("response");
    assert_eq!(
        res.status(),
        StatusCode::BAD_REQUEST,
        "存在的曲目缺专辑仍是 400"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F10：只挑「传入批次里 + 真缺封面」的曲目；全表其它曲目一律不碰。
#[test]
fn missing_cover_selection_only_returns_requested_and_really_missing() {
    let conn = db();
    track(&conn, 1, None, None); // 缺封面 → 要
    track(&conn, 2, Some(1000), None); // 已有封面 → 不要
    track(&conn, 3, None, Some(1)); // 有内嵌封面 → 不要
    track(&conn, 4, None, None); // 缺封面，但不在本批 → 不要

    let got = select_missing_cover_ids(&conn, &[1, 2, 3]).unwrap();
    assert_eq!(got, vec![1], "只该返回本批里真缺封面的曲目");
}

/// F10：批次大于 SQLite 绑定变量上限时要分批，且不重不漏。
#[test]
fn missing_cover_selection_handles_large_batches() {
    let conn = db();
    for id in 1..=1000i64 {
        track(&conn, id, None, None);
    }
    let ids: Vec<i64> = (1..=1000).collect();
    let got = select_missing_cover_ids(&conn, &ids).unwrap();
    let mut sorted = got.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ids, "分批过滤后要一个不少");
}

/// 「没有内嵌标签」不是服务端错误：wma（ASF Content Description 为空）
/// 读封面应返回 cover_front=0，而不是 500（D3）。
#[test]
fn no_tag_formats_are_not_server_errors() {
    for msg in [
        "读取失败: No format could be determined from the provided file",
        "unsupported format",
        "文件没有可识别的标签",
    ] {
        assert!(is_no_readable_tags(msg), "{msg}");
    }
    assert!(!is_no_readable_tags("Permission denied"));
}

/// 文件不可达（离线根、被移走）应映射成 404，不是 500。
#[test]
fn missing_paths_map_to_not_found() {
    for msg in [
        "读取失败: 系统找不到指定的路径。 (os error 3)",
        "读取失败: 系统找不到指定的文件。 (os error 2)",
        "No such file or directory",
    ] {
        assert!(is_missing_file(msg), "{msg}");
    }
    assert!(!is_missing_file("No format could be determined"));
}
