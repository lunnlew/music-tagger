//! 写入文件（GLOSSARY / ADR-0001）：把数据库的标签真值刷进音频文件。
//!
//! 「接受建议」只写库；这里是独立、显式的后续动作，做成批量三步：
//! **预演**（返回将写哪些字段，不动任何东西）→ **执行**（逐首写文件）。
//! 执行复用 `patches::write_tags_to_file`（原子替换 + 写前快照 + 回读校验），
//! 每首成功后落一条**文件级**历史版本并清掉「待写盘」标记。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::patches;

const MAX_TRACKS: usize = 500;

#[derive(Debug, Deserialize)]
pub(crate) struct WriteFileReq {
    track_ids: Vec<i64>,
}

/// 逐首算「将写哪些字段」：diff(文件当前值 → 库真值)，字段锁命中的单独标出。
///
/// 读不到文件（缺失/未注册根）或没有差异的曲目也会在 items 里如实回报。
fn preview_one(
    conn: &rusqlite::Connection,
    track_id: i64,
) -> serde_json::Value {
    use crate::patches::resolve_path;
    let mut item = serde_json::json!({ "track_id": track_id });
    let Some(path) = resolve_path(conn, track_id, None) else {
        item["status"] = serde_json::json!("missing_track");
        return item;
    };
    if !path.exists() {
        item["status"] = serde_json::json!("file_missing");
        return item;
    }
    // 无标签的文件（NoTag）按「当前无标签」处理；其它读取失败如实回报
    let file_tags: mt_core::TagSet = match mt_tagger::read::read_file(&path) {
        Ok(t) => t.tags,
        Err(mt_tagger::read::ReadError::NoTag) => mt_core::TagSet::default(),
        Err(e) => {
            item["status"] = serde_json::json!("read_failed");
            item["error"] = serde_json::json!(e.to_string());
            return item;
        }
    };
    let db_tags: mt_core::TagSet =
        match mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(track_id)) {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                item["status"] = serde_json::json!("error");
                item["error"] = serde_json::json!(e.to_string());
                return item;
            }
        };
    let locked: std::collections::HashSet<String> =
        crate::locks::field_locks(conn, track_id)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, f)| f)
            .collect();
    let diff = mt_core::diff(&file_tags, &db_tags);
    let (will, locked_fields): (Vec<&mt_core::FieldChange>, Vec<&mt_core::FieldChange>) =
        diff.changes
            .iter()
            .partition(|c| !locked.contains(&c.field.key()));
    item["status"] = serde_json::json!("ok");
    item["pending_write"] = serde_json::json!(
        mt_db::repo::pending_write(conn, mt_core::TrackId(track_id)).unwrap_or(false)
    );
    item["changes"] = serde_json::json!(will
        .iter()
        .map(|c| serde_json::json!({
            "field": c.field.key(),
            "from": c.from,
            "to": c.to,
        }))
        .collect::<Vec<_>>());
    if !locked_fields.is_empty() {
        item["locked_fields"] = serde_json::json!(locked_fields
            .iter()
            .map(|c| c.field.key())
            .collect::<Vec<_>>());
    }
    item
}

/// 预演（GLOSSARY：批量动作前生成「将会发生什么」报告、不执行）。
pub(crate) async fn api_write_file_preview(
    State(st): State<AppState>,
    Json(req): Json<WriteFileReq>,
) -> Response {
    let ids: Vec<i64> = req.track_ids.into_iter().take(MAX_TRACKS).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items: Vec<serde_json::Value> = ids.iter().map(|id| preview_one(&conn, *id)).collect();
    let will_change = items
        .iter()
        .filter(|it| {
            it.get("changes")
                .and_then(|c| c.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
        })
        .count();
    let total_fields: usize = items
        .iter()
        .map(|it| {
            it.get("changes")
                .and_then(|c| c.as_array())
                .map(|a| a.len())
                .unwrap_or(0)
        })
        .sum();
    Json(serde_json::json!({
        "selected": ids.len(),
        "will_change": will_change,
        "total_changes": total_fields,
        "items": items,
    }))
    .into_response()
}

/// 执行：逐首把库值刷进音频文件。失败只影响那一首，报告逐首回报。
pub(crate) async fn api_write_file_apply(
    State(st): State<AppState>,
    Json(req): Json<WriteFileReq>,
) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let ids: Vec<i64> = req.track_ids.into_iter().take(MAX_TRACKS).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let mut written = 0i64;
    let mut noop = 0i64;
    let mut failed = 0i64;
    let mut errors: Vec<serde_json::Value> = Vec::new();
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            match patches::write_tags_to_file(
                &conn,
                &st.data_dir,
                st.music_dir.as_deref(),
                id,
                Some("write-file"),
                None,
            ) {
                Ok(dto) if dto.outcome == "written" => written += 1,
                Ok(_) => noop += 1,
                Err(e) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                    }
                }
            }
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "written": written,
        "noop": noop,
        "failed": failed,
        "errors": errors,
    }))
    .into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rusqlite::params;

    /// 预演：待写盘曲目列出将要写的字段；库与文件一致时为空。
    #[test]
    fn preview_lists_changes_for_pending_track() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-writefile-preview");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        // 无标签的 wav
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        std::fs::write(dir.join("root/a.wav"), &b).unwrap();

        let conn = mt_db::open_migrated(dir.join("d.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
            [],
        )
        .unwrap();

        // 库里先有值（模拟接受过建议）
        conn.execute(
            "INSERT INTO tag (track_id, title) VALUES (1, '新标题')",
            [],
        )
        .unwrap();
        let item = preview_one(&conn, 1);
        assert_eq!(
            item["status"], "ok",
            "预演应能读到文件：{:?}",
            item["error"]
        );
        let changes = item["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["field"], "title");
        assert_eq!(changes[0]["to"], "新标题");
        let _ = std::fs::remove_dir_all(dir);
    }
}
