//! Sidecar 导出（#1025）：把库里的标签写成 `album.nfo` / `<stem>.mt.json` / `<stem>.lrc`。
//!
//! 只写**派生文件**，不改音频、不建版本；所有权哈希存 `preference`，用户改过的文件
//! 下次导出会被跳过。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::jobs::{JobCtl, JobError};

#[derive(Debug, Deserialize)]
pub(crate) struct SidecarExportReq {
    track_ids: Vec<i64>,
}

/// 导出选中曲目的同目录 sidecar。写文件动作 ⇒ 只读模式 403（ADR-0003）。
///
/// 大批量导出走后台任务：文件 I/O 在 `spawn_blocking` 里，任务中心可见进度/可取消。
pub(crate) async fn api_sidecar_export(
    State(st): State<AppState>,
    Json(req): Json<SidecarExportReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "只读模式：导出 sidecar 会写文件");
    }
    let ids: Vec<i64> = req.track_ids.into_iter().take(500).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "没有选中曲目");
    }
    let db_path = st.db_path.clone();
    let data_dir = st.data_dir.clone();
    let music_dir = st.music_dir.clone();
    let total = ids.len() as i64;
    let spawned = st
        .jobs
        .spawn("sidecar-export", total, move |ctl| async move {
            let ctl_block = ctl.clone();
            let result = tokio::task::spawn_blocking(move || {
                export_sync(&db_path, &data_dir, music_dir.as_deref(), &ids, &ctl_block)
            })
            .await;
            match result {
                Ok(Ok(report)) => {
                    ctl.set_payload(&report.to_string());
                    Ok(())
                }
                Ok(Err(e)) if e == "cancelled" => Err(JobError::Cancelled),
                Ok(Err(e)) => Err(JobError::Db(e)),
                Err(e) => Err(JobError::Db(e.to_string())),
            }
        });
    match spawned {
        Ok(job_id) => Json(serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "albums": total,
        }))
        .into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

fn export_sync(
    db_path: &Path,
    data_dir: &Path,
    music_dir: Option<&Path>,
    ids: &[i64],
    ctl: &JobCtl,
) -> Result<serde_json::Value, String> {
    let conn = mt_db::open_migrated(db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
    let mut groups: BTreeMap<PathBuf, Vec<(i64, mt_core::TagSet)>> = BTreeMap::new();
    let mut missing = Vec::new();
    for id in ids {
        let Some(path) = crate::patches::resolve_path(&conn, *id, music_dir) else {
            missing.push(serde_json::json!({"track_id": id, "reason": "path_unresolved"}));
            continue;
        };
        let Some(dir) = path.parent() else {
            missing.push(serde_json::json!({"track_id": id, "reason": "no_parent"}));
            continue;
        };
        if !dir.is_dir() {
            missing.push(serde_json::json!({
                "track_id": id,
                "path": path.to_string_lossy(),
                "reason": "dir_missing",
            }));
            continue;
        }
        let tags = load_tags(&conn, *id);
        groups
            .entry(dir.to_path_buf())
            .or_default()
            .push((*id, tags));
    }
    ctl.set_total(groups.len() as i64);

    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut albums = 0usize;
    for (dir, mut tracks) in groups {
        while ctl.is_paused() {
            if ctl.is_cancelled() {
                return Err("cancelled".to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if ctl.is_cancelled() {
            return Err("cancelled".to_string());
        }
        tracks.sort_by_key(|(_, t)| t.track_no.unwrap_or(u32::MAX));
        let album_tag = tracks
            .iter()
            .find(|(_, t)| t.album.as_deref().is_some_and(|a| !a.trim().is_empty()))
            .map(|(_, t)| t)
            .unwrap_or(&tracks[0].1);
        let album = mt_sidecar::AlbumTrack {
            title: album_tag.album.clone(),
            artist: album_tag
                .album_artist
                .clone()
                .or_else(|| album_tag.artist.clone()),
            album: album_tag.album.clone(),
            track_no: None,
            year: album_tag.year,
            genre: album_tag.genre.clone(),
            lyrics: None,
        };
        let tag_list: Vec<mt_core::TagSet> = tracks.iter().map(|(_, t)| t.clone()).collect();
        let cover = tracks.first().and_then(|(id, _)| read_cover(data_dir, *id));
        let previous = load_hashes(&conn, &dir);
        let (report, next) = mt_sidecar::sync_sidecars(
            &dir,
            &album,
            &tag_list,
            cover.as_ref().map(|(n, b)| (n.as_str(), b.as_slice())),
            &previous,
        );
        save_hashes(&conn, &dir, &next);
        albums += 1;
        written.extend(
            report
                .written
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned()),
        );
        skipped.extend(report.skipped.into_iter().map(|(p, why)| {
            serde_json::json!({
                "path": p.to_string_lossy(),
                "reason": match why {
                    mt_sidecar::SkipReason::UserModified => "user_modified",
                    mt_sidecar::SkipReason::NoContent => "no_content",
                },
            })
        }));
        ctl.advance(1);
    }

    Ok(serde_json::json!({
        "ok": true,
        "albums": albums,
        "written": written,
        "skipped": skipped,
        "missing": missing,
    }))
}

fn load_tags(conn: &rusqlite::Connection, track_id: i64) -> mt_core::TagSet {
    mt_db::current_tags(conn, mt_core::TrackId(track_id))
        .ok()
        .flatten()
        .or_else(|| {
            mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id))
                .ok()
                .flatten()
        })
        .unwrap_or_default()
}

fn read_cover(data_dir: &Path, track_id: i64) -> Option<(String, Vec<u8>)> {
    let dir = data_dir.join("covers");
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let path = dir.join(format!("{track_id}.{ext}"));
        if path.is_file()
            && let Ok(bytes) = std::fs::read(&path)
        {
            let name = if ext == "jpeg" {
                "cover.jpg".to_string()
            } else {
                format!("cover.{ext}")
            };
            return Some((name, bytes));
        }
    }
    None
}

fn hash_key(dir: &Path) -> String {
    format!(
        "sidecar.hash.{}",
        mt_core::stable_fnv1a(&dir.to_string_lossy())
    )
}

fn load_hashes(conn: &rusqlite::Connection, dir: &Path) -> HashMap<String, String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        rusqlite::params![hash_key(dir)],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .and_then(|v| serde_json::from_str(&v).ok())
    .unwrap_or_default()
}

fn save_hashes(conn: &rusqlite::Connection, dir: &Path, hashes: &HashMap<String, String>) {
    let Ok(json) = serde_json::to_string(hashes) else {
        return;
    };
    let _ = conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=unixepoch()",
        rusqlite::params![hash_key(dir), json],
    );
}
