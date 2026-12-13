//! 批量操作（batch）域：actions/preview/run + 解析。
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

pub(crate) async fn api_batch_actions() -> Response {
    Json(serde_json::json!({
        "fields": [
            { "key": "title", "label": "标题" },
            { "key": "artist", "label": "艺术家" },
            { "key": "album_artist", "label": "专辑艺术家" },
            { "key": "album", "label": "专辑" },
            { "key": "genre", "label": "流派" },
            { "key": "composer", "label": "作曲" },
            { "key": "lyricist", "label": "作词" },
            { "key": "comment", "label": "备注" }
        ],
        "ops": [
            { "op": "replace", "label": "替换文字", "needs_field": true,
              "params": ["from", "to"] },
            { "op": "case", "label": "改大小写", "needs_field": false,
              "params": ["mode"], "modes": ["lower", "upper", "title", "sentence"] },
            { "op": "trim", "label": "去首尾空白", "needs_field": false,
              "params": ["collapse_spaces"] },
            { "op": "set", "label": "设为固定值", "needs_field": true, "params": ["value"] },
            { "op": "clear", "label": "清空", "needs_field": true, "params": [] },
            { "op": "reparse", "label": "按文件名补空字段", "needs_field": false, "params": [] }
        ],
        "max_tracks": BATCH_MAX_TRACKS,
    }))
    .into_response()
}

/// 单次批量最多处理多少首。超过请分批：同步执行，没有进度条，
/// 几千首会让人以为卡死。（job 化留 V1.1）
pub(crate) const BATCH_MAX_TRACKS: usize = 500;

pub(crate) fn parse_batch_req(
    req: &serde_json::Value,
) -> Result<(Vec<i64>, Vec<mt_core::batch::BatchAction>), String> {
    let ids: Vec<i64> = req
        .get("track_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("缺少 track_ids".into());
    }
    if ids.len() > BATCH_MAX_TRACKS {
        return Err(format!(
            "一次最多 {BATCH_MAX_TRACKS} 首（选了 {} 首），请分批",
            ids.len()
        ));
    }
    let actions: Vec<mt_core::batch::BatchAction> = req
        .get("actions")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| format!("动作格式不对：{e}"))?
        .unwrap_or_default();
    if actions.is_empty() {
        return Err("缺少 actions".into());
    }
    Ok((ids, actions))
}

/// 批量动作预览：只算不给。
pub(crate) async fn api_batch_preview(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let (ids, actions) = match parse_batch_req(&req) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
    };
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut total_changes = 0usize;
    let mut will_change = 0usize;
    let mut samples = Vec::new();
    let mut errors = Vec::new();
    for id in &ids {
        let Ok(rel) = conn.query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
            r.get::<_, String>(0)
        }) else {
            continue;
        };
        let cur = mt_db::repo::current_tags(&conn, mt_core::TrackId(*id))
            .ok()
            .flatten()
            .unwrap_or_default();
        match mt_core::batch::apply_actions(&rel, &cur, &actions) {
            Ok(changes) => {
                if changes.is_empty() {
                    continue;
                }
                will_change += 1;
                total_changes += changes.len();
                if samples.len() < 5 {
                    samples.push(serde_json::json!({
                        "track_id": id,
                        "rel_path": rel,
                        "changes": changes.iter().map(|c| serde_json::json!({
                            "field": c.field.key(),
                            "from": c.from,
                            "to": c.to,
                        })).collect::<Vec<_>>(),
                    }));
                }
            }
            Err(e) => errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() })),
        }
    }
    Json(serde_json::json!({
        "selected": ids.len(),
        "will_change": will_change,
        "total_changes": total_changes,
        "samples": samples,
        "errors": errors,
    }))
    .into_response()
}

/// 批量动作执行。逐首走 `accept_proposal`（唯一写库入口，ADR-0001），
/// 所以每首一个标签级版本、失败只影响那首、字段锁一样生效。
///
/// 只读挂载下**放行**（ADR-0003）：本 handler 只改库内行并置 `pending_write`，
/// 不写也不移动音频文件；与「接受建议」同族，不该被只读闸门拦。
pub(crate) async fn api_batch_run(
    State(st): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let (ids, actions) = match parse_batch_req(&req) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, 2, e),
    };
    // 每次调用一个唯一 token。
    //
    // 之前 request_id 写成 `batch-{曲目id}-{动作数}`，同一批曲目**第二次**执行
    // 会撞上上一次的 key，命中 accept_proposal 的幂等缓存 —— 直接返回上次结果，
    // 连写都不写。表现就是「批量说成功了，但一个字段都没变」，
    // 而且字段锁/分级拦截也被这个缓存绕过去了。
    static BATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let run_token = format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        BATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut applied = 0i64;
    let mut skipped = 0i64;
    let mut failed = 0i64;
    let mut locked_fields = 0i64;
    let mut errors = Vec::new();
    for id in ids {
        let (rel, cur) = {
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
        let changes = match mt_core::batch::apply_actions(&rel, &cur, &actions) {
            Ok(c) => c,
            Err(e) => {
                failed += 1;
                if errors.len() < 10 {
                    errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                }
                continue;
            }
        };
        if changes.is_empty() {
            skipped += 1;
            continue;
        }
        let preq = mt_api::PatchRequest {
            track_id: id as i32,
            changes: changes
                .iter()
                .map(|c| mt_api::FieldChangeDto {
                    field: c.field.key(),
                    from: c.from.clone(),
                    to: c.to.clone(),
                })
                .collect(),
            // 用户显式发起的批量动作 → 手动来源（不走分级），但字段锁照样拦
            source: mt_api::ConfirmSourceDto::User,
            request_id: Some(format!("batch-{run_token}-{id}")),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        };
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 批量动作 = 用户显式发起 → **接受建议**语义：只写数据库（ADR-0001），
        // 每首一个标签级版本、字段锁照样生效；要落文件再走「写入文件」。
        match patches::accept_proposal(&conn, &preq, Some("batch")) {
            Ok(dto) => {
                if dto.outcome == "written" {
                    applied += 1;
                } else {
                    skipped += 1;
                }
                locked_fields += dto
                    .skipped
                    .iter()
                    .filter(|s| s.reason.starts_with("locked"))
                    .count() as i64;
            }
            Err(e) => {
                failed += 1;
                if errors.len() < 10 {
                    errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                }
            }
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "applied": applied,
        "skipped": skipped,
        "failed": failed,
        "locked_fields": locked_fields,
        "errors": errors,
    }))
    .into_response()
}
