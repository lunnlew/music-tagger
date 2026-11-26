//! 写入文件（GLOSSARY / ADR-0001）：把数据库的标签真值刷进音频文件。
//!
//! 「接受建议」只写库；这里是独立、显式的后续动作，做成批量两步：
//! **预演**（返回将写哪些字段，不动任何东西）→ **执行**（后台任务逐首写文件）。
//! 执行复用 `patches::write_tags_to_file`（原子替换 + 写前快照 + 回读校验），
//! 每首成功后落一条**文件级**历史版本并清掉「待写盘」标记。
//!
//! 两条口径（docs/08-quality.md §13）：
//! - 预演与执行**共用同一套计算**（`patches::plan_write_file`）：
//!   预演说「要写」的地方，执行就真会写；预演说「锁住跳过」的地方，执行就跳过。
//! - 执行是**后台任务**：500 首的读+写（每次 fsync + 快照）要几十秒，
//!   在请求里同步做会把**所有**其它 API 一起堵死，而且没有进度、没有取消。
//!   接口只回 `job_id`，前端轮询 `/api/jobs/{id}`。

use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::patches;
use crate::{JobFlow, spawn_job};

const MAX_TRACKS: usize = 500;

#[derive(Debug, Deserialize)]
pub(crate) struct WriteFileReq {
    track_ids: Vec<i64>,
}

/// 逐首算「将写哪些字段」：与执行**同一套计算**（`patches::plan_write_file`）。
///
/// 读不到文件（缺失/未注册根）或没有差异的曲目也会在 items 里如实回报；
/// 被锁的曲目/字段也在这里标出来（执行时会是同样的结果）。
fn preview_one(
    conn: &rusqlite::Connection,
    track_id: i64,
    music_dir: Option<&Path>,
) -> serde_json::Value {
    let mut item = serde_json::json!({ "track_id": track_id });
    match patches::plan_write_file(conn, track_id, music_dir) {
        Ok(plan) => {
            item["status"] = serde_json::json!("ok");
            item["pending_write"] = serde_json::json!(
                mt_db::repo::pending_write(conn, mt_core::TrackId(track_id)).unwrap_or(false)
            );
            item["changes"] = serde_json::json!(
                plan.writable
                    .iter()
                    .map(|c| serde_json::json!({
                        "field": c.field.key(),
                        "from": c.from,
                        "to": c.to,
                    }))
                    .collect::<Vec<_>>()
            );
            if !plan.locked.is_empty() {
                item["locked_fields"] = serde_json::json!(
                    plan.locked
                        .iter()
                        .map(|(f, _)| f.clone())
                        .collect::<Vec<_>>()
                );
                // 附带原因：界面能说清「这几个字段为什么不写」
                item["locked_reasons"] = serde_json::json!(
                    plan.locked
                        .iter()
                        .map(|(f, r)| serde_json::json!({ "field": f, "reason": r }))
                        .collect::<Vec<_>>()
                );
            }
            if let Some(reason) = &plan.track_block {
                // 整首被锁：执行时整首跳过（locked:track / locked:library …）
                item["locked_reason"] = serde_json::json!(reason);
            }
        }
        Err(e) => {
            let status = match &e {
                patches::PlanError::TrackNotFound => "missing_track",
                patches::PlanError::FileMissing => "file_missing",
                patches::PlanError::Read(_) => "read_failed",
                patches::PlanError::Db(_) => "error",
            };
            item["status"] = serde_json::json!(status);
            item["error"] = serde_json::json!(e.to_string());
        }
    }
    item
}

/// 预演（GLOSSARY：批量动作前生成「将会发生什么」报告、不执行）。
///
/// 预演只读文件与库，很快，保持同步（界面要立刻看到「能写多少」）。
pub(crate) async fn api_write_file_preview(
    State(st): State<AppState>,
    Json(req): Json<WriteFileReq>,
) -> Response {
    let ids: Vec<i64> = req.track_ids.into_iter().take(MAX_TRACKS).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "缺少 track_ids");
    }
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| preview_one(&conn, *id, st.music_dir.as_deref()))
        .collect();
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

/// 执行：逐首把库值刷进音频文件。
///
/// **后台任务**（docs/08-quality.md §12）：批量写入不许留在请求路径上——
/// 一次 500 首的刷盘会把持着全局写锁的其它 API 一起堵死。
/// 接口只回 `job_id`；进度/取消都在任务中心里（`/api/jobs/{id}`）。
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
    let data_dir = st.data_dir.clone();
    let music_dir = st.music_dir.clone();
    let db_path = st.db_path.clone();
    let total = ids.len() as i64;
    let job_id = match spawn_job(&st, "write-file", total, move |ctx| {
        // 独立连接：任务要跑很久，不能占着主库的写锁；
        // 用 mt_db::open 是为了拿到 busy_timeout（WAL 下并发写会撞锁）。
        let conn = match mt_db::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                ctx.note(&format!("打开数据库失败: {e}"));
                ctx.finish("failed", "{}");
                return;
            }
        };
        let mut written = 0i64;
        let mut noop = 0i64;
        let mut skipped = 0i64;
        let mut failed = 0i64;
        let mut errors: Vec<serde_json::Value> = Vec::new();
        // 被锁跳过的曲目要能说清原因（locked:track / locked:field …）
        let mut skipped_items: Vec<serde_json::Value> = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            if !matches!(ctx.tick(), JobFlow::Continue) {
                ctx.note("已取消，剩下的曲目没写");
                break;
            }
            match patches::write_tags_to_file(
                &conn,
                &data_dir,
                music_dir.as_deref(),
                *id,
                Some("write-file"),
                None,
            ) {
                Ok(dto) => match dto.outcome.as_str() {
                    "written" => written += 1,
                    "skipped" => {
                        skipped += 1;
                        if skipped_items.len() < 10 {
                            skipped_items.push(serde_json::json!({
                                "track_id": id,
                                "fields": dto.skipped,
                            }));
                        }
                    }
                    _ => noop += 1,
                },
                Err(e) => {
                    failed += 1;
                    if errors.len() < 10 {
                        errors.push(serde_json::json!({ "track_id": id, "error": e.to_string() }));
                    }
                }
            }
            let done = (i + 1) as i64;
            ctx.progress(done, total);
            ctx.message(&format!("正在写入文件（{done}/{total} 首）"));
        }
        let payload = serde_json::json!({
            "written": written,
            "noop": noop,
            "skipped": skipped,
            "failed": failed,
            "errors": errors,
            "skipped_items": skipped_items,
        });
        let status = if ctx.cancelled() { "cancelled" } else { "done" };
        ctx.finish(status, &payload.to_string());
    }) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    Json(serde_json::json!({ "ok": true, "job_id": job_id })).into_response()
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
        conn.execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
            .unwrap();
        let item = preview_one(&conn, 1, Some(&dir.join("root")));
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

    /// 预演与执行必须**同一套锁判定**：曲目标了业务锁时，
    /// 预演要报「锁住跳过」，执行也要真的跳过（不写文件）。
    #[test]
    fn preview_reports_locked_track() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-writefile-locked");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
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
        conn.execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
            .unwrap();
        // 业务锁：用户自己加的「别动这首」
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('business','readonly','track','1','u')",
            [],
        )
        .unwrap();

        let item = preview_one(&conn, 1, Some(&dir.join("root")));
        assert_eq!(item["status"], "ok");
        assert_eq!(item["locked_reason"], "locked:track");
        assert!(
            item["changes"].as_array().unwrap().is_empty(),
            "被锁的曲目不该有要写的字段"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
