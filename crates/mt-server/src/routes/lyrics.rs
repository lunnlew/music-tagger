//! 歌词候选与写库（#1029）：LRCLIB 查询 → 用户选中 → ConfirmedPatch 写库。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::params;

use crate::AppState;
use crate::api_err;

#[derive(Debug, Clone)]
struct LyricCtx {
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration: Option<f64>,
    current: Option<String>,
}

fn ctx(conn: &rusqlite::Connection, track_id: i64) -> Option<LyricCtx> {
    conn.query_row(
        "SELECT g.title, g.artist, g.album, t.duration_sec, g.lyrics
         FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
        params![track_id],
        |r| {
            Ok(LyricCtx {
                title: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                artist: r.get(1)?,
                album: r.get(2)?,
                duration: r.get::<_, Option<i64>>(3)?.map(|d| d as f64),
                current: r.get(4)?,
            })
        },
    )
    .ok()
}

/// GET /api/tracks/{id}/lyrics/search
pub(crate) async fn api_lyrics_search(State(st): State<AppState>, Path(id): Path<i64>) -> Response {
    let conn = match st.db.lock() {
        Ok(c) => c,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let Some(c) = ctx(&conn, id) else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    drop(conn);
    match crate::lyricsource::search(
        c.artist.as_deref(),
        &c.title,
        c.album.as_deref(),
        c.duration,
    ) {
        Ok(items) => Json(mt_api::LyricsSearchDto { items }).into_response(),
        Err(e) => api_err(StatusCode::BAD_GATEWAY, 1, e),
    }
}

/// POST /api/tracks/{id}/lyrics/apply
pub(crate) async fn api_lyrics_apply(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<mt_api::LyricsApplyReq>,
) -> Response {
    let lyrics = req.lyrics.trim().to_string();
    if lyrics.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "歌词为空");
    }
    if lyrics.len() > 512 * 1024 {
        return api_err(StatusCode::BAD_REQUEST, 2, "歌词过长");
    }
    let conn = match st.db.lock() {
        Ok(c) => c,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    let Some(c) = ctx(&conn, id) else {
        return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
    };
    let source = req.source.as_deref().unwrap_or("lrclib").trim();
    let hash = mt_core::stable_fnv1a(&lyrics);
    let patch = mt_api::PatchRequest {
        track_id: id as i32,
        changes: vec![mt_api::FieldChangeDto {
            field: "lyrics".to_string(),
            from: c.current,
            to: Some(lyrics),
        }],
        source: mt_api::ConfirmSourceDto::User,
        request_id: Some(format!("lyrics-{id}-{hash}")),
        confidence: None,
        margin: None,
        origin: Some("lyrics".to_string()),
        batch_id: None,
    };
    match crate::patches::accept_proposal_with_conflicts(&conn, &patch, Some(source), &[], None) {
        Ok(out) => Json(serde_json::json!({
            "ok": true,
            "outcome": out.outcome,
            "version_id": out.version_id,
            "fields": out.fields,
        }))
        .into_response(),
        Err(e) => api_err(StatusCode::BAD_REQUEST, 1, e.to_string()),
    }
}
