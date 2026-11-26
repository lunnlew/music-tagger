//! 刮削（scrape）域：HTTP handlers + 匹配/提议核心逻辑。
//!
//! 从 lib.rs 原样搬迁（T98）：函数体逐字未动。handlers 与被
//! scrape worker / 测试共用的 helper 设为 `pub(crate)`；
//! propose_one_core 等内部实现保持私有。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use rusqlite::params;
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::{
    acoustid, albumsource, config, discogssource, matcher, musicbrainz, patches, textsource,
};

#[derive(Debug, Deserialize)]
pub(crate) struct AcoustidLookupReq {
    track_id: i64,
    #[serde(default)]
    force: bool,
}

/// 批量强制重查：把此前「没匹配到」的曲目忽略缓存重新查一遍。
/// 交给后台任务，避免逐首点击；结果照常写成建议记录。
pub(crate) async fn api_scrape_recheck(State(st): State<AppState>) -> Response {
    let db0 = st.db.clone();
    let todo: Vec<i64> = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 只挑"确实没匹配到"或还没有任何刮削记录的曲目，避免浪费配额
        let mut stmt = match conn.prepare(
            "SELECT t.id FROM track t
             JOIN fingerprint f ON f.track_id = t.id AND f.kind = 'chromaprint'
             WHERE NOT EXISTS (
                 SELECT 1 FROM preference p
                 WHERE p.key = 'scrape.prop.' || t.id
                   AND COALESCE(json_extract(p.value, '$.ok'), 0) = 1
             )
             ORDER BY t.id LIMIT 200",
        ) {
            Ok(s) => s,
            Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
        };
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .and_then(|it| it.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
    };
    if todo.is_empty() {
        return Json(serde_json::json!({ "ok": true, "queued": 0, "note": "没有需要重查的曲目" }))
            .into_response();
    }
    let total = todo.len() as i64;
    let min_score = scrape_min_score();
    std::thread::spawn(move || {
        if std::env::var("MT_NO_WORKERS")
            .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "1"))
            .unwrap_or(false)
        {
            return;
        }
        let job_id = {
            let Ok(conn) = db0.lock() else { return };
            let _ = conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('scrape-recheck', 'running', 0, ?1, unixepoch())",
                params![total],
            );
            conn.last_insert_rowid()
        };
        let mut done = 0i64;
        // 源整体繁忙（MB 5xx）：先等冷却结束再继续（不打断任务、不用人工恢复），
        // 等超预算才收工置 paused。
        let mut busy = false;
        let mut waited_secs: u64 = 0;
        let budget = std::env::var("MT_SCRAPE_WAIT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(900);
        for track_id in todo {
            let status: String = {
                let Ok(conn) = db0.lock() else { break };
                conn.query_row(
                    "SELECT status FROM job WHERE id = ?1",
                    params![job_id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| "running".into())
            };
            if status != "running" {
                break;
            }
            // 繁忙时在同一个曲目上重试：等冷却结束再打，而不是整批退出
            let Some(outcome) = with_busy_retry(
                || {
                    let Ok(conn) = db0.lock() else {
                        return Err("数据库暂时不可用".to_string());
                    };
                    propose_one(&conn, track_id, min_score, true)
                },
                |secs| std::thread::sleep(std::time::Duration::from_secs(secs)),
                || {
                    db0.lock()
                        .ok()
                        .and_then(|conn| {
                            conn.query_row(
                                "SELECT status FROM job WHERE id = ?1",
                                params![job_id],
                                |r| r.get::<_, String>(0),
                            )
                            .ok()
                        })
                        .map(|st| st == "running")
                        .unwrap_or(false)
                },
                |waited| {
                    tracing::info!(track_id, waited, "scrape-recheck 源繁忙，等待冷却后重试");
                    if let Ok(conn) = db0.lock() {
                        let _ = conn.execute(
                            "UPDATE job SET error = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                            params![
                                job_id,
                                format!("数据源繁忙，等待冷却后继续（已等 {waited} 秒）")
                            ],
                        );
                    }
                },
                mt_sources::retry::busy_remaining,
                budget,
            ) else {
                break;
            };
            waited_secs = waited_secs.saturating_add(1);

            let payload = match outcome {
                Ok((ok, score, props, reason)) => serde_json::json!({
                    "ok": ok, "score": score, "proposals": props, "reason": reason,
                    "rechecked": true,
                    "at": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs()).unwrap_or(0),
                })
                .to_string(),
                Err(e) if is_busy_error(&e) => {
                    // 源整体繁忙：这一首不是"刮削失败"，保持 pending 等恢复后重查，
                    // 并跳出循环（继续打只会白等到冷却结束）。
                    tracing::warn!(track_id, error = %e, "scrape-recheck 源繁忙，暂停本轮");
                    busy = true;
                    serde_json::json!({
                        "ok": false, "proposals": [], "reason": e, "retryable": true
                    })
                    .to_string()
                }
                Err(e) => {
                    tracing::warn!(track_id, error = %e, "scrape-recheck item failed");
                    serde_json::json!({ "ok": false, "proposals": [], "reason": e }).to_string()
                }
            };
            if let Ok(conn) = db0.lock() {
                let status = if busy {
                    // 繁忙导致的未完成：留在待确认队列，不算失败
                    "pending"
                } else if payload.contains("\"ok\":false") {
                    "failed"
                } else {
                    "pending"
                };
                let _ = conn.execute(
                    "INSERT INTO scrape_proposal (track_id, status, payload, updated_at)
                     VALUES (?1, ?2, ?3, unixepoch())
                     ON CONFLICT(track_id) DO UPDATE SET
                       status = excluded.status, payload = excluded.payload,
                       updated_at = unixepoch()",
                    params![track_id, status, payload],
                );
                done += 1;
                let _ = conn.execute(
                    "UPDATE job SET progress = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, done],
                );
            }
            if busy {
                break;
            }
        }
        if let Ok(conn) = db0.lock() {
            if busy {
                // 让用户/调度器看到原因，并可稍后继续
                let _ = conn.execute(
                    "UPDATE job SET status = 'paused',
                     error = 'MusicBrainz 繁忙，等待 ' || ?2 || ' 秒仍未恢复，已暂停；稍后重新运行本任务即可继续',
                     heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, waited_secs as i64],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE job SET status = CASE WHEN status = 'paused' THEN 'paused' ELSE 'done' END,
                     error = CASE WHEN ?2 > 0 THEN NULL ELSE error END,
                     heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, waited_secs as i64],
                );
            }
        }
        tracing::info!(job_id, done, "scrape-recheck finished");
    });
    Json(serde_json::json!({ "ok": true, "queued": total, "job": "scrape-recheck" }))
        .into_response()
}

/// 批量接受建议（ADR-0001：只写数据库，不碰音频文件）。
/// 交给后台任务跑，避免几百首时同步请求超时。
/// 进度写进 job（kind='scrape-apply'），可在任务中心暂停/取消。
pub(crate) async fn api_scrape_apply_all(State(st): State<AppState>) -> Response {
    if st.read_only {
        return api_err(StatusCode::FORBIDDEN, 3, "当前为只读模式，拒绝写入");
    }
    let pending: i64 = {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };
    if pending == 0 {
        return Json(serde_json::json!({ "ok": true, "queued": 0, "note": "没有待处理建议" }))
            .into_response();
    }
    // 单批上限（自动化设置里可调）：一次别写太多，剩下的下次再来。
    // 以前没有上限——点一次「全部接受」会一口气写掉整库的建议。
    let cap = config::cached_i64("batch.max_tracks")
        .filter(|n| *n > 0)
        .unwrap_or(500)
        .min(100_000);
    let total = pending.min(cap);
    let note = if total < pending {
        Some(format!(
            "本批只处理 {total} 首（还有 {n} 首，下次继续）",
            n = pending - total
        ))
    } else {
        None
    };

    let db = st.db.clone();
    let data_dir = st.data_dir.clone();
    let db_path = st.db_path.clone();
    let run_started: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    std::thread::spawn(move || {
        if std::env::var("MT_NO_WORKERS")
            .map(|v| v.split(',').any(|x| x.trim() == "all" || x.trim() == "2"))
            .unwrap_or(false)
        {
            return;
        }
        let job_id = {
            let Ok(conn) = db.lock() else { return };
            let _ = conn.execute(
                "INSERT INTO job (kind, status, progress, total, heartbeat_at)
                 VALUES ('scrape-apply', 'running', 0, ?1, unixepoch())",
                params![total],
            );
            conn.last_insert_rowid()
        };
        let mut done = 0i64;
        let mut failed_items = 0i64;
        loop {
            // 暂停/取消：读 job 状态
            let (status, keys): (String, Vec<(i64, String, f64)>) = {
                let Ok(conn) = db.lock() else { break };
                let st = conn
                    .query_row(
                        "SELECT status FROM job WHERE id = ?1",
                        params![job_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| "running".to_string());
                let mut list = Vec::new();
                if st == "running"
                    && let Ok(mut stmt) = conn.prepare(
                        // 带上 score：分级门控（L1 只补空、L2 精度门控）按它判定
                        "SELECT track_id, payload, score FROM scrape_proposal
                         WHERE status = 'pending' AND payload IS NOT NULL
                         ORDER BY score DESC LIMIT 1",
                    )
                    && let Ok(rows) = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, f64>(2)?,
                        ))
                    })
                {
                    list = rows.filter_map(Result::ok).collect();
                }
                (st, list)
            };
            if status != "running" {
                tracing::info!(job_id, status = %status, "scrape-apply stopped");
                break;
            }
            let Some((track_id, value, score)) = keys.into_iter().next() else {
                // 队列跑空：只有全部成功才算完成，有失败就如实标记 failed
                let Ok(conn) = db.lock() else { break };
                let final_status = if failed_items > 0 { "failed" } else { "done" };
                let _ = conn.execute(
                    "UPDATE job SET status = ?2, total = ?3, error = ?4, heartbeat_at = unixepoch()
                     WHERE id = ?1",
                    params![
                        job_id,
                        final_status,
                        done + failed_items,
                        if failed_items > 0 {
                            format!("{failed_items} 首写入失败")
                        } else {
                            String::new()
                        }
                    ],
                );
                if failed_items > 0 {
                    tracing::warn!(
                        job_id,
                        failed_items,
                        "scrape-apply 有失败项，任务标记为 failed"
                    );
                }
                break;
            };
            // 先抢占再写：原来直接写，两个线程可能同时处理同一首
            // （双击"全部接受"就会重复写文件、重复建版本）。
            {
                let Ok(conn) = db.lock() else { break };
                let taken = conn
                    .execute(
                        "UPDATE scrape_proposal SET status = 'applying', updated_at = unixepoch()
                         WHERE track_id = ?1 AND status = 'pending'",
                        params![track_id],
                    )
                    .unwrap_or(0);
                if taken == 0 {
                    continue; // 已被别的线程抢走
                }
            }
            let changes: Vec<mt_api::FieldChangeDto> =
                serde_json::from_str::<serde_json::Value>(&value)
                    .ok()
                    .and_then(|v| v.get("proposals").and_then(|p| p.as_array()).cloned())
                    .map(|arr| {
                        arr.iter()
                            // 后台批量接受与界面保持一致：默认跳过「仅简繁差异」，
                            // 否则界面上跳过了、后台却把整库改成繁体
                            .filter(|p| {
                                !p.get("script_only")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false)
                            })
                            .filter_map(|p| {
                                Some(mt_api::FieldChangeDto {
                                    field: p.get("field")?.as_str()?.to_string(),
                                    from: p
                                        .get("from")
                                        .and_then(|f| f.as_str())
                                        .map(|s| s.to_string()),
                                    to: Some(p.get("to")?.as_str()?.to_string()),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();

            let mut write_ok = false;
            // 真正写下去的才算「已接受」；被分级/精度拦下的要**留在待确认**，
            // 一个字节没写却记 accepted，等于把这首的建议永久丢掉
            let mut kept_for_review = false;
            let res = {
                let Ok(conn) = db.lock() else { break };
                let req = mt_api::PatchRequest {
                    track_id: track_id as i32,
                    changes,
                    // 自动写回：**不能冒充手动**。这里原来是
                    // ConfirmSourceDto::User，于是写回绕过了分级与锁
                    // （准入闸门按 source 区分手动/自动，见 SPEC-write-guard）。
                    source: mt_api::ConfirmSourceDto::Policy { level: 1 },
                    request_id: Some(format!("scrape-all-{track_id}")),
                    // 置信度 = 匹配分数。分级门控（L1 只补空、L2 精度门控）按它判定
                    confidence: Some(score as f32),
                };
                // ADR-0001：批量接受 = **接受建议**语义，只写数据库
                //（每首落一条标签级版本 + 置待写盘；写文件走「写入文件」动作）
                patches::accept_proposal(&conn, &req, Some("scrape"))
            };
            match res {
                Ok(w) if w.outcome == "written" => {
                    write_ok = true;
                    done += 1;
                    tracing::info!(track_id, "scrape-apply item ok");
                }
                Ok(w) if w.outcome == "skipped" => {
                    // 所有字段都被分级/精度拦下：没有写入，**不能记 accepted**，
                    // 状态留 pending 让它回到复核队列
                    kept_for_review = true;
                    tracing::info!(
                        track_id,
                        skipped = w.skipped.len(),
                        "scrape-apply: 全部字段被拦下，保留待确认"
                    );
                }
                Ok(_) => {
                    // noop：建议值与库值一致，本来就没有要改的字段 → 记 noop，
                    // 不要标 failed（失败会让它被「重试失败」反复捞回来）
                    tracing::debug!(track_id, "scrape-apply: 无需改动");
                }
                Err(e) => {
                    failed_items += 1;
                    tracing::warn!(track_id, error = %e, "scrape-apply item failed");
                }
            }
            // 标记为已处理而不是删除：删掉 key 会让后台 worker 认为这首没刮过，
            // 立刻重算一遍，形成"应用→重算→再应用"的循环。
            if let Ok(conn) = db.lock() {
                let _ = serde_json::json!({
                    "ok": true, "proposals": [], "accepted": write_ok,
                    "at": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs()).unwrap_or(0),
                });
                // ADR-0001：接受只写库 → 状态是 **accepted**（已接受，写库未写盘）；
                // applied 保留原义「文件已写入」（由「写入文件」动作标记）。
                let status = if write_ok {
                    "accepted"
                } else if kept_for_review {
                    "pending"
                } else {
                    "noop"
                };
                let _ = conn.execute(
                    "UPDATE scrape_proposal SET status = ?2, updated_at = unixepoch()
                     WHERE track_id = ?1",
                    params![track_id, status],
                );
                let _ = conn.execute(
                    "UPDATE job SET progress = ?2, heartbeat_at = unixepoch() WHERE id = ?1",
                    params![job_id, done],
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }

        // 匹配收尾（backlog「cover auto-start after match」）：给本批刚接受的曲目
        // 自动补封面。只挑真缺封面的；已有补封面任务在跑则跳过（不重复下载）；
        // 开关 cover.auto_after_match（默认开，可在设置里关）。
        let accepted_ids: Vec<i64> = match db.lock() {
            Ok(conn) => {
                let mut stmt = match conn.prepare(
                    "SELECT track_id FROM scrape_proposal
                     WHERE status = 'accepted' AND updated_at >= ?1",
                ) {
                    Ok(s) => s,
                    Err(_) => return,
                };
                stmt.query_map(params![run_started], |r| r.get(0))
                    .map(|rows| rows.filter_map(Result::ok).collect())
                    .unwrap_or_default()
            }
            Err(_) => Vec::new(),
        };
        if !accepted_ids.is_empty() {
            crate::routes::covers::autofill_after_match(&data_dir, &db_path, &accepted_ids);
        }
    });

    Json(serde_json::json!({
        "ok": true,
        "queued": total,
        "job": "scrape-apply",
        "pending_total": pending,
        "note": note,
    }))
    .into_response()
}

/// 待确认的刮削建议列表（后台 worker 产出的 scrape.prop.<id>）
///
/// 原来硬 `LIMIT 200` 且没有分页：第 201 条起既不能接受也不能忽略，
/// 而侧栏显示的是真实待确认数——两边对不上。现在支持 limit/offset，
/// 并返回**真实总数**。
#[derive(Debug, serde::Deserialize)]
pub(crate) struct ProposalsQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    /// 只看某首（详情面板/单曲页用，省得拉全量再本地找）
    track_id: Option<i64>,
}

pub(crate) async fn api_scrape_proposals(
    State(st): State<AppState>,
    Query(q): Query<ProposalsQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    // 复核队列上限（自动化设置里可调）：超过就不再往界面上堆
    let queue_max = config::cached_i64("review.queue_max")
        .filter(|n| *n > 0)
        .unwrap_or(200)
        .min(500);
    let limit = q.limit.unwrap_or(100).clamp(1, 500).min(queue_max);
    let offset = q.offset.unwrap_or(0).max(0);
    // 风险排序要在 Rust 里算（要看 payload 里改了哪些字段），所以先把候选全取出来。
    let fetch = queue_max.max(limit + offset);
    // 「待确认」= pending 且确实带着建议（payload 可能是坏 JSON，用 CASE 兜住）
    let count_sql = "SELECT count(*) FROM scrape_proposal sp
                     WHERE sp.status = 'pending'
                       AND CASE WHEN json_valid(sp.payload)
                                THEN coalesce(json_array_length(sp.payload, '$.proposals'), 0)
                                ELSE 0 END > 0";
    let total: i64 = match q.track_id {
        Some(tid) => conn
            .query_row(
                &format!("{count_sql} AND sp.track_id = ?1"),
                params![tid],
                |r| r.get(0),
            )
            .unwrap_or(0),
        None => conn.query_row(count_sql, [], |r| r.get(0)).unwrap_or(0),
    };

    let mut stmt = match conn.prepare(
        "SELECT sp.track_id, sp.score, sp.payload,
                COALESCE(tg.title,''), COALESCE(tg.artist,''), COALESCE(tg.album,'')
         FROM scrape_proposal sp
         JOIN track t ON t.id = sp.track_id
         LEFT JOIN tag tg ON tg.track_id = t.id
         WHERE sp.status = 'pending'
           AND CASE WHEN json_valid(sp.payload)
                    THEN coalesce(json_array_length(sp.payload, '$.proposals'), 0)
                    ELSE 0 END > 0
           AND (?1 IS NULL OR sp.track_id = ?1)
         LIMIT ?2",
    ) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 一行：track_id, score, payload, title, artist, album
    type ProposalRow = (i64, Option<f64>, Option<String>, String, String, String);
    let rows: Vec<ProposalRow> = stmt
        .query_map(params![q.track_id, fetch], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();
    let mut items = Vec::new();
    for (track_id, score, payload, title, artist, album) in rows {
        let props = payload
            .as_deref()
            .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
            .and_then(|v| v.get("proposals").and_then(|x| x.as_array()).cloned())
            .unwrap_or_default();
        if props.is_empty() {
            continue;
        }
        // 风险：低置信度 + 覆盖已有值 + 文本源 → 越危险越该先看。
        // 原来按 score DESC 排，最安全的排最前面，用户要淌过几千条安全项才碰到危险项。
        let risk = matcher::review_risk(score, &props, false);
        items.push(serde_json::json!({
            "track_id": track_id,
            "score": score,
            "risk": risk,
            "priority": priority_label(risk),
            "current": { "title": title, "artist": artist, "album": album },
            "proposals": props,
        }));
    }
    // 风险高的在前；同样风险时置信度高���前（更可能是对的，先确认掉）
    items.sort_by(|a, b| {
        let ra = a["risk"].as_f64().unwrap_or(0.0);
        let rb = b["risk"].as_f64().unwrap_or(0.0);
        rb.partial_cmp(&ra)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = a["score"].as_f64().unwrap_or(0.0);
                let sb = b["score"].as_f64().unwrap_or(0.0);
                sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    // 分页在排序之后切
    let items: Vec<serde_json::Value> = items
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .collect();
    // total 用真实待确认数（原来返回 items.len()，和侧栏显示的数字对不上）
    let has_more = (offset + items.len() as i64) < total;
    Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
        "has_more": has_more,
    }))
    .into_response()
}

/// 已处理的建议（复核页「已处理」页签）。
///
/// 原来这个页签只读浏览器内存里的 Map —— 刷新一次就空了，用户看不到自己
/// 处理过什么。这里从 `scrape_proposal` 的处置状态读真实记录：
/// - `accepted`：已接受（写库，尚未写入文件）
/// - `applied`：已写入文件
/// - `dismissed`：已忽略
#[derive(Debug, serde::Deserialize)]
pub(crate) struct ResolvedQuery {
    limit: Option<i64>,
}

pub(crate) async fn api_scrape_resolved(
    State(st): State<AppState>,
    Query(q): Query<ResolvedQuery>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let mut stmt = match conn.prepare(
        "SELECT sp.track_id, sp.score, sp.payload, sp.status, sp.updated_at,
                COALESCE(tg.title,''), COALESCE(tg.artist,''), COALESCE(tg.album,'')
         FROM scrape_proposal sp
         JOIN track t ON t.id = sp.track_id
         LEFT JOIN tag tg ON tg.track_id = t.id
         WHERE sp.status IN ('accepted','applied','dismissed')
         ORDER BY sp.updated_at DESC, sp.track_id DESC
         LIMIT ?1",
    ) {
        Ok(s) => s,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    type Row = (
        i64,
        Option<f64>,
        Option<String>,
        String,
        i64,
        String,
        String,
        String,
    );
    let rows: Vec<Row> = stmt
        .query_map(params![limit], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();
    let items: Vec<serde_json::Value> = rows
        .into_iter()
        .map(
            |(track_id, score, payload, status, updated_at, title, artist, album)| {
                let props = payload
                    .as_deref()
                    .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
                    .and_then(|v| v.get("proposals").and_then(|x| x.as_array()).cloned())
                    .unwrap_or_default();
                serde_json::json!({
                    "track_id": track_id,
                    "score": score,
                    "current": { "title": title, "artist": artist, "album": album },
                    "proposals": props,
                    "resolution": status,
                    "resolved_at": updated_at,
                })
            },
        )
        .collect();
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status IN ('accepted','applied','dismissed')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Json(serde_json::json!({
        "items": items,
        "total": total,
    }))
    .into_response()
}

/// 风险 → 优先级标签（P0 最急）。
///
/// 阈值按实际分布标定：风险分大致落在 0.03（高置信 + 只补空）到 0.95
/// （零置信 + 覆盖已有值 + 文本源）。P0 = 覆盖已有值且置信度明显不足，
/// P3 = 只是补个空字段。
fn priority_label(risk: f64) -> &'static str {
    if risk >= 0.45 {
        "P0"
    } else if risk >= 0.30 {
        "P1"
    } else if risk >= 0.15 {
        "P2"
    } else {
        "P3"
    }
}

pub(crate) async fn api_scrape_dismiss(
    State(st): State<AppState>,
    Json(req): Json<DismissReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match conn.execute(
        "UPDATE scrape_proposal SET status = 'dismissed', updated_at = unixepoch()
         WHERE track_id = ?1",
        params![req.track_id],
    ) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct DismissReq {
    track_id: i64,
}

/// 后台刮削状态：多少首还没跑过、多少首有建议待确认
pub(crate) async fn api_scrape_state(State(st): State<AppState>) -> Response {
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::SERVICE_UNAVAILABLE, 1, "数据库暂时不可用");
    };
    let total: i64 = conn
        .query_row(
            "SELECT count(*) FROM fingerprint WHERE kind = 'chromaprint'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let done: i64 = conn
        .query_row("SELECT count(*) FROM scrape_proposal", [], |r| r.get(0))
        .unwrap_or(0);
    let with_props: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status = 'pending' AND payload IS NOT NULL AND json_array_length(payload, '$.proposals') > 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    // 近 10 分钟实际产出速率 → 预计剩余时间。
    // 受 MusicBrainz 1 请求/秒限制，7 万首是 20 小时级任务，用户需要知道这一点。
    let recent: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE updated_at > unixepoch() - 600",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let rate_per_min = recent as f64 / 10.0;
    let remaining = (total - done).max(0);
    let eta_minutes = if rate_per_min > 0.5 {
        Some((remaining as f64 / rate_per_min).ceil() as i64)
    } else {
        None
    };

    Json(serde_json::json!({
        "rate_per_min": (rate_per_min * 10.0).round() / 10.0,
        "eta_minutes": eta_minutes,
        "enabled": scrape_enabled(),
        "min_score": scrape_min_score(),
        "total": total,
        "processed": done,
        "pending": (total - done).max(0),
        "with_proposals": with_props,
    }))
    .into_response()
}

/// 立即把全部曲目标记为待刮削（清掉已有建议记录）
/// 把建议放回刮削队列等待重算。
///
/// 历史实现只 `DELETE FROM preference WHERE key LIKE 'scrape.prop.%'`——
/// 那是 M9 之前的存储，早已没人写这些键，所以这个接口点了等于没反应。
/// 现在改为重置 `scrape_proposal` 的重试状态，让后台 worker 重新领取。
pub(crate) async fn api_scrape_enqueue(
    State(st): State<AppState>,
    body: Option<Json<serde_json::Value>>,
) -> Response {
    let scope = body
        .and_then(|b| {
            b.0.get("scope")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "failed".to_string());
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let n = match conn.execute(
        "UPDATE scrape_proposal
            SET status = 'failed', retry_count = 0, next_retry_at = 0, updated_at = unixepoch()
          WHERE status = 'failed'
             OR (?1 = 'all' AND status IN ('noop', 'applied', 'dismissed'))",
        params![scope],
    ) {
        Ok(n) => n,
        Err(e) => return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    };
    // 顺手清掉历史遗留键（M9 之前的存储，留着只会误导排查）
    let cleared = conn
        .execute("DELETE FROM preference WHERE key LIKE 'scrape.prop.%'", [])
        .unwrap_or(0);
    Json(serde_json::json!({ "ok": true, "queued": n, "cleared_legacy": cleared, "scope": scope }))
        .into_response()
}

/// 刮削开关：界面 `scrape.enabled`（默认开），阈值 `scrape.min_score`（默认 0.95）
pub(crate) fn scrape_enabled() -> bool {
    config::cached_bool("scrape.enabled")
}

pub(crate) fn scrape_min_score() -> f64 {
    config::cached("scrape.min_score")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| (0.0..=1.0).contains(v))
        // 兜底值要和 config.rs 里的默认一致（0.90），否则「用户填错值」时
        // 会悄悄换成另一个阈值，而配置界面里看不出来
        .unwrap_or(0.90)
}

/// 单曲提案结果：(ok, score, proposals, reason)
pub(crate) type ProposeOutcome = (
    bool,
    Option<f64>,
    Vec<musicbrainz::Proposal>,
    Option<String>,
);

/// 单曲提案（供单点与批量共用）。返回 (ok, score, proposals, reason)
/// 由刮削结果决定提案状态。
///
/// 之前是 `if !ok { failed }`，把「Review 级提案」（文本兜底、QQ 兜底）
/// 全判成失败：它们的 ok 是 false（不是高置信匹配），但 proposals 是有内容的。
/// 结果就是这些提案永远进不了「待确认」，还会被当成失败反复重试。
pub(crate) fn proposal_status(payload: &serde_json::Value) -> &'static str {
    let errored = payload
        .get("error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let has_props = payload
        .get("proposals")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if errored {
        "failed"
    } else if has_props {
        "pending"
    } else {
        "noop"
    }
}

pub(crate) fn propose_one(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, String> {
    let mut out = propose_one_core(conn, track_id, min_score, force)?;
    {
        let sources: Vec<&str> = out.2.iter().map(|p| p.source.as_str()).collect();
        tracing::info!(target: "mt_server::propose", track_id, ok = out.0,
            score = out.1, fields = out.2.len(), sources = ?sources,
            reason = out.3.as_deref().unwrap_or(""), "propose: 完成");
    }
    // 专辑级字段（album/year/artist）与曲目无关：一次发行查询服务整张专辑，
    // 结果缓存 30 天。这里只补充曲目级路径没能给出的字段。
    let extra = album_level_proposals(conn, track_id);
    if !extra.is_empty() {
        let have: std::collections::HashSet<String> =
            out.2.iter().map(|p| p.field.clone()).collect();
        out.2
            .extend(extra.into_iter().filter(|p| !have.contains(&p.field)));
    }
    Ok(out)
}

/// 错误是否表示「数据源整体繁忙」——这类失败应重排而不是记为 failed。
fn is_busy_error(msg: &str) -> bool {
    msg.contains("繁忙") || mt_sources::retry::busy_remaining() > 0
}

/// 繁忙时的处置：还要不要继续等？
///
/// 任务不该因为一次 503 就停下等人来点「恢复」，但也不能无限期挂着。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BusyAction {
    /// 再等这么多秒后重试同一首
    Wait(u64),
    /// 等待超出预算，收工（任务置 paused 并写明原因）
    GiveUp,
}

/// 决定繁忙时等多久（纯函数，便于测试）。
///
/// - `waited`：本轮任务已经等过的秒数
/// - `remaining`：服务端冷却还剩多少秒（`None`/`Some(0)` 表示冷却已结束）
/// - `budget`：本轮最多愿意等多少秒
pub(crate) fn busy_action(waited: u64, remaining: Option<u64>, budget: u64) -> BusyAction {
    // 冷却已结束也要先睡 1 秒再重试：立刻重打会在 503 恢复瞬间形成尖峰。
    // 因此比较预算时用「实际会等多久」，而不是原始的 remaining。
    let wait = remaining.unwrap_or(0).max(1);
    if waited.saturating_add(wait) > budget {
        return BusyAction::GiveUp;
    }
    BusyAction::Wait(wait)
}

/// 繁忙时在同一个操作上重试，直到成功、出错或等待超预算。
///
/// 作用是把「等冷却 → 重试」的策略与真实的 sleep / 网络调用解耦，
/// 这样策略本身可以被单测覆盖；生产路径传 `std::thread::sleep`。
///
/// 返回 `None` 表示等待期间任务被暂停/取消（调用方应停止本批）。
pub(crate) fn with_busy_retry<T>(
    mut op: impl FnMut() -> Result<T, String>,
    mut sleep: impl FnMut(u64),
    mut still_running: impl FnMut() -> bool,
    mut on_wait: impl FnMut(u64),
    remaining_secs: impl Fn() -> u64,
    budget: u64,
) -> Option<Result<T, String>> {
    let mut waited: u64 = 0;
    loop {
        match op() {
            Err(e) if is_busy_message(&e) => {
                match busy_action(waited, Some(remaining_secs()), budget) {
                    BusyAction::Wait(secs) => {
                        waited = waited.saturating_add(secs);
                        on_wait(waited);
                        // 分片等待：每秒检查一次是否还被允许继续。
                        // 一次睡满整个冷却的话，暂停/取消最多要等 30 秒才生效。
                        let mut left = secs;
                        while left > 0 {
                            let slice = left.min(1);
                            sleep(slice);
                            left -= slice;
                            if !still_running() {
                                return None;
                            }
                        }
                        continue;
                    }
                    BusyAction::GiveUp => return Some(Err(e)),
                }
            }
            other => return Some(other),
        }
    }
}

/// 判断错误是否表示「数据源繁忙」——**只看消息**。
///
/// 不能用 `mt_sources::retry::busy_remaining()`（进程全局冷却）来判断：
/// 那是**跨任务共享**的状态，一个任务刚被 503 会让所有任务把普通错误都当成繁忙去重试。
/// 全局冷却只用来决定「等多久」。
fn is_busy_message(msg: &str) -> bool {
    msg.contains("繁忙") || msg.contains("503") || msg.contains("5xx")
}

/// 专辑级建议需要的曲目上下文。
#[derive(Debug, Default)]
struct TrackCtx {
    album: Option<String>,
    artist: Option<String>,
    year: Option<i32>,
    title: Option<String>,
    track_no: Option<i32>,
}

/// 多源合并：以第一组为准，第二组只补第一组没有的字段（按 field 去重）。
///
/// 顺序即优先级：MusicBrainz 在前、Discogs 在后。
pub(crate) fn merge_by_field(
    mut first: Vec<musicbrainz::Proposal>,
    second: Vec<musicbrainz::Proposal>,
) -> Vec<musicbrainz::Proposal> {
    let have: std::collections::HashSet<String> = first.iter().map(|p| p.field.clone()).collect();
    first.extend(second.into_iter().filter(|p| !have.contains(&p.field)));
    first
}

/// 专辑级建议：album（仅缺失时）/ artist / year，来自一次发行查询（按专辑缓存）。
fn album_level_proposals(conn: &rusqlite::Connection, track_id: i64) -> Vec<musicbrainz::Proposal> {
    // 5 个字段用 5 元组会被 clippy 判「类型过复杂」，收进结构体
    let ctx: TrackCtx = conn
        .query_row(
            "SELECT album, artist, year, title, track_no FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| {
                Ok(TrackCtx {
                    album: r.get(0)?,
                    artist: r.get(1)?,
                    year: r.get(2)?,
                    title: r.get(3)?,
                    track_no: r.get(4)?,
                })
            },
        )
        .unwrap_or_default();
    let TrackCtx {
        album,
        artist,
        year,
        title,
        track_no,
    } = ctx;
    let Some(album) = album.filter(|a| !a.trim().is_empty()) else {
        return Vec::new();
    };
    match albumsource::lookup(conn, &album, artist.as_deref()) {
        Ok(Some(info)) => {
            let mb_props =
                albumsource::proposals(&info, Some(album.as_str()), artist.as_deref(), year);
            // Discogs 第二意见：只补 MusicBrainz 没覆盖到的字段（不覆盖已有建议）
            let dg_props = match discogssource::lookup(conn, &album, artist.as_deref()) {
                Ok(Some(di)) => {
                    let mut props = discogssource::proposals(
                        &di,
                        Some(album.as_str()),
                        artist.as_deref(),
                        year,
                    );
                    // 曲序：用碟内 tracklist 反推，命中唯一才建议
                    if let Some(p) =
                        discogssource::track_no_proposal(&di, title.as_deref(), track_no)
                    {
                        props.push(p);
                    }
                    props
                }
                Ok(None) => Vec::new(),
                Err(e) => {
                    tracing::debug!(track_id, error = %e, "Discogs 查询失败（忽略）");
                    Vec::new()
                }
            };
            merge_by_field(mb_props, dg_props)
        }
        Ok(None) => Vec::new(),
        Err(e) => {
            tracing::debug!(track_id, error = %e, "专辑级查询失败（忽略）");
            Vec::new()
        }
    }
}

fn propose_one_core(
    conn: &rusqlite::Connection,
    track_id: i64,
    min_score: f64,
    force: bool,
) -> Result<ProposeOutcome, String> {
    // force=true 绕过本地缓存（含「没匹配到」的否定缓存），供人工强制重查
    let hit = match acoustid::lookup(conn, track_id, force) {
        Ok(h) => h,
        // AcoustID 不认识这首不是错误：冷门曲目、现场版、自制音频都查不到。
        // 当成 noop 处理，否则真实库的 failed 会被这类正常结果淹没。
        Err(e) if e.contains("没有匹配结果") => {
            return Ok((true, None, Vec::new(), Some(e)));
        }
        // 未配置 key / 网络失败等 → MB 文本搜索兜底（Review 级，不掩盖原错误）
        Err(e) => {
            use crate::textsource::Fallback;
            match textsource::maybe_fallback(conn, track_id) {
                Fallback::Hit(score, props, reason) => {
                    // MB 文本搜索命中固定 0.5，属于弱猜测。中文曲目先看 QQ：
                    // 它的分数是真相似度，≥0.75 时明显比 MB 的模糊命中可靠。
                    if let Fallback::Hit(qs, qprops, qreason) =
                        crate::qqsource::maybe(conn, track_id)
                        && qs >= 0.75
                    {
                        return Ok((false, Some(qs as f64), qprops, Some(qreason)));
                    }
                    return Ok((false, Some(score as f64), props, Some(reason)));
                }
                Fallback::NoTitle => return Err(format!("{e}；曲目缺少标题，无法用文本搜索兜底")),
                // MB 没结果时用中文源再试一次：真实库 99.6% 的曲目在 MB 里查不到
                Fallback::NoHit => {
                    for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
                        if let Fallback::Hit(score, props, reason) = src(conn, track_id) {
                            return Ok((false, Some(score as f64), props, Some(reason)));
                        }
                    }
                    return Err(format!("{e}；MusicBrainz 文本搜索无结果"));
                }
                // MB 文本搜索失败（多半是 503 繁忙）不该挡住中文源：
                // 两个源各自独立，一个挂了另一个照样能用。
                Fallback::Failed(err) => {
                    for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
                        if let Fallback::Hit(score, props, reason) = src(conn, track_id) {
                            return Ok((false, Some(score as f64), props, Some(reason)));
                        }
                    }
                    return Err(format!("{e}；MusicBrainz 文本搜索失败：{err}"));
                }
                Fallback::Disabled => return Err(e),
            }
        }
    };
    if hit.score < min_score {
        // 指纹置信度不够，但文本搜索也许仍能给全字段 → 兜底（Review 级）
        if let crate::textsource::Fallback::Hit(score, props, reason) =
            textsource::maybe_fallback(conn, track_id)
        {
            return Ok((false, Some(score as f64), props, Some(reason)));
        }
        // 文本搜索也没命中，交给中文源（QQ 先、网易云后）
        for src in [crate::qqsource::maybe, crate::qqsource::maybe_netease] {
            if let crate::textsource::Fallback::Hit(score, props, reason) = src(conn, track_id) {
                return Ok((false, Some(score as f64), props, Some(reason)));
            }
        }
        return Ok((
            false,
            Some(hit.score),
            Vec::new(),
            Some(format!(
                "AcoustID 置信度 {:.0}% 低于阈值 {:.0}%",
                hit.score * 100.0,
                min_score * 100.0
            )),
        ));
    }
    let Some(recording_id) = hit.recording_id.clone() else {
        return Ok((
            // 视为 ok：AcoustID 已经认出这首，只是 MusicBrainz 没有对应录音。
            // 这属于"无需改动"，不是失败——否则真实库里大量冷门曲目会堆成 failed。
            true,
            Some(hit.score),
            Vec::new(),
            Some("MusicBrainz 没有对应录音（已匹配 AcoustID）".into()),
        ));
    };
    // AcoustID 的响应里已经带了 releasegroup（专辑 + 首次发行年份），
    // 有就不用再查 MusicBrainz —— MB 是 1 请求/秒的硬限流，7 万首要 19.7 小时，
    // 而这里省下来的每一首都等于白赚。只有 AcoustID 没给专辑时才回退查 MB。
    let mb = if hit.album.is_some() {
        None
    } else {
        match musicbrainz::recording(conn, &recording_id) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::debug!(track_id, error = %e, "按需查 MusicBrainz 失败，改用 AcoustID 已有字段");
                None
            }
        }
    };
    let mb = mb.unwrap_or_else(|| musicbrainz::MbRecording {
        recording_id: recording_id.clone(),
        title: hit.title.clone(),
        artist: hit.artist.clone(),
        album: hit.album.clone(),
        year: hit.year,
    });
    let (title, artist, album, year): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
    ) = conn
        .query_row(
            "SELECT title, artist, album, year FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((None, None, None, None));
    let props = musicbrainz::proposals(
        &mb,
        title.as_deref(),
        artist.as_deref(),
        album.as_deref(),
        year,
    );
    Ok((true, Some(hit.score), props, None))
}

/// 批量提案：只读，返回每首的建议；写入由前端逐首走补丁接口（带版本记录）。
pub(crate) async fn api_scrape_batch(
    State(st): State<AppState>,
    Json(req): Json<BatchProposeReq>,
) -> Response {
    const MAX: usize = 10;
    let ids: Vec<i64> = req.track_ids.into_iter().take(MAX).collect();
    if ids.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, 2, "没有选中曲目");
    }
    // 批量最多 10 首 ×(AcoustID 1-4s + MB 1.1s)，持全局锁等于让整站停 30-60 秒。
    let db_path = st.db_path.clone();
    let min_score = req.min_score.unwrap_or(0.85);
    let out = tokio::task::spawn_blocking(move || {
        let conn = match mt_db::open_migrated(&db_path) {
            Ok(c) => c,
            Err(e) => return vec![serde_json::json!({ "error": format!("打开数据库失败：{e}") })],
        };
        let mut items: Vec<serde_json::Value> = Vec::new();
        for id in ids {
            match propose_one(&conn, id, min_score, false) {
                Ok((ok, score, props, reason)) => items.push(serde_json::json!({
                    "track_id": id, "ok": ok, "score": score,
                    "proposals": props, "reason": reason,
                })),
                Err(e) => items.push(serde_json::json!({
                    "track_id": id, "ok": false, "score": null,
                    "proposals": [], "reason": e,
                })),
            }
        }
        items
    })
    .await;
    match out {
        Ok(items) => Json(serde_json::json!({ "items": items, "limit": MAX })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct BatchProposeReq {
    track_ids: Vec<i64>,
    #[serde(default)]
    min_score: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ProposeReq {
    track_id: i64,
    /// 低于该分数不产出建议（AcoustID 置信度）
    #[serde(default)]
    min_score: Option<f64>,
    /// 人工强制重查：忽略 AcoustID 本地缓存（含「没匹配到」）
    #[serde(default)]
    force: bool,
}

/// 刮削提案：AcoustID 查录音 → MusicBrainz 取元数据 → 与本地标签比对出建议。
/// 只读，不写标签；确认由单曲页的现有补丁流程完成。
pub(crate) async fn api_scrape_propose(
    State(st): State<AppState>,
    Json(req): Json<ProposeReq>,
) -> Response {
    // 同上：propose_one 连查 AcoustID + MusicBrainz（1.1 秒限流、503 退避可达数十秒），
    // 不能持全局锁跑，否则整个界面跟着停。
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    // 手动查询也用设置里的阈值：原来这里写死 0.85，导致用户调了
    // 「指纹置信度阈值」对手动查询毫无影响（两处阈值并存）。
    let min_score = req.min_score.unwrap_or_else(scrape_min_score);
    let _force = req.force;
    let force = req.force;
    let out = tokio::task::spawn_blocking(move || {
        let conn = mt_db::open_migrated(&db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
        // 人工重查用的独立连接：也把界面里保存的代理配置带上
        config::apply_proxy(&conn);
        let (ok, score, props, reason) = propose_one(&conn, track_id, min_score, force)?;
        // 人工重查的结果也要落库：否则界面上还是旧状态（noop/failed），
        // 用户"点了重查、什么都没变"，也无法在筛选里看到新结果。
        let _has_props = !props.is_empty();
        // 状态判定要和 worker 用**同一个**函数（proposal_status）：
        // 原来这里用旧逻辑「ok=false → failed」，而 Review 级兜底建议
        // （文本搜索/QQ/网易云）恰好是 ok=false 但 proposals 非空 →
        // 被标成 failed → 界面只列 pending，用户点了「查询」像什么都没发生，
        // 还会把「失败」计数刷上去。
        let status = proposal_status(&serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        }));
        let payload = serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        })
        .to_string();
        let _ = conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (?1, ?2, ?3, ?4, unixepoch())
             ON CONFLICT(track_id) DO UPDATE SET
               status = excluded.status, score = excluded.score,
               payload = excluded.payload, updated_at = unixepoch()",
            params![track_id, status, score, payload],
        );
        Ok::<_, String>(serde_json::json!({
            "ok": ok, "score": score, "proposals": props, "reason": reason,
        }))
    })
    .await;
    match out {
        Ok(Ok(v)) => Json(v).into_response(),
        // 按错误类型给状态码：没匹配到不是网关错误，前端要能区分
        Ok(Err(e)) => {
            let (code, reason) = if e.contains("没有匹配结果") {
                (StatusCode::NOT_FOUND, "acoustid_no_match")
            } else if e.contains("缺少 AcoustID") {
                (StatusCode::CONFLICT, "fingerprint_not_ready")
            } else if e.contains("未启用") || e.contains("API key") {
                (StatusCode::PRECONDITION_FAILED, "acoustid_not_configured")
            } else if e.contains("太频繁") || e.contains("上限") {
                (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
            } else {
                (StatusCode::BAD_GATEWAY, "upstream_error")
            };
            let mut body = serde_json::json!({
                "code": 3, "message": e, "reason": reason, "ok": false,
            });
            if code == StatusCode::NOT_FOUND {
                body["message"] = serde_json::json!(format!(
                    "AcoustID 没有匹配到这首（{e}）——可在单曲页点「强制重查」再试一次"
                ));
            }
            (code, Json(body)).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
pub(crate) async fn api_acoustid_lookup(
    State(st): State<AppState>,
    Json(req): Json<AcoustidLookupReq>,
) -> Response {
    // 统一走 acoustid::lookup：配置校验、指纹检查、本地缓存、限流、关键点日志都在里面
    // 独立连接：acoustid::lookup 内部有 HTTPS（最长 20 秒）与限流 sleep，
    // 持着全局 Mutex 会让所有界面请求排在它后面——"点了没反应"就是这个。
    let db_path = st.db_path.clone();
    let track_id = req.track_id;
    let force = req.force;
    let out = tokio::task::spawn_blocking(move || {
        let conn = mt_db::open_migrated(&db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
        acoustid::lookup(&conn, track_id, force)
    })
    .await;

    match out {
        Ok(Ok(hit)) => Json(serde_json::json!({ "ok": true, "result": hit })).into_response(),
        Ok(Err(e)) => {
            let code = if e.contains("未启用") || e.contains("API key") {
                StatusCode::PRECONDITION_FAILED
            } else if e.contains("太频繁") || e.contains("上限") {
                StatusCode::TOO_MANY_REQUESTS
            } else if e.contains("没有 Chromaprint") {
                StatusCode::CONFLICT
            } else if e.contains("没有匹配结果") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_GATEWAY
            };
            api_err(code, 3, e)
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}
