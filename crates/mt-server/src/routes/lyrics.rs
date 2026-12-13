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
    /// 已记录的歌词来源（extras `LyricsSource`）。
    source: Option<String>,
}

fn ctx(conn: &rusqlite::Connection, track_id: i64) -> Option<LyricCtx> {
    conn.query_row(
        "SELECT g.title, g.artist, g.album, t.duration_sec, g.lyrics, g.extras_json
         FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
        params![track_id],
        |r| {
            let extras: Option<String> = r.get(5)?;
            let source = extras
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| v.get("LyricsSource")?.as_str().map(str::to_string));
            Ok(LyricCtx {
                title: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                artist: r.get(1)?,
                album: r.get(2)?,
                duration: r.get::<_, Option<i64>>(3)?.map(|d| d as f64),
                current: r.get(4)?,
                source,
            })
        },
    )
    .ok()
}

const CACHE_TTL_SECS: i64 = 7 * 24 * 3600;

/// GET /api/tracks/{id}/lyrics/search
pub(crate) async fn api_lyrics_search(State(st): State<AppState>, Path(id): Path<i64>) -> Response {
    let (c, cached) = {
        let conn = match st.db.lock() {
            Ok(c) => c,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
        let Some(c) = ctx(&conn, id) else {
            return api_err(StatusCode::NOT_FOUND, 1, "曲目不存在");
        };
        let url = crate::lyricsource::build_url(
            c.artist.as_deref(),
            &c.title,
            c.album.as_deref(),
            c.duration,
        );
        let cached = url.as_deref().and_then(|u| {
            conn.query_row(
                "SELECT body, fetched_at FROM http_cache WHERE url=?1",
                params![u],
                |r| {
                    let body: Vec<u8> = r.get(0)?;
                    let at: i64 = r.get(1)?;
                    Ok((body, at))
                },
            )
            .ok()
        });
        (c, cached)
    };
    let Some(url) = crate::lyricsource::build_url(
        c.artist.as_deref(),
        &c.title,
        c.album.as_deref(),
        c.duration,
    ) else {
        return Json(mt_api::LyricsSearchDto { items: Vec::new() }).into_response();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if let Some((body, at)) = cached
        && now.saturating_sub(at) < CACHE_TTL_SECS
        && let Ok(text) = String::from_utf8(body)
        && let Ok(items) = crate::lyricsource::parse(&text)
    {
        return Json(mt_api::LyricsSearchDto { items }).into_response();
    }

    let body = match crate::lyricsource::fetch(&url) {
        Ok(b) => b,
        Err(e) => return api_err(StatusCode::BAD_GATEWAY, 1, e),
    };
    let items = match crate::lyricsource::parse(&body) {
        Ok(v) => v,
        Err(e) => return api_err(StatusCode::BAD_GATEWAY, 1, e),
    };
    if let Ok(conn) = st.db.lock() {
        let _ = conn.execute(
            "INSERT INTO http_cache (url, body, etag, fetched_at) VALUES (?1, ?2, NULL, ?3)
             ON CONFLICT(url) DO UPDATE SET body=excluded.body, fetched_at=excluded.fetched_at",
            params![url, body.as_bytes(), now],
        );
    }
    Json(mt_api::LyricsSearchDto { items }).into_response()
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
    let mut changes = vec![mt_api::FieldChangeDto {
        field: "lyrics".to_string(),
        from: c.current,
        to: Some(lyrics),
    }];
    if let Some(cid) = req.candidate_id {
        changes.push(mt_api::FieldChangeDto {
            field: "extra:LyricsSource".to_string(),
            from: c.source,
            to: Some(format!("{source}:{cid}")),
        });
    }
    let patch = mt_api::PatchRequest {
        track_id: id as i32,
        changes,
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
