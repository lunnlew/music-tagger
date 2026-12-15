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
/// 只算不给：只读 `track.rel_path` 与当前标签，不写库、不碰音频文件。
/// 解析结果是猜的（`mt_core::nametag::CONFIDENCE` = 0.5），得让人看过再采纳；
/// 这里只列出可补的空字段（`fillable`）和与现值不同的字段（`conflicts`）。
///
/// 「现值」必须与采纳的写入基线**同源**（#314）：两处都读 `tag` 行
/// （`repo::current_tags_from_tag_row`，ADR-0001 的库里真值）。扫描推断值只写
/// `tag` 行、不建 `tag_version`，而真实库 99.6% 曲目是这种状态；预览若改读版本快照，
/// 就会把库里已经显示的值全报成「可补」，用户点采纳却只得到 noop。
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
        // #314：现值与采纳的写入基线同源（tag 行），不再读 tag_version 快照。
        let current = mt_db::repo::current_tags_from_tag_row(&conn, mt_core::TrackId(id))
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
            // #314：现值口径与预览、与 accept_proposal 的写入基线一致（tag 行）。
            let cur = mt_db::repo::current_tags_from_tag_row(&conn, mt_core::TrackId(id))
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
            margin: None,
            origin: None,
            batch_id: None,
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
#[path = "nametag_tests.rs"]
mod tests;
