//! 文件名→标签（nametag）域。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;

use crate::AppState;
use crate::api_err;
#[allow(unused_imports)]
use crate::{
    acoustid, albumsource, automation, config, coversource, discogssource, duplicates,
    encoding_scan, fingerprint, io, jobs, libraries, library_rules, locks, matcher, musicbrainz,
    notify, organize, patches, policy, qqsource, review, scanim, sources, textsource, trash, watch,
};

/// 文件名 → 标签：预览。
///
/// 只算不给：只读 `track.rel_path` 与当前标签快照，不写库、不碰音频文件。
/// 解析结果是猜的（`mt_core::nametag::CONFIDENCE` = 0.5），得让人看过再采纳；
/// 这里只列出可补的空字段（`fillable`）和与现值不同的字段（`conflicts`）。
pub(crate) async fn api_nametag_preview(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = Vec::new();
    for id in ids {
        let rel: Option<String> = conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                r.get(0)
            })
            .ok();
        let Some(rel) = rel else { continue };
        let parsed = mt_core::nametag::parse(&rel);
        let current = mt_db::repo::current_tags(&conn, mt_core::TrackId(id))
            .ok()
            .flatten()
            .unwrap_or_default();
        // 只给出「目标字段当前为空」的那些：低可信来源不该覆盖已有值
        let mut proposed = Vec::new();
        let mut empty = Vec::new();
        for (field, val, cur) in [
            ("artist", parsed.artist.clone(), current.artist.clone()),
            ("album", parsed.album.clone(), current.album.clone()),
            ("title", parsed.title.clone(), current.title.clone()),
            (
                "track_no",
                parsed.track_no.map(|n| n.to_string()),
                current.track_no.map(|n| n.to_string()),
            ),
        ] {
            let Some(to) = val else { continue };
            if cur.is_none() {
                empty.push(serde_json::json!({ "field": field, "from": null, "to": to }));
            } else if cur.as_deref() != Some(to.as_str()) {
                proposed.push(serde_json::json!({
                    "field": field, "from": cur, "to": to, "differs": true
                }));
            }
        }
        items.push(serde_json::json!({
            "track_id": id,
            "rel_path": rel,
            "parsed": {
                "artist": parsed.artist,
                "album": parsed.album,
                "title": parsed.title,
                "track_no": parsed.track_no,
                "rule": parsed.rule,
                "raw": parsed.raw,
            },
            // 可以安全补齐的空字段
            "fillable": empty,
            // 与现有值不同（默认不动，除非显式要求覆盖）
            "conflicts": proposed,
        }));
    }
    Json(serde_json::json!({ "items": items })).into_response()
}

/// 文件名 → 标签：采纳。
///
/// 走 `accept_proposal`（唯一写库入口，ADR-0001），所以一样有标签级版本记录、
/// 一样受字段锁约束。`overwrite=false`（默认）时只补空字段——
/// 文件名推断是低可信来源，不该覆盖用户已有的值。
/// 只写库不碰音频文件（ADR-0001）；要落文件走「写入文件」。
pub(crate) async fn api_nametag_apply(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    let overwrite = req
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let mut applied = 0i64;
    let mut skipped = 0i64;
    let mut failed = 0i64;
    let mut items = Vec::new();
    for id in ids {
        let (rel, current): (String, mt_core::TagSet) = {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(rel) =
                conn.query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
            else {
                continue;
            };
            let cur = mt_db::repo::current_tags(&conn, mt_core::TrackId(id))
                .ok()
                .flatten()
                .unwrap_or_default();
            (rel, cur)
        };
        let parsed = mt_core::nametag::parse(&rel);
        let mut changes = Vec::new();
        for (field, val, cur) in [
            ("artist", parsed.artist.clone(), current.artist.clone()),
            ("album", parsed.album.clone(), current.album.clone()),
            ("title", parsed.title.clone(), current.title.clone()),
            (
                "track_no",
                parsed.track_no.map(|n| n.to_string()),
                current.track_no.map(|n| n.to_string()),
            ),
        ] {
            let Some(to) = val else { continue };
            if cur.is_none() || (overwrite && cur.as_deref() != Some(to.as_str())) {
                changes.push(mt_api::FieldChangeDto {
                    field: field.to_string(),
                    from: cur,
                    to: Some(to),
                });
            }
        }
        if changes.is_empty() {
            skipped += 1;
            continue;
        }
        let req = mt_api::PatchRequest {
            track_id: id as i32,
            changes,
            // 用户显式采纳 → 手动来源（不走分级），但仍受字段锁约束
            source: mt_api::ConfirmSourceDto::User,
            request_id: Some(format!("nametag-{id}")),
            confidence: None,
        };
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        match patches::accept_proposal(&conn, &req, Some("name-to-tag")) {
            Ok(dto) => {
                if dto.outcome == "written" {
                    applied += 1;
                } else {
                    skipped += 1;
                }
                items.push(serde_json::json!({
                    "track_id": id, "outcome": dto.outcome, "skipped": dto.skipped
                }));
            }
            Err(e) => {
                failed += 1;
                items.push(serde_json::json!({
                    "track_id": id, "outcome": "failed", "error": e.to_string()
                }));
            }
        }
    }
    Json(serde_json::json!({
        "ok": true, "applied": applied, "skipped": skipped, "failed": failed, "items": items
    }))
    .into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    /// 与解析结果一致的完整标签：用来验证「已有值不被默认覆盖」。
    fn seed_tags() -> mt_core::TagSet {
        mt_core::TagSet {
            artist: Some("周杰伦".into()),
            title: Some("旧标题".into()),
            track_no: Some(3),
            ..Default::default()
        }
    }

    /// 内存库 + 一条曲目（`03 - 周杰伦 - 晴天.flac` → artist/title/track_no = 3）。
    ///
    /// `seed` 给出时同时写 `tag` 行与一份标签快照：handler 的「现值」读
    /// `current_tags`（tag_version），而 `accept_proposal` 的基线读 `tag` 行，
    /// 两者必须一致，测试才不会因两边不同步而误判。
    fn state(seed: Option<mt_core::TagSet>, read_only: bool) -> AppState {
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
            "INSERT INTO track (id, library_id, rel_path, path_key)
             VALUES (1, 1, '03 - 周杰伦 - 晴天.flac', '03 - 周杰伦 - 晴天.flac')",
            [],
        )
        .unwrap();
        if let Some(tags) = seed {
            conn.execute(
                "INSERT INTO tag (track_id, artist, title, track_no) VALUES (1, ?1, ?2, ?3)",
                params![tags.artist, tags.title, tags.track_no.map(i64::from)],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag_version (track_id, tags_hash, tags_json) VALUES (1, 'seed', ?1)",
                params![mt_db::tags_json(&tags).unwrap()],
            )
            .unwrap();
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
        conn.query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
            .unwrap()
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
        let st = state(None, false);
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
            item["parsed"]["raw"], "03 - 周杰伦 - 晴天.flac",
            "原始文件名要保留"
        );
        assert_eq!(item["parsed"]["artist"], "周杰伦");
        assert_eq!(item["parsed"]["title"], "晴天");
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

        // 只算不给：预览不得落任何标签/版本行。
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let versions: i64 = conn
            .query_row("SELECT count(*) FROM tag_version", [], |r| r.get(0))
            .unwrap();
        let tags: i64 = conn
            .query_row("SELECT count(*) FROM tag", [], |r| r.get(0))
            .unwrap();
        assert_eq!((versions, tags), (0, 0), "预览必须是只读的");
    }

    /// 契约：与现值不同的字段进 `conflicts`（预览不替用户决定覆盖）。
    #[tokio::test]
    async fn preview_puts_differing_values_into_conflicts() {
        let st = state(Some(seed_tags()), false);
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
        assert_eq!(conflicts[0]["to"], "晴天");
        assert_eq!(conflicts[0]["differs"], true);
    }

    /// 契约：apply 默认 `overwrite=false`——已有 title 不动，整曲计入 skipped，
    /// 不追加版本行。
    #[tokio::test]
    async fn apply_default_keeps_existing_title_and_counts_skipped() {
        let st = state(Some(seed_tags()), false);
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
        let st = state(Some(seed_tags()), false);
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
        assert_eq!(cur.title.as_deref(), Some("晴天"), "覆盖后读回新标题");
        assert_eq!(cur.artist.as_deref(), Some("周杰伦"));
        assert_eq!(cur.track_no, Some(3));
        assert_eq!(version_count(&st), 2, "写入必须追加版本行（append-only）");

        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let row_title: Option<String> = conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(row_title.as_deref(), Some("晴天"), "tag 行要同步更新");
    }

    /// 契约：`st.read_only` 时采纳必须 403（只读挂载闸门），且不写库。
    #[tokio::test]
    async fn apply_in_read_only_mode_is_forbidden_and_writes_nothing() {
        let st = state(Some(seed_tags()), true);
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
}
