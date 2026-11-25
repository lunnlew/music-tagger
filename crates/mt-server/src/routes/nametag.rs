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
/// 走 `apply_patch`（唯一的写入路径，I10），所以一样有版本记录、一样受
/// 字段锁约束。`overwrite=false`（默认）时只补空字段——
/// 文件名推断是低可信来源，不该覆盖用户已有的值。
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
        match patches::apply_patch_with_origin(
            &conn,
            &st.data_dir,
            st.music_dir.as_deref(),
            &req,
            Some("name-to-tag"),
        ) {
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
