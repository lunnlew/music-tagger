//! 影子汇总路由（#795 裁决 C）：`GET /api/libraries/{id}/shadow-report`。
//!
//! 只读：handler 只做一次 SELECT（`shadow_report::collect`），
//! 唯一写入是 data dir 下 `<data>/shadow/*.json` 的报告副本。

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};

use crate::shadow_report;
use crate::{AppState, api_err};

/// 对一个库现算影子汇总，落一份报告文件，并把它返回给界面。
///
/// 落盘失败不让请求失败：界面要的是那行数字，文件只是「可复核」的副本。
pub(crate) async fn api_library_shadow_report(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    // 库不存在 → 404：报告是对「指定库」的结论，不能拿 0 条冒充「这库没有问题」。
    let exists = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT 1 FROM library WHERE id=?1", [id], |_| Ok(()))
            .is_ok()
    };
    if !exists {
        return api_err(StatusCode::NOT_FOUND, 1, "曲库不存在");
    }
    let report = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        shadow_report::collect(&conn, id, shadow_report::now_unix())
    };
    match report {
        Ok(report) => {
            if let Err(e) = shadow_report::write_report(&st.data_dir, &report) {
                tracing::warn!(
                    target: "mt_server::shadow_report",
                    error = %e,
                    "影子汇总报告落盘失败（界面仍按内存结果展示）"
                );
            }
            Json(report).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只跑这个 handler 的最小 `AppState`；`data_dir` 用临时目录（报告要真落盘）。
    fn state(dir: &std::path::Path) -> AppState {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        AppState {
            data_dir: dir.to_path_buf(),
            db_path: std::path::PathBuf::from(":memory:"),
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mt-shadow-route-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn exec(st: &AppState, sql: &str, args: impl rusqlite::Params) {
        st.db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(sql, args)
            .unwrap();
    }

    /// 净库：两个库，各一首曲目（用于「另一库的记录不能混进来」）。
    fn seed(st: &AppState) {
        st.db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute_batch(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'A', '/a'), (2, 'B', '/b');
                 INSERT INTO track (id, library_id, path_key, rel_path) VALUES
                   (11, 1, 'a1', 'a1.flac'),
                   (12, 1, 'a2', 'a2.flac'),
                   (13, 1, 'a3', 'a3.flac'),
                   (21, 2, 'b1', 'b1.flac');",
            )
            .unwrap();
    }

    /// 一份 payload：`album_shadow` 就是批量路径贴进去的那份 `album_shadow::Report`。
    fn payload(album: &str, artist: &str, tracks: usize, moved: usize, unmatched: usize) -> String {
        serde_json::json!({
            "ok": true,
            "proposals": [],
            "album_shadow": {
                "album": album,
                "album_artist": artist,
                "tracks": tracks,
                "paired": tracks - moved - unmatched,
                "moved": moved,
                "unmatched": unmatched,
                "changed": moved + unmatched,
                "samples": [],
            }
        })
        .to_string()
    }

    async fn call(st: &AppState, id: i64) -> (StatusCode, serde_json::Value) {
        let res = api_library_shadow_report(State(st.clone()), AxumPath(id)).await;
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), 1_000_000)
            .await
            .unwrap();
        (status, serde_json::from_slice(body.as_ref()).unwrap())
    }

    /// 只汇总指定的库；同组多份副本去重；报告真的落到 `<data>/shadow/latest.json`。
    #[tokio::test]
    async fn report_aggregates_only_the_requested_library_and_writes_latest() {
        let dir = temp_dir("agg");
        let st = state(&dir);
        seed(&st);
        // 库 1 的两首同组（同一份报告的两个副本）+ 另一组；库 2 也有影子记录。
        exec(
            &st,
            "INSERT INTO scrape_proposal (track_id, status, payload) VALUES (11, 'pending', ?1)",
            [payload("叶惠美", "周杰伦", 4, 2, 1)],
        );
        exec(
            &st,
            "INSERT INTO scrape_proposal (track_id, status, payload) VALUES (12, 'pending', ?1)",
            [payload("叶惠美", "周杰伦", 4, 2, 1)],
        );
        exec(
            &st,
            "INSERT INTO scrape_proposal (track_id, status, payload) VALUES (21, 'pending', ?1)",
            [payload("七里香", "周杰伦", 2, 0, 1)],
        );
        // 坏 payload（历史数据 / 手工改库）：整份报告不能因此 500，只能跳过这一行。
        // SQL 侧的 `json_valid` 挡这道；缺了它 `json_extract` 会抛错，页面那行直接失败。
        exec(
            &st,
            "INSERT INTO scrape_proposal (track_id, status, payload) VALUES (13, 'pending', ?1)",
            ["not json".to_string()],
        );

        let (status, json) = call(&st, 1).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["library_id"], 1);
        assert_eq!(json["groups"], 1, "库 2 的记录不能混进来：{json}");
        assert_eq!(json["tracks"], 4);
        assert_eq!(json["changed"], 3);
        assert_eq!(json["moved"], 2);
        assert_eq!(json["unmatched"], 1);
        assert_eq!(
            json["legacy_errors"],
            serde_json::Value::Null,
            "真实库没有期望值，现行错误数只能是 null：{json}"
        );
        assert_eq!(json["items"][0]["album"], "叶惠美");

        let latest = std::fs::read_to_string(dir.join("shadow").join("latest.json")).unwrap();
        assert!(
            latest.contains("mt-server/shadow-report/v1"),
            "latest.json 必须是这份报告：{latest}"
        );
        // 同一秒内再请求一次也只是覆盖同名文件，不会堆积。
        let (status, _) = call(&st, 1).await;
        assert_eq!(status, StatusCode::OK);
        let stamps = std::fs::read_dir(dir.join("shadow"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "latest.json")
            .count();
        assert!(stamps <= 2, "同一秒内的重复请求不应无限堆积：{stamps} 份");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 验收 2：跑完前后 `track` / `scrape_proposal` / `tag_version` 的行数与内容都没变。
    #[tokio::test]
    async fn recompute_is_read_only_for_track_proposal_and_version_rows() {
        let dir = temp_dir("ro");
        let st = state(&dir);
        seed(&st);
        exec(
            &st,
            "INSERT INTO scrape_proposal (track_id, status, payload) VALUES (11, 'pending', ?1)",
            [payload("叶惠美", "周杰伦", 4, 2, 1)],
        );
        exec(
            &st,
            "INSERT INTO tag_version (track_id, tags_hash, tags_json, created_at) VALUES (11, 'h', '{}', 1)",
            [],
        );

        let snapshot = |st: &AppState| -> (i64, i64, i64, String) {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let count = |table: &str| -> i64 {
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                    .unwrap()
            };
            let payload: String = conn
                .query_row(
                    "SELECT payload FROM scrape_proposal WHERE track_id=11",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            (
                count("track"),
                count("scrape_proposal"),
                count("tag_version"),
                payload,
            )
        };

        let before = snapshot(&st);
        let (status, _) = call(&st, 1).await;
        assert_eq!(status, StatusCode::OK);
        let after = snapshot(&st);
        assert_eq!(
            before, after,
            "影子汇总必须严格只读：{before:?} → {after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 库不存在 → 404，不能拿 0 条报告冒充「这库没问题」。
    #[tokio::test]
    async fn unknown_library_is_not_found() {
        let dir = temp_dir("404");
        let st = state(&dir);
        seed(&st);
        let (status, json) = call(&st, 999).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
        assert!(!dir.join("shadow").exists(), "404 不该顺手写报告文件");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
